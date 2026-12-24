//! What the scheduler does by the clock and by the machine's state (plan.md QB-4 to QB-6):
//! recurring jobs, windows that open and close, and conditions, which a thread of their own checks
//! so that a slow answer never holds up the queue.

use x_time::jiff::{Timestamp, tz::TimeZone};

use super::*;
use crate::timers::{Overlap, Timer};
use crate::when::{Condition, Window};

/// A run this late was missed: the daemon, or the machine, was not there.
const LATE_MS: i64 = 60_000;
/// How often conditions are checked while a job waits for one.
const CHECK: Duration = Duration::from_secs(5);

/// What the thread that checks conditions shares with the scheduler.
#[derive(Default)]
pub(super) struct Conditions {
    /// What queued jobs wait for.
    wanted: HashSet<String>,
    /// `Ok`: it holds. `Err`: why not.
    known: HashMap<String, Result<(), String>>,
    /// Wakes the thread, while there is one.
    checker: Option<mpsc::Sender<()>>,
}

/// The conditions a job has: its own, and unless it was added `--now`, its group's.
fn conditions(config: &Config, job: &Job) -> Vec<String> {
    let mut out = job.spec.when.clone();
    if !job.immediate
        && let Some(group) = config.groups.get(&job.group)
    {
        out.extend(group.conditions());
    }
    out
}

/// The window a job starts in, and whether it is paused when that closes.
fn window(config: &Config, job: &Job) -> Option<(Window, bool)> {
    let (text, stop) = match &job.spec.window {
        Some(text) => (text, job.spec.window_stop),
        None => {
            let group = config.groups.get(&job.group).filter(|_| !job.immediate)?;
            (group.window.as_ref()?, group.window_stop)
        }
    };
    Some((Window::parse(text).ok()?, stop))
}

/// Why a job whose turn has come does not start yet, and when that may change.
pub(super) fn holds_back(inner: &Inner, job: &Job, now_ms: i64) -> Option<(Why, Option<i64>)> {
    if let Some((window, _)) = window(&inner.config, job) {
        let now = Timestamp::from_millisecond(now_ms).unwrap_or_default();
        let now = now.to_zoned(TimeZone::system());
        if !window.open(&now) {
            let ms = window.change_ms(&now);
            return Some((Why::Window { ms }, Some(ms)));
        }
    }
    for condition in conditions(&inner.config, job) {
        let detail = match inner.conditions.known.get(&condition) {
            Some(Ok(())) => continue,
            Some(Err(why)) => why.clone(),
            None => "not checked yet".into(),
        };
        return Some((Why::When { condition, detail }, None));
    }
    None
}

/// Has the conditions of queued jobs checked, and no others.
pub(super) fn sync_conditions(shared: &Arc<Shared>, inner: &mut Inner, live: &[Job]) {
    let config = inner.config.clone();
    let wanted: HashSet<String> = live
        .iter()
        .filter(|j| j.state == State::Queued)
        .flat_map(|j| conditions(&config, j))
        .collect();
    let state = &mut inner.conditions;
    state.known.retain(|text, _| wanted.contains(text));
    let new = wanted.iter().any(|text| !state.known.contains_key(text));
    state.wanted = wanted;
    if state.wanted.is_empty() || !new {
        return;
    }
    if let Some(checker) = &state.checker {
        let _ = checker.send(());
        return;
    }
    let (wake, woken) = mpsc::channel();
    let thread = shared.clone();
    let started = std::thread::Builder::new()
        .name("conditions".into())
        .spawn(move || check(&thread, &woken));
    if started.is_ok() {
        state.checker = Some(wake);
    }
}

fn check(shared: &Shared, woken: &mpsc::Receiver<()>) {
    loop {
        let (wanted, hosts) = {
            let mut inner = shared.lock();
            if inner.conditions.wanted.is_empty() || inner.shutdown {
                inner.conditions = Conditions::default();
                return;
            }
            (inner.conditions.wanted.clone(), inner.hosts.clone())
        };
        let ssh = shared.paths.ssh();
        let known: HashMap<String, Result<(), String>> = wanted
            .into_iter()
            .map(|text| {
                let result = Condition::parse(&text).and_then(|c| c.check(&hosts, &ssh));
                (text, result)
            })
            .collect();
        let changed = {
            let mut inner = shared.lock();
            let state = &mut inner.conditions;
            let holds = |r: Option<&Result<(), String>>| r.is_some_and(Result::is_ok);
            let changed = known
                .iter()
                .any(|(text, now)| now.is_ok() && !holds(state.known.get(text)));
            state.known = known;
            changed
        };
        if changed {
            shared.wake.notify_all();
        }
        let _ = woken.recv_timeout(CHECK);
        while woken.try_recv().is_ok() {}
    }
}

/// Pauses running jobs whose window has closed and continues them when it opens again
/// (`--window-stop`). Returns when a window next changes.
pub(super) fn sync_windows(
    shared: &Shared,
    inner: &mut Inner,
    live: &[Job],
) -> Result<Option<i64>, String> {
    let now = x_time::now();
    let mut next: Option<i64> = None;
    for job in live.iter().filter(|j| j.state.active()) {
        let Some((window, true)) = window(&inner.config, job) else {
            continue;
        };
        let open = window.open(&now);
        let change = window.change_ms(&now);
        next = Some(next.map_or(change, |n| n.min(change)));
        let Some(running) = inner.running.get_mut(&job.id) else {
            continue;
        };
        if running.ending.is_some() || matches!(running.execution, Execution::Delegated(_)) {
            continue;
        }
        match (open, running.window) {
            (false, WindowState::In) if job.state == State::Running => {
                running.window = WindowState::Paused;
                signal_job(running, libc::SIGSTOP);
                inner.ledger.set_state(job.id, State::Paused)?;
                let at = crate::time_text(change);
                note(
                    shared,
                    job.id,
                    &format!("\n[xq: paused: its window is over until {at}]\n"),
                );
                emit_id(shared, inner, job.id, "paused");
            }
            (true, state) if state != WindowState::In => {
                running.window = WindowState::In;
                if state == WindowState::Paused && job.state == State::Paused {
                    signal_job(running, libc::SIGCONT);
                    inner.ledger.set_state(job.id, State::Running)?;
                    note(shared, job.id, "\n[xq: goes on: its window is open]\n");
                    emit_id(shared, inner, job.id, "resumed");
                }
            }
            _ => {}
        }
    }
    Ok(next)
}

