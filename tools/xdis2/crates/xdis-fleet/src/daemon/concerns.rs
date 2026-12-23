//! What needs a person (backlog.md G23.4): one notice when it starts and one when it is over. The
//! ledger remembers it, so a restart does not repeat a notice.

use std::sync::mpsc::{Receiver, sync_channel};

use xdis_store::HostSpeed;

use super::*;
use crate::space;

const LOOK: Duration = Duration::from_secs(60);
/// A chunk's speed says little before this.
const SETTLED_MS: u64 = 5 * 60 * 1000;
/// Slower than this share of its usual speed for [`PATIENCE`], and something is wrong.
const SLOW: f64 = 0.4;
/// Back above this share, it is over.
const RECOVERED: f64 = 0.6;
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// A failure that every machine had lately is not a machine's.
const LATELY: Duration = Duration::from_secs(60 * 60);

/// An output folder and what will still be written there.
struct Disk {
    folder: PathBuf,
    needed: u64,
}

struct Measured {
    disk: Disk,
    space: std::io::Result<space::Space>,
}

#[derive(Default)]
pub(super) struct Concerns {
    next: Option<Instant>,
    measuring: Option<Receiver<Vec<Measured>>>,
    /// Since when a host is slow.
    slow: BTreeMap<String, Instant>,
    /// The last failure on each host since its last success.
    failures: BTreeMap<String, (String, Instant)>,
}

/// The message without what differs between machines and tasks: numbers and paths.
pub fn alike(message: &str) -> String {
    let words = message.split_whitespace().map(|word| {
        if word.contains('/') {
            "…".to_owned()
        } else {
            word.chars().filter(|c| !c.is_ascii_digit()).collect()
        }
    });
    words.collect::<Vec<String>>().join(" ")
}

/// Whether a host is slow now. Between the two shares it stays what it was.
fn is_slow(now: f64, usual: f64, was: bool) -> bool {
    now < usual * if was { RECOVERED } else { SLOW }
}

impl Coordinator {
    /// `message` is what is wrong now, or none.
    pub(super) fn concern(
        &mut self,
        key: &str,
        host: Option<&str>,
        message: Option<&str>,
    ) -> Result<()> {
        if let Some(notice) = self.store.concern(key, host, message)? {
            notifications::send(&self.notifications, notice);
        }
        Ok(())
    }

    /// Marks a job that comes out much larger than its title's others, and says once which of its
    /// chunks are to blame.
    pub(super) fn judge_size(&mut self, job: i64) -> Result<()> {
        const NAMED: usize = 5;
        let decision = self.store.job(job)?.spec.decision;
        // Samples are each their own scene.
        if decision.chunks.len() < 2 {
            return Ok(());
        }
        let Some(over) = self.store.oversize(job)? else {
            self.oversize.remove(&job);
            return Ok(());
        };
        // In tenths, so that each chunk is not an update for the monitors.
        let times = (over.times * 10.0).round() / 10.0;
        if self.oversize.insert(job, times).is_some() {
            return Ok(());
        }
        let named: Vec<_> = over
            .chunks
            .iter()
            .take(NAMED)
            .filter_map(|(n, times)| {
                let chunk = decision.chunks.iter().find(|chunk| chunk.index == *n)?;
                let at = decision.rate.seconds(chunk.start) as u64;
                let (h, m, s) = (at / 3600, at / 60 % 60, at % 60);
                Some(format!("{n} at {h}:{m:02}:{s:02} ({times:.1}x)"))
            })
            .collect();
        let more = match over.chunks.len().saturating_sub(NAMED) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let message = format!(
            "comes to {times:.1} times the size of the title's others; the large chunks are {}{more}",
            named.join(", ")
        );
        self.store
            .event("log", Some(job), &json!({"message": message}))?;
        Ok(())
    }

