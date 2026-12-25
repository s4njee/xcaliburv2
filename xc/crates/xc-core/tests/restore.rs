//! Restoring members one at a time.
#![allow(
    clippy::single_range_in_vec_init,
    clippy::reversed_empty_ranges,
    reason = "lists of the places with data"
)]

use std::fs;
use std::io::{self, Cursor, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use xc_core::archive::Format;
use xc_core::codec::Filter;
use xc_core::job::{self, Create, Extract, Limitation, Request};
use xc_core::progress::Progress;
use xc_core::questions::{Answer, OnConflict, Resolution, Scope};
use xc_core::restore::{Owner, Permissions, RestoreOutcome, RestorePolicy, Restorer};
use xc_core::stream::meta::{Keep, MemberKind, MemberMeta, Timestamp};
use xc_core::stream::tar::MemberReader;
use xc_core::{ErrorKind, Result};

fn file(size: usize) -> MemberMeta {
    let mut meta = MemberMeta::new("stored/name", MemberKind::File);
    meta.size = size as u64;
    meta
}

fn put(restorer: &mut Restorer<'_>, path: &str, text: &str) -> Result<RestoreOutcome> {
    restorer.restore(&file(text.len()), path, &mut text.as_bytes())
}

fn with(conflicts: OnConflict) -> RestorePolicy {
    let mut policy = RestorePolicy::default();
    policy.conflicts = conflicts;
    policy
}

/// What a test compares about each file: everything but where its data is on the disk.
fn describe(root: &Path, at: &Path, all: &mut Vec<String>) {
    let mut names: Vec<_> = fs::read_dir(root.join(at))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    for name in names {
        let path = at.join(&name);
        let disk = root.join(&path);
        let meta = fs::symlink_metadata(&disk).unwrap();
        let contents = if meta.is_file() {
            blake3::hash(&fs::read(&disk).unwrap()).to_string()
        } else {
            String::new()
        };
        let target = fs::read_link(&disk).unwrap_or_default();
        let attributes: Vec<_> = xattr::list(&disk)
            .into_iter()
            .flatten()
            .filter(|name| name.as_bytes().starts_with(b"user."))
            .map(|name| (name.clone(), xattr::get(&disk, &name).unwrap()))
            .collect();
        all.push(format!(
            "{} {:o} {} {}.{} {} {contents} {target:?} {attributes:?}",
            path.display(),
            meta.mode(),
            if meta.is_dir() { 0 } else { meta.len() },
            meta.mtime(),
            meta.mtime_nsec(),
            if meta.is_dir() { 0 } else { meta.nlink() },
        ));
        if meta.is_dir() {
            describe(root, &path, all);
        }
    }
}

/// Like the job, but in a mixed order.
#[test]
fn members_in_any_order_give_what_extraction_does() {
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("t");
    fs::create_dir_all(source.join("a/deep/er")).unwrap();
    fs::create_dir(source.join("empty")).unwrap();
    fs::write(source.join("a/one"), "one").unwrap();
    fs::hard_link(source.join("a/one"), source.join("a/deep/two")).unwrap();
    fs::write(source.join("a/deep/er/run"), "#!").unwrap();
    fs::write(source.join("zero"), "").unwrap();
    symlink("one", source.join("a/link")).unwrap();
    symlink("../empty", source.join("a/up")).unwrap();
    let holes = fs::File::create(source.join("holes")).unwrap();
    holes.set_len(3 << 20).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&holes, b"data", 1 << 20).unwrap();
    let _ = xattr::set(source.join("a/one"), "user.test", b"value");
    let mode = |name: &str, mode| {
        fs::set_permissions(source.join(name), fs::Permissions::from_mode(mode)).unwrap()
    };
    mode("a/deep/er/run", 0o755);
    mode("zero", 0o400);
    mode("a/deep/er", 0o500);
    mode("a/deep", 0o750);
    let archive = work.path().join("t.tar");
    let run = |request| job::run(&request, None, &Progress::default()).unwrap();
    run(Request::Create(Create {
        archive: archive.clone(),
        sources: vec![source.clone()],
        format: Some(Format::Tar(Filter::None)),
        level: None,
        overwrite: false,
    }));
    let extracted = work.path().join("extracted");
    run(Request::Extract(Extract {
        archive: archive.clone(),
        destination: extracted.clone(),
        conflicts: OnConflict::Fail,
        strip_components: 0,
        members: vec![],
        keep_going: false,
        limits: Default::default(),
    }));

    let tar = fs::read(&archive).unwrap();
    let (mut offsets, mut at) = (Vec::new(), 0);
    while let Some((_, reader)) = MemberReader::next(Cursor::new(&tar), at).unwrap() {
        offsets.push(at);
        at = reader.end();
    }
    assert!(offsets.len() > 10);
    let mut expected = Vec::new();
    // The folders above it aren't in the archive.
    let top = archive_name(&tar, "t");
    describe(&extracted.join(&top), Path::new(""), &mut expected);
    for step in [1, 3, 7] {
        let mut order: Vec<_> = (0..offsets.len()).collect();
        order.sort_by_key(|n| (n * step % 5, std::cmp::Reverse(*n)));
        let to = work.path().join(format!("restored-{step}"));
        let mut restorer = Restorer::new(&to, RestorePolicy::default()).unwrap();
        for n in order {
            let (meta, mut data) = MemberReader::at(Cursor::new(&tar), offsets[n]).unwrap();
            let outcome = restorer.restore(&meta, &meta.path, &mut data).unwrap();
            assert!(
                matches!(outcome, RestoreOutcome::Restored { path, backup: None, .. } if path == meta.path)
            );
        }
        assert_eq!(restorer.finish().unwrap(), []);
        let mut found = Vec::new();
        describe(&to.join(&top), Path::new(""), &mut found);
        assert_eq!(found, expected);
        // APFS fills holes of this size itself.
        if cfg!(target_os = "linux") {
            let holes = fs::metadata(to.join(archive_name(&tar, "holes"))).unwrap();
            assert!(holes.blocks() < 1000, "{}", holes.blocks());
        }
    }
    for tree in ["t", "extracted", "restored-1", "restored-3", "restored-7"] {
        open_up(&work.path().join(tree));
    }
}

