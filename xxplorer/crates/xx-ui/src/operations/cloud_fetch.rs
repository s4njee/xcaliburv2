//! The cloud commands (MAC-C3), and the download before a job that reads online-only files
//! (MAC-C5).

use std::path::{Path, PathBuf};
use std::time::Instant;

use xx_core::cloud::no_downloads;
use xx_core::format_size;
use xx_ops::{JobControl, JobOutcome, Transfer};
use xx_sys::{cloud, downloads};

use super::{ArchiveAction, Message, TransferProgress, Work};
use crate::words::on_windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloudAction {
    Download,
    /// Remove the copy on this computer.
    Remove,
    /// Download, and don't let the system remove it when space is short.
    Keep,
    LetGo,
}

impl CloudAction {
    pub fn running(self) -> &'static str {
        match self {
            Self::Download | Self::Keep => "Downloading",
            Self::Remove => on_windows("Freeing up space", "Removing downloads"),
            Self::LetGo => "Changing what is kept",
        }
    }

    pub fn done(self, items: usize) -> String {
        let s = if items == 1 { "" } else { "s" };
        match self {
            Self::Download if items == 0 => "Already downloaded".into(),
            Self::Download => format!("Downloaded {items} file{s}"),
            Self::Remove if cfg!(windows) => format!("Freed the space of {items} item{s}"),
            Self::Remove => format!("Removed the download{s} of {items} item{s}"),
            Self::Keep => format!("{items} item{s} will be kept downloaded"),
            Self::LetGo => format!("{items} item{s} no longer kept downloaded"),
        }
    }
}

/// What `work` reads that could be online only.
pub(super) fn sources(work: &Work) -> Vec<PathBuf> {
    let paths = match work {
        Work::New {
            paths,
            destination,
            operation,
            ..
        } => match operation {
            Transfer::Link => return Vec::new(),
            Transfer::Copy => paths.clone(),
            Transfer::Move => (paths.iter())
                .filter(|path| !stays_in_the_cloud(path, destination))
                .cloned()
                .collect(),
        },
        Work::Archive { action, .. } => match action {
            ArchiveAction::Compress { sources, .. } => sources.clone(),
            ArchiveAction::Extract { source, .. } => vec![source.clone()],
        },
        Work::Convert { request, .. } => request.paths.clone(),
        // As Explorer does. The Recycle Bin would hold only the names.
        Work::Remove(request, _) if cfg!(windows) && request.trash => request.paths.clone(),
        _ => return Vec::new(),
    };
    paths
        .into_iter()
        .filter(|p| downloads::may_need(p))
        .collect()
}

/// Moving within one provider's folder only renames the item.
fn stays_in_the_cloud(path: &Path, destination: &Path) -> bool {
    #[cfg(windows)]
    if let Some(root) = cloud::sync_root(path) {
        return destination.starts_with(root);
    }
    let home = xx_desktop::xdg::home();
    let from = cloud::place_of(path, &home);
    from.is_some() && from == cloud::place_of(destination, &home)
}

