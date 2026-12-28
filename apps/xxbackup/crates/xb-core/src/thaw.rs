//! Get what a restore needs out of cold storage.

use crate::job::{Error, Event, Reporter, Result};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use xb_format::snapshot::{Cold, PartRef, Repository, Store, Thaw};

const THREADS: usize = 16;
/// Between two looks at what is not there yet.
const LEAST: Duration = Duration::from_secs(60);
const MOST: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Parts in cold storage that are needed.
    pub parts: u64,
    pub bytes: u64,
    /// How many of these nobody had asked for.
    pub asked: u64,
    /// The longest time until all are there that the service names.
    pub minutes: u32,
}

/// For people: 5 minutes, 12 hours.
pub fn time(minutes: u32) -> String {
    match minutes {
        120.. => format!("{} hours", minutes.div_ceil(60)),
        60.. => "an hour".into(),
        _ => format!("{minutes} minutes"),
    }
}

fn each<T: Send>(
    parts: &[&PartRef],
    work: impl Fn(&PartRef) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..parts.len().min(THREADS) {
            scope.spawn(|| {
                while let Some(at) = Some(next.fetch_add(1, Ordering::Relaxed))
                    && let Some(part) = parts.get(at)
                {
                    let result = work(part);
                    let failed = result.is_err();
                    done.lock().unwrap().push((at, result));
                    if failed {
                        next.store(parts.len(), Ordering::Relaxed);
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}

/// Which of these parts are in cold storage.
pub(crate) fn cold<'a, S: Store + Sync>(
    repo: &Repository<S>,
    parts: &[&'a PartRef],
) -> Result<Vec<(&'a PartRef, Cold)>> {
    if !repo.store().may_be_cold() {
        return Ok(Vec::new());
    }
    let states = each(parts, |part| {
        Ok(repo.store().cold(&part.tar_key_for(repo.config())?)?)
    })?;
    let all = parts.iter().zip(states);
    Ok(all
        .filter_map(|(part, state)| Some((*part, state?)))
        .collect())
}

/// Return when all of these parts can be read. Storage is only asked for those
/// that cannot, and only if `how` says so, since that costs money.
pub(crate) fn ready<S: Store + Sync>(
    repo: &Repository<S>,
    parts: &[&PartRef],
    how: Option<Thaw>,
    every: Option<Duration>,
    reporter: &mut dyn Reporter,
) -> Result<()> {
    let mut missing = cold(repo, parts)?;
    if missing.is_empty() {
        return Ok(());
    }
    let bytes: u64 = missing.iter().map(|(part, _)| part.size).sum();
    let new: Vec<_> = missing
        .iter()
        .filter(|(_, cold)| !cold.asked)
        .map(|(part, _)| *part)
        .collect();
    let speed = how.map(|how| how.speed).unwrap_or_default();
    let times: Option<Vec<u32>> = missing
        .iter()
        .map(|(_, cold)| cold.archive.minutes(speed))
        .collect();
    let minutes = times.and_then(|times| times.into_iter().max());
    let minutes = minutes.ok_or_else(|| {
        Error::invalid_request("this storage class has no expedited requests. Use standard or bulk")
    })?;
    let Some(how) = how else {
        // What somebody asked for may come at another speed.
        return Err(Error::invalid_request(format!(
            "{} of the {} parts that this needs, {:.1} GiB, are in cold storage. With --thaw bulk \
             xxbackup asks for them and waits, up to {}. The storage service charges for it",
            missing.len(),
            parts.len(),
            bytes as f64 / f64::from(1 << 30),
            time(minutes),
        )));
    };
    each(&new, |part| {
        Ok(repo.store().thaw(&part.tar_key_for(repo.config())?, how)?)
    })?;
    reporter.report(Event::Thawing(Report {
        parts: missing.len() as u64,
        bytes,
        asked: new.len() as u64,
        minutes,
    }))?;
    let every = every.unwrap_or_else(|| {
        let whole = Duration::from_secs(u64::from(minutes) * 60);
        (whole / 48).clamp(LEAST, MOST)
    });
    loop {
        let left: Vec<_> = missing.iter().map(|(part, _)| *part).collect();
        missing = cold(repo, &left)?;
        if missing.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        while started.elapsed() < every {
            reporter.cancelled()?;
            thread::sleep(Duration::from_millis(200).min(every));
        }
    }
}
