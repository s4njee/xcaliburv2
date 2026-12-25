//! BAK-7: what is not content reaches the manifest.

mod common;

use common::*;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use xb_core::backup::Warning;
use xb_core::dedup::MemoryIndex;
use xb_core::files_cache::{FilesCache, Mode};
use xb_format::snapshot::{Entry, EntryType};

fn find<'a>(entries: &'a [Entry], path: &str) -> &'a Entry {
    entries
        .iter()
        .find(|entry| entry.path.0 == Path::new(path))
        .unwrap_or_else(|| panic!("{path} is missing"))
}

fn set_xattr(path: &Path, name: &str, value: &str) {
    rustix::fs::setxattr(
        path,
        name,
        value.as_bytes(),
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
}

#[test]
fn hard_links_are_one_file_with_several_names() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir_all(source.join("sub")).unwrap();
    fs::write(source.join("sub/first"), b"shared").unwrap();
    fs::hard_link(source.join("sub/first"), source.join("a")).unwrap();
    fs::hard_link(source.join("sub/first"), source.join("z")).unwrap();
    fs::write(source.join("big"), noise(3, 3 << 20)).unwrap();
    fs::hard_link(source.join("big"), source.join("sub/big2")).unwrap();
    // Its other name is not in the backup.
    fs::write(source.join("alone"), b"alone").unwrap();
    fs::hard_link(source.join("alone"), dir.path().join("outside")).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let cache = FilesCache::in_memory(Mode::default()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let mut index = MemoryIndex::default();
    for round in 0..2 {
        let ran = run(&repo, &source, &mut index, Some(&cache));
        assert!(ran.warnings.is_empty(), "{:?}", ran.warnings);
        assert_eq!(ran.counters.files, 6);
        assert_eq!(ran.counters.cache_unchanged, 3 * round);
        let entries = repo.manifest(&ran.snapshot).unwrap();
        let first = find(&entries, "a");
        assert_eq!((first.kind, first.size), (EntryType::File, 6));
        for name in ["sub/first", "z"] {
            let alias = find(&entries, name);
            assert_eq!(alias.kind, EntryType::Hardlink);
            assert_eq!(alias.target.as_ref().unwrap().0, Path::new("a"));
            assert_eq!(alias.group, first.group);
        }
        let big = find(&entries, "sub/big2");
        assert_eq!(big.target.as_ref().unwrap().0, Path::new("big"));
        assert_ne!(big.group, first.group);
        let alone = find(&entries, "alone");
        assert_eq!((alone.kind, alone.group), (EntryType::File, None));
    }
}

#[test]
fn holes_are_recorded_and_not_stored() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    let sparse = |name: &str, len: u64, data: &[(u64, u8)]| {
        let mut file = fs::File::create(source.join(name)).unwrap();
        file.set_len(len).unwrap();
        for &(at, byte) in data {
            file.seek(SeekFrom::Start(at)).unwrap();
            file.write_all(&[byte; 4096]).unwrap();
        }
        file.sync_all().unwrap();
        fs::metadata(source.join(name)).unwrap().blocks() * 512 < len
    };
    // The file system decides whether there are holes.
    let small = sparse("small", 900 << 10, &[(512 << 10, 7)]);
    let empty = sparse("empty", 700 << 10, &[]);
    let large = sparse("large", 40 << 20, &[(0, 1), (32 << 20, 2)]);
    fs::write(source.join("zeros"), vec![0; 100_000]).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    assert_matches_tree(&repo, &ran.snapshot, &source);
    let entries = repo.manifest(&ran.snapshot).unwrap();
    for (name, holes) in [("small", small), ("large", large), ("empty", empty)] {
        let entry = find(&entries, name);
        assert_eq!(entry.sparse.is_some(), holes, "{name}");
        if let Some(extents) = &entry.sparse {
            let data: u64 = extents.iter().map(|extent| extent.length).sum();
            assert!(data < entry.size / 2, "{name}: {extents:?}");
        }
    }
    if empty {
        assert_eq!(
            find(&entries, "empty").sparse.as_deref(),
            Some([].as_slice())
        );
    }
    assert!(find(&entries, "zeros").sparse.is_none());
    assert!(ran.snapshot.parts.iter().map(|part| part.size).sum::<u64>() < 4 << 20);
}

