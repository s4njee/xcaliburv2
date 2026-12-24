//! Whether a title fits on the disks it needs, said before it starts (backlog.md G23.3).

use std::collections::BTreeMap;
use std::path::PathBuf;

use x_term::fmt;
use xdis_core::JobState;
use xdis_fleet::space;
use xdis_pipeline::tools::expand;
use xdis_wire::{FleetReply, HostView};

use crate::cli::Env;

/// One file that is to be made.
pub(crate) struct Wanted {
    pub source: u64,
    pub output: PathBuf,
}

/// Episodes in progress at once are not known here; most queues have three.
const OPEN: usize = 3;

/// One line for each disk that is too small, by an estimate from what was published before.
pub(crate) fn warnings(env: &Env, queue: &str, wanted: &[Wanted]) -> Vec<String> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let store = env
        .database()
        .ok()
        .filter(|path| path.is_file())
        .and_then(|_| env.store().ok());
    let ratio = store
        .as_ref()
        .and_then(|store| store.size_ratio(queue).ok().flatten());
    let expected = |source| space::expected(source, ratio);
    let mut warnings = Vec::new();

    // Folders on one disk share its space, also with jobs that wait.
    let mut disks = BTreeMap::<u64, (PathBuf, u64, u64)>::new();
    let mut count = |output: &PathBuf, source: u64| {
        if let Some(folder) = output.parent()
            && let Ok(there) = space::of(folder)
        {
            let disk = disks
                .entry(there.device)
                .or_insert_with(|| (folder.to_owned(), 0, there.free));
            disk.1 += expected(source);
        }
    };
    for file in wanted {
        count(&file.output, file.source);
    }
    for job in store.iter().flat_map(|store| store.jobs(None)).flatten() {
        let ended = matches!(
            job.state,
            JobState::Published | JobState::Withdrawn | JobState::Failed | JobState::Stopped
        );
        if !ended && wanted.iter().all(|file| file.output != job.spec.output) {
            count(&job.spec.output, job.spec.source_id.size);
        }
    }
    for (folder, needed, free) in disks.into_values() {
        if needed > free {
            warnings.push(format!(
                "{} has {} free; this and what is queued will need about {}",
                folder.display(),
                fmt::size(free),
                fmt::size(needed)
            ));
        }
    }

    let mut sources: Vec<u64> = wanted.iter().map(|file| file.source).collect();
    sources.sort_unstable_by(|a, b| b.cmp(a));
    let scratch = env.config.fleet.coordinator_scratch.as_ref();
    if let Some(scratch) = scratch
        .map(|path| expand(&path.to_string_lossy()))
        .or_else(|| env.cache())
        && let Ok(there) = space::of(&scratch)
    {
        // Chunks, and the file joined from them.
        let needed: u64 = sources.iter().take(OPEN).map(|s| 2 * expected(*s)).sum();
        if needed > there.free {
            warnings.push(format!(
                "the scratch folder {} has {} free; episodes in progress will need about {}",
                scratch.display(),
                fmt::size(there.free),
                fmt::size(needed)
            ));
        }
    }
    if let Ok(FleetReply::Snapshot { hosts, .. }) = crate::fleet::ask_running(&env.socket()) {
        warnings.extend(hosts.iter().filter_map(|host| worker(host, sources[0])));
    }
    warnings
}

/// Only a worker that gets whole sources needs room for one.
fn worker(host: &HostView, largest: u64) -> Option<String> {
    let free = host.stats.scratch_free_bytes?;
    (host.pieces == Some(false) && free < largest).then(|| {
        format!(
            "{} has {} free in its scratch folder; the largest source is {}",
            host.name,
            fmt::size(free),
            fmt::size(largest)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_needs_room_only_for_whole_sources() {
        let mut host: HostView = serde_json::from_value(serde_json::json!({
            "name": "south", "online": true, "draining": false, "slots": 1, "running": 0,
            "facts": null, "stats": {"scratch_free_bytes": 1000}, "min_free_mib": 0,
            "blocked": null, "pieces": false,
        }))
        .unwrap();
        assert!(worker(&host, 1001).unwrap().starts_with("south has "));
        assert_eq!(worker(&host, 1000), None);
        host.pieces = Some(true);
        assert_eq!(worker(&host, 1001), None);
    }
}