fn archive_name(tar: &[u8], end: &str) -> PathBuf {
    let mut at = 0;
    while let Some((meta, reader)) = MemberReader::next(Cursor::new(tar), at).unwrap() {
        if meta.path.ends_with(end) {
            return meta.path;
        }
        at = reader.end();
    }
    panic!("no {end}");
}

/// So that the temporary folder can be removed.
fn open_up(folder: &Path) {
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            open_up(&entry.path());
        }
    }
}

#[test]
fn conflicts_go_by_the_policy() {
    let start = |policy: RestorePolicy| {
        let work = tempfile::tempdir().unwrap();
        fs::write(work.path().join("a"), "old").unwrap();
        let restorer = Restorer::new(work.path(), policy).unwrap();
        (work, restorer)
    };
    let read =
        |work: &tempfile::TempDir, name: &str| fs::read_to_string(work.path().join(name)).unwrap();
    let path = |outcome: RestoreOutcome| match outcome {
        RestoreOutcome::Restored { path, .. } => path,
        other => panic!("{other:?}"),
    };

    let (work, mut restorer) = start(with(OnConflict::Fail));
    assert_eq!(
        put(&mut restorer, "a", "new").unwrap_err().kind(),
        &ErrorKind::Conflict
    );
    put(&mut restorer, "b", "new").unwrap();
    assert_eq!(
        (read(&work, "a"), read(&work, "b")),
        ("old".into(), "new".into())
    );

    let (work, mut restorer) = start(with(OnConflict::Replace));
    put(&mut restorer, "a", "new").unwrap();
    assert_eq!(read(&work, "a"), "new");

    let (work, mut restorer) = start(with(OnConflict::Skip));
    assert!(
        matches!(put(&mut restorer, "a", "new").unwrap(), RestoreOutcome::Kept { path, .. } if path == Path::new("a"))
    );
    assert_eq!(read(&work, "a"), "old");

    let (work, mut restorer) = start(with(OnConflict::KeepBoth));
    let kept = path(put(&mut restorer, "a", "new").unwrap());
    assert_ne!(kept, Path::new("a"));
    // Links follow the file to its new name.
    restorer.link("b", "a").unwrap();
    assert!(restorer.finish().unwrap().is_empty());
    assert_eq!(
        (read(&work, "a"), read(&work, "b")),
        ("old".into(), "new".into())
    );
    assert_eq!(fs::read(work.path().join(kept)).unwrap(), b"new");

    let (work, mut restorer) = start(with(OnConflict::Backup));
    let RestoreOutcome::Restored {
        backup: Some(backup),
        ..
    } = put(&mut restorer, "a", "new").unwrap()
    else {
        panic!()
    };
    assert_eq!(read(&work, "a"), "new");
    assert_eq!(fs::read(work.path().join(backup)).unwrap(), b"old");

    let (work, mut restorer) = start(with(OnConflict::ReplaceIfNewer));
    let mut old = file(3);
    old.modified = Some(Timestamp {
        seconds: 1,
        nanos: 0,
    });
    let outcome = restorer.restore(&old, "a", &mut &b"new"[..]).unwrap();
    assert!(matches!(outcome, RestoreOutcome::Kept { .. }));
    old.modified = Some(Timestamp {
        seconds: 4_000_000_000,
        nanos: 0,
    });
    restorer.restore(&old, "a", &mut &b"new"[..]).unwrap();
    assert_eq!(read(&work, "a"), "new");

    let (work, restorer) = start(with(OnConflict::Ask));
    let mut asked = Vec::new();
    let mut restorer = restorer.ask(|conflict| {
        asked.push(conflict.path.clone());
        let resolution = Resolution::Rename { name: "c".into() };
        Ok(Answer::Conflict {
            resolution,
            scope: Scope::Item,
        })
    });
    assert_eq!(
        path(put(&mut restorer, "a", "new").unwrap()),
        Path::new("c")
    );
    drop(restorer);
    assert_eq!(
        (read(&work, "c"), asked),
        ("new".into(), vec![PathBuf::from("a")])
    );
    let (_work, mut restorer) = start(with(OnConflict::Ask));
    assert_eq!(
        put(&mut restorer, "a", "new").unwrap_err().kind(),
        &ErrorKind::InvalidRequest
    );
}

