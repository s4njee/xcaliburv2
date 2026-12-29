use std::{ffi::OsString, thread};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use xt_core::{
    browse::ArchiveSession,
    engine::{
        job::{Engine, Request, Status},
        questions::OnConflict,
    },
    extraction::{ExtractOptions, InvalidOptions, Members},
};

fn archive(path: &Path, entries: &[&str]) {
    let mut archive = tar::Builder::new(fs::File::create(path).unwrap());
    for entry in entries {
        let contents = entry.as_bytes();
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(contents.len() as u64);
        header.set_mtime(1_700_000_000);
        archive
            .append_data(&mut header, entry, Cursor::new(contents))
            .unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn a_blocked_destination_names_the_path_and_keeps_the_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("photos.tar");
    archive(&source, &["payload.txt"]);
    let destination = dir.path().join("existing-file");
    fs::write(&destination, b"keep me").unwrap();
    let options = ExtractOptions {
        destination: destination.clone(),
        members: Members::All,
        conflicts: OnConflict::Ask,
        archive_folder: true,
        strip_top_directory: false,
    };
    let error = options
        .plan_locked(&source)
        .unwrap()
        .prepare_reserved()
        .unwrap_err();
    assert!(error.to_string().contains(&*destination.to_string_lossy()));
    assert!(error.to_string().contains("choose another destination"));
    assert_eq!(fs::read(&destination).unwrap(), b"keep me");
}

#[test]
fn real_noninteractive_conflict_policies_keep_or_replace_the_expected_file() {
    use std::{
        fs::FileTimes,
        time::{Duration, UNIX_EPOCH},
    };

    for (policy, existing_mtime, replaces, keeps_both) in [
        (OnConflict::Replace, 1_800_000_000, true, false),
        (OnConflict::ReplaceIfNewer, 1_600_000_000, true, false),
        (OnConflict::ReplaceIfNewer, 1_800_000_000, false, false),
        (OnConflict::Skip, 1_600_000_000, false, false),
        (OnConflict::KeepBoth, 1_800_000_000, false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.tar");
        let output = dir.path().join("target");
        fs::create_dir(&output).unwrap();
        let existing = output.join("record.txt");
        fs::write(&existing, "original").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&existing)
            .unwrap()
            .set_times(
                FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(existing_mtime)),
            )
            .unwrap();
        archive(&path, &["record.txt"]);
        let session = ArchiveSession::open(&path).unwrap();
        let request = ExtractOptions {
            destination: output.clone(),
            members: Members::All,
            conflicts: policy,
            archive_folder: false,
            strip_top_directory: false,
        }
        .plan(&session)
        .unwrap()
        .prepare()
        .unwrap();
        let result = Engine::new().run(request);
        assert_eq!(
            result.status,
            Status::Succeeded,
            "{policy:?} {:?}",
            result.error
        );
        assert_eq!(
            fs::read(&existing).unwrap(),
            if replaces {
                b"record.txt".as_slice()
            } else {
                b"original"
            }
        );
        let renamed = output.join("record (1).txt");
        assert_eq!(renamed.exists(), keeps_both);
        if keeps_both {
            assert_eq!(fs::read(renamed).unwrap(), b"record.txt");
        }
    }
}

#[test]
fn extract_here_handles_single_root_multiple_roots_one_file_and_empty() {
    for (entries, needs_wrapper) in [
        (&["root/one.txt", "root/sub/two.txt"][..], false),
        (&["root/one.txt", "outside.txt"][..], true),
        (&["one.txt"][..], true),
        (&[][..], true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let filename = dir.path().join("photos.tar");
        archive(&filename, entries);
        let session = ArchiveSession::open(&filename).unwrap();
        let expected = if needs_wrapper {
            dir.path().join("photos")
        } else {
            dir.path().to_owned()
        };
        let plan = ExtractOptions::here(&session).plan(&session).unwrap();
        assert_eq!(plan.preview_destination().unwrap(), expected);
        if needs_wrapper {
            assert!(!expected.exists());
        }
        let request = plan.prepare().unwrap();
        let Request::Extract(options) = &request else {
            unreachable!()
        };
        assert_eq!(options.conflicts, OnConflict::Ask);
        let result = Engine::new().start(request).unwrap().wait();
        assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
        assert_eq!(result.entries as usize, entries.len());
        assert!(expected.is_dir());
        for entry in entries {
            assert_eq!(fs::read(expected.join(entry)).unwrap(), entry.as_bytes());
        }
    }
}

#[test]
fn named_folder_preserves_single_archive_root_and_reserves_numbered_siblings() {
    use xt_core::engine::{archive::Format, codec::Filter, job::Create};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("inputs/src");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.txt"), b"src/a.txt").unwrap();
    let path = dir.path().join("Photos.TAR.GZ");
    let result = Engine::new().run(Request::Create(Create {
        archive: path.clone(),
        sources: vec![root],
        format: Some(Format::Tar(Filter::Gzip)),
        level: None,
        overwrite: false,
    }));
    assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);

    let existing = dir.path().join("Photos");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("sentinel.txt"), b"keep").unwrap();
    let session = ArchiveSession::open(&path).unwrap();
    let plan = || {
        ExtractOptions::beside_in_archive_folder(&session)
            .plan(&session)
            .unwrap()
    };
    let output = dir.path().join("Photos (2)");
    assert_eq!(plan().preview_destination().unwrap(), output);
    assert!(!output.exists());
    let result = Engine::new()
        .start(plan().prepare().unwrap())
        .unwrap()
        .wait();
    assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
    assert_eq!(fs::read(output.join("src/a.txt")).unwrap(), b"src/a.txt");
    assert_eq!(fs::read(existing.join("sentinel.txt")).unwrap(), b"keep");
    assert!(path.is_file());
    assert_eq!(
        plan().preview_destination().unwrap(),
        dir.path().join("Photos (3)")
    );
}

