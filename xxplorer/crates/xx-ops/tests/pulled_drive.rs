//! MAC-E2: a drive pulled out during a copy, in each direction. The drive is a disk image of
//! the test's own (exFAT, like most sticks), pulled with `hdiutil detach -force` while a file is
//! half copied. The copy must stop, a retry while the drive is still out must fail without
//! writing anywhere else, and a retry once it is back must leave every file whole, with no
//! half-written one under its real name. Run on a Mac:
//!
//! `cargo test -p xx-ops --test pulled_drive -- --ignored --test-threads 1`
#![cfg(target_os = "macos")]

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use xx_ops::{Job, JobProgress, Transfer, pending_jobs};

const FILES: usize = 10;
const FILE_SIZE: usize = 6 << 20;

fn hdiutil(args: &[&str]) -> std::process::Output {
    Command::new("/usr/bin/hdiutil")
        .args(args)
        .output()
        .expect("hdiutil runs")
}

/// A disk image attached as a drive, under `/Volumes`, hidden from Finder.
struct Drive {
    image: PathBuf,
    mount: PathBuf,
}

impl Drive {
    fn new(dir: &Path, name: &str) -> Self {
        let image = dir.join(format!("{name}.sparseimage"));
        let made = hdiutil(&[
            "create",
            "-quiet",
            "-size",
            "200m",
            "-type",
            "SPARSE",
            "-fs",
            "ExFAT",
            "-volname",
            name,
            image.to_str().unwrap(),
        ]);
        assert!(made.status.success(), "{made:?}");
        let drive = Self {
            image,
            mount: Path::new("/Volumes").join(name),
        };
        drive.plug_in();
        drive
    }

    fn plug_in(&self) {
        let attached = hdiutil(&[
            "attach",
            "-nobrowse",
            "-quiet",
            self.image.to_str().unwrap(),
        ]);
        assert!(attached.status.success(), "{attached:?}");
        let started = Instant::now();
        while !self.mount.is_dir() {
            assert!(started.elapsed() < Duration::from_secs(20), "not mounted");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// As near to pulling the cable as a disk image gets: gone at once, open files or not.
    fn pull(&self) {
        let pulled = hdiutil(&["detach", "-force", "-quiet", self.mount.to_str().unwrap()]);
        assert!(pulled.status.success(), "{pulled:?}");
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        if self.mount.is_dir() {
            hdiutil(&["detach", "-force", "-quiet", self.mount.to_str().unwrap()]);
        }
    }
}

/// Files that differ in every block, so a block missing or repeated shows.
fn fill(folder: &Path) {
    fs::create_dir_all(folder.join("inner")).unwrap();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for n in 0..FILES {
        let mut data = Vec::with_capacity(FILE_SIZE);
        while data.len() < FILE_SIZE {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            data.extend_from_slice(&state.to_le_bytes());
        }
        let place = if n % 3 == 0 {
            folder.join("inner")
        } else {
            folder.to_owned()
        };
        fs::write(place.join(format!("file {n}.bin")), data).unwrap();
    }
}

/// Every file under `root`, by its path inside, with its bytes. AppleDouble files (`._name`),
/// which exFAT needs for metadata, are left out.
fn tree(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().as_bytes();
            assert!(!name.starts_with(b".xxpart-"), "a stage was left: {path:?}");
            if name.starts_with(b"._") {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else {
                found.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    found.sort();
    found
}

/// Copy `source` into `into`, pulling `drive` when about half has been copied; then retry
/// while it is out, and again once it is back.
fn pull_during_copy(drive: &Drive, source: &Path, into: &Path, jobs: &Path) {
    let total = (FILES * FILE_SIZE) as u64;
    let mut pulled = false;
    let mut report = |progress: JobProgress| -> io::Result<()> {
        if let JobProgress::Copying { bytes, .. } = progress
            && !pulled
            && bytes > total / 2
        {
            drive.pull();
            pulled = true;
        }
        Ok(())
    };
    let mut job = Job::create(
        jobs,
        &[source.to_owned()],
        into,
        Transfer::Copy,
        &mut report,
    )
    .unwrap();
    let outcome = job.run(&mut report);
    assert!(pulled, "the copy ended before half of it was done");
    match &outcome {
        Ok(outcome) => assert!(!outcome.errors.is_empty(), "no error: {outcome:?}"),
        Err(error) => eprintln!("the copy stopped: {error:#}"),
    }
    drop(job);

    // Still out: the retry fails, and nothing is written where the drive was.
    let pending = pending_jobs(jobs);
    assert_eq!(pending.len(), 1, "the job isn't kept to retry");
    let retried = Job::open(&pending[0].journal).and_then(|mut job| job.run(|_| Ok(())));
    match &retried {
        Ok(outcome) => assert!(!outcome.errors.is_empty(), "no error: {outcome:?}"),
        Err(error) => eprintln!("the retry without the drive: {error:#}"),
    }
    assert!(
        !drive.mount.exists(),
        "something was made where the drive was"
    );

    drive.plug_in();
    let pending = pending_jobs(jobs);
    assert_eq!(pending.len(), 1, "the job isn't kept to retry");
    let outcome = Job::open(&pending[0].journal)
        .unwrap()
        .run(|_| Ok(()))
        .unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(pending_jobs(jobs).is_empty());
}

/// exFAT takes names of up to 11 characters.
fn name(direction: char) -> String {
    format!("XXP{:05}{direction}", std::process::id() % 100_000)
}

#[test]
#[ignore = "attaches and force-detaches a disk image; run on a Mac"]
fn a_drive_pulled_during_a_copy_to_it_loses_nothing_after_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (source, jobs) = (dir.path().join("photos"), dir.path().join("jobs"));
    fill(&source);
    let drive = Drive::new(dir.path(), &name('T'));
    let into = drive.mount.join("copies");
    fs::create_dir(&into).unwrap();

    pull_during_copy(&drive, &source, &into, &jobs);
    assert_eq!(tree(&into.join("photos")), tree(&source));
    assert_eq!(tree(&into).len(), FILES, "an extra file was left");
}

#[test]
#[ignore = "attaches and force-detaches a disk image; run on a Mac"]
fn a_drive_pulled_during_a_copy_from_it_loses_nothing_after_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let (into, jobs) = (dir.path().join("copies"), dir.path().join("jobs"));
    fs::create_dir(&into).unwrap();
    let drive = Drive::new(dir.path(), &name('F'));
    let source = drive.mount.join("photos");
    fill(&source);
    // What the drive holds, read back before the copy.
    let expected = tree(&source);

    pull_during_copy(&drive, &source, &into, &jobs);
    assert_eq!(tree(&into.join("photos")), expected);
    assert_eq!(tree(&into).len(), FILES, "an extra file was left");
    assert_eq!(tree(&source), expected, "the drive's files changed");
}
