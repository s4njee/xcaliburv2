//! When the machines would be done, to leave out work that wins nothing (backlog.md G25.1 and
//! G25.2). It goes by measured speeds. Without them nothing is left out.

use std::collections::BTreeSet;

use xdis_core::{Schedule, TaskKind, TaskState};

use crate::{
    Host, Job, JobStatus, Queue, SourceState, State, Task, by_piece, can_prepare, cuttable,
};

/// The others must be this much earlier, since speeds are guesses.
const CLEARLY: f64 = 0.9;
/// And by this many seconds. Less is lost in what the speeds leave out, such as the way back of a
/// chunk.
const AT_LEAST: f64 = 30.0;

fn clearly_sooner(others: f64, here: f64) -> bool {
    others <= here * CLEARLY && others + AT_LEAST <= here
}

/// A chunk that waits for a machine.
#[derive(Clone, Copy)]
struct Waiting<'a> {
    queue: &'a Queue,
    job: &'a Job,
    task: &'a Task,
}

fn chunks<'a>(
    queue: &'a Queue,
    job: &'a Job,
    assigned: &'a BTreeSet<i64>,
) -> impl Iterator<Item = Waiting<'a>> {
    job.tasks
        .iter()
        .filter(|task| {
            task.kind == TaskKind::Encode
                && task.state == TaskState::Planned
                && !assigned.contains(&task.id)
        })
        .map(move |task| Waiting { queue, job, task })
}

fn may_encode(host: &Host, chunk: &Waiting<'_>) -> bool {
    let task = chunk.task;
    can_prepare(host, chunk.queue, chunk.job)
        && task.tools.is_subset(&host.tools)
        && !task.excluded_hosts.contains(&host.name)
        && task.failed_on.as_ref() != Some(&host.name)
        && task.on_host.as_ref().is_none_or(|pin| *pin == host.name)
        && task
            .piece
            .as_ref()
            .is_none_or(|piece| piece.host == host.name)
        && (host.running_slots >= host.slots || host.memory.allows(task.memory_mib))
}

/// Seconds for a chunk on one of the host's slots.
fn encoding(host: &Host, chunk: &Waiting<'_>) -> Option<f64> {
    let fps = *chunk.job.fps.get(&host.name)?;
    (fps > 0.0 && chunk.task.frames > 0).then(|| chunk.task.frames as f64 / fps)
}

/// Seconds to copy a part of the job's source there.
fn copying(host: &Host, job: &Job, part: f64) -> Option<f64> {
    let rate = host.copy_rate.filter(|rate| *rate > 0.0)?;
    Some(job.source_bytes as f64 * part / rate)
}

/// Seconds until the host has what it needs for the chunk. `None` when it does not get it.
fn arriving(state: &State, hosts: &[Host], host: &Host, chunk: &Waiting<'_>) -> Option<f64> {
    if host.source(&chunk.job.source_key) == SourceState::Indexed
        || chunk.task.piece.as_ref().is_some_and(|piece| piece.ready)
    {
        return Some(0.0);
    }
    (by_piece(state, host, chunk.job) && cuttable(state, hosts, chunk.job)).then(|| {
        let all: u64 = chunk.job.tasks.iter().map(|task| task.frames).sum();
        let part = chunk.task.frames as f64 / all.max(1) as f64;
        copying(host, chunk.job, part).unwrap_or_default()
    })
}

