//! Journaled recursive permission changes: resume after interruption, per-item retry and
//! skip, torn journals, and a replaced root.

#![cfg(unix)]

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use xx_ops::{AttributeJob, EntryAttributes, pending_attribute_jobs};

fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

fn attrs(p: &Path) -> EntryAttributes {
    EntryAttributes::from(&fs::symlink_metadata(p).unwrap())
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    jobs: PathBuf,
}

/// root/ (755) with a/ (755), a/one (644), a/b/ (755), a/b/two (600), three (640).
fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/one"), "1").unwrap();
    fs::write(root.join("a/b/two"), "2").unwrap();
    fs::write(root.join("three"), "3").unwrap();
    for (p, m) in [
        ("", 0o755),
        ("a", 0o755),
        ("a/b", 0o755),
        ("a/one", 0o644),
        ("a/b/two", 0o600),
        ("three", 0o640),
    ] {
        chmod(&root.join(p), m);
    }
    let jobs = dir.path().join("jobs");
    Fixture {
        _dir: dir,
        root,
        jobs,
    }
}

/// "Remove group and other read" (the edited bits only).
fn remove_read(f: &Fixture) -> AttributeJob {
    let before = attrs(&f.root);
    let edit = before.permission_edit(0o711);
    AttributeJob::create(&f.jobs, &f.root, before, edit).unwrap()
}

fn quiet(_: usize, _: usize) -> io::Result<()> {
    Ok(())
}

#[test]
fn applies_only_the_edited_bits_everywhere() {
    let f = fixture();
    let mut job = remove_read(&f);
    assert_eq!(job.item_count(), 6);
    let out = job.run(quiet).unwrap();
    assert_eq!((out.updated, out.failed.len()), (6, 0));
    assert_eq!(mode(&f.root), 0o711);
    assert_eq!(mode(&f.root.join("a/b")), 0o711);
    assert_eq!(
        mode(&f.root.join("a/one")),
        0o600,
        "644 minus group/other read"
    );
    assert_eq!(mode(&f.root.join("a/b/two")), 0o600, "already had none");
    assert_eq!(mode(&f.root.join("three")), 0o600);
    assert!(pending_attribute_jobs(&f.jobs).is_empty());
}

#[test]
fn resumes_after_interruption_including_an_unrecorded_change() {
    let f = fixture();
    let mut job = remove_read(&f);
    let journal = job.path().to_path_buf();
    // Stop after two entries.
    let err = job
        .run(|done, _| {
            if done >= 2 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert!(err.to_string().contains("nterrupted"), "{err:#}");
    drop(job);
    let pending = pending_attribute_jobs(&f.jobs);
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].done, pending[0].items), (2, 6));
    // Crash between applying an entry and recording it: the root already shows the target.
    chmod(&f.root, 0o711);
    let mut job = AttributeJob::open(&journal).unwrap();
    let out = job.run(quiet).unwrap();
    assert!(out.failed.is_empty(), "{:?}", out.failed);
    assert_eq!(out.updated, 6);
    assert_eq!(mode(&f.root.join("three")), 0o600);
    assert!(pending_attribute_jobs(&f.jobs).is_empty());
}

#[test]
fn concurrent_changes_fail_per_item_then_retry_and_skip() {
    let f = fixture();
    let mut job = remove_read(&f);
    // Someone changes two entries after planning.
    chmod(&f.root.join("a/one"), 0o664);
    chmod(&f.root.join("three"), 0o604);
    let out = job.run(quiet).unwrap();
    let failed: Vec<PathBuf> = out.failed.iter().map(|x| x.path.clone()).collect();
    assert_eq!(failed.len(), 2);
    assert!(failed.contains(&f.root.join("a/one")) && failed.contains(&f.root.join("three")));
    assert!(out.failed.iter().all(|x| x.error.contains("changed")));
    assert_eq!(mode(&f.root.join("a/one")), 0o664, "untouched");
    // A job this process holds is running, not pending; once released it's recoverable.
    assert!(pending_attribute_jobs(&f.jobs).is_empty());
    let journal = job.path().to_path_buf();
    drop(job);
    assert_eq!(pending_attribute_jobs(&f.jobs).len(), 1, "not finished");
    let mut job = AttributeJob::open(&journal).unwrap();

    let one = out
        .failed
        .iter()
        .find(|x| x.path.ends_with("a/one"))
        .unwrap()
        .index;
    let three = out
        .failed
        .iter()
        .find(|x| x.path.ends_with("three"))
        .unwrap()
        .index;
    job.retry(one).unwrap();
    job.skip(three).unwrap();
    let out = job.run(quiet).unwrap();
    assert!(out.failed.is_empty());
    assert_eq!(out.skipped, 1);
    assert_eq!(
        mode(&f.root.join("a/one")),
        0o620,
        "retry removes only the edited bits from the new 664"
    );
    assert_eq!(mode(&f.root.join("three")), 0o604, "skipped");
    assert!(pending_attribute_jobs(&f.jobs).is_empty());
}

#[test]
fn torn_tail_and_replaced_root() {
    let f = fixture();
    let job = remove_read(&f);
    let journal = job.path().to_path_buf();
    drop(job);
    fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .unwrap()
        .write_all(b"{\"record\":\"done\",\"ind")
        .unwrap();
    let job = AttributeJob::open(&journal).unwrap();
    drop(job);
    // The folder is moved away and another takes its name: nothing below it is touched.
    fs::rename(&f.root, f.root.with_file_name("moved")).unwrap();
    fs::create_dir(&f.root).unwrap();
    chmod(&f.root, 0o755);
    let mut job = AttributeJob::open(&journal).unwrap();
    let err = job.run(quiet).unwrap_err();
    assert!(err.to_string().contains("replaced"), "{err:#}");
    assert_eq!(mode(&f.root), 0o755);
    assert_eq!(mode(&f.root.with_file_name("moved").join("three")), 0o640);
}

#[test]
fn discard_finishes_without_further_changes() {
    let f = fixture();
    let mut job = remove_read(&f);
    job.discard().unwrap();
    assert!(job.run(quiet).unwrap().failed.is_empty());
    assert_eq!(mode(&f.root.join("three")), 0o640);
    assert!(pending_attribute_jobs(&f.jobs).is_empty());
}