// ----------------------------------------------------------------------------------- recurring jobs

/// Queues a job for each timer that is due. Returns when the next one is.
pub(super) fn fire(shared: &Arc<Shared>, inner: &mut Inner) -> Result<Option<i64>, String> {
    let now = now_ms();
    let mut next: Option<i64> = None;
    for timer in inner.ledger.timers()? {
        let Some(due) = timer.next_ms.filter(|_| !timer.paused) else {
            continue;
        };
        let mut at = due;
        if due <= now {
            at = timer.rule.next(due, now).unwrap_or(ledger::HELD);
            // First the next time: a timer that cannot queue its job must not try for ever.
            inner.ledger.set_timer_next(timer.id, Some(at))?;
            let wanted = now - due <= LATE_MS || timer.rule.catch_up;
            if wanted && let Err(e) = queue_run(shared, inner, &timer, now) {
                eprintln!("xq: timer {}: {e}", timer.name);
            }
        }
        next = Some(next.map_or(at, |n| n.min(at)));
    }
    Ok(next)
}

/// One run of a timer. Says what became of it.
fn queue_run(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    timer: &Timer,
    now: i64,
) -> Result<String, String> {
    let live = inner.ledger.live()?;
    let before = live.iter().filter(|j| j.spec.timer == Some(timer.id));
    let before = before.map(|j| j.id).max();
    let mut job = timer.job.clone();
    job.spec.timer = Some(timer.id);
    if let Some(before) = before {
        match timer.rule.overlap {
            Overlap::Skip => {
                return Ok(format!("skipped: job {before} is not finished"));
            }
            Overlap::Queue => {
                job.after = vec![before];
                job.after_any = true;
            }
            Overlap::Parallel => {}
        }
    }
    // The name is the timer's, and a live job's name is its own.
    job.name = Some(timer.name.clone());
    let taken = inner.ledger.job_by_name(&timer.name)?;
    if taken.is_some_and(|j| !j.state.finished()) {
        job.name = None;
        job.label.get_or_insert_with(|| timer.name.clone());
    }
    match add(shared, inner, job) {
        Ok(Response::Added { id }) => {
            inner.ledger.set_timer_last(timer.id, now, id)?;
            Ok(format!("queued job {id}"))
        }
        Ok(_) => Ok("queued".into()),
        Err((e, _)) => Err(e),
    }
}

pub(super) fn add_timer(shared: &Shared, inner: &mut Inner, mut timer: Timer) -> Handled {
    timer.rule.check().map_err(usage)?;
    // Checked as if it were added now; the job itself is checked again each time.
    let name = timer.job.name.take();
    validate_job(inner, &mut timer.job)?;
    let timers = inner.ledger.timers().map_err(failed)?;
    let taken = |name: &str| timers.iter().any(|t| t.name == name);
    timer.name = match name {
        Some(name) => {
            ledger::valid_name(&name).map_err(usage)?;
            if taken(&name) || !inner.ledger.service(&name).map_err(failed)?.is_empty() {
                return Err((
                    format!("{name} is taken: xq timers remove {name}, or give another name"),
                    x_term::exit::REFUSED,
                ));
            }
            name
        }
        None => (1..)
            .map(|n| match n {
                1 => timer.name.clone(),
                n => format!("{}-{n}", timer.name),
            })
            .find(|name| !taken(name))
            .unwrap_or_default(),
    };
    let now = now_ms();
    let first = timer.next_ms.or_else(|| timer.rule.first(now));
    timer.next_ms = first;
    let timer = inner.ledger.add_timer(&timer).map_err(failed)?;
    shared.wake.notify_all();
    Ok(Response::Timers {
        timers: vec![timer],
    })
}

pub(super) fn timer_action(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    names: &[String],
    action: TimerAction,
) -> Handled {
    let mut lines = Vec::new();
    for name in names {
        let timers = inner.ledger.timers().map_err(failed)?;
        let timer = timers
            .into_iter()
            .find(|t| t.name == *name)
            .ok_or_else(|| (format!("no timer {name}"), x_term::exit::NO_INPUT))?;
        let now = now_ms();
        lines.push(match action {
            TimerAction::Remove => {
                inner.ledger.remove_timer(timer.id).map_err(failed)?;
                format!("timer {name} removed")
            }
            TimerAction::Pause => {
                inner.ledger.pause_timer(timer.id, true).map_err(failed)?;
                format!("timer {name} paused")
            }
            TimerAction::Resume => {
                inner.ledger.pause_timer(timer.id, false).map_err(failed)?;
                // What was due while it was paused was not missed.
                let next = match timer.next_ms {
                    Some(due) if due <= now => timer.rule.next(due, now),
                    next => next,
                };
                inner
                    .ledger
                    .set_timer_next(timer.id, next)
                    .map_err(failed)?;
                format!("timer {name} resumed")
            }
            TimerAction::Run => {
                let what = queue_run(shared, inner, &timer, now).map_err(failed)?;
                format!("timer {name}: {what}")
            }
        });
    }
    done(lines)
}