/// Gives each chunk in turn to the slot of `workers` that ends it first, and returns when the
/// last of `job` ends. `arrival` says when a host can start a chunk. `None` when a chunk finds no
/// host.
fn done(
    workers: &[&Host],
    chunks: &[Waiting<'_>],
    job: i64,
    arrival: impl Fn(&Host, &Waiting<'_>) -> Option<f64>,
) -> Option<f64> {
    let mut slots: Vec<(&Host, f64)> = Vec::new();
    for host in workers {
        let used = usize::from(host.running_slots);
        // What runs for an unknown time gives no slot to count on.
        let mut free = host.busy.clone();
        free.sort_by(f64::total_cmp);
        // More chunks than slots after a change: the first to end give none back.
        let surplus = used.saturating_sub(usize::from(host.slots));
        slots.extend(free.into_iter().skip(surplus).map(|at| (*host, at)));
        let empty = usize::from(host.slots).saturating_sub(used);
        slots.extend(std::iter::repeat_n((*host, 0.0), empty));
    }
    let mut last = 0.0_f64;
    for chunk in chunks {
        let (slot, end) = slots
            .iter()
            .enumerate()
            .filter(|(_, (host, _))| may_encode(host, chunk))
            .filter_map(|(n, (host, free))| {
                let start = free.max(arrival(host, chunk)?);
                Some((n, start + encoding(host, chunk)?))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        slots[slot].1 = end;
        if chunk.job.id == job {
            last = last.max(end);
        }
    }
    Some(last)
}

/// Whether the host should leave the job's next chunk alone, because the others are done with all
/// that is left before it would finish this one. Only at the very end: while a job waits for its
/// turn, the others have more to do.
pub(crate) fn better_without(
    state: &State,
    hosts: &[Host],
    assigned: &BTreeSet<i64>,
    host: &Host,
    job: &Job,
    task: &Task,
) -> bool {
    let queues = || state.queues.iter().filter(|queue| !queue.paused);
    let waits = |job: &Job| job.status == JobStatus::Queued || job.schedule == Schedule::Files;
    if queues().flat_map(|queue| &queue.jobs).any(waits) {
        return false;
    }
    let left: Vec<_> = queues()
        .flat_map(|queue| {
            let open = queue
                .jobs
                .iter()
                .filter(|job| job.status == JobStatus::Open);
            open.flat_map(move |job| chunks(queue, job, assigned))
        })
        .collect();
    let Some(own) = left
        .iter()
        .find(|chunk| chunk.job.id == job.id && chunk.task.id == task.id)
    else {
        return false;
    };
    let Some(here) = encoding(host, own)
        .zip(arriving(state, hosts, host, own))
        .map(|(encoding, arriving)| encoding + arriving)
    else {
        return false;
    };
    let others: Vec<_> = hosts.iter().filter(|h| h.name != host.name).collect();
    // The last chunk of any job counts here, so each is judged as if it were the only job.
    let mut last = 0.0_f64;
    for id in left
        .iter()
        .map(|chunk| chunk.job.id)
        .collect::<BTreeSet<_>>()
    {
        match done(&others, &left, id, |host, chunk| {
            arriving(state, hosts, host, chunk)
        }) {
            Some(end) => last = last.max(end),
            None => return false,
        }
    }
    clearly_sooner(last, here)
}

/// The hosts that should not get the job's source: before one of them has a chunk of it done, the
/// others have done them all. `before` are the jobs whose turn is earlier.
pub(crate) fn not_worth_a_copy(
    hosts: &[Host],
    before: &[(&Queue, &Job)],
    queue: &Queue,
    job: &Job,
) -> BTreeSet<String> {
    let mut skipped = BTreeSet::new();
    let none = BTreeSet::new();
    let own: Vec<_> = chunks(queue, job, &none).collect();
    let Some(first) = own.first() else {
        return skipped;
    };
    if job.schedule == Schedule::Files {
        return skipped;
    }
    let mut left = Vec::new();
    for (queue, job) in before {
        if !job.tasks.iter().any(|task| task.kind == TaskKind::Encode) {
            // Its chunks are not known yet, but it will keep the others busy.
            return skipped;
        }
        left.extend(chunks(queue, job, &none));
    }
    left.extend(own.iter().copied());
    let missing = |host: &Host| host.source(&job.source_key) == SourceState::Missing;
    let mut holders: Vec<&Host> = hosts.iter().filter(|host| !missing(host)).collect();
    let mut wanting: Vec<(f64, &Host)> = hosts
        .iter()
        .filter(|host| missing(host) && may_encode(host, first))
        .filter_map(|host| Some((copying(host, job, 1.0)? + encoding(host, first)?, host)))
        .collect();
    // The one that is of use first decides first, and the slower ones count on it.
    wanting.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (useful, host) in wanting {
        let end = done(&holders, &left, job.id, |host, chunk| {
            if chunk.job.id != job.id || !missing(host) {
                return Some(0.0);
            }
            copying(host, job, 1.0)
        });
        if end.is_some_and(|end| clearly_sooner(end, useful)) {
            skipped.insert(host.name.clone());
        } else {
            holders.push(host);
        }
    }
    skipped
}
