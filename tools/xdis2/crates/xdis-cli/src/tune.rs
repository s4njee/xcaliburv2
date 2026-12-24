//! `xdis2 fleet tune` (backlog.md G14.5): how fast a machine encodes with each number of slots,
//! measured on the chunks that it works on anyway.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use x_term::exit;
use xdis_agent::process::CancelToken;
use xdis_core::{TaskKind, TaskState};
use xdis_store::now_ms;
use xdis_wire::{FleetReply, FleetRequest, HostChange, HostView, MonitorState};

use crate::cli::Env;
use crate::fleet::{Client, subscribe};

/// Chunks differ, so less than this says nothing.
const NOISE: f64 = 0.05;
const LOOK_EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The machine. It must be encoding, with enough chunks left.
    host: String,
    /// The numbers to try, such as 2,3,4 [default: the present number, one fewer and one more]
    #[arg(long, value_name = "N,...", value_delimiter = ',', value_parser = clap::value_parser!(u16).range(1..=32))]
    slots: Vec<u16>,
    /// How long to measure each number
    #[arg(long = "for", value_name = "TIME", default_value = "3m", value_parser = x_time::parse_duration)]
    span: Duration,
    /// How long the encodes must have run together before the measurement starts
    #[arg(long, value_name = "TIME", default_value = "30s", value_parser = x_time::parse_duration)]
    settle: Duration,
    /// Stop when a number cannot be measured in this time
    #[arg(long, value_name = "TIME", default_value = "45m", value_parser = x_time::parse_duration)]
    patience: Duration,
    /// Set the recommended number, as `fleet slots` does
    #[arg(long)]
    apply: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Tried {
    slots: u16,
    fps: f64,
    /// The least memory that was free.
    #[serde(skip_serializing_if = "Option::is_none")]
    mem_available_mib: Option<u64>,
    /// The highest temperature of the processor.
    #[serde(skip_serializing_if = "Option::is_none")]
    temp_c: Option<f32>,
}

/// The frames of each encode, when nothing else disturbs the machine.
type Frames = BTreeMap<i64, u64>;

/// The encodes of the host if they can be measured, or why not. `title` is the only title that
/// counts, and is set by the first look.
fn encodes(
    state: &MonitorState,
    host: &HostView,
    slots: u16,
    title: &mut Option<String>,
) -> std::result::Result<Frames, String> {
    if !host.online {
        return Err("it is not connected".into());
    }
    if host.paused.is_some() || host.draining {
        return Err("it is paused or draining".into());
    }
    let mut frames = Frames::new();
    let mut titles = Vec::new();
    for job in state.jobs.values() {
        // On the machine with the library every copy costs something.
        let copies = |transfer: &xdis_wire::MonitorTransfer| {
            transfer.host == host.name || host.pieces.is_none()
        };
        if job.transfers.iter().any(copies) {
            return Err("a copy is running".into());
        }
        for task in &job.tasks {
            if task.state != TaskState::Running || task.host.as_deref() != Some(&host.name) {
                continue;
            }
            if task.kind != TaskKind::Encode {
                return Err(format!("a task of another kind is running ({})", task.kind));
            }
            frames.insert(task.id, task.progress.as_ref().map_or(0, |p| p.frames));
            titles.push(&job.view.title);
        }
    }
    if frames.len() != usize::from(slots) {
        let why = host.idle.first().map(|why| format!(": {why}"));
        return Err(format!(
            "{} of {slots} chunks run{}",
            frames.len(),
            why.unwrap_or_default()
        ));
    }
    if frames.values().any(|frames| *frames == 0) {
        return Err("a chunk has just started".into());
    }
    let title = title.get_or_insert_with(|| titles[0].clone());
    if titles.iter().any(|other| *other != title) {
        return Err(format!("chunks of another title than {title} run"));
    }
    Ok(frames)
}

/// Adds up the time in which the same encodes ran undisturbed, and what they did in it.
#[derive(Default)]
struct Meter {
    last: Option<(Instant, Frames)>,
    settled: Duration,
    time: Duration,
    frames: u64,
}

impl Meter {
    fn look(&mut self, at: Instant, now: Option<Frames>, settle: Duration) {
        let Some(now) = now else {
            self.last = None;
            return;
        };
        if let Some((before, old)) = &self.last
            && old.keys().eq(now.keys())
        {
            let span = at.saturating_duration_since(*before);
            if self.settled < settle {
                self.settled += span;
            } else {
                self.time += span;
                let done = |(id, frames): (&i64, &u64)| frames.saturating_sub(old[id]);
                self.frames += now.iter().map(done).sum::<u64>();
            }
        }
        self.last = Some((at, now));
    }

