//! Publishing a checked mux (plan.md G6.6), through a commit intent:
//!
//! 1. the part file is made beside the target (a hard link, or a checked copy) and fsynced;
//! 2. the intent (part, target, size, xxh3) is recorded;
//! 3. the source is checked once more;
//! 4. a file that this job replaces is moved away ([`crate::replace`]);
//! 5. the part is linked to the target, which never replaces a file, and the folder fsynced
//!    (without hard links, an empty file takes the name first, and the part is renamed over it);
//! 6. the part is removed and the job is marked published with its receipt.
//!
//! A crash anywhere is finished or rolled back by [`recover`] at the next run.

use std::io;
use std::path::{Path, PathBuf};

use xdis_core::Spec;
use xdis_pipeline::{files, probe};
use xdis_store::{Intent, Replaced, Store};

use crate::replace::{self, Old};

pub fn source_unchanged(spec: &Spec) -> Result<(), String> {
    let same = probe::is_source(&spec.source, spec, false)
        .map_err(|error| format!("{}: {error}", spec.source.display()))?;
    if !same {
        return Err(format!(
            "{} has changed since the job was added; add it again to encode the new file",
            spec.source.display()
        ));
    }
    Ok(())
}

/// Why there is nothing to publish yet.
#[derive(Debug)]
pub enum PrepareError {
    /// The disk is too full. Nothing is wrong with the job.
    NoSpace(String),
    Failed(String),
}

impl From<String> for PrepareError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for PrepareError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

/// Kept free beside the file.
const MARGIN: u64 = 64 << 20;

/// What is missing for a copy of the mux beside `target`. On its own filesystem it needs nothing.
fn missing_space(mux: &Path, target: &Path) -> Option<String> {
    let size = std::fs::metadata(mux).ok()?.len();
    let (from, to) = (crate::space::of(mux).ok()?, crate::space::of(target).ok()?);
    #[cfg(debug_assertions)]
    if let Some(full) = std::env::var_os("XDIS2_TEST_FULL")
        && Path::new(&full).exists()
    {
        return Some(format!("{}: a test says that it is full", target.display()));
    }
    (from.device != to.device && to.free < size.saturating_add(MARGIN)).then(|| {
        format!(
            "{} waits for space: it needs {}, and {} is free",
            target.display(),
            x_term::fmt::size(size),
            x_term::fmt::size(to.free)
        )
    })
}

fn make_part(
    mux: &Path,
    part: &Path,
    size: u64,
    xxh3: &str,
    wanted: &dyn Fn() -> bool,
) -> io::Result<()> {
    files::remove_durably(part)?;
    match files::hard_link(mux, part) {
        Ok(()) => std::fs::File::open(part)?.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices || files::no_hard_links(&e) => {
            files::copy_checked_while(mux, part, size, xxh3, wanted)
        }
        Err(e) => Err(e),
    }
}

/// A part file that is ready, and the old file in its place.
pub struct Prepared {
    pub intent: Intent,
    pub old: Option<Old>,
}

/// Step 1: hashes the mux and makes the part file. It reads and may copy the whole file, so the
/// coordinator runs it outside its loop. It gives up, leaving no part, once `wanted` is false.
pub fn prepare(
    job: i64,
    spec: &Spec,
    mux: &Path,
    replaced: Option<&Replaced>,
    wanted: &dyn Fn() -> bool,
) -> Result<Prepared, PrepareError> {
    let target = &spec.output;
    let dir = target.parent().ok_or("the output has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let old = match (std::fs::symlink_metadata(target), replaced) {
        (Ok(_), Some(replaced)) => {
            Some(replace::check(target, replaced, wanted).map_err(|error| format!("{error:#}"))?)
        }
        (Ok(_), None) => {
            return Err(PrepareError::Failed(format!(
                "{} exists; xdis2 never replaces a file",
                target.display()
            )));
        }
        (Err(error), _) if error.kind() == io::ErrorKind::NotFound => None,
        (Err(error), _) => return Err(error.to_string().into()),
    };
    source_unchanged(spec)?;
    if let Some(missing) = missing_space(mux, target) {
        return Err(PrepareError::NoSpace(missing));
    }
    let (size, xxh3) =
        files::hash_file_while(mux, wanted).map_err(|e| format!("{}: {e}", mux.display()))?;
    let part = files::part_path(target);
    if let Err(e) = make_part(mux, &part, size, &xxh3, wanted) {
        let _ = files::remove_durably(&part);
        let message = format!("{}: {e}", part.display());
        return Err(match e.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                PrepareError::NoSpace(message)
            }
            _ => PrepareError::Failed(message),
        });
    }
    let intent = Intent {
        job,
        part,
        target: target.clone(),
        size,
        xxh3,
    };
    Ok(Prepared { intent, old })
}

