//! The scanner against real temporary trees and against injected faults (plan-ncdu.md §3.7).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use xx_core::hidden::{HiddenPrefs, HiddenRules};
use xx_du::mounts::MountTable;
use xx_du::{Class, Kind, ROOT, ScanOptions, SizeMode, Tree, flags, scan, scan_path};

mod common;
use common::FaultFs;

fn run(root: &Path, opts: &ScanOptions) -> Tree {
    scan_path(root, opts, &Arc::new(AtomicBool::new(false)), |_, _| {})
}

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// Expected totals by walking the tree the slow, obvious way (lstat, no following, hard
/// links once).
fn expected(root: &Path) -> (u64, u64, u64) {
    let (mut apparent, mut allocated, mut items) = (0, 0, 0);
    let mut seen = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let m = std::fs::symlink_metadata(e.path()).unwrap();
            items += 1;
            if !m.is_dir() && m.nlink() > 1 && !seen.insert((m.dev(), m.ino())) {
                continue;
            }
            apparent += m.len();
            allocated += m.blocks() * 512;
            if m.is_dir() {
                stack.push(e.path());
            }
        }
    }
    let m = std::fs::symlink_metadata(root).unwrap();
    (apparent + m.len(), allocated + m.blocks() * 512, items)
}

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

#[test]
fn totals_match_a_plain_walk_and_hard_links_count_once() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a/b/c.bin"), 10_000);
    write(&r.join("a/d.txt"), 5);
    write(&r.join("e.mkv"), 300_000);
    std::fs::hard_link(r.join("e.mkv"), r.join("a/e-link.mkv")).unwrap();
    std::os::unix::fs::symlink("../e.mkv", r.join("a/sym")).unwrap();
    let t = run(r, &ScanOptions::default());
    let (apparent, allocated, items) = expected(r);
    assert_eq!(t.items(ROOT), items);
    assert_eq!(t.size(ROOT, SizeMode::Apparent), apparent);
    assert_eq!(t.size(ROOT, SizeMode::Allocated), allocated);
    assert!(t.info.complete && !t.info.cancelled);
    let link = t.find(&r.join("a/e-link.mkv")).unwrap();
    let orig = t.find(&r.join("e.mkv")).unwrap();
    assert!(t.flags(link) & flags::HARDLINK != 0 && t.flags(orig) & flags::HARDLINK != 0);
    let a = t.find(&r.join("a")).unwrap();
    assert!(
        t.size(a, SizeMode::Apparent) > 300_000,
        "a folder holding a link counts the inode (as ncdu does)"
    );
    assert_eq!(t.hardlink(link).map(|h| h.1), Some(2));
    assert_eq!(t.kind(t.find(&r.join("a/sym")).unwrap()), Kind::Symlink);
    assert_eq!(t.class(orig), Class::Video);
}

#[test]
fn permission_denied_at_the_root_and_deep_inside() {
    if is_root() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("ok/f"), 10);
    write(&r.join("ok/locked/secret"), 10);
    let locked = r.join("ok/locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let t = run(r, &ScanOptions::default());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    let n = t.find(&locked).unwrap();
    assert!(t.flags(n) & flags::READ_ERROR != 0);
    assert_eq!(t.info.errors, 1);
    assert_eq!(t.errors[0].path, locked);
    assert!(t.find(&r.join("ok/f")).is_some(), "the rest is scanned");

    let root = r.join("ok");
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
    let t = run(&root, &ScanOptions::default());
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(t.flags(ROOT) & flags::READ_ERROR != 0);
    assert_eq!(t.items(ROOT), 0);
}

#[test]
fn symlink_loops_are_not_followed() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a/f"), 3);
    std::os::unix::fs::symlink("..", r.join("a/up")).unwrap();
    std::os::unix::fs::symlink("loop", r.join("loop")).unwrap();
    let t = run(r, &ScanOptions::default());
    assert_eq!(t.items(ROOT), 4);
    assert!(!t.is_dir(t.find(&r.join("a/up")).unwrap()));
}