#[test]
fn nothing_gets_out_of_the_folder() {
    let work = tempfile::tempdir().unwrap();
    let (inside, outside) = (work.path().join("in"), work.path().join("out"));
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), "secret").unwrap();
    fs::create_dir(&inside).unwrap();
    symlink(&outside, inside.join("there")).unwrap();
    let mut restorer = Restorer::new(&inside, with(OnConflict::Replace)).unwrap();
    for path in ["../x", "a/../../x", "there/x"] {
        assert!(put(&mut restorer, path, "x").is_err(), "{path}");
    }
    assert!(put(&mut restorer, "", "x").is_err());
    // As when a tar is extracted, an absolute path counts from the folder.
    if put(&mut restorer, "/abs", "x").is_ok() {
        assert!(inside.join("abs").exists() && !Path::new("/abs").exists());
    }
    for target in ["/etc", "../out", "a/../../out"] {
        let meta = MemberMeta::new("l", MemberKind::Symlink(target.into()));
        assert!(
            restorer.restore(&meta, "l", &mut io::empty()).is_err(),
            "{target}"
        );
    }
    for target in ["../out/secret", "there/secret"] {
        let linked = restorer.link("h", target);
        assert!(linked.is_err() || fs::symlink_metadata(inside.join("h")).is_err());
    }
    let _ = restorer.finish();
    assert!(!inside.join("h").exists());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(
        fs::symlink_metadata(outside.join("secret"))
            .unwrap()
            .nlink(),
        1
    );
}

/// Links that lead out come back as they were, and still nothing goes through them.
#[test]
fn links_that_lead_out_are_restored_if_the_policy_says_so() {
    let work = tempfile::tempdir().unwrap();
    let outside = work.path().join("out");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), "secret").unwrap();
    let before = fs::metadata(outside.join("secret")).unwrap();
    let mut everything = RestorePolicy::everything();
    assert!(!RestorePolicy::default().links_out && !everything.links_out);
    // Whose the files are takes root.
    everything.owner = Owner::Current;
    for (at, mut policy) in [
        with(OnConflict::Fail),
        with(OnConflict::Replace),
        with(OnConflict::Backup),
        with(OnConflict::Skip),
        everything,
    ]
    .into_iter()
    .enumerate()
    {
        policy.links_out = true;
        let inside = work.path().join(format!("in{at}"));
        let mut restorer = Restorer::new(&inside, policy).unwrap();
        let targets = [
            ("etc/abs", outside.to_str().unwrap()),
            ("etc/up", "../../out"),
            ("etc/file", "../../out/secret"),
            ("etc/new", "../../out/new"),
            ("etc/null", "/dev/null"),
        ];
        for (name, target) in targets {
            let mut meta = MemberMeta::new(name, MemberKind::Symlink(target.into()));
            meta.modified = Some(Timestamp {
                seconds: 1_000_000_000,
                nanos: 0,
            });
            meta.mode = 0o777;
            restorer.restore(&meta, name, &mut io::empty()).unwrap();
        }
        for name in ["etc/abs/x", "etc/up/x", "etc/up/secret", "etc/up/d/x"] {
            assert!(put(&mut restorer, name, "x").is_err(), "{name}");
        }
        let mut folder = MemberMeta::new("d", MemberKind::Directory);
        folder.mode = 0o700;
        assert!(
            restorer
                .restore(&folder, "etc/up/d", &mut io::empty())
                .is_err()
        );
        let through = MemberMeta::new("l", MemberKind::Symlink("/x".into()));
        assert!(
            restorer
                .restore(&through, "etc/abs/l", &mut io::empty())
                .is_err()
        );
        // A name that a link has already is the link's own, not that of the file it leads to.
        let _ = put(&mut restorer, "etc/file", "mine");
        let _ = put(&mut restorer, "etc/new", "mine");
        let _ = restorer.restore(&folder, "etc/up", &mut io::empty());
        let _ = restorer.link("hard", "etc/up/secret");
        let _ = restorer.finish();

        let link = fs::symlink_metadata(inside.join("etc/abs")).unwrap();
        assert_eq!(link.mtime(), 1_000_000_000);
        assert_eq!(fs::read_link(inside.join("etc/abs")).unwrap(), outside);
        let null = fs::read_link(inside.join("etc/null")).unwrap();
        assert_eq!(null, Path::new("/dev/null"));
        assert!(!inside.join("hard").exists());
        if policy.conflicts == OnConflict::Fail {
            for (name, target) in targets {
                assert_eq!(fs::read_link(inside.join(name)).unwrap(), Path::new(target));
            }
        }
        // Nothing outside was made, changed or linked to.
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        assert_eq!(fs::read(outside.join("secret")).unwrap(), b"secret");
        let now = fs::metadata(outside.join("secret")).unwrap();
        assert_eq!(
            (now.nlink(), now.mode(), now.ctime(), now.ctime_nsec()),
            (1, before.mode(), before.ctime(), before.ctime_nsec())
        );
    }
}

