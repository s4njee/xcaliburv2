use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use xs_scan::{Batch, Entry, Filter, Kind, Options, Scan, Symlinks};

/// Every batch, in the order it came.
fn batches(root: &Path, options: Options) -> Vec<Batch> {
    let mut all = Vec::new();
    let end = Scan::new(root, options).unwrap().run(|batch| {
        all.push(batch);
        ControlFlow::Continue(())
    });
    assert_eq!(end, ControlFlow::Continue(()));
    all
}

/// Paths below the root, and what is there.
fn found(root: &Path, options: Options) -> BTreeMap<String, Entry> {
    let mut all = BTreeMap::new();
    for batch in batches(root, options) {
        assert!(batch.failures.is_empty(), "{:?}", batch.failures);
        for entry in batch.entries {
            let path = batch.directory.join(&entry.name);
            let below = path.strip_prefix(root).unwrap().to_str().unwrap().to_owned();
            assert!(all.insert(below, entry).is_none(), "{path:?} came twice");
        }
    }
    all
}

fn names(root: &Path, options: Options) -> Vec<String> {
    found(root, options).into_keys().collect()
}

fn follow() -> Options {
    Options { symlinks: Symlinks::Follow, ..Options::default() }
}

fn check_against_stat(path: &Path, e: &Entry) {
    let m = fs::symlink_metadata(path).unwrap();
    assert_eq!(
        (e.mode, e.uid, e.gid, e.links, e.device, e.inode, e.size, e.allocated),
        (m.mode() & 0o7777, m.uid(), m.gid(), m.nlink(), m.dev(), m.ino(), m.len(), m.blocks() * 512),
        "{path:?}"
    );
    assert_eq!((e.modified.secs, i64::from(e.modified.nanos)), (m.mtime(), m.mtime_nsec()), "{path:?}");
    assert_eq!((e.changed.secs, i64::from(e.changed.nanos)), (m.ctime(), m.ctime_nsec()), "{path:?}");
    let kind = match () {
        _ if m.is_file() => Kind::File,
        _ if m.is_dir() => Kind::Directory,
        _ if m.is_symlink() => Kind::Symlink,
        _ => return,
    };
    assert_eq!(e.kind, kind);
}

#[test]
fn every_entry_is_described_as_stat_does() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/b/c")).unwrap();
    fs::write(root.join("a/file"), b"hello").unwrap();
    fs::write(root.join("a/empty"), b"").unwrap();
    fs::set_permissions(root.join("a/file"), fs::Permissions::from_mode(0o4750)).unwrap();
    fs::hard_link(root.join("a/file"), root.join("a/b/again")).unwrap();
    fs::File::create(root.join("a/b/c/holes")).unwrap().write_all_at(b"x", 5_000_000).unwrap();
    symlink("nowhere", root.join("link")).unwrap();
    symlink("a", root.join("to-a")).unwrap();
    let all = found(root, Options::default());
    let expected = ["a", "a/b", "a/b/again", "a/b/c", "a/b/c/holes", "a/empty", "a/file", "link", "to-a"];
    assert_eq!(all.keys().collect::<Vec<_>>(), expected);
    for (below, entry) in &all {
        check_against_stat(&root.join(below), entry);
        assert!(!entry.followed);
    }
    check_against_stat(root, Scan::new(root, Options::default()).unwrap().root());
}

#[test]
fn a_large_tree_is_complete_sorted_and_parents_come_first() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..40 {
        for j in 0..5 {
            let at = dir.path().join(format!("d{i}/e{j}"));
            fs::create_dir_all(&at).unwrap();
            for k in 0..5 {
                fs::write(at.join(format!("f{k}")), b"").unwrap();
            }
        }
    }
    // More than one call's worth, and names that sort differently as text.
    fs::create_dir(dir.path().join("many")).unwrap();
    for i in 0..3000 {
        fs::write(dir.path().join(format!("many/{i}")), b"").unwrap();
    }
    for threads in [1, 3, 0] {
        let all = batches(dir.path(), Options { threads, ..Options::default() });
        assert_eq!(all.len(), 1 + 40 + 200 + 1);
        assert_eq!(all.iter().map(|b| b.entries.len()).sum::<usize>(), 41 + 200 + 1000 + 3000);
        let mut named = BTreeSet::from([dir.path().to_owned()]);
        for batch in &all {
            assert!(named.contains(&batch.directory), "{:?} came before its parent", batch.directory);
            named.extend(batch.entries.iter().map(|e| batch.directory.join(&e.name)));
            assert!(batch.entries.windows(2).all(|w| w[0].name.as_bytes() < w[1].name.as_bytes()));
        }
    }
}

#[test]
fn symlinks_are_reported_or_followed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    fs::create_dir_all(root.join("in")).unwrap();
    fs::create_dir(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/file"), b"12345").unwrap();
    symlink("../out", root.join("dir")).unwrap();
    symlink("../out/file", root.join("file")).unwrap();
    symlink("nowhere", root.join("none")).unwrap();
    symlink("round", root.join("round")).unwrap();

    let all = found(&root, Options::default());
    assert_eq!(all.keys().collect::<Vec<_>>(), ["dir", "file", "in", "none", "round"]);
    assert_eq!(all["dir"].kind, Kind::Symlink);

    let all = found(&root, follow());
    assert_eq!(all.keys().collect::<Vec<_>>(), ["dir", "dir/file", "file", "in", "none", "round"]);
    assert!(all["dir"].followed && all["dir"].kind == Kind::Directory);
    assert!(all["file"].followed && all["file"].size == 5);
    assert_eq!((all["none"].kind, all["round"].kind), (Kind::Symlink, Kind::Symlink));

    // The root is a symlink too.
    let link = dir.path().join("link");
    symlink("root", &link).unwrap();
    assert_eq!(Scan::new(&link, Options::default()).unwrap().root().kind, Kind::Symlink);
    assert!(batches(&link, Options::default()).is_empty());
    assert_eq!(names(&link, follow()), names(&root, follow()));
}