#[test]
fn byte_names_newlines_and_long_names() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let odd = OsStr::from_bytes(b"bad\xff\xfename");
    let nl = OsStr::from_bytes(b"new\nline");
    let long = "l".repeat(255);
    write(&r.join(odd).join("in"), 1);
    write(&r.join(nl), 1);
    write(&r.join(&long), 1);
    let t = run(r, &ScanOptions::default());
    let n = t.find(&r.join(odd)).unwrap();
    assert_eq!(t.name(n), b"bad\xff\xfename");
    assert_eq!(t.path(n), r.join(odd));
    assert!(t.find(&r.join(odd).join("in")).is_some());
    assert!(t.find(&r.join(nl)).is_some());
    assert_eq!(t.name(t.find(&r.join(&long)).unwrap()).len(), 255);
}

#[test]
fn a_folder_of_100k_entries() {
    let d = tempfile::tempdir().unwrap();
    let big = d.path().join("big");
    std::fs::create_dir(&big).unwrap();
    for i in 0..100_000 {
        std::fs::File::create(big.join(format!("f{i}"))).unwrap();
    }
    let t = run(d.path(), &ScanOptions::default());
    assert_eq!(t.items(t.find(&big).unwrap()), 100_000);
}

#[test]
fn depth_over_1000() {
    let d = tempfile::tempdir().unwrap();
    let mut p = d.path().to_path_buf();
    for _ in 0..1100 {
        p.push("d");
    }
    std::fs::create_dir_all(&p).unwrap();
    write(&p.join("leaf"), 9);
    let t = run(d.path(), &ScanOptions::default());
    assert_eq!(t.items(ROOT), 1101);
    assert_eq!(
        t.size(t.find(&p.join("leaf")).unwrap(), SizeMode::Apparent),
        9
    );
}

#[test]
fn sparse_hidden_excluded_and_build_folders() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let f = std::fs::File::create(r.join("vm.img")).unwrap();
    f.set_len(1 << 30).unwrap();
    write(&r.join(".cache/x"), 10);
    write(&r.join("listed"), 10);
    std::fs::write(r.join(".hidden"), "listed\n").unwrap();
    write(&r.join("proj/node_modules/pkg/index.js"), 10);
    write(&r.join("proj/main.rs"), 10);
    write(&r.join("skip-me/huge"), 50_000);
    let opts = ScanOptions {
        exclude: vec!["skip-*".into()],
        ..ScanOptions::default()
    };
    let t = run(r, &opts);
    let img = t.find(&r.join("vm.img")).unwrap();
    assert!(t.flags(img) & flags::SPARSE != 0);
    assert_eq!(t.size(img, SizeMode::Apparent), 1 << 30);
    assert!(t.size(img, SizeMode::Allocated) < 1 << 20);
    assert!(t.flags(t.find(&r.join(".cache")).unwrap()) & flags::HIDDEN != 0);
    assert!(t.flags(t.find(&r.join("listed")).unwrap()) & flags::HIDDEN != 0);
    let js = t.find(&r.join("proj/node_modules/pkg/index.js")).unwrap();
    assert_eq!(t.class(js), Class::Build);
    assert_eq!(
        t.class(t.find(&r.join("proj/main.rs")).unwrap()),
        Class::Code
    );
    let skip = t.find(&r.join("skip-me")).unwrap();
    assert!(t.flags(skip) & flags::EXCLUDED != 0);
    assert_eq!(t.items(skip), 0, "not entered");

    // Hidden items left out entirely under the S1 rules.
    let opts = ScanOptions {
        skip_hidden: true,
        hidden: Arc::new(HiddenRules::new(&HiddenPrefs::default())),
        ..ScanOptions::default()
    };
    let t = run(r, &opts);
    assert!(t.find(&r.join(".cache")).is_none());
    assert!(t.find(&r.join("listed")).is_none());
    assert!(t.find(&r.join("vm.img")).is_some());
}

#[test]
fn cancel_returns_promptly_with_a_partial_tree() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..200 {
        for j in 0..20 {
            write(&d.path().join(format!("d{i}/f{j}")), 1);
        }
    }
    let cancel = Arc::new(AtomicBool::new(true));
    let start = Instant::now();
    let t = scan_path(d.path(), &ScanOptions::default(), &cancel, |_, _| {});
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(t.info.cancelled && !t.info.complete);
}