#[test]
fn contents_have_to_fit_their_description() {
    let work = tempfile::tempdir().unwrap();
    let mut restorer = Restorer::new(work.path(), with(OnConflict::Replace)).unwrap();
    put(&mut restorer, "there", "old").unwrap();
    let mut sparse = file(10);
    sparse.data = Some(vec![2..4]);
    for (meta, data) in [
        (file(3), &b"ab"[..]),
        (file(3), b"abcd"),
        (sparse.clone(), b"\0\0ab\0\0\0\0\0"),
        (sparse.clone(), b"\0\0ab\0\0\0\0\0\0\0"),
        (sparse.clone(), b"\0xab\0\0\0\0\0\0"),
    ] {
        for path in ["new", "there"] {
            let mut data = data;
            assert!(restorer.restore(&meta, path, &mut data).is_err());
        }
        assert!(!work.path().join("new").exists());
        assert_eq!(fs::read(work.path().join("there")).unwrap(), b"old");
    }
    restorer
        .restore(&sparse, "there", &mut &b"\0\0ab\0\0\0\0\0\0"[..])
        .unwrap();
    assert_eq!(
        fs::read(work.path().join("there")).unwrap(),
        b"\0\0ab\0\0\0\0\0\0"
    );
    for ranges in [vec![4..2], vec![2..4, 3..5], vec![8..11]] {
        sparse.data = Some(ranges);
        let error = restorer
            .restore(&sparse, "x", &mut io::repeat(0))
            .unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::InvalidRequest);
    }
    restorer.link("dangling", "nothing").unwrap();
    assert!(restorer.finish().is_err());
}

#[test]
fn folders_get_their_time_and_permissions_at_the_end() {
    let work = tempfile::tempdir().unwrap();
    let mut restorer = Restorer::new(work.path(), RestorePolicy::default()).unwrap();
    let mut meta = MemberMeta::new("d", MemberKind::Directory);
    meta.mode = 0o500;
    meta.modified = Some(Timestamp {
        seconds: 1_000_000,
        nanos: 5000,
    });
    restorer.restore(&meta, "d", &mut io::empty()).unwrap();
    put(&mut restorer, "d/file", "text").unwrap();
    restorer.finish().unwrap();
    let found = fs::metadata(work.path().join("d")).unwrap();
    assert_eq!(
        (found.mode() & 0o777, found.mtime(), found.mtime_nsec()),
        (0o500, 1_000_000, 5000)
    );
    open_up(&work.path().join("d"));
}

