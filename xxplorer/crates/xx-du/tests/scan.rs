//! The scanner against real temporary trees and against injected faults (plan-ncdu.md §3.7).
#![cfg(unix)]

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

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

#[test]
fn totals_match_a_plain_walk_and_hard_links_count_once() {
    let d = tempdir();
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
    let d = tempdir();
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
    let d = tempdir();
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
    let d = tempdir();
    let r = d.path();
    #[cfg(target_os = "linux")]
    let odd = OsStr::from_bytes(b"bad\xff\xfename");
    #[cfg(target_os = "macos")]
    let odd = OsStr::new("e\u{301}tage");
    let nl = OsStr::from_bytes(b"new\nline");
    let long = "l".repeat(255);
    write(&r.join(odd).join("in"), 1);
    write(&r.join(nl), 1);
    write(&r.join(&long), 1);
    let t = run(r, &ScanOptions::default());
    let n = t.find(&r.join(odd)).unwrap();
    assert_eq!(t.name(n), odd.as_bytes());
    assert_eq!(t.path(n), r.join(odd));
    assert!(t.find(&r.join(odd).join("in")).is_some());
    assert!(t.find(&r.join(nl)).is_some());
    assert_eq!(t.name(t.find(&r.join(&long)).unwrap()).len(), 255);
}

#[test]
fn a_folder_of_100k_entries() {
    let d = tempdir();
    let big = d.path().join("big");
    std::fs::create_dir(&big).unwrap();
    for i in 0..100_000 {
        std::fs::File::create(big.join(format!("f{i}"))).unwrap();
    }
    let t = run(d.path(), &ScanOptions::default());
    assert_eq!(t.items(t.find(&big).unwrap()), 100_000);
}

#[test]
fn deep_directory_tree() {
    let d = tempdir();
    let mut p = d.path().to_path_buf();
    let depth = if cfg!(target_os = "macos") { 400 } else { 1100 };
    for _ in 0..depth {
        p.push("d");
    }
    std::fs::create_dir_all(&p).unwrap();
    write(&p.join("leaf"), 9);
    let t = run(d.path(), &ScanOptions::default());
    assert_eq!(t.items(ROOT), depth + 1);
    assert_eq!(
        t.size(t.find(&p.join("leaf")).unwrap(), SizeMode::Apparent),
        9
    );
}

/// Each system's own separators, and on Windows any case.
#[test]
fn a_whole_path_is_skipped() {
    let d = tempdir();
    let r = d.path();
    write(&r.join("a/skip/huge"), 50_000);
    write(&r.join("b/skip/kept"), 10);
    let path = r.join("a").join("skip").to_str().unwrap().to_owned();
    let mut patterns = vec![path.clone()];
    if cfg!(windows) {
        patterns.extend([path.to_uppercase(), path.replace('\\', "/")]);
    }
    for pattern in patterns {
        let opts = ScanOptions {
            exclude: vec![pattern.clone()],
            ..ScanOptions::default()
        };
        let t = run(r, &opts);
        let skipped = |name: &str| {
            let id = t.find(&r.join(name)).unwrap();
            t.flags(id) & flags::EXCLUDED != 0
        };
        assert!(skipped("a/skip"), "{pattern}");
        assert!(!skipped("b/skip"), "{pattern}");
    }
}

