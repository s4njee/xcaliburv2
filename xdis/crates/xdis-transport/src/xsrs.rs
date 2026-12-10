//! [`XsRsTransport`]: xs-engine in this process, one transfer per batch (plan.md E4.1, XS-LIB):
//! what `xs-rs -a --rsync-path=<worker xs-rs> -e "<ssh> -F <private config>" -0
//! --files-from=<list> <src-root>/ <dst-root>/` does, without the process.
//!
//! The list names every file, never a directory. The engine's report decides the batch's
//! outcome: its exit code, whether it was cancelled, and the messages that explain a failure. The
//! far end is the worker's installed `xs-rs --server`, over the same protocol as before, so a
//! worker with an older xs-rs still works.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use xs_engine::{Cancel, Report, Transfer};

use crate::{utf8, Error, Outcome, TaskDirs, Transport, WorkerDirs};

pub struct XsRsTransport {
    /// The worker's xs-rs, given to `--rsync-path` (a remote shell expands a leading `~/`).
    pub remote_xs_rs: String,
    /// The remote shell for `-e`, such as `ssh -F /home/me/.cache/xdis/ssh/apollo.conf`.
    pub rsh: String,
    pub host: String,
    /// The coordinator's staging root (`<run>/units`).
    pub root: PathBuf,
    /// The batches running now stop when this is cancelled; `cancel_all` puts a new one in its
    /// place for the batches after.
    cancel: Mutex<Cancel>,
}

impl XsRsTransport {
    pub fn new(remote_xs_rs: String, rsh: String, host: String, root: PathBuf) -> Self {
        XsRsTransport { remote_xs_rs, rsh, host, root, cancel: Mutex::new(Cancel::new()) }
    }

    /// Copies the listed files (relative to `src`) to `dst`. Either side may be `host:path`.
    /// `streams` sets `-j` (xs-rs splits one large file across that many streams).
    fn run(&self, files: &[PathBuf], src: &str, dst: &str, streams: Option<u32>) -> Report {
        let cancel = self.cancel.lock().expect("cancel lock").clone();
        let mut transfer = Transfer::new(src, dst)
            .archive()
            .rsh(&self.rsh)
            .rsync_path(&self.remote_xs_rs)
            .files(files.iter().cloned());
        if let Some(n) = streams {
            transfer = transfer.jobs(n);
        }
        transfer.run(&cancel, |_| {})
    }
}

/// A finished batch: success, cancelled, or (any other exit) unknown or failed per `fail`.
fn outcome(report: &Report, fail: impl FnOnce(String) -> Outcome) -> Outcome {
    if report.cancelled {
        Outcome::Cancelled
    } else if report.success() {
        Outcome::Success
    } else {
        fail(report.describe())
    }
}

impl XsRsTransport {
    /// Copies `files` (relative to `src_root`) into `remote_dir` on the worker host, keeping their
    /// relative paths. Used to deploy the worker binary (E11.1).
    pub fn send_files(&self, src_root: &Path, files: &[PathBuf], remote_dir: &str) -> Outcome {
        let src = format!("{}/", src_root.display());
        let dst = format!("{}:{}/", self.host, remote_dir.trim_end_matches('/'));
        outcome(&self.run(files, &src, &dst, None), Outcome::Failed)
    }
}

/// Streams for a push whose largest file is `largest` bytes: 8 from [`LARGE_FILE`] up (E9.2), and
/// otherwise xs-rs's default.
fn push_streams(largest: u64) -> Option<u32> {
    (largest >= crate::LARGE_FILE).then_some(8)
}

/// Every regular file under `dir`, relative to `base`.
fn files_under(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(base.join(dir))? {
        let entry = entry?;
        let rel = dir.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files_under(base, &rel, out)?;
        } else if kind.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

fn all(batch: impl Iterator<Item = i64>, outcome: Outcome) -> Vec<(i64, Outcome)> {
    batch.map(|id| (id, outcome.clone())).collect()
}

impl Transport for XsRsTransport {
    fn is_local(&self) -> bool {
        false
    }

    fn worker_dirs(&self, scratch: Option<&str>, task: &TaskDirs) -> Result<WorkerDirs, Error> {
        let scratch = Path::new(scratch.ok_or(Error::NoScratch)?);
        Ok(WorkerDirs {
            input: utf8(&scratch.join("in").join(&task.input))?,
            output: utf8(&scratch.join("out").join(&task.output))?,
        })
    }

    fn push(&self, scratch: &str, batch: &[TaskDirs]) -> Vec<(i64, Outcome)> {
        let ids = || batch.iter().map(|t| t.task_id);
        let mut files = Vec::new();
        for t in batch {
            if let Err(e) = files_under(&self.root, &t.input, &mut files) {
                return all(ids(), Outcome::Failed(format!("list {}: {e}", t.input.display())));
            }
        }
        let src = format!("{}/", self.root.display());
        let dst = format!("{}:{scratch}/in/", self.host);
        let largest = files
            .iter()
            .filter_map(|f| fs::metadata(self.root.join(f)).ok())
            .map(|m| m.len())
            .max()
            .unwrap_or(0);
        all(ids(), outcome(&self.run(&files, &src, &dst, push_streams(largest)), Outcome::Unknown))
    }

    fn pull(&self, scratch: &str, batch: &[(TaskDirs, Vec<String>)]) -> Vec<(i64, Outcome)> {
        let ids = || batch.iter().map(|(t, _)| t.task_id);
        let files: Vec<PathBuf> = batch
            .iter()
            .flat_map(|(t, names)| names.iter().map(|n| t.output.join(n)))
            .collect();
        let src = format!("{}:{scratch}/out/", self.host);
        let dst = format!("{}/", self.root.display());
        // Exit 23 or 24 means some files did not arrive: the caller checks each task (E4.1).
        all(ids(), outcome(&self.run(&files, &src, &dst, None), Outcome::Unknown))
    }

    fn cancel_all(&self) {
        // The engine stops each batch's ssh; the far end's xs-rs removes its temporary files.
        let running = std::mem::take(&mut *self.cancel.lock().expect("cancel lock"));
        running.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_files_get_eight_streams() {
        assert_eq!(push_streams(0), None);
        assert_eq!(push_streams(crate::LARGE_FILE - 1), None);
        assert_eq!(push_streams(crate::LARGE_FILE), Some(8));
    }
}
