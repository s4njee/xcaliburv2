//! Publishing a checked mux (plan.md G6.6), through a commit intent:
//!
//! 1. the part file is made beside the target (a hard link, or a checked copy) and fsynced;
//! 2. the intent (part, target, size, xxh3) is recorded;
//! 3. the source is checked once more;
//! 4. the part is linked to the target, which never replaces a file, and the folder fsynced;
//! 5. the part is removed and the job is marked published with its receipt.
//!
//! A crash anywhere is finished or rolled back by [`recover`] at the next run.

use std::io;
use std::path::{Path, PathBuf};

use xdis_core::Spec;
use xdis_pipeline::{files, probe::source_id};
use xdis_store::{Intent, Store};

pub fn source_unchanged(spec: &Spec) -> Result<(), String> {
    let meta =
        std::fs::metadata(&spec.source).map_err(|e| format!("{}: {e}", spec.source.display()))?;
    let sample_matches = match &spec.source_sample {
        Some(sample) if source_id(&meta) == spec.source_id => files::source_sample(&spec.source)
            .map(|actual| actual == *sample)
            .map_err(|error| format!("{}: {error}", spec.source.display()))?,
        _ => true,
    };
    if source_id(&meta) != spec.source_id || !sample_matches {
        return Err(format!(
            "{} has changed since the job was added; add it again to encode the new file",
            spec.source.display()
        ));
    }
    Ok(())
}

fn make_part(mux: &Path, part: &Path, size: u64, xxh3: &str) -> io::Result<()> {
    files::remove_durably(part)?;
    match std::fs::hard_link(mux, part) {
        Ok(()) => std::fs::File::open(part)?.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            files::copy_checked(mux, part, size, xxh3)
        }
        Err(e) => Err(e),
    }
}

pub fn publish(store: &mut Store, job: i64, spec: &Spec, mux: &Path) -> Result<PathBuf, String> {
    let target = &spec.output;
    let dir = target.parent().ok_or("the output has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    match std::fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(format!(
                "{} exists; xdis2 never replaces a file",
                target.display()
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    source_unchanged(spec)?;
    let (size, xxh3) = files::hash_file(mux).map_err(|e| format!("{}: {e}", mux.display()))?;
    let part = files::part_path(target);
    make_part(mux, &part, size, &xxh3).map_err(|e| format!("{}: {e}", part.display()))?;
    store
        .begin_publish(&Intent {
            job,
            part: part.clone(),
            target: target.clone(),
            size,
            xxh3,
        })
        .map_err(|e| e.to_string())?;
    if let Err(e) = source_unchanged(spec) {
        let _ = files::remove_durably(&part);
        let _ = store.abandon_publish(job);
        return Err(e);
    }
    files::link_no_replace(&part, target).map_err(|e| format!("{}: {e}", target.display()))?;
    files::remove_durably(&part).map_err(|e| e.to_string())?;
    store.finish_publish(job).map_err(|e| e.to_string())?;
    Ok(target.clone())
}

/// Finishes or rolls back a publish that a crash interrupted. `Some(target)`: it is published.
pub fn recover(store: &mut Store, job: i64) -> Result<Option<PathBuf>, String> {
    let intents = store.intents().map_err(|e| e.to_string())?;
    let Some(i) = intents.into_iter().find(|i| i.job == job) else {
        return Ok(None);
    };
    let matches = |p: &Path| {
        std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() == i.size)
            && files::hash_file(p).is_ok_and(|(s, h)| s == i.size && h == i.xxh3)
    };
    match std::fs::symlink_metadata(&i.target) {
        Ok(_) if matches(&i.target) => {}
        Ok(_) => {
            files::remove_durably(&i.part).map_err(|e| e.to_string())?;
            store.abandon_publish(job).map_err(|e| e.to_string())?;
            return Err(format!(
                "{} appeared during publishing and is not this job's file",
                i.target.display()
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if matches(&i.part) {
                let job = store.job(job).map_err(|e| e.to_string())?;
                if let Err(reason) = source_unchanged(&job.spec) {
                    files::remove_durably(&i.part).map_err(|e| e.to_string())?;
                    store.abandon_publish(job.id).map_err(|e| e.to_string())?;
                    return Err(reason);
                }
                files::link_no_replace(&i.part, &i.target).map_err(|e| e.to_string())?;
            } else {
                files::remove_durably(&i.part).map_err(|e| e.to_string())?;
                store.abandon_publish(job).map_err(|e| e.to_string())?;
                return Ok(None);
            }
        }
        Err(error) => return Err(error.to_string()),
    }
    files::remove_durably(&i.part).map_err(|e| e.to_string())?;
    store.finish_publish(job).map_err(|e| e.to_string())?;
    Ok(Some(i.target))
}