#[test]
fn selected_extract_and_conflict_modes_map_without_silent_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let filename = dir.path().join("photos.tar");
    archive(&filename, &["root/one.txt", "root/two.txt"]);
    let session = ArchiveSession::open(&filename).unwrap();
    let output = dir.path().join("out");
    let mut options = ExtractOptions {
        destination: output.clone(),
        members: Members::Selected(vec![PathBuf::from("root/two.txt")]),
        conflicts: OnConflict::Ask,
        archive_folder: false,
        strip_top_directory: true,
    };
    for policy in [
        OnConflict::Ask,
        OnConflict::Replace,
        OnConflict::ReplaceIfNewer,
        OnConflict::Skip,
        OnConflict::KeepBoth,
    ] {
        options.conflicts = policy;
        let Request::ExtractSelected(request) =
            options.clone().plan(&session).unwrap().prepare().unwrap()
        else {
            unreachable!()
        };
        assert!(!request.re_root);
        let request = request.extract;
        assert_eq!(request.archive, filename);
        assert_eq!(request.destination, output);
        assert_eq!(request.conflicts, policy);
        assert_eq!(request.members, vec![PathBuf::from("root/two.txt")]);
        assert_eq!(request.strip_components, 1);
        assert!(!request.keep_going);
    }
    let result = Engine::new().run(options.clone().plan(&session).unwrap().prepare().unwrap());
    assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
    assert_eq!(fs::read(output.join("two.txt")).unwrap(), b"root/two.txt");
    assert!(!output.join("one.txt").exists());
    options.members = Members::Selected(vec![]);
    assert_eq!(
        options.plan(&session).unwrap_err(),
        InvalidOptions::NoMembers
    );

    let mixed_file = dir.path().join("mixed.tar");
    archive(&mixed_file, &["root/one.txt", "outside.txt"]);
    let mixed = ArchiveSession::open(&mixed_file).unwrap();
    let mut options = ExtractOptions::here(&mixed);
    options.strip_top_directory = true;
    assert_eq!(
        options.clone().plan(&mixed).unwrap_err(),
        InvalidOptions::NoSingleTopDirectory
    );
    options.destination.clear();
    assert_eq!(
        options.plan(&mixed).unwrap_err(),
        InvalidOptions::NoDestination
    );
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
fn collision_proof_preserves_native_names_and_reserves_unique_wrappers() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(b"photos-\xff".into())
    };
    #[cfg(windows)]
    let name = OsString::from("photos-é");
    let child = |suffix: &str| {
        let mut name = name.clone();
        name.push(suffix);
        dir.path().join(name)
    };
    let filename = child(".tar");
    archive(&filename, &["one.txt"]);
    let session = ArchiveSession::open(&filename).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("uncreated-target"), child("")).unwrap();
    #[cfg(windows)]
    fs::write(child(""), b"unrelated data").unwrap();
    let plan = || ExtractOptions::here(&session).plan(&session).unwrap();
    assert_eq!(plan().preview_destination().unwrap(), child(" (2)"));
    assert!(!child(" (2)").exists());
    let prepare = || {
        let Request::Extract(request) = plan().prepare().unwrap() else {
            unreachable!()
        };
        request.destination
    };
    let mut reserved = thread::scope(|scope| {
        let other = scope.spawn(prepare);
        [prepare(), other.join().unwrap()]
    });
    reserved.sort_unstable();
    assert_eq!(reserved, [child(" (2)"), child(" (3)")]);
    assert!(reserved.iter().all(|path| path.is_dir()));
    assert!(!dir.path().join("uncreated-target").exists());
}

#[test]
fn a_cancelled_preparation_can_release_only_its_own_empty_wrapper() {
    use xt_core::engine::cancel::{self, CancelToken};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.tar");
    archive(&path, &["one.txt"]);
    let session = ArchiveSession::open(&path).unwrap();
    let target = dir.path().join("archive");
    let plan = || ExtractOptions::here(&session).plan(&session).unwrap();

    let token = CancelToken::new();
    token.cancel();
    assert!(cancel::scope(&token, || plan().prepare_reserved()).is_err());
    assert!(!target.exists());

    let (_, reservation) = plan().prepare_reserved().unwrap();
    assert!(target.is_dir());
    reservation.unwrap().release().unwrap();
    assert!(!target.exists());

    let (_, reservation) = plan().prepare_reserved().unwrap();
    fs::rename(&target, dir.path().join("original")).unwrap();
    fs::create_dir(&target).unwrap();
    reservation.unwrap().release().unwrap();
    assert!(target.is_dir());

    fs::remove_dir(&target).unwrap();
    let (_, reservation) = plan().prepare_reserved().unwrap();
    fs::write(target.join("other.txt"), b"unrelated data").unwrap();
    reservation.unwrap().release().unwrap();
    assert_eq!(
        fs::read(target.join("other.txt")).unwrap(),
        b"unrelated data"
    );
}