#[test]
fn progress_is_reported_and_ends_done() {
    let d = tempfile::tempdir().unwrap();
    write(&d.path().join("a/b"), 100);
    let mut last = None;
    let t = scan_path(
        d.path(),
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |tree, p| last = Some((p.clone(), tree.items(ROOT))),
    );
    let (p, items) = last.expect("at least the final report");
    assert!(p.done);
    assert_eq!(p.items, 2);
    assert_eq!(items, t.items(ROOT));
}

#[test]
fn a_file_as_the_root() {
    let d = tempfile::tempdir().unwrap();
    write(&d.path().join("one"), 1234);
    let t = run(&d.path().join("one"), &ScanOptions::default());
    assert!(!t.is_dir(ROOT));
    assert_eq!(t.size(ROOT, SizeMode::Apparent), 1234);
}

#[test]
fn matches_ncdu_when_installed() {
    let Ok(out) = std::process::Command::new("ncdu").arg("--version").output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    write(&r.join("a/b/c.bin"), 10_000);
    write(&r.join("a/d.txt"), 5);
    write(&r.join("e.mkv"), 300_000);
    std::fs::hard_link(r.join("e.mkv"), r.join("a/e-link.mkv")).unwrap();
    std::os::unix::fs::symlink("../e.mkv", r.join("a/sym")).unwrap();
    write(&r.join(OsStr::from_bytes(b"bad\xffname")), 3);
    // Outside the scanned folder, or ncdu lists its own output.
    let out_dir = tempfile::tempdir().unwrap();
    let json = out_dir.path().join("ncdu.json");
    let out = std::process::Command::new("ncdu")
        .arg("-x")
        .arg("-o")
        .arg(&json)
        .arg(r)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let theirs = xx_du::ncdu::import(&std::fs::read(&json).unwrap()).unwrap();
    std::fs::remove_file(&json).unwrap();
    let ours = run(r, &ScanOptions::default());
    assert_eq!(
        xx_du::ncdu::compare(&ours, &theirs, 20),
        Vec::<String>::new()
    );
}

// --- injected faults -------------------------------------------------------------------------

fn fault_scan(fs: FaultFs, root: &Path, opts: &ScanOptions, mounts: MountTable) -> Tree {
    scan(
        Arc::new(fs),
        root,
        opts,
        mounts,
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
}

fn tree3() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for sub in ["a", "b", "c"] {
        write(&d.path().join(sub).join("f"), 100);
        write(&d.path().join(sub).join("deep/g"), 100);
    }
    d
}

#[test]
fn files_vanishing_and_failing_mid_scan() {
    let d = tree3();
    let r = d.path().to_path_buf();
    let fs = FaultFs {
        phantoms: HashMap::from([(r.join("a"), vec![b"gone.tmp".to_vec()])]),
        stat_io_error: HashSet::from([r.join("b/f")]),
        ..FaultFs::default()
    };
    let t = fault_scan(fs, &r, &ScanOptions::default(), MountTable::default());
    assert!(t.find(&r.join("a/gone.tmp")).is_none(), "vanished: skipped");
    assert!(t.find(&r.join("b/f")).is_none());
    assert_eq!(t.info.errors, 1, "a vanished file is not an error; EIO is");
    assert_eq!(t.errors[0].path, r.join("b/f"));
    assert!(t.find(&r.join("c/deep/g")).is_some());
}

#[test]
fn folders_deleted_or_replaced_between_listing_and_opening() {
    let d = tree3();
    let r = d.path().to_path_buf();
    let fs = FaultFs {
        open_fails: HashMap::from([(r.join("a"), io::ErrorKind::NotFound)]),
        swapped: HashSet::from([r.join("b")]),
        ..FaultFs::default()
    };
    let t = fault_scan(fs, &r, &ScanOptions::default(), MountTable::default());
    let a = t.find(&r.join("a")).unwrap();
    let b = t.find(&r.join("b")).unwrap();
    assert!(t.flags(a) & flags::READ_ERROR != 0);
    assert!(
        t.flags(b) & flags::CHANGED != 0,
        "a swapped folder isn't scanned as the old one"
    );
    assert_eq!((t.items(a), t.items(b)), (0, 0));
    assert_eq!(t.items(t.find(&r.join("c")).unwrap()), 3);
}

