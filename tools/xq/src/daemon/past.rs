//! Jobs before and after they run: edits, the history, and searches in what was kept
//! (plan.md QA-6, QA-8, QE-5).

use super::*;
use crate::ledger::PastQuery;
use crate::proto::{Edited, Found};

/// What the history keeps of a job's output.
const TAIL: usize = 16 << 10;
/// How often old jobs are looked for.
const RETIRE_EVERY_MS: i64 = 3_600_000;
/// The most lines one search returns, and the most of each.
const MOST_FOUND: usize = 10_000;
const LINE_MOST: usize = 1000;

/// Moves finished jobs from the queue to the history.
pub(super) fn retire(shared: &Shared, inner: &mut Inner, ids: &[i64]) -> Result<(), String> {
    for id in ids {
        let Some(job) = inner.ledger.job(*id)? else {
            continue;
        };
        let log = shared.paths.log(*id);
        let kept = logs::read(&log).unwrap_or_default();
        let tail = &kept[kept.len().saturating_sub(TAIL)..];
        inner.ledger.retire(&job, tail)?;
        logs::remove(&log);
        emit(shared, &job, "removed");
    }
    inner.ledger.sweep_batches()
}

/// `[history] keep`: now and then, those that ended longer ago.
pub(super) fn retire_old(shared: &Shared, inner: &mut Inner, now: i64) {
    let Some(keep) = inner.config.history.keep_ms() else {
        return;
    };
    if now - inner.retired_ms < RETIRE_EVERY_MS {
        return;
    }
    inner.retired_ms = now;
    let old = inner.ledger.retired(now - keep);
    if let Err(e) = old.and_then(|ids| retire(shared, inner, &ids)) {
        eprintln!("xq: moving old jobs to the history: {e}");
    }
}

pub(super) fn edit(shared: &Shared, inner: &mut Inner, id: i64, to: &Edited) -> Handled {
    let job = inner
        .ledger
        .job(id)
        .map_err(failed)?
        .ok_or_else(|| (format!("no job {id}"), x_term::exit::NO_INPUT))?;
    let refuse = |why: String| (why, x_term::exit::REFUSED);
    if job.spec.service.is_some() {
        let text = format!("{} is a service; xq start changes it", job.title());
        return Err(refuse(text));
    }
    if !matches!(job.state, State::Queued | State::Blocked) {
        let text = format!(
            "job {} is {}; only one that has not started can be edited",
            job.title(),
            job.state.name()
        );
        return Err(refuse(text));
    }
    if !std::path::Path::new(std::ffi::OsStr::new(&*String::from_utf8_lossy(&to.folder)))
        .is_absolute()
    {
        return Err(usage("folder: give a full path"));
    }
    // Checked as a new job would be; its name and dependencies are its own already.
    let mut check = NewJob {
        group: to.group.clone(),
        argv: to.command.clone(),
        priority: to.priority,
        on: job.on.clone(),
        spec: job.spec.clone(),
        ..NewJob::default()
    };
    validate_job(inner, &mut check)?;
    inner.ledger.edit(id, to).map_err(failed)?;
    emit_id(shared, inner, id, "edited");
    shared.wake.notify_all();
    done(vec![format!("job {} edited", job.title())])
}

/// Looks through logs without the lock: they may be large.
pub(super) fn grep(
    shared: &Shared,
    pattern: &str,
    refs: &[String],
    ignore_case: bool,
) -> Result<Response, (String, i32)> {
    let regex = regex::bytes::RegexBuilder::new(pattern)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|e| usage(e.to_string()))?;
    let (ids, history) = {
        let inner = shared.lock();
        if refs.is_empty() {
            let query = PastQuery {
                limit: usize::MAX,
                ..PastQuery::default()
            };
            let mut ids = inner.ledger.job_ids().map_err(failed)?;
            ids.sort_unstable();
            (ids, inner.ledger.history(&query).map_err(failed)?)
        } else {
            let ids = resolve(&inner.ledger, refs)?;
            (ids.into_iter().map(|(id, _)| id).collect(), Vec::new())
        }
    };
    let mut found = Vec::new();
    let mut look = |job: i64, bytes: &[u8]| {
        for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
            if regex.is_match(line) {
                if found.len() == MOST_FOUND {
                    return false;
                }
                let line = &line[..line.len().min(LINE_MOST)];
                found.push(Found {
                    job,
                    line: n as u64 + 1,
                    text: String::from_utf8_lossy(line).trim_end().into(),
                });
            }
        }
        true
    };
    let mut past: Vec<_> = history.iter().map(|p| (p.job.id, &p.tail)).collect();
    past.sort_unstable_by_key(|(id, _)| *id);
    let whole = past.into_iter().all(|(id, tail)| look(id, tail))
        && ids
            .into_iter()
            .all(|id| look(id, &logs::read(&shared.paths.log(id)).unwrap_or_default()));
    Ok(Response::Found {
        found,
        more: !whole,
    })
}