#[test]
fn a_link_back_to_a_parent_is_a_failure_and_the_rest_is_walked() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("a/b")).unwrap();
    symlink("../..", dir.path().join("a/b/up")).unwrap();
    fs::write(dir.path().join("a/b/z"), b"").unwrap();
    let all = batches(dir.path(), follow());
    let failures: Vec<_> = all.iter().flat_map(|b| &b.failures).collect();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].path, dir.path().join("a/b/up"));
    assert_eq!(failures[0].error.raw_os_error(), Some(libc::ELOOP));
    assert!(all.iter().any(|b| b.entries.iter().any(|e| e.name == "z")));
}

#[test]
fn another_file_system_is_reported_and_entered_only_when_asked() {
    #[derive(Debug)]
    struct OnlyDev;
    impl Filter for OnlyDev {
        fn names(&self, directory: &Path, names: &mut Vec<OsString>) {
            if directory == Path::new("/") {
                names.retain(|n| n == "dev");
            }
        }
        fn enter(&self, directory: &Path, _: &Entry) -> bool {
            directory == Path::new("/")
        }
    }
    if fs::metadata("/").unwrap().dev() == fs::metadata("/dev").unwrap().dev() {
        return;
    }
    let options = Options { filter: Some(Arc::new(OnlyDev)), ..Options::default() };
    let all = found(Path::new("/"), options.clone());
    assert!(all["dev/null"].kind == Kind::CharDevice);
    assert_eq!(all["dev/null"].special, fs::metadata("/dev/null").unwrap().rdev());
    assert_eq!(names(Path::new("/"), Options { one_file_system: true, ..options }), ["dev"]);
}

#[test]
fn a_filter_leaves_names_entries_and_directories_out() {
    #[derive(Debug)]
    struct Some_;
    impl Filter for Some_ {
        fn names(&self, _: &Path, names: &mut Vec<OsString>) {
            assert!(names.windows(2).all(|w| w[0] < w[1]));
            names.retain(|n| n != "name");
        }
        fn keep(&self, _: &Path, entry: &Entry) -> bool {
            entry.size != 7 || entry.kind != Kind::File
        }
        fn enter(&self, directory: &Path, entry: &Entry) -> bool {
            assert!(directory.join(&entry.name).is_dir());
            entry.name != "closed"
        }
    }
    let dir = tempfile::tempdir().unwrap();
    for sub in ["name", "closed", "open"] {
        fs::create_dir(dir.path().join(sub)).unwrap();
        fs::write(dir.path().join(sub).join("file"), b"").unwrap();
    }
    fs::write(dir.path().join("open/seven"), b"1234567").unwrap();
    fs::write(dir.path().join("open/name"), b"").unwrap();
    let options = Options { filter: Some(Arc::new(Some_)), ..Options::default() };
    assert_eq!(names(dir.path(), options), ["closed", "open", "open/file"]);
}

#[test]
fn an_unreadable_directory_is_a_failure_and_the_rest_is_walked() {
    let dir = tempfile::tempdir().unwrap();
    let shut = dir.path().join("shut");
    fs::create_dir(&shut).unwrap();
    fs::write(dir.path().join("z"), b"").unwrap();
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
    // Root may read it all the same.
    let readable = fs::read_dir(&shut).is_ok();
    let all = batches(dir.path(), Options::default());
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(all[0].entries.len(), 2);
    let failed: Vec<PathBuf> = all.iter().flat_map(|b| &b.failures).map(|f| f.path.clone()).collect();
    assert_eq!(failed, if readable { vec![] } else { vec![shut] });

    let missing = Scan::new(dir.path().join("missing"), Options::default()).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn a_caller_that_has_enough_ends_the_walk() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..500 {
        fs::create_dir(dir.path().join(i.to_string())).unwrap();
    }
    let mut seen = 0;
    let end = Scan::new(dir.path(), Options::default()).unwrap().run(|_| {
        seen += 1;
        if seen == 3 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!((seen, end), (3, ControlFlow::Break(())));
}

#[test]
fn a_filter_that_panics_does_not_hang_the_walk() {
    #[derive(Debug)]
    struct Broken;
    impl Filter for Broken {
        fn keep(&self, _: &Path, entry: &Entry) -> bool {
            assert!(entry.name != "bad");
            true
        }
    }
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("a/bad")).unwrap();
    let options = Options { filter: Some(Arc::new(Broken)), ..Options::default() };
    let scan = Scan::new(dir.path(), options).unwrap();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scan.run(|_| ControlFlow::Continue(()))));
    assert!(ran.is_err());
}

/// Linux keeps any bytes in a name; macOS refuses those that are not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let name = std::ffi::OsStr::from_bytes(b"a\xff\xfe");
    fs::write(dir.path().join(name), b"").unwrap();
    assert_eq!(batches(dir.path(), Options::default())[0].entries[0].name, name);
}