#[test]
fn pipes_and_devices_come_back() {
    let work = tempfile::tempdir().unwrap();
    let mut policy = RestorePolicy::everything();
    policy.owner = Owner::Current;
    policy.conflicts = OnConflict::Replace;
    let mut restorer = Restorer::new(work.path(), policy).unwrap();
    let mut meta = MemberMeta::new("pipe", MemberKind::Fifo);
    meta.mode = 0o642;
    meta.modified = Some(Timestamp {
        seconds: 1_000_000,
        nanos: 0,
    });
    fs::write(work.path().join("pipe"), "in the way").unwrap();
    for _ in 0..2 {
        restorer.restore(&meta, "pipe", &mut io::empty()).unwrap();
        let found = fs::symlink_metadata(work.path().join("pipe")).unwrap();
        assert!(found.file_type().is_fifo());
        assert_eq!((found.mode() & 0o7777, found.mtime()), (0o642, 1_000_000));
    }
    let device = MemberMeta::new("null", MemberKind::CharacterDevice { major: 1, minor: 3 });
    match restorer.restore(&device, "null", &mut io::empty()) {
        Ok(_) => {
            let found = fs::symlink_metadata(work.path().join("null")).unwrap();
            assert!(found.file_type().is_char_device());
            assert_eq!(found.rdev(), libc::makedev(1, 3) as u64);
        }
        Err(error) => assert_eq!(error.kind(), &ErrorKind::PermissionDenied),
    }
    restorer.finish().unwrap();
    assert_eq!(
        fs::read_dir(work.path())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name() != "null")
            .count(),
        1
    );

    let mut restorer = Restorer::new(work.path(), RestorePolicy::default()).unwrap();
    let error = restorer
        .restore(&meta, "pipe", &mut io::empty())
        .unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::Conflict);
}

#[test]
fn what_the_system_refuses_is_counted_once_at_the_end() {
    let work = tempfile::tempdir().unwrap();
    let mut policy = RestorePolicy::everything();
    policy.owner = Owner::Numbers;
    let mut restorer = Restorer::new(work.path(), policy).unwrap();
    for name in ["a", "b"] {
        let mut meta = file(1);
        (meta.uid, meta.gid, meta.mode) = (12, 34, 0o4755);
        restorer.restore(&meta, name, &mut &b"x"[..]).unwrap();
    }
    let mut link = MemberMeta::new("l", MemberKind::Symlink("a".into()));
    (link.uid, link.gid) = (12, 34);
    restorer.restore(&link, "l", &mut io::empty()).unwrap();
    let missing = restorer.finish().unwrap();
    let found = fs::metadata(work.path().join("a")).unwrap();
    // SAFETY: this only reads a number.
    if unsafe { libc::geteuid() } == 0 {
        assert_eq!(
            (found.uid(), found.gid(), found.mode() & 0o7777),
            (12, 34, 0o4755)
        );
        assert!(missing.is_empty());
        return;
    }
    assert_eq!(found.mode() & 0o7777, 0o755, "it would run as someone else");
    let counts: Vec<_> = missing
        .iter()
        .map(|missing| match missing {
            Limitation::NotRestored { entries, .. } => *entries,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(counts, [3, 2]);
}

#[test]
fn a_policy_can_leave_things_out() {
    let work = tempfile::tempdir().unwrap();
    let mut policy = RestorePolicy::default();
    policy.times = false;
    policy.keep = Keep::None;
    policy.permissions = Permissions::Exact;
    let mut restorer = Restorer::new(work.path(), policy).unwrap();
    let mut meta = file(1);
    meta.modified = Some(Timestamp {
        seconds: 1,
        nanos: 0,
    });
    meta.mode = 0o6777;
    meta.xattrs.insert(b"user.test".to_vec(), b"1".to_vec());
    restorer.restore(&meta, "a", &mut &b"x"[..]).unwrap();
    assert!(restorer.finish().unwrap().is_empty());
    let found = fs::metadata(work.path().join("a")).unwrap();
    assert!(found.mtime() > 1);
    assert_eq!(found.mode() & 0o7777, 0o777);
    assert_eq!(
        xattr::get(work.path().join("a"), "user.test").unwrap_or_default(),
        None
    );
}

#[test]
fn a_restorer_can_move_to_another_thread() {
    fn check<T: Send>() {}
    check::<Restorer<'_>>();
}

#[test]
fn a_link_can_come_before_its_file() {
    let work = tempfile::tempdir().unwrap();
    let mut restorer = Restorer::new(work.path(), RestorePolicy::default()).unwrap();
    restorer.link("b", "x/a").unwrap();
    put(&mut restorer, "x/a", "text").unwrap();
    restorer.link("c", "x/a").unwrap();
    restorer.finish().unwrap();
    let mut read = String::new();
    fs::File::open(work.path().join("b"))
        .unwrap()
        .read_to_string(&mut read)
        .unwrap();
    assert_eq!(read, "text");
    assert_eq!(fs::metadata(work.path().join("c")).unwrap().nlink(), 3);
}
