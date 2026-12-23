//! Holding back while the machine struggles (plan.md QC-6).

use super::*;
use crate::pressure;

/// How often pressure is looked at, while it matters.
const LOOK_MS: i64 = 5000;
/// The least time between pausing or continuing one job and the next: pressure needs some to show
/// what the last did.
const STEP_MS: i64 = 10_000;

fn times() -> (i64, i64) {
    if pressure::pretended() {
        (100, 300)
    } else {
        (LOOK_MS, STEP_MS)
    }
}

#[derive(Default)]
pub(super) struct Strain {
    /// What is over its limit, in words.
    pub over: Option<String>,
    looked_ms: i64,
    stepped_ms: i64,
}

/// Looks at the pressure and, with `pause`, stops or continues a job. Returns when to look again.
pub(super) fn sync(
    shared: &Shared,
    inner: &mut Inner,
    live: &[Job],
    now: i64,
) -> Result<Option<i64>, String> {
    let limits = inner.config.pressure.clone();
    let held: Vec<i64> = inner
        .running
        .iter()
        .filter(|(_, r)| r.pressed == WindowState::Paused)
        .map(|(id, _)| *id)
        .collect();
    let matters = (limits.cpu.is_some() || limits.memory.is_some())
        && live.iter().any(|j| {
            j.state == State::Queued || (limits.pause && j.state.active()) || held.contains(&j.id)
        });
    if !matters && held.is_empty() {
        inner.strain.over = None;
        return Ok(None);
    }
    let (look, step) = times();
    if now - inner.strain.looked_ms < look {
        return Ok(Some(inner.strain.looked_ms + look));
    }
    inner.strain.looked_ms = now;
    let next = Some(now + look);
    let is = pressure::now();
    let over = |name: &str, is: Option<f64>, limit: Option<f64>| {
        let (is, limit) = (is?, limit?);
        (is > limit).then(|| format!("{name} pressure is {is:.0}%, over {limit:.0}%"))
    };
    let memory = over("memory", is.memory, limits.memory);
    inner.strain.over = memory.clone().or(over("cpu", is.cpu, limits.cpu));
    if now - inner.strain.stepped_ms < step {
        return Ok(next);
    }
    if let Some(memory) = memory.filter(|_| limits.pause) {
        // One keeps running, or nothing would ever end.
        let mut running: Vec<&Job> = live
            .iter()
            .filter(|j| j.state == State::Running && j.spec.service.is_none())
            .filter(|j| {
                inner.running.get(&j.id).is_some_and(|r| {
                    r.ending.is_none()
                        && r.pressed == WindowState::In
                        && matches!(r.execution, Execution::Process { remote: None, .. })
                })
            })
            .collect();
        running.sort_by_key(|j| (j.priority, std::cmp::Reverse(j.started_ms)));
        if let [job, _, ..] = running[..]
            && let Some(running) = inner.running.get_mut(&job.id)
        {
            running.pressed = WindowState::Paused;
            signal_job(running, libc::SIGSTOP);
            inner.ledger.set_state(job.id, State::Paused)?;
            note(shared, job.id, &format!("\n[xq: paused: {memory}]\n"));
            emit_id(shared, inner, job.id, "paused");
            inner.strain.stepped_ms = now;
        }
        return Ok(next);
    }
    // Well below the limit, so that it does not go back and forth.
    let calm = match (is.memory, limits.memory) {
        (Some(is), Some(limit)) => is <= limit / 2.0,
        _ => true,
    };
    let first = live
        .iter()
        .filter(|j| held.contains(&j.id) && j.state == State::Paused)
        .max_by_key(|j| (j.priority, std::cmp::Reverse(j.started_ms)));
    if let Some(job) = first.filter(|_| calm)
        && let Some(running) = inner.running.get_mut(&job.id)
    {
        running.pressed = WindowState::In;
        // Its window may have closed meanwhile: that continues it later.
        if running.window != WindowState::Paused {
            signal_job(running, libc::SIGCONT);
            inner.ledger.set_state(job.id, State::Running)?;
            note(shared, job.id, "\n[xq: goes on: the pressure is over]\n");
            emit_id(shared, inner, job.id, "resumed");
        }
        inner.strain.stepped_ms = now;
    }
    Ok(next)
}
