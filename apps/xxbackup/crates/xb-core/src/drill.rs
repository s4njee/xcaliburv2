//! Practice restores (RES-8): restore some files or a whole snapshot to a
//! private temporary folder, read them back, and say how long it took.
//!
//! What was restored is compared with the manifest, after `files.b3`, which
//! stock tools use for the same, was compared with the manifest too.

use crate::job::{self, Error, Event, JobPath, Phase, Reporter, Result, Warning, is_default};
use crate::process;
use crate::restore::{self, RestoreOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;
use xb_format::snapshot::{Entry, EntryType, Repository, Snapshot, Store, random_id};

pub const FILES: u64 = 100;
pub const BYTES: u64 = 1 << 30;
const TIMEOUT: u64 = 3600;
/// More would only cost memory. `full` has no limit.
const MOST: u64 = 1_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DrillOptions {
    /// Restore the whole snapshot, and not only some files.
    pub full: bool,
    /// At most so many files, chosen at random. `FILES` unless given.
    #[serde(skip_serializing_if = "is_default")]
    pub files: Option<u64>,
    /// Which together have at most so many bytes. `BYTES` unless given.
    #[serde(skip_serializing_if = "is_default")]
    pub bytes: Option<u64>,
    /// Make the temporary folder in this one.
    #[serde(skip_serializing_if = "is_default")]
    pub scratch: Option<JobPath>,
    /// For `sh -c`, in the folder with the restored files. It has to succeed.
    #[serde(skip_serializing_if = "is_default")]
    pub command: Option<String>,
    /// Seconds for the command. An hour unless given.
    #[serde(skip_serializing_if = "is_default")]
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub snapshot: String,
    pub full: bool,
    /// What came back as it was.
    pub files: u64,
    pub bytes: u64,
    pub failed: u64,
    /// How long the restore took, without the comparison and the command.
    pub millis: u64,
    /// What the whole snapshot has.
    pub total_files: u64,
    pub total_bytes: u64,
}

impl Report {
    /// How long a restore of everything would take at the same speed. A guess
    /// from few small files is a bad one, so there is none.
    pub fn estimate(&self) -> Option<Duration> {
        if self.full {
            return Some(Duration::from_millis(self.millis));
        }
        if self.bytes < 16 << 20 || self.files == 0 {
            return None;
        }
        let share = |total: u64, part: u64| total as f64 / part as f64;
        // Whichever is slower: many files or many bytes.
        let times = share(self.total_bytes, self.bytes).max(share(self.total_files, self.files));
        Some(Duration::from_millis((self.millis as f64 * times) as u64))
    }
}

/// What a restore writes. Holes take no space.
fn weight(entry: &Entry) -> u64 {
    match &entry.sparse {
        Some(extents) => extents.iter().map(|extent| extent.length).sum(),
        None => entry.size,
    }
}

/// Some files of a manifest, by their position in it.
struct Sample {
    files: u64,
    bytes: u64,
    /// The files with the lowest random numbers: number, position and weight.
    lowest: BinaryHeap<(String, u64, u64)>,
    /// In the place of all that are too big.
    smallest: Option<(u64, u64)>,
}

impl Sample {
    fn new(files: u64, bytes: u64) -> Self {
        Self {
            files,
            bytes,
            lowest: BinaryHeap::new(),
            smallest: None,
        }
    }

    fn add(&mut self, position: u64, weight: u64) -> io::Result<()> {
        if self.smallest.is_none_or(|(_, least)| weight < least) {
            self.smallest = Some((position, weight));
        }
        if weight > self.bytes {
            return Ok(());
        }
        self.lowest.push((random_id()?, position, weight));
        if self.lowest.len() as u64 > self.files {
            self.lowest.pop();
        }
        Ok(())
    }

    /// Positions, and the bytes that they need.
    fn finish(self) -> (HashSet<u64>, u64) {
        let mut chosen = HashSet::new();
        let mut bytes = 0;
        for (_, position, weight) in self.lowest.into_sorted_vec() {
            if bytes + weight <= self.bytes {
                bytes += weight;
                chosen.insert(position);
            }
        }
        if chosen.is_empty()
            && let Some((position, weight)) = self.smallest
        {
            return (HashSet::from([position]), weight);
        }
        (chosen, bytes)
    }
}

/// A folder that goes away with all that is in it, also after an error.
struct Scratch(Option<TempDir>);

impl Scratch {
    fn new(folder: Option<&Path>) -> Result<Self> {
        let folder = folder.map_or_else(std::env::temp_dir, Path::to_owned);
        // Only this user can look into it.
        let made = tempfile::Builder::new()
            .prefix("xxbackup-drill-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(&folder);
        Ok(Self(Some(made.map_err(|error| {
            Error::io(error, "make a temporary folder in", &folder)
        })?)))
    }

    fn path(&self) -> &Path {
        self.0.as_ref().expect("it is only taken at the end").path()
    }

    fn remove(&mut self) -> io::Result<()> {
        let Some(dir) = self.0.take() else {
            return Ok(());
        };
        let path = dir.keep();
        fs::remove_dir_all(&path).or_else(|_| {
            // Restored folders can be read-only.
            open_up(&path)?;
            fs::remove_dir_all(&path)
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Does not follow links.
fn open_up(path: &Path) -> io::Result<()> {
    let mut folders = vec![path.to_owned()];
    while let Some(folder) = folders.pop() {
        fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
    }
    Ok(())
}

fn room(folder: &Path, needed: u64) -> Result<()> {
    let there = rustix::fs::statvfs(folder).map_err(io::Error::from)?;
    let free = there.f_bavail.saturating_mul(there.f_frsize);
    if free < needed {
        return Err(Error::new(
            job::ErrorKind::Other,
            format!(
                "the restore needs {needed} bytes, and only {free} are free in {}. Choose another \
                 folder, or fewer files",
                folder.parent().unwrap_or(folder).display()
            ),
        ));
    }
    Ok(())
}

/// Any file that does not come back as it was is an error, after all others
/// had their turn.
pub fn drill<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    name: &OsStr,
    options: &DrillOptions,
    reporter: &mut dyn Reporter,
) -> Result<Report> {
    reporter.report(Event::Phase(Phase::Scanning))?;
    let files = options.files.unwrap_or(FILES).clamp(1, MOST);
    let mut sample = Sample::new(files, options.bytes.unwrap_or(BYTES));
    let mut report = Report {
        snapshot: snapshot.snapshot_id.as_str().to_owned(),
        full: options.full,
        ..Report::default()
    };
    let mut groups = HashSet::new();
    let mut position = 0;
    let mut needed = 0;
    // With `files.b3`, so that what is right here is right for stock tools.
    repo.verify_manifest(snapshot, |entry| {
        position += 1;
        if !entry.is_regular() {
            return Ok(());
        }
        report.total_files += 1;
        // Other names of a file have no content of their own.
        if entry.group.is_none_or(|group| groups.insert(group)) {
            report.total_bytes += entry.size;
            needed += weight(&entry);
        }
        if options.full {
            return Ok(());
        }
        sample.add(position, weight(&entry))
    })?;
    drop(groups);
    reporter.cancelled()?;

    let (chosen, bytes) = sample.finish();
    if !options.full {
        needed = bytes;
    }
    // The folders above the chosen files come too.
    let mut above: HashSet<PathBuf> = HashSet::new();
    if !options.full {
        let mut position = 0;
        repo.read_manifest(snapshot, |entry| {
            position += 1;
            if chosen.contains(&position) {
                let folders = entry.path.0.ancestors().skip(1);
                above.extend(folders.map(Path::to_owned));
            }
            Ok(())
        })?;
    }

    let mut scratch = Scratch::new(options.scratch.as_ref().map(|path| &*path.0))?;
    room(scratch.path(), needed)?;
    let mut position = 0;
    let counters = restore::restore_from(
        repo,
        snapshot,
        |each| {
            repo.read_manifest(snapshot, |entry| {
                position += 1;
                let wanted = options.full
                    || chosen.contains(&position)
                    || (entry.kind == EntryType::Dir && above.contains(&entry.path.0));
                if wanted { each(entry) } else { Ok(()) }
            })
        },
        scratch.path(),
        &RestoreOptions {
            verify: true,
            scratch: true,
            ..RestoreOptions::default()
        },
        reporter,
    )?;
    report.files = counters.verified;
    report.bytes = counters.bytes;
    report.failed = counters.failed;
    report.millis = counters.took.as_millis() as u64;

    let command = match &options.command {
        Some(command) if report.failed == 0 => {
            run(command, name, options, &scratch, &report, reporter)
        }
        _ => Ok(()),
    };
    if let Err(error) = scratch.remove() {
        reporter.report(Event::Warning(Warning {
            path: None,
            message: format!("the restored files could not all be removed: {error}"),
        }))?;
    }
    reporter.report(Event::Drilled(report.clone()))?;
    if report.failed > 0 {
        return Err(Error::corrupt(format!(
            "{} of the entries in the drill did not come back as they were. Run check --read-data \
             to see what is damaged",
            report.failed
        )));
    }
    command?;
    Ok(report)
}

fn run(
    command: &str,
    repo: &OsStr,
    options: &DrillOptions,
    scratch: &Scratch,
    report: &Report,
    reporter: &dyn Reporter,
) -> Result<()> {
    // Standard output belongs to the events and to whoever reads them.
    let output = io::stderr().as_fd().try_clone_to_owned()?;
    let status = process::run(
        Command::new("sh")
            .arg("-c")
            .arg(command)
            .current_dir(scratch.path())
            .env("XXB_HOOK", "drill")
            .env("XXB_REPO", repo)
            .env("XXB_SNAPSHOT_ID", &report.snapshot)
            .env("XXB_DRILL_DIR", scratch.path())
            .stdout(output),
        "the command of the drill",
        Duration::from_secs(options.timeout.unwrap_or(TIMEOUT)),
        &|| reporter.cancelled(),
    )?;
    if status.success() {
        return Ok(());
    }
    Err(Error::invalid_request(format!(
        "the files came back, and the command of the drill failed ({status})"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_stays_in_its_limits() {
        for _ in 0..50 {
            let mut sample = Sample::new(10, 100);
            for position in 0..1000 {
                sample.add(position, position % 40).unwrap();
            }
            let (chosen, bytes) = sample.finish();
            assert!(!chosen.is_empty() && chosen.len() <= 10);
            assert_eq!(bytes, chosen.iter().map(|it| it % 40).sum::<u64>());
            assert!(bytes <= 100);
        }
        // All are too big, and one is still better than none.
        let mut sample = Sample::new(10, 100);
        for (position, weight) in [(1, 300), (2, 200), (3, 400)] {
            sample.add(position, weight).unwrap();
        }
        assert_eq!(sample.finish(), (HashSet::from([2]), 200));
        assert_eq!(Sample::new(10, 100).finish(), (HashSet::new(), 0));
    }

    #[test]
    fn a_guess_needs_enough_to_go_by() {
        let mut report = Report {
            files: 10,
            bytes: 100 << 20,
            millis: 1000,
            total_files: 1000,
            total_bytes: 1000 << 20,
            ..Report::default()
        };
        assert_eq!(report.estimate(), Some(Duration::from_secs(100)));
        report.bytes = 1000;
        assert_eq!(report.estimate(), None);
        report.full = true;
        assert_eq!(report.estimate(), Some(Duration::from_secs(1)));
    }

    #[test]
    fn read_only_folders_go_away() {
        let above = tempfile::tempdir().unwrap();
        let outside = above.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("file"), "stays").unwrap();
        fs::set_permissions(&outside, Permissions::from_mode(0o500)).unwrap();
        let scratch = Scratch::new(Some(above.path())).unwrap();
        let path = scratch.path().to_owned();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::create_dir_all(path.join("a/b")).unwrap();
        fs::write(path.join("a/b/c"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, path.join("link")).unwrap();
        for folder in ["a/b", "a"] {
            fs::set_permissions(path.join(folder), Permissions::from_mode(0o500)).unwrap();
        }
        drop(scratch);
        assert!(!path.exists());
        assert!(outside.join("file").exists());
        assert_eq!(
            fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
            0o500
        );
    }
}