#[test]
fn a_hung_mount_is_skipped_and_the_scan_finishes() {
    let d = tree3();
    let r = d.path().to_path_buf();
    let fs = FaultFs {
        hangs: HashMap::from([(r.join("a"), Duration::from_secs(5))]),
        ..FaultFs::default()
    };
    let opts = ScanOptions {
        stall_timeout: Duration::from_millis(300),
        threads: 4,
        ..ScanOptions::default()
    };
    let start = Instant::now();
    let t = fault_scan(fs, &r, &opts, MountTable::default());
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "doesn't wait for the hung read ({:?})",
        start.elapsed()
    );
    assert!(t.flags(t.find(&r.join("a")).unwrap()) & flags::STALLED != 0);
    assert!(!t.info.complete);
    assert!(t.errors.iter().any(|e| e.path == r.join("a")));
}

fn mountinfo(lines: &[(u64, &str, &str)]) -> MountTable {
    let text: String = lines
        .iter()
        .enumerate()
        .map(|(i, (dev, fstype, source))| {
            format!(
                "{} 1 {}:{} / /m{i} rw - {fstype} {source} rw\n",
                i + 10,
                rustix::fs::major(*dev),
                rustix::fs::minor(*dev)
            )
        })
        .collect();
    MountTable::parse(text.as_bytes())
}

#[test]
fn other_filesystems_kernel_filesystems_and_pool_datasets() {
    let d = tree3();
    let r = d.path().to_path_buf();
    let root_dev = std::fs::metadata(&r).unwrap().dev();
    let (other, kernel, dataset) = (
        rustix::fs::makedev(0, 991),
        rustix::fs::makedev(0, 992),
        rustix::fs::makedev(0, 993),
    );
    let fs = || FaultFs {
        dev_of: HashMap::from([
            (r.join("a"), other),
            (r.join("b"), kernel),
            (r.join("c"), dataset),
        ]),
        ..FaultFs::default()
    };
    let mounts = || {
        mountinfo(&[
            (root_dev, "zfs", "tank"),
            (other, "ext4", "/dev/sdz1"),
            (kernel, "proc", "proc"),
            (dataset, "zfs", "tank/movies"),
        ])
    };
    let t = fault_scan(fs(), &r, &ScanOptions::default(), mounts());
    let a = t.find(&r.join("a")).unwrap();
    let b = t.find(&r.join("b")).unwrap();
    let c = t.find(&r.join("c")).unwrap();
    assert!(t.flags(a) & flags::OTHER_FS != 0);
    assert!(t.flags(b) & flags::KERNEL_FS != 0);
    assert_eq!((t.items(a), t.items(b)), (0, 0), "not entered");
    assert_eq!(
        t.items(c),
        3,
        "a dataset of the same pool is the same filesystem"
    );
    assert_eq!(t.dev(c), Some(dataset), "its device is recorded for export");

    let opts = ScanOptions {
        one_filesystem: false,
        ..ScanOptions::default()
    };
    let t = fault_scan(fs(), &r, &opts, mounts());
    assert_eq!(
        t.items(t.find(&r.join("a")).unwrap()),
        3,
        "crossed when asked"
    );
    let b = t.find(&r.join("b")).unwrap();
    assert!(
        t.flags(b) & flags::KERNEL_FS != 0,
        "kernel filesystems never"
    );
}

#[test]
fn cancelling_from_progress_stops_the_scan() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..300 {
        write(&d.path().join(format!("d{i}/f")), 1);
    }
    let fs = FaultFs {
        hangs: (0..300)
            .map(|i| (d.path().join(format!("d{i}")), Duration::from_millis(20)))
            .collect(),
        ..FaultFs::default()
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let start = Instant::now();
    let t = scan(
        Arc::new(fs),
        d.path(),
        &ScanOptions {
            threads: 2,
            ..ScanOptions::default()
        },
        MountTable::default(),
        &cancel,
        move |_, p| {
            if p.elapsed > Duration::from_millis(200) {
                c.store(true, Ordering::Relaxed);
            }
        },
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(t.info.cancelled);
    let unread = t
        .children(ROOT)
        .filter(|&n| t.flags(n) & flags::INCOMPLETE != 0)
        .count();
    assert!(unread > 0, "folders not read are marked");
    let read = t.children(ROOT).filter(|&n| t.items(n) == 1).count();
    assert!(read > 0 && read < 300);
}