    fn fps(&self) -> f64 {
        self.frames as f64 / self.time.as_secs_f64().max(f64::EPSILON)
    }
}

/// The fewest slots that are about as fast as the fastest. One number alone says nothing.
fn recommended(tried: &[Tried]) -> Option<u16> {
    let best = tried.iter().map(|row| row.fps).fold(0.0, f64::max);
    if tried.len() < 2 || best <= 0.0 {
        return None;
    }
    let good = tried.iter().filter(|row| row.fps >= best * (1.0 - NOISE));
    good.map(|row| row.slots).min()
}

struct Tuner<'a> {
    env: &'a Env,
    args: &'a Args,
    cancel: CancelToken,
    /// The number that was set last, until it is put back.
    set: Option<u16>,
}

impl Tuner<'_> {
    fn state(&self) -> Result<MonitorState> {
        match subscribe(&self.env.socket(), None)?.0 {
            FleetReply::StreamSnapshot { snapshot } => Ok(snapshot.state),
            _ => bail!("the coordinator sent an unexpected reply"),
        }
    }

    fn change(&self, slots: u16, until_ms: Option<i64>) -> Result<()> {
        Client::connect(&self.env.socket())?.request(FleetRequest::Change {
            hosts: vec![self.args.host.clone()],
            change: HostChange {
                slots: Some(slots),
                ..HostChange::default()
            },
            now: false,
            until_ms,
            source: "tune".into(),
        })?;
        Ok(())
    }

    /// Lets the coordinator go back to the number before the first change, and waits for it.
    fn restore(&mut self) -> Result<()> {
        if let Some(slots) = self.set {
            self.change(slots, Some(now_ms() + 1000))
                .context("the earlier number of slots returns by itself, but later")?;
            self.set = None;
            let deadline = Instant::now() + Duration::from_secs(10);
            let waits = |state: &MonitorState| {
                let host = state.hosts.get(&self.args.host);
                host.is_some_and(|host| host.timers.contains_key("slots"))
            };
            while Instant::now() < deadline && waits(&self.state()?) {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        Ok(())
    }

    /// `None` when it was interrupted or this number cannot be measured.
    fn try_slots(&mut self, slots: u16, title: &mut Option<String>) -> Result<Option<Tried>> {
        let host = &self.args.host;
        // If this program dies, the coordinator puts the number back.
        let limit = self.args.patience + Duration::from_secs(60);
        let until = now_ms().saturating_add_unsigned(limit.as_millis() as u64);
        self.change(slots, Some(until))?;
        self.set = Some(slots);
        let started = Instant::now();
        let mut meter = Meter::default();
        let (mut memory, mut temp) = (None::<u64>, None::<f32>);
        let mut said = String::new();
        let every = LOOK_EVERY.min(self.args.span / 8);
        // No frame at all is no measurement: the machine has not said how far it is.
        while meter.time < self.args.span || meter.frames == 0 {
            if self.cancel.is_cancelled() {
                return Ok(None);
            }
            let state = self.state()?;
            let view = state.hosts.get(host).context("the host has left")?;
            if view.slots != slots {
                self.set = None;
                bail!(
                    "somebody set {host} to {} slots, so tune has stopped",
                    view.slots
                );
            }
            let frames = encodes(&state, view, slots, title);
            let why = match &frames {
                Ok(_) => "measuring".to_owned(),
                Err(why) => format!("waiting, {why}"),
            };
            if why != said {
                eprintln!("{host}, {slots} slots: {why}");
                said = why;
            }
            if started.elapsed() > self.args.patience {
                eprintln!("xdis2: {slots} slots could not be measured in time: {said}");
                return Ok(None);
            }
            if frames.is_ok() {
                let stats = &view.stats;
                memory = memory.into_iter().chain(stats.mem_available_mib).min();
                let now = stats.host.as_ref().and_then(|stats| stats.temp_c);
                temp = temp.into_iter().chain(now).reduce(f32::max);
            }
            meter.look(Instant::now(), frames.ok(), self.args.settle);
            std::thread::sleep(every);
        }
        Ok(Some(Tried {
            slots,
            fps: meter.fps(),
            mem_available_mib: memory,
            temp_c: temp,
        }))
    }

    fn try_all(&mut self, levels: &[u16]) -> Result<Vec<Tried>> {
        let mut title = None;
        let mut tried = Vec::new();
        for &slots in levels {
            match self.try_slots(slots, &mut title)? {
                Some(row) => tried.push(row),
                None => break,
            }
        }
        Ok(tried)
    }
}

pub(crate) fn run(env: &Env, args: &Args, json: bool) -> Result<i32> {
    ensure!(!args.span.is_zero(), "--for needs a time longer than zero");
    let cancel = CancelToken::new();
    cancel.register_signals()?;
    let mut tuner = Tuner {
        env,
        args,
        cancel,
        set: None,
    };
    let state = tuner.state()?;
    let name = &args.host;
    let host = state
        .hosts
        .get(name)
        .with_context(|| format!("unknown fleet host {name}"))?;
    ensure!(
        !host.timers.contains_key("slots"),
        "{name} has a number of slots for a while; wait until it is over, or set one without a time"
    );
    let present = host.slots;
    let mut levels = args.slots.clone();
    if levels.is_empty() {
        levels = (present.saturating_sub(1).max(1)..=(present + 1).min(32)).collect();
    }
    levels.sort_unstable();
    levels.dedup();
    ensure!(levels.len() > 1, "give at least two numbers to compare");

    let tried = tuner.try_all(&levels);
    let best = tried.as_deref().ok().and_then(recommended);
    let complete = tried.as_ref().is_ok_and(|rows| rows.len() == levels.len());
    let interrupted = tuner.cancel.is_cancelled();
    let applied = match best {
        Some(slots) if args.apply && complete && slots != present => {
            tuner.change(slots, None)?;
            true
        }
        _ => {
            let restored = tuner.restore();
            if tried.is_ok() {
                restored?;
            }
            false
        }
    };
    let tried = tried?;
    if json {
        println!(
            "{}",
            serde_json::json!({"host": name, "slots": present, "tried": tried, "recommended": best, "applied": applied})
        );
    } else {
        print(name, present, &tried, best, applied);
    }
    Ok(if interrupted {
        exit::INTERRUPTED
    } else if complete {
        exit::OK
    } else {
        exit::PARTIAL
    })
}

fn print(name: &str, present: u16, tried: &[Tried], best: Option<u16>, applied: bool) {
    if !tried.is_empty() {
        println!(
            "{:>5}  {:>7}  {:>11}  {:>5}",
            "SLOTS", "FPS", "FREE MEMORY", "TEMP"
        );
    }
    for row in tried {
        let memory = row.mem_available_mib.map(xdis_monitor::gib);
        let temp = row.temp_c.map(|temp| format!("{temp:.0}°C"));
        println!(
            "{:>5}  {:>7.1}  {:>11}  {:>5}",
            row.slots,
            row.fps,
            memory.unwrap_or_else(|| "–".into()),
            temp.unwrap_or_else(|| "–".into())
        );
    }
    match best {
        None => println!("Too little was measured to recommend a number."),
        Some(best) => {
            println!(
                "Recommended: {best}, the fewest within {:.0} % of the fastest.",
                NOISE * 100.0
            );
            if applied {
                println!("{name} now has {best} slots. hosts.toml still says its own number.");
            } else if best == present {
                println!("{name} has that number already.");
            } else {
                println!(
                    "{name} goes back to {present}. To change it: xdis2 fleet slots {name}={best}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(slots: u16, fps: f64) -> Tried {
        Tried {
            slots,
            fps,
            mem_available_mib: None,
            temp_c: None,
        }
    }

    #[test]
    fn a_slot_that_adds_next_to_nothing_is_not_recommended() {
        assert_eq!(
            recommended(&[row(3, 40.0), row(4, 50.0), row(5, 51.0)]),
            Some(4)
        );
        assert_eq!(recommended(&[row(3, 40.0), row(4, 30.0)]), Some(3));
        assert_eq!(recommended(&[row(3, 40.0)]), None);
        assert_eq!(recommended(&[row(3, 0.0), row(4, 0.0)]), None);
    }

    #[test]
    fn only_undisturbed_time_counts() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let frames = |pairs: &[(i64, u64)]| Some(pairs.iter().copied().collect::<Frames>());
        let settle = Duration::from_secs(10);
        let mut meter = Meter::default();
        meter.look(at(0), frames(&[(1, 10), (2, 10)]), settle);
        // It settles.
        meter.look(at(10), frames(&[(1, 500), (2, 500)]), settle);
        meter.look(at(20), frames(&[(1, 600), (2, 550)]), settle);
        // A copy ran.
        meter.look(at(30), None, settle);
        meter.look(at(40), frames(&[(1, 900), (2, 900)]), settle);
        // Another chunk took the slot.
        meter.look(at(50), frames(&[(1, 990), (3, 5)]), settle);
        meter.look(at(60), frames(&[(1, 1040), (3, 105)]), settle);
        assert_eq!(meter.time, Duration::from_secs(20));
        assert_eq!(meter.fps(), 15.0);
    }
}