/// Download what `paths` hold before the job starts, so that cancelling leaves nothing behind
/// and the card says what it waits for.
pub(super) fn first(
    paths: &[PathBuf],
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<usize> {
    if paths.is_empty() {
        return Ok(0);
    }
    let mut last = None::<Instant>;
    let done = downloads::fetch(paths, &mut |progress| {
        control.check()?;
        if last.is_none_or(|last| last.elapsed().as_millis() >= 75) || progress.bytes > 0 {
            let _ = tx.try_send(Message::Cloud(Some(progress)));
            last = Some(Instant::now());
        }
        Ok(())
    })
    .map_err(|error| {
        if control.is_cancelled() {
            anyhow::anyhow!("Download cancelled")
        } else {
            error.context("Couldn't download")
        }
    })?;
    let _ = tx.try_send(Message::Cloud(None));
    if !done.failed.is_empty() {
        return Err(failure("Couldn't download", &done.failed));
    }
    Ok(done.files)
}

fn failure(what: &str, failed: &[(PathBuf, String)]) -> anyhow::Error {
    let (path, error) = &failed[0];
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match failed.len() {
        1 => anyhow::anyhow!("{what} “{name}” · {error}"),
        n => anyhow::anyhow!("{what} {n} items, such as “{name}” · {error}"),
    }
}

pub(super) fn run(
    action: CloudAction,
    paths: &[PathBuf],
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    let completed = match action {
        CloudAction::Download => first(paths, control, tx)?,
        CloudAction::Keep => {
            let mut failed = Vec::new();
            for path in paths {
                control.check()?;
                // The mark goes on the item. Its contents come below, with progress.
                let _local = no_downloads();
                if let Err(error) = downloads::set_kept(path, true) {
                    failed.push((path.clone(), error.to_string()));
                }
            }
            if !failed.is_empty() {
                return Err(failure("Couldn't keep", &failed));
            }
            first(paths, control, tx)?;
            paths.len()
        }
        CloudAction::LetGo => {
            let mut failed = Vec::new();
            for path in paths {
                let _local = no_downloads();
                if let Err(error) = downloads::set_kept(path, false) {
                    failed.push((path.clone(), error.to_string()));
                } else if let Some(folder) = downloads::kept_by(path) {
                    let name = folder.file_name().unwrap_or_default().to_string_lossy();
                    failed.push((
                        path.clone(),
                        format!("It is in “{name}”, which is kept downloaded"),
                    ));
                }
            }
            if !failed.is_empty() {
                return Err(failure("Couldn't let go of", &failed));
            }
            paths.len()
        }
        CloudAction::Remove => {
            let failed = downloads::remove(paths, &mut || control.check())?;
            if !failed.is_empty() {
                let what = on_windows(
                    "Couldn't free the space of",
                    "Couldn't remove the download of",
                );
                return Err(failure(what, &failed));
            }
            paths.len()
        }
    };
    Ok(Some(JobOutcome {
        completed,
        ..JobOutcome::default()
    }))
}

/// The card's text while downloading.
pub(super) fn text(progress: &downloads::Progress, meter: &mut TransferProgress) -> String {
    if progress.finished == 0 && progress.bytes == 0 && progress.waiting {
        return format!(
            "Waiting to download {} · {}",
            files(progress.files),
            format_size(progress.total)
        );
    }
    meter.planned_bytes = progress.total;
    let amount = meter.copying(progress.bytes, Instant::now());
    let file = (progress.finished + 1).min(progress.files.max(1));
    format!("Downloading {file} of {} · {amount}", files(progress.files))
}

fn files(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let mut meter = TransferProgress::default();
        let mut at = downloads::Progress {
            finished: 0,
            files: 3,
            bytes: 0,
            total: 3_200_000,
            waiting: true,
        };
        assert_eq!(
            text(&at, &mut meter),
            "Waiting to download 3 files · 3.2 MB"
        );
        (at.finished, at.bytes, at.waiting) = (1, 1_100_000, false);
        assert_eq!(
            text(&at, &mut meter),
            "Downloading 2 of 3 files · 1.1 MB / 3.2 MB"
        );
        assert_eq!(CloudAction::Download.done(0), "Already downloaded");
        assert_eq!(CloudAction::Download.done(1), "Downloaded 1 file");
        assert_eq!(
            CloudAction::Remove.done(2),
            on_windows(
                "Freed the space of 2 items",
                "Removed the downloads of 2 items"
            )
        );
        let gone = [(PathBuf::from("/a/b.txt"), "No connection".to_owned())];
        assert_eq!(
            failure("Couldn't download", &gone).to_string(),
            "Couldn't download “b.txt” · No connection"
        );
    }

    #[test]
    fn a_job_downloads_what_it_reads_first() {
        use xx_core::cloud::{CloudState, pretend_online_only, pretend_status};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("cloud/a");
        let target = root.join("target");
        for folder in ["cloud", "target", "jobs"] {
            std::fs::create_dir(root.join(folder)).unwrap();
        }
        std::fs::write(&file, "x").unwrap();
        let copy = |operation| Work::New {
            paths: vec![file.clone()],
            destination: target.clone(),
            operation,
            duplicate: false,
            cleanup: crate::operations::After::default(),
        };
        assert!(
            sources(&copy(Transfer::Copy)).is_empty(),
            "not in the cloud"
        );
        pretend_status(&file, Some(CloudState::OnlineOnly.into()));
        let pretend = pretend_online_only(&file);
        assert_eq!(sources(&copy(Transfer::Copy)), std::slice::from_ref(&file));
        assert_eq!(sources(&copy(Transfer::Move)), std::slice::from_ref(&file));
        assert!(sources(&copy(Transfer::Link)).is_empty());

        // Nobody delivers it here, so the copy must not start: a reason, and nothing made.
        let (tx, rx) = async_channel::unbounded();
        let jobs = root.join("jobs");
        let control = JobControl::default();
        let run = || super::super::run(copy(Transfer::Copy), &jobs, true, &control, &tx);
        let error = run().unwrap_err().to_string();
        assert!(error.starts_with("Couldn't download “a” · "), "{error}");
        let empty = |folder: &Path| std::fs::read_dir(folder).unwrap().next().is_none();
        assert!(empty(&target) && empty(&jobs));
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|m| matches!(m, Message::Cloud(_))));

        drop(pretend);
        pretend_status(&file, Some(CloudState::Downloaded.into()));
        assert_eq!(run().unwrap().unwrap().completed, 1);
        assert_eq!(std::fs::read(target.join("a")).unwrap(), b"x");
        pretend_status(&file, None);
    }
}