    pub(super) fn tick_concerns(&mut self) -> Result<()> {
        if let Some(measuring) = &self.concerns.measuring {
            match measuring.try_recv() {
                Ok(measured) => {
                    self.concerns.measuring = None;
                    self.judge_disks(measured)?;
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => self.concerns.measuring = None,
            }
        }
        if !on_tick(&mut self.concerns.next, LOOK) {
            return Ok(());
        }
        self.space_settled()?;
        self.judge_speeds()?;
        let disks = self.disks()?;
        let (send, receive) = sync_channel(1);
        // A network disk that hangs must not hold up the fleet.
        std::thread::Builder::new()
            .name("xdis2-disks".into())
            .spawn(move || {
                let measured = disks
                    .into_iter()
                    .map(|disk| Measured {
                        space: space::of(&disk.folder),
                        disk,
                    })
                    .collect();
                let _ = send.send(measured);
            })?;
        self.concerns.measuring = Some(receive);
        Ok(())
    }

    /// Where the unfinished jobs publish, and about how much.
    fn disks(&self) -> Result<Vec<Disk>> {
        let mut disks = BTreeMap::<PathBuf, u64>::new();
        let mut ratios = BTreeMap::<String, Option<f64>>::new();
        for job in self.store.jobs(Some(&[
            JobState::Added,
            JobState::Preparing,
            JobState::Ready,
            JobState::Open,
            JobState::Muxing,
        ]))? {
            let ratio = match ratios.get(&job.queue) {
                Some(ratio) => *ratio,
                None => {
                    let ratio = self.store.size_ratio(&job.queue)?;
                    ratios.insert(job.queue.clone(), ratio);
                    ratio
                }
            };
            if let Some(folder) = job.spec.output.parent() {
                *disks.entry(folder.to_owned()).or_default() +=
                    space::expected(job.spec.source_id.size, ratio);
            }
        }
        Ok(disks
            .into_iter()
            .map(|(folder, needed)| Disk { folder, needed })
            .collect())
    }

    fn judge_disks(&mut self, measured: Vec<Measured>) -> Result<()> {
        // Folders on one disk share its space.
        let mut disks = BTreeMap::<u64, (PathBuf, u64, u64)>::new();
        for Measured { disk, space } in measured {
            let Ok(space) = space else { continue };
            let entry = disks
                .entry(space.device)
                .or_insert((disk.folder, 0, space.free));
            entry.1 = entry.1.saturating_add(disk.needed);
        }
        let mut open = BTreeSet::new();
        for (device, (folder, needed, free)) in disks {
            let key = format!("disk-{device}");
            let known = self.store.concerns()?.contains_key(&key);
            // A little more before it is over, so that it does not come and go.
            let wanted = if known { needed + needed / 10 } else { needed };
            if free < wanted {
                let message = format!(
                    "the disk of {} will be full before the queue is done: {} free, about {} to come",
                    folder.display(),
                    size(free),
                    size(needed)
                );
                self.concern(&key, None, Some(&message))?;
                open.insert(key);
            }
        }
        self.settle("disk-", &open)
    }

    /// Ends the concerns that start with `start` and are not `open`.
    fn settle(&mut self, start: &str, open: &BTreeSet<String>) -> Result<()> {
        for key in self.store.concerns()?.into_keys() {
            if key.starts_with(start) && !open.contains(&key) {
                self.concern(&key, None, None)?;
            }
        }
        Ok(())
    }

    /// Compares each host's running chunks with those it finished of the same jobs.
    fn judge_speeds(&mut self) -> Result<()> {
        let rows = self.store.hosts()?;
        let mut open = BTreeSet::new();
        for index in self.order.clone() {
            let name = self.name(index).to_owned();
            let key = format!("slow-{name}");
            let was = self.store.concerns()?.contains_key(&key);
            let Some(row) = rows.iter().find(|row| row.name == name) else {
                continue;
            };
            // It is meant to be slow, or it does nothing.
            let excused = self.hosts[index].paused
                || self.hosts[index].target.others.away().is_some()
                || row.yields.unwrap_or(self.hosts[index].target.yields)
                || row
                    .cpu
                    .or(self.hosts[index].target.cpu)
                    .is_some_and(|cpu| cpu < 100)
                || self.hosts[index].facts.is_none();
            let mut shares = Vec::new();
            if !excused {
                for task in self.store.active_on(&name)? {
                    if task.kind != TaskKind::Encode || task.state != TaskState::Running {
                        continue;
                    }
                    let Some(progress) = self.progress.get(&lease_of(&task)) else {
                        continue;
                    };
                    let HostSpeed { usual, running_ms } =
                        self.store.host_speed(&name, task.job, task.id)?;
                    if let Some(usual) = usual
                        && running_ms >= SETTLED_MS
                    {
                        shares.push(progress.fps / usual);
                    }
                }
            }
            if shares.is_empty() {
                // Nothing to judge by: a known problem stays until it is seen to be over.
                self.concerns.slow.remove(&name);
                if was && !excused {
                    open.insert(key);
                }
                continue;
            }
            let share = shares.iter().sum::<f64>() / shares.len() as f64;
            if !is_slow(share, 1.0, was) {
                self.concerns.slow.remove(&name);
                continue;
            }
            let since = *self
                .concerns
                .slow
                .entry(name.clone())
                .or_insert_with(Instant::now);
            if was || since.elapsed() >= PATIENCE {
                let message = format!("{name} encodes at {:.0}% of its usual speed", share * 100.0);
                self.concern(&key, Some(&name), Some(&message))?;
                open.insert(key);
            }
        }
        self.settle("slow-", &open)
    }

    /// A task failed on `host`. When every machine that takes work fails the same way, the
    /// machines are not the reason.
    pub(super) fn note_failure(&mut self, host: &str, message: &str) -> Result<()> {
        self.concerns
            .failures
            .insert(host.to_owned(), (alike(message), Instant::now()));
        let working: Vec<_> = self
            .order
            .iter()
            .map(|&index| &self.hosts[index])
            .filter(|host| host.facts.is_some() && !host.paused && host.leaving().is_none())
            .map(|host| host.target.defaults.name.clone())
            .collect();
        let slots: BTreeSet<_> = self
            .store
            .hosts()?
            .into_iter()
            .filter(|row| row.slots > 0 && !row.draining)
            .map(|row| row.name)
            .collect();
        let failures: Vec<_> = working
            .iter()
            .filter(|name| slots.contains(*name))
            .map(|name| self.concerns.failures.get(name))
            .collect();
        let same = failures.len() > 1
            && failures.iter().all(|failure| {
                failure.is_some_and(|(text, at)| *text == alike(message) && at.elapsed() < LATELY)
            });
        if same {
            let message = format!(
                "the same failure on all {} machines: {message}",
                failures.len()
            );
            self.concern("failures", None, Some(&message))?;
        }
        Ok(())
    }

    pub(super) fn note_success(&mut self, host: &str) -> Result<()> {
        self.concerns.failures.remove(host);
        if self.store.concerns()?.contains_key("failures") {
            self.concern("failures", None, None)?;
        }
        Ok(())
    }
}

pub(super) fn size(bytes: u64) -> String {
    x_term::fmt::size(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_compared_without_their_numbers_and_paths() {
        assert_eq!(
            alike("encode 12: /a/north/00001.mkv: no such filter"),
            alike("encode 7: /b/south/00002.mkv: no such filter")
        );
        assert_ne!(alike("disk full"), alike("no such filter"));
    }

    #[test]
    fn a_slow_host_recovers_later_than_it_becomes_slow() {
        assert!(is_slow(3.9, 10.0, false) && !is_slow(4.1, 10.0, false));
        assert!(is_slow(5.0, 10.0, true) && !is_slow(6.1, 10.0, true));
    }
}