#[test]
fn sparse_hidden_excluded_and_build_folders() {
    let d = tempdir();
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
    let d = tempdir();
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
    let d = tempdir();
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
    let d = tempdir();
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
    let d = tempdir();
    let r = d.path();
    write(&r.join("a/b/c.bin"), 10_000);
    write(&r.join("a/d.txt"), 5);
    write(&r.join("e.mkv"), 300_000);
    std::fs::hard_link(r.join("e.mkv"), r.join("a/e-link.mkv")).unwrap();
    std::os::unix::fs::symlink("../e.mkv", r.join("a/sym")).unwrap();
    #[cfg(target_os = "linux")]
    write(&r.join(OsStr::from_bytes(b"bad\xffname")), 3);
    #[cfg(target_os = "macos")]
    write(&r.join("中文文件"), 3);
    // Outside the scanned folder, or ncdu lists its own output.
    let out_dir = tempdir();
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
    let d = tempdir();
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
                rustix::fs::major(*dev as _),
                rustix::fs::minor(*dev as _)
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
    let fixture_dev = |minor| {
        let dev = rustix::fs::makedev(0, minor);
        #[cfg(target_os = "linux")]
        return dev;
        #[cfg(target_os = "macos")]
        u64::from(dev as u32)
    };
    let (other, kernel, dataset) = (fixture_dev(991), fixture_dev(992), fixture_dev(993));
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
    let d = tempdir();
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

/// MAC-D8: whole clones count once, a changed clone counts what it changed, a dataless iCloud
/// file is marked, and a folder macOS firmlinks to `/` isn't counted again.
#[test]
fn apfs_clones_dataless_files_and_firmlinks_count_once() {
    use xx_du::fs::{CloneInfo, SF_DATALESS};
    let d = tempdir();
    let r = d.path().to_path_buf();
    let mib = 1024 * 1024;
    for name in ["a", "b", "c", "own"] {
        write(&r.join("clones").join(name), 2 * mib);
    }
    write(&r.join("cloud/evicted"), 10);
    write(&r.join("Users/me/f"), 3000);
    write(&r.join("System/Volumes/Data/Users/me/f"), 3000);
    write(&r.join("System/Volumes/Data/private/g"), 3000);
    let allocated = |p: &str| std::fs::metadata(r.join(p)).unwrap().blocks() * 512;
    let whole = allocated("clones/a");
    let fs = FaultFs {
        clones: HashMap::from([
            (
                r.join("clones/a"),
                CloneInfo {
                    id: 16,
                    refcnt: 2,
                    private: 0,
                },
            ),
            (
                r.join("clones/b"),
                CloneInfo {
                    id: 16,
                    refcnt: 2,
                    private: 0,
                },
            ),
            (
                r.join("clones/c"),
                CloneInfo {
                    id: 19,
                    refcnt: 1,
                    private: 4096,
                },
            ),
        ]),
        bsd_flags: HashMap::from([(r.join("cloud/evicted"), SF_DATALESS)]),
        ..FaultFs::default()
    };
    let opts = ScanOptions {
        firmlinked: vec![r.join("System/Volumes/Data/Users")],
        ..ScanOptions::default()
    };
    let t = fault_scan(fs, &r, &opts, MountTable::default());
    let id = |p: &str| t.find(&r.join(p)).unwrap();
    let size = |p: &str| t.size(id(p), SizeMode::Allocated);
    // a and b: the first found counts the whole file, the other nothing.
    assert_eq!(size("clones/a") + size("clones/b"), whole);
    assert_eq!(size("clones/c"), 4096);
    assert_eq!(size("clones/own"), whole, "not a clone: counted as is");
    assert_eq!(size("clones"), 2 * whole + 4096 + allocated("clones"));
    assert!(t.flags(id("clones/c")) & flags::CLONE != 0);
    assert!(t.flags(id("clones/own")) & flags::CLONE == 0);
    assert!(t.flags(id("cloud/evicted")) & flags::DATALESS != 0);
    let users = id("System/Volumes/Data/Users");
    assert!(t.flags(users) & flags::FIRMLINKED != 0);
    assert_eq!(t.size(users, SizeMode::Allocated), 0);
    assert!(t.find(&r.join("System/Volumes/Data/Users/me/f")).is_none());
    assert!(t.find(&r.join("System/Volumes/Data/private/g")).is_some());
    assert!(t.find(&r.join("Users/me/f")).is_some());
    assert_eq!(
        xx_du::firmlinked("/Users\tUsers\n/usr/local\tusr/local\n"),
        [
            Path::new("/System/Volumes/Data/Users"),
            Path::new("/System/Volumes/Data/usr/local")
        ]
    );
}

/// MAC-D8's measure: a whole Mac volume (`XX_DU_ROOT`, `/` by default) against what its APFS
/// container says is used. Prints the totals; the difference is for the Disk Usage view to
/// explain. `cargo test --release -p xx-du --test scan a_whole_mac_volume -- --ignored
/// --nocapture`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "scans a whole volume"]
fn a_whole_mac_volume() {
    let root = std::env::var_os("XX_DU_ROOT").unwrap_or_else(|| "/".into());
    let started = Instant::now();
    let t = run(Path::new(&root), &ScanOptions::default());
    let mut counts = [0u64; 4];
    for id in 0..t.len() as u32 {
        let f = t.flags(id);
        for (i, flag) in [
            flags::CLONE,
            flags::DATALESS,
            flags::FIRMLINKED,
            flags::OTHER_FS,
        ]
        .into_iter()
        .enumerate()
        {
            if f & flag != 0 {
                counts[i] += 1;
            }
        }
    }
    let info = std::process::Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist"])
        .arg(&root)
        .output()
        .unwrap();
    let info = plist_number(&info.stdout, "APFSContainerSize")
        .zip(plist_number(&info.stdout, "APFSContainerFree"));
    eprintln!(
        "{:?}: {} items, {} errors, allocated {}, apparent {}, in {:?}; clones {}, dataless {}, \
         firmlinked {}, other fs {}; container used {:?}",
        root,
        t.len(),
        t.info.errors,
        t.size(ROOT, SizeMode::Allocated),
        t.size(ROOT, SizeMode::Apparent),
        started.elapsed(),
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        info.map(|(size, free)| size - free),
    );
    for (i, e) in t.errors.iter().take(15).enumerate() {
        eprintln!("error {i}: {} {}", e.path.display(), e.message);
    }
}

/// An integer value from an XML plist, by key (enough for `diskutil info -plist`).
#[cfg(target_os = "macos")]
fn plist_number(xml: &[u8], key: &str) -> Option<u64> {
    let text = String::from_utf8_lossy(xml);
    let after = text.split(&format!("<key>{key}</key>")).nth(1)?;
    let value = after
        .split("<integer>")
        .nth(1)?
        .split("</integer>")
        .next()?;
    value.trim().parse().ok()
}

/// MAC-D8 on a real APFS volume (a disk image this test makes): with whole and changed clones,
/// the scan's total is within 2 % of what the volume says is used.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "attaches a disk image it makes"]
fn apfs_clones_on_a_real_volume() {
    use std::process::Command;
    let d = tempdir();
    let image = d.path().join("clones.sparseimage");
    let ok = Command::new("/usr/bin/hdiutil")
        .args([
            "create", "-quiet", "-size", "1g", "-type", "SPARSE", "-fs", "APFS",
        ])
        .args(["-volname", "XXDUCLONES"])
        .arg(&image)
        .status()
        .unwrap();
    assert!(ok.success());
    let out = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-plist"])
        .arg(&image)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mount = text
        .split("<string>")
        .filter_map(|s| s.split("</string>").next())
        .find(|s| s.starts_with("/Volumes/"))
        .unwrap()
        .to_owned();
    struct Detach(String);
    impl Drop for Detach {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/usr/bin/hdiutil")
                .args(["detach", "-force", &self.0])
                .output();
        }
    }
    let _detach = Detach(mount.clone());
    let m = Path::new(&mount);
    let empty = {
        let stat = rustix::fs::statfs(m).unwrap();
        (stat.f_blocks - stat.f_bfree) * u64::from(stat.f_bsize)
    };
    eprintln!("empty volume uses {empty}");
    let random = |path: &Path, mib: usize| {
        let mut bytes = vec![0u8; mib * 1024 * 1024];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15 ^ mib as u64;
        for b in &mut bytes {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
        std::fs::write(path, bytes).unwrap();
    };
    random(&m.join("a"), 40);
    for copy in ["b", "c", "d"] {
        assert!(
            Command::new("/bin/cp")
                .arg("-c")
                .arg(m.join("a"))
                .arg(m.join(copy))
                .status()
                .unwrap()
                .success()
        );
    }
    // d changed after cloning: 8 MiB of its own.
    {
        use std::io::{Seek, Write};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(m.join("d"))
            .unwrap();
        f.seek(std::io::SeekFrom::Start(0)).unwrap();
        f.write_all(&vec![7u8; 8 * 1024 * 1024]).unwrap();
        f.sync_all().unwrap();
    }
    random(&m.join("own"), 10);
    let _ = Command::new("/bin/sync").status();
    let t = run(m, &ScanOptions::default());
    let counted = t.size(ROOT, SizeMode::Allocated);
    let stat = rustix::fs::statfs(m).unwrap();
    let used = (stat.f_blocks - stat.f_bfree) * u64::from(stat.f_bsize);
    let flagged = ["a", "b", "c", "d"]
        .iter()
        .filter(|n| t.flags(t.find(&m.join(n)).unwrap()) & flags::CLONE != 0)
        .count();
    eprintln!("counted {counted}, volume used {used} ({empty} empty), clones flagged {flagged}");
    assert_eq!(
        flagged, 3,
        "one of a, b, c counts the shared blocks; the others and d don't"
    );
    let mib = 1024 * 1024;
    assert!(counted >= 58 * mib && counted < 60 * mib, "{counted}");
    // A new volume's own metadata (3.2 MiB measured) isn't in any file: compare what the
    // files added. Measured: 4 KiB apart.
    let added = used - empty;
    let off = (counted as f64 - added as f64).abs() / added as f64;
    assert!(
        off < 0.02,
        "counted {counted} vs added {added}: {:.1} %",
        off * 100.
    );
}
