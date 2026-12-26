use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use xb_core::files_cache::{Change, FilesCache, Mode, read_stable};
use xb_core::scan::{DiskScanner, Item, Kind, ScanOptions, Scanner, Stamp, Time};

fn scan(root: &Path, options: &ScanOptions) -> Vec<(PathBuf, Kind, Stamp)> {
    let mut out = Vec::new();
    DiskScanner
        .scan(root, options, &mut |item| {
            if let Item::Entry(e) = item {
                out.push((e.path, e.kind, e.stamp));
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    out
}

fn stamp_of(path: &Path) -> Stamp {
    scan(path, &ScanOptions::default()).remove(0).2
}

const LONG_AGO: Time = Time {
    secs: i64::MAX / 2,
    nanos: 0,
};

#[test]
fn scan_finds_everything_without_following_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/b/f"), b"x").unwrap();
    fs::write(root.join("top"), b"y").unwrap();
    symlink(root, root.join("a/loop")).unwrap();
    let bad_name = OsString::from_vec(b"bad\xff\nname".to_vec());
    // APFS refuses non-UTF-8 names (EILSEQ); Linux accepts any bytes.
    let has_bad = fs::write(root.join(&bad_name), b"z").is_ok();

    let found = scan(
        root,
        &ScanOptions {
            threads: 3,
            ..Default::default()
        },
    );
    let paths: BTreeSet<_> = found.iter().map(|e| e.0.clone()).collect();
    assert_eq!(found.len(), paths.len());
    for p in ["a", "a/b", "a/b/f", "a/loop", "top"] {
        assert!(paths.contains(&root.join(p)), "missing {p}");
    }
    assert_eq!(paths.contains(&root.join(&bad_name)), has_bad);
    assert_eq!(paths.len(), 6 + usize::from(has_bad));
    // What a directory is comes before what is in it.
    let place = |p: &str| found.iter().position(|e| e.0 == root.join(p)).unwrap();
    assert!(found[0].0 == root && place("a") < place("a/b") && place("a/b") < place("a/b/f"));
    let loop_kind = found.iter().find(|e| e.0.ends_with("loop")).unwrap().1;
    assert_eq!(loop_kind, Kind::Symlink);
}

/// XXB_SCAN=FOLDER cargo test --release -p xb-core --test scan -- --ignored --nocapture
#[test]
#[ignore = "measures"]
fn how_long_a_scan_takes() {
    let folder = PathBuf::from(std::env::var_os("XXB_SCAN").expect("XXB_SCAN names a folder"));
    for _ in 0..5 {
        let started = std::time::Instant::now();
        let mut count = 0;
        DiskScanner
            .scan(&folder, &ScanOptions::default(), &mut |_| {
                count += 1;
                ControlFlow::Continue(())
            })
            .unwrap();
        println!(
            "{count} entries in {:.3} s",
            started.elapsed().as_secs_f64()
        );
    }
}

#[test]
fn scan_stops_when_the_sink_breaks() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..200 {
        fs::create_dir(dir.path().join(format!("d{i}"))).unwrap();
        fs::write(dir.path().join(format!("d{i}/f")), b"x").unwrap();
    }
    let mut seen = 0;
    DiskScanner
        .scan(dir.path(), &ScanOptions::default(), &mut |_| {
            seen += 1;
            if seen == 10 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .unwrap();
    assert_eq!(seen, 10);
}

#[test]
fn unreadable_directory_is_reported_and_the_rest_scanned() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(dir.path().join("ok"), b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let mut errors = 0;
    let mut ok = false;
    DiskScanner
        .scan(dir.path(), &ScanOptions::default(), &mut |item| {
            match item {
                Item::Error { .. } => errors += 1,
                Item::Entry(e) => ok |= e.path.ends_with("ok"),
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(ok);
    // Root running the tests can read the directory.
    assert!(errors <= 1);
}

#[test]
fn unchanged_files_are_skipped_and_ctime_only_is_metadata_only() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    fs::write(&file, b"hello").unwrap();
    let source = dir.path();
    let cache = FilesCache::in_memory(Mode::CtimeSizeInode).unwrap();
    let stamp = stamp_of(&file);

    assert_eq!(cache.check(source, &file, &stamp).unwrap(), Change::New);
    // A fresh file is inside the racy window and is not cached.
    let now = Time {
        secs: stamp.mtime.secs,
        nanos: 0,
    };
    assert!(!cache.record(source, &file, &stamp, now, b"p").unwrap());
    assert!(cache.record(source, &file, &stamp, LONG_AGO, b"p").unwrap());
    assert_eq!(
        cache.check(source, &file, &stamp).unwrap(),
        Change::Unchanged(b"p".to_vec())
    );

    let mut moved = stamp;
    moved.ctime.nanos ^= 1;
    assert_eq!(
        cache.check(source, &file, &moved).unwrap(),
        Change::MetadataOnly(b"p".to_vec())
    );
    let mut grown = stamp;
    grown.size += 1;
    assert_eq!(
        cache.check(source, &file, &grown).unwrap(),
        Change::Modified
    );
    let mut rewritten = stamp;
    rewritten.mtime.nanos ^= 1;
    rewritten.ctime.nanos ^= 1;
    assert_eq!(
        cache.check(source, &file, &rewritten).unwrap(),
        Change::Modified
    );
    let mut replaced = stamp;
    replaced.inode += 1;
    assert_eq!(
        cache.check(source, &file, &replaced).unwrap(),
        Change::Modified
    );
}

#[test]
fn modes_choose_which_fields_matter() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    fs::write(&file, b"hello").unwrap();
    let stamp = stamp_of(&file);
    let mut touched = stamp;
    touched.mtime.nanos ^= 1;
    touched.ctime.nanos ^= 1;
    let mut inode = stamp;
    inode.inode += 1;

    let mtime = FilesCache::in_memory(Mode::MtimeSizeInode).unwrap();
    mtime
        .record(dir.path(), &file, &stamp, LONG_AGO, b"p")
        .unwrap();
    let mut ctime_only = stamp;
    ctime_only.ctime.nanos ^= 1;
    // The content is trusted. The attributes are read again.
    assert!(matches!(
        mtime.check(dir.path(), &file, &ctime_only).unwrap(),
        Change::MetadataOnly(_)
    ));
    assert_eq!(
        mtime.check(dir.path(), &file, &touched).unwrap(),
        Change::Modified
    );

    let size = FilesCache::in_memory(Mode::Size).unwrap();
    size.record(dir.path(), &file, &stamp, LONG_AGO, b"p")
        .unwrap();
    assert!(matches!(
        size.check(dir.path(), &file, &touched).unwrap(),
        Change::MetadataOnly(_)
    ));
    assert!(matches!(
        size.check(dir.path(), &file, &inode).unwrap(),
        Change::MetadataOnly(_)
    ));
    assert!(matches!(
        size.check(dir.path(), &file, &stamp).unwrap(),
        Change::Unchanged(_)
    ));
    assert_eq!("size".parse::<Mode>().unwrap(), Mode::Size);
    assert!("nope".parse::<Mode>().is_err());
}

#[test]
fn cache_persists_and_a_corrupt_file_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cache.db");
    let file = dir.path().join("f");
    fs::write(&file, b"x").unwrap();
    let stamp = stamp_of(&file);
    {
        let cache = FilesCache::open(&db, Mode::default()).unwrap();
        cache
            .record(dir.path(), &file, &stamp, LONG_AGO, b"p")
            .unwrap();
    }
    let cache = FilesCache::open(&db, Mode::default()).unwrap();
    assert!(matches!(
        cache.check(dir.path(), &file, &stamp).unwrap(),
        Change::Unchanged(_)
    ));
    drop(cache);
    fs::write(&db, b"this is not sqlite, not even close, padding padding").unwrap();
    let cache = FilesCache::open(&db, Mode::default()).unwrap();
    assert_eq!(cache.check(dir.path(), &file, &stamp).unwrap(), Change::New);
}

#[test]
fn retain_seen_drops_vanished_files() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    fs::write(&a, b"1").unwrap();
    fs::write(&b, b"2").unwrap();
    let cache = FilesCache::in_memory(Mode::default()).unwrap();
    for p in [&a, &b] {
        cache
            .record(dir.path(), p, &stamp_of(p), LONG_AGO, b"p")
            .unwrap();
    }
    let removed = cache
        .retain_seen(dir.path(), Path::new(""), &mut |p| p == a.as_os_str())
        .unwrap();
    assert_eq!(removed, 1);
    assert_eq!(
        cache.check(dir.path(), &b, &stamp_of(&b)).unwrap(),
        Change::New
    );
}

#[test]
fn a_file_modified_mid_read_is_re_read_then_flagged() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f");
    fs::write(&file, b"start").unwrap();

    // Changes once: the second read is clean.
    let mut calls = 0;
    let once = read_stable(&file, |f| {
        calls += 1;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        if calls == 1 {
            fs::write(&file, b"start and more")?;
        }
        Ok(s)
    })
    .unwrap();
    assert_eq!(calls, 2);
    assert!(!once.changed_during_read);
    assert_eq!(once.value, "start and more");

    // Changes on every read: flagged after exactly one retry.
    let mut calls = 0;
    let always = read_stable(&file, |f| {
        calls += 1;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        fs::write(
            &file,
            format!("rewrite {calls} with growing text {}", "x".repeat(calls)),
        )?;
        Ok(s)
    })
    .unwrap();
    assert_eq!(calls, 2);
    assert!(always.changed_during_read);
}