#[derive(Debug)]
pub struct CommitError {
    pub message: String,
    /// The part is gone and nothing was published, so the intent can go too. Otherwise the
    /// intent stays for [`recover`].
    pub rolled_back: bool,
}

impl CommitError {
    fn interrupted(message: String) -> Self {
        Self {
            message,
            rolled_back: false,
        }
    }
}

/// Steps 3 to 6, up to the receipt. The intent must be in the ledger before this starts.
pub fn commit(spec: &Spec, intent: &Intent, old: Option<&Old>) -> Result<(), CommitError> {
    let Intent { part, target, .. } = intent;
    let ready = source_unchanged(spec).and_then(|()| make_room(target, old));
    if let Err(message) = ready {
        let _ = files::remove_durably(part);
        return Err(CommitError {
            message,
            rolled_back: true,
        });
    }
    files::rename_no_replace(part, target)
        .map_err(|e| CommitError::interrupted(format!("{}: {e}", target.display())))?;
    files::remove_durably(part).map_err(|e| CommitError::interrupted(e.to_string()))
}

fn make_room(target: &Path, old: Option<&Old>) -> Result<(), String> {
    let Some(old) = old else { return Ok(()) };
    match replace::put_away(target, old) {
        Ok(Some(there)) => {
            eprintln!(
                "xdis2: the old {} is {} now",
                target.display(),
                there.display()
            );
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(error) => Err(format!("{error:#}")),
    }
}

/// Every step at once, for a caller with nothing else to do meanwhile.
pub fn publish(store: &mut Store, job: i64, spec: &Spec, mux: &Path) -> Result<PathBuf, String> {
    let replaced = store.replaced(job).map_err(|e| e.to_string())?;
    let Prepared { intent, old } =
        prepare(job, spec, mux, replaced.as_ref(), &|| true).map_err(|error| match error {
            PrepareError::NoSpace(message) | PrepareError::Failed(message) => message,
        })?;
    store.begin_publish(&intent).map_err(|e| e.to_string())?;
    if let Err(error) = commit(spec, &intent, old.as_ref()) {
        if error.rolled_back {
            let _ = store.abandon_publish(job);
        }
        return Err(error.message);
    }
    store.finish_publish(job).map_err(|e| e.to_string())?;
    Ok(intent.target)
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
    // A crash before the old file was moved: it goes now, or the new one is given up.
    if let Some(replaced) = store.replaced(job).map_err(|e| e.to_string())?
        && !matches(&i.target)
        && matches(&i.part)
        && let Ok(old) = replace::check(&i.target, &replaced, &|| true)
    {
        let spec = store.job(job).map_err(|e| e.to_string())?.spec;
        if source_unchanged(&spec).is_ok() {
            make_room(&i.target, Some(&old))?;
        }
    }
    match std::fs::symlink_metadata(&i.target) {
        Ok(_) if matches(&i.target) => {}
        // Without hard links: the name was taken, and the part had not come yet.
        Ok(meta) if meta.is_file() && meta.len() == 0 && matches(&i.part) => {
            std::fs::rename(&i.part, &i.target).map_err(|e| e.to_string())?;
        }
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
                files::rename_no_replace(&i.part, &i.target).map_err(|e| e.to_string())?;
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
