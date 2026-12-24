//! Totals for Properties (`xx_du::total`): the same numbers as the one-thread reference walk,
//! several roots at once, and faults (plan-ncdu.md §3.7).
#![cfg(unix)]

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use xx_core::info::{DirSize, dir_size};
use xx_du::mounts::MountTable;
use xx_du::total::{total_size, total_with};

mod common;
use common::FaultFs;

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

fn total(roots: &[PathBuf], threads: usize) -> DirSize {
    total_size(roots, threads, &AtomicBool::new(false), |_| {})
}

fn faulty(fs: FaultFs, roots: &[PathBuf]) -> DirSize {
    total_with(
        Arc::new(fs),
        MountTable::default(),
        roots,
        4,
        &AtomicBool::new(false),
        |_| {},
    )
}

/// A few hundred folders and files, with hard links and symlinks.
fn tree() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    for a in 0..8 {
        for b in 0..12 {
            for f in 0..5 {
                write(&r.join(format!("a{a}/b{b}/f{f}")), 100 * f + a);
            }
        }
        std::os::unix::fs::symlink("../elsewhere", r.join(format!("a{a}/link"))).unwrap();
    }
    std::fs::create_dir_all(r.join("empty/deeper")).unwrap();
    std::fs::hard_link(r.join("a1/b1/f4"), r.join("a2/f4-again")).unwrap();
    std::fs::hard_link(r.join("a1/b1/f4"), r.join("f4-thrice")).unwrap();
    d
}

#[test]
fn matches_the_one_thread_walk() {
    let d = tree();
    let reference = dir_size(d.path(), &AtomicBool::new(false), |_| {});
    for threads in [1, 4, 0] {
        let ours = total(&[d.path().to_path_buf()], threads);
        assert_eq!(ours, reference, "{threads} threads");
    }
    assert_eq!(reference.dirs, 8 + 8 * 12 + 2);
    assert_eq!(reference.files, 8 * 12 * 5 + 8 + 2);
}

#[test]
fn hard_links_take_space_once() {
    let d = tempfile::tempdir().unwrap();
    write(&d.path().join("big"), 100_000);
    std::fs::hard_link(d.path().join("big"), d.path().join("same")).unwrap();
    let s = total(&[d.path().to_path_buf()], 4);
    assert_eq!(s.files, 2);
    assert_eq!(s.bytes, 200_000, "the apparent size counts each name");
    let one = std::fs::metadata(d.path().join("big")).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_eq!(s.allocated, one.blocks() * 512, "the blocks count once");
}

#[test]
fn a_selection_of_files_and_folders() {
    let d = tree();
    let r = d.path();
    let picked = [
        r.join("a1"),
        r.join("a2"),
        r.join("f4-thrice"),
        r.join("a1"),
    ];
    let s = total(&picked, 4);
    let a1 = total(&[r.join("a1")], 1);
    let a2 = total(&[r.join("a2")], 1);
    assert_eq!(
        s.files,
        a1.files + a2.files + 1,
        "a1 listed twice counts once"
    );
    assert_eq!(
        s.dirs,
        a1.dirs + a2.dirs,
        "the roots aren't counted as folders"
    );
    assert_eq!(s.bytes, a1.bytes + a2.bytes + 400 + 1);
    // f4 has three names across the selection: its blocks count once.
    assert!(s.allocated < a1.allocated + a2.allocated + 4096);

    let file = total(&[r.join("f4-thrice")], 4);
    assert_eq!((file.files, file.dirs, file.bytes), (1, 0, 401));
    let gone = total(&[r.join("nope")], 4);
    assert_eq!((gone.files, gone.unreadable), (0, 1));
    assert_eq!(total(&[], 4), DirSize::default());
}

#[test]
fn faults_are_counted_not_fatal() {
    let d = tree();
    let r = d.path().to_path_buf();
    let clean = total(std::slice::from_ref(&r), 4);
    let fs = FaultFs {
        open_fails: HashMap::from([(r.join("a0"), io::ErrorKind::PermissionDenied)]),
        swapped: HashSet::from([r.join("a3/b0")]),
        phantoms: HashMap::from([(r.join("a4"), vec![b"deleted.tmp".to_vec()])]),
        stat_io_error: HashSet::from([r.join("a5/b5/f1")]),
        ..FaultFs::default()
    };
    let s = faulty(fs, std::slice::from_ref(&r));
    // a0 (13 folders' worth listed: itself unreadable, its 12 subfolders never reached),
    // a3/b0 swapped, a5/b5/f1 an I/O error; the vanished name is just gone.
    assert_eq!(s.unreadable, 3);
    assert_eq!(s.dirs, clean.dirs - 12);
    assert_eq!(s.files, clean.files - (12 * 5 + 1) - 5 - 1);
}

#[test]
fn other_filesystems_are_skipped() {
    let d = tree();
    let r = d.path().to_path_buf();
    let clean = total(std::slice::from_ref(&r), 4);
    let fs = FaultFs {
        dev_of: HashMap::from([(r.join("a6"), 0xdead_beef)]),
        ..FaultFs::default()
    };
    let s = faulty(fs, std::slice::from_ref(&r));
    assert_eq!(s.other_fs, 1);
    assert_eq!(s.dirs, clean.dirs - 13, "a6 and its 12 folders");
    assert_eq!(s.files, clean.files - 12 * 5 - 1);
}

#[test]
fn cancel_returns_at_once_even_on_a_hung_mount() {
    let d = tree();
    let r = d.path().to_path_buf();
    let fs = FaultFs {
        hangs: HashMap::from([(r.join("a7"), Duration::from_secs(30))]),
        ..FaultFs::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let stopper = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        stopper.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let mut ticks = 0;
    let s = total_with(
        Arc::new(fs),
        MountTable::default(),
        &[r],
        4,
        &cancel,
        |_| ticks += 1,
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(ticks >= 1, "progress while waiting");
    assert!(s.files > 0, "partial totals come back");
}