#[test]
fn attributes_follow_their_file_and_a_change_of_them_reads_no_content() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir_all(source.join("folder")).unwrap();
    let file = source.join("file");
    fs::write(&file, b"content").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o4751)).unwrap();
    set_xattr(&file, "user.note", "one");
    set_xattr(&source.join("folder"), "user.folder", "yes");
    let repo = open(&dir.path().join("repo"), small_chunks());
    let cache = FilesCache::in_memory(Mode::default()).unwrap();
    let mut index = MemoryIndex::default();
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let value = |entry: &Entry, name: &str| {
        entry
            .xattrs
            .iter()
            .find(|xattr| xattr.name.0 == Path::new(name))
            .map(|xattr| xattr.value.clone())
    };
    let ran = run(&repo, &source, &mut index, Some(&cache));
    let entries = repo.manifest(&ran.snapshot).unwrap();
    let entry = find(&entries, "file");
    assert_eq!(entry.mode, 0o4751);
    assert_eq!(value(entry, "user.note").unwrap(), "b25l");
    assert_eq!(
        value(find(&entries, "folder"), "user.folder").unwrap(),
        "eWVz"
    );
    let owner = fs::metadata(&file).unwrap().uid();
    // Not every user has a name, for example in a container.
    let user = nix::unistd::User::from_uid(owner.into()).unwrap();
    let name = user.map(|user| PathBuf::from(user.name));
    assert_eq!(entry.uname.as_ref().map(|name| name.0.clone()), name);

    // From the cache, and then after a change of the attribute alone.
    let ran = run(&repo, &source, &mut index, Some(&cache));
    assert_eq!(ran.counters.cache_unchanged, 1);
    let entries = repo.manifest(&ran.snapshot).unwrap();
    assert_eq!(value(find(&entries, "file"), "user.note").unwrap(), "b25l");
    set_xattr(&file, "user.note", "two");
    let mut spec = spec(&source);
    spec.numeric_ids = true;
    let ran = run_spec(&repo, &spec, &mut index, Some(&cache));
    assert_eq!(ran.counters.cache_metadata_only, 1);
    assert_eq!(ran.counters.new_bytes, 0);
    let entries = repo.manifest(&ran.snapshot).unwrap();
    let entry = find(&entries, "file");
    assert_eq!(value(entry, "user.note").unwrap(), "dHdv");
    assert_eq!((&entry.uname, &entry.gname), (&None, &None));
}

#[test]
fn fifos_are_kept_and_sockets_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    let made = Command::new("mkfifo").arg(source.join("pipe")).status();
    assert!(made.unwrap().success());
    let _socket = std::os::unix::net::UnixListener::bind(source.join("socket")).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let entries = repo.manifest(&ran.snapshot).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(find(&entries, "pipe").kind, EntryType::Fifo);
    let [warning @ Warning::Skipped { .. }] = ran.warnings.as_slice() else {
        panic!("{:?}", ran.warnings);
    };
    assert!(!warning.is_failure());
}

#[test]
fn a_dry_run_counts_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a"), noise(1, 3 << 20)).unwrap();
    fs::write(source.join("b"), b"small").unwrap();
    fs::write(source.join("c"), b"small").unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let mut spec = spec(&source);
    spec.dry_run = true;
    let report = xb_core::backup::backup(
        &repo,
        &spec,
        &xb_core::scan::InterimScanner,
        None,
        &mut MemoryIndex::default(),
        &mut xb_core::job::Silent,
        &mut || Ok(()),
    )
    .unwrap();
    assert!(report.snapshot.is_none());
    assert_eq!(report.counters.new_bytes, (3 << 20) + 5);
    assert!(repo.snapshots().unwrap().is_empty());
    assert!(!dir.path().join("repo/parts").exists());
}
