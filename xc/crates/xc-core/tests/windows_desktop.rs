#![cfg(all(windows, feature = "libarchive"))]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use xc_core::archive::Format;
use xc_core::browse::ArchiveIndex;
use xc_core::codec::Filter;
use xc_core::job::{CheckedEdit, Create, Edit, Engine, Extract, Renaming, Request, SourceMapping};
use xc_core::questions::OnConflict;

fn extract(archive: &Path, destination: &Path) -> Request {
    Request::Extract(Extract {
        archive: archive.into(),
        destination: destination.into(),
        conflicts: OnConflict::Fail,
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
        limits: Default::default(),
    })
}

fn zone(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    name.into()
}

#[test]
fn creates_browses_and_extracts_archives_with_native_paths() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("a folder");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::write(source.join("nested/café.txt"), b"archive contents").unwrap();
    let engine = Engine::new();
    for (extension, format) in [
        ("zip", Format::Zip),
        ("7z", Format::SevenZip),
        ("tar.gz", Format::Tar(Filter::Gzip)),
    ] {
        let archive = temp.path().join(format!("an archive.{extension}"));
        let destination = temp.path().join(format!("output {extension}"));
        engine
            .run(Request::Create(Create {
                archive: archive.clone(),
                sources: vec![source.clone()],
                format: Some(format),
                level: None,
                overwrite: false,
            }))
            .into_outcome()
            .unwrap();
        let index = ArchiveIndex::open(&archive).unwrap();
        assert!(
            index
                .entries()
                .any(|entry| entry.name == "a folder/nested/café.txt")
        );
        let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
        fs::write(zone(&archive), mark).unwrap();

        engine
            .run(extract(&archive, &destination))
            .into_outcome()
            .unwrap();
        let output = destination.join("a folder/nested/café.txt");
        assert_eq!(fs::read(&output).unwrap(), b"archive contents");
        assert_eq!(fs::read(zone(&output)).unwrap(), mark);
        fs::write(&output, b"keep this").unwrap();
        assert!(
            engine
                .run(extract(&archive, &destination))
                .into_outcome()
                .is_err()
        );
        assert_eq!(fs::read(&output).unwrap(), b"keep this");
    }
}

#[test]
fn windows_devices_and_streams_are_not_extraction_destinations() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("invalid.zip");
    let destination = temp.path().join("out");
    let engine = Engine::new();
    for name in ["NUL.txt", "file.txt:stream", "trailing.", "CONIN$"] {
        let mut output = zip::ZipWriter::new(fs::File::create(&archive).unwrap());
        output
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        output.write_all(b"archive contents").unwrap();
        output.finish().unwrap();
        assert!(
            engine
                .run(extract(&archive, &destination))
                .into_outcome()
                .is_err(),
            "{name}"
        );
        assert!(fs::read_dir(&destination).map_or(true, |mut entries| entries.next().is_none()));
    }
}

#[test]
#[ignore = "requires a RAR4 fixture and 7-Zip for comparison"]
fn legacy_rar_matches_seven_zip() {
    use std::collections::BTreeMap;
    use std::io::Read;
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};
    use xc_core::job::Test;

    #[derive(Debug, Eq, PartialEq)]
    enum Member {
        Directory,
        File(Vec<u8>, SystemTime),
    }

    fn tree(root: &Path) -> BTreeMap<PathBuf, Member> {
        fn scan(root: &Path, dir: &Path, members: &mut BTreeMap<PathBuf, Member>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                let member = if metadata.is_dir() {
                    scan(root, &path, members);
                    Member::Directory
                } else {
                    assert!(
                        metadata.is_file(),
                        "expected a regular file: {}",
                        path.display()
                    );
                    Member::File(fs::read(&path).unwrap(), metadata.modified().unwrap())
                };
                members.insert(path.strip_prefix(root).unwrap().to_owned(), member);
            }
        }
        let mut members = BTreeMap::new();
        scan(root, root, &mut members);
        members
    }

    fn local_stamp(mtime: SystemTime) -> String {
        unsafe extern "C" {
            fn _localtime64_s(result: *mut libc::tm, epoch: *const i64) -> i32;
        }
        let seconds = match mtime.duration_since(UNIX_EPOCH) {
            Ok(duration) => i64::try_from(duration.as_secs()).unwrap(),
            Err(error) => -i64::try_from(error.duration().as_secs()).unwrap(),
        };
        // SAFETY: an all-zero tm is a valid writable C structure.
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both arguments point to live, initialized objects.
        assert_eq!(unsafe { _localtime64_s(&mut local, &seconds) }, 0);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            local.tm_year + 1900,
            local.tm_mon + 1,
            local.tm_mday,
            local.tm_hour,
            local.tm_min,
            local.tm_sec,
        )
    }

    let archive = PathBuf::from(
        std::env::var_os("XXTRACT_TEST_RAR4")
            .expect("set XXTRACT_TEST_RAR4 to a RAR4 fixture with regular files"),
    );
    let seven_zip = std::env::var_os("XXTRACT_TEST_7ZIP").expect("set XXTRACT_TEST_7ZIP to 7z.exe");
    let mut signature = [0; 7];
    fs::File::open(&archive)
        .unwrap()
        .read_exact(&mut signature)
        .unwrap();
    assert_eq!(&signature, b"Rar!\x1a\x07\x00");
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("xc");
    let reference = temp.path().join("seven-zip");
    let engine = Engine::new();
    let index = ArchiveIndex::open(&archive).unwrap();
    assert_eq!(index.info().format, Format::Rar);
    engine
        .run(Request::Test(Test {
            archive: archive.clone(),
        }))
        .into_outcome()
        .unwrap();
    engine
        .run(extract(&archive, &output))
        .into_outcome()
        .unwrap();
    let mut out_option = std::ffi::OsString::from("-o");
    out_option.push(&reference);
    let result = Command::new(&seven_zip)
        .arg("x")
        .arg(out_option)
        .arg("--")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    // RAR4 stores local wall time without a UTC offset. The 7-Zip listing
    // exposes the stored wall time even when 7-Zip's extractor assigns a
    // different historical UTC offset from the C runtime on this host.
    let listing = Command::new(seven_zip)
        .args(["l", "-slt", "-sccUTF-8", "--"])
        .arg(&archive)
        .output()
        .unwrap();
    assert!(listing.status.success());
    let listing = String::from_utf8(listing.stdout)
        .unwrap()
        .replace("\r\n", "\n");
    let stamps: BTreeMap<_, _> = listing
        .split("\n\n")
        .filter_map(|block| {
            let name = block
                .lines()
                .find_map(|line| line.strip_prefix("Path = "))?;
            let stamp = block
                .lines()
                .find_map(|line| line.strip_prefix("Modified = "))?;
            Some((PathBuf::from(name), stamp))
        })
        .collect();
    let actual = tree(&output);
    let expected = tree(&reference);
    assert!(actual.len() > 1);
    assert!(actual.keys().eq(expected.keys()), "extracted paths differ");
    for (path, member) in actual {
        match (member, &expected[&path]) {
            (Member::File(bytes, mtime), Member::File(reference_bytes, _)) => {
                assert_eq!(&bytes, reference_bytes, "{}", path.display());
                let stamp = stamps
                    .get(&path)
                    .expect("7-Zip listed the extracted member");
                assert_eq!(
                    local_stamp(mtime),
                    stamp.get(..19).unwrap(),
                    "{}",
                    path.display()
                );
                if let Some(fraction) = stamp.get(19..).and_then(|rest| rest.strip_prefix('.')) {
                    let actual = format!(
                        "{:09}",
                        mtime.duration_since(UNIX_EPOCH).unwrap().subsec_nanos()
                    );
                    assert_eq!(
                        actual.get(..fraction.len()),
                        Some(fraction),
                        "{} fractional modification time",
                        path.display()
                    );
                }
            }
            (actual, expected) => assert_eq!(&actual, expected, "{}", path.display()),
        }
    }
}

#[test]
fn verified_zip_and_seven_zip_edits_preserve_a_locked_original_and_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::Arc;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use xc_core::{
        cancel::{self, CancelToken},
        job,
        progress::{Event, Phase, Progress},
    };

    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source");
    fs::create_dir(&source).unwrap();
    for (name, data) in [
        ("café.txt", b"preserve me".as_slice()),
        ("discard.txt", b"remove me"),
        ("replace.txt", b"previous bytes"),
    ] {
        fs::write(source.join(name), data).unwrap();
    }
    let replacement = scratch.path().join("replacement.txt");
    let addition = scratch.path().join("new input.txt");
    fs::write(&replacement, b"replacement bytes").unwrap();
    fs::write(&addition, b"new bytes").unwrap();

    let engine = Engine::new();
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    for (extension, format) in [("zip", Format::Zip), ("7z", Format::SevenZip)] {
        let archive = scratch.path().join(format!("share.{extension}"));
        engine
            .run(Request::Create(Create {
                archive: archive.clone(),
                sources: vec![source.clone()],
                format: Some(format),
                level: None,
                overwrite: false,
            }))
            .into_outcome()
            .unwrap();
        fs::write(zone(&archive), mark).unwrap();
        let old_index = ArchiveIndex::open(&archive).unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&archive)
            .unwrap();
        let before = fs::read(&archive).unwrap();
        let work = Request::CheckedEdit(
            CheckedEdit::new(
                &old_index,
                Edit {
                    archive: archive.clone(),
                    add: Vec::new(),
                    add_as: vec![
                        SourceMapping {
                            source: replacement.clone(),
                            member: "source/replace.txt".into(),
                        },
                        SourceMapping {
                            source: addition.clone(),
                            member: "source/new file.txt".into(),
                        },
                    ],
                    remove: vec!["source/discard.txt".into()],
                    rename: vec![Renaming {
                        from: "source/café.txt".into(),
                        to: "source/雪 notes.txt".into(),
                    }],
                    comment: None,
                    verify: true,
                },
            )
            .unwrap(),
        );
        assert!(engine.run(work.clone()).into_outcome().is_err());
        assert_eq!(fs::read(&archive).unwrap(), before);
        assert!(
            old_index
                .entries()
                .any(|entry| entry.name == "source/café.txt")
        );
        // Release the browser's original index before publishing the replacement.
        drop(lock);
        drop(old_index);
        let entries = fs::read_dir(scratch.path()).unwrap().count();
        let token = CancelToken::new();
        let stop = token.clone();
        let progress = Progress::new(Arc::new(move |event| {
            if matches!(event, Event::Phase(Phase::Verifying)) {
                stop.cancel();
            }
        }));
        let error = cancel::scope(&token, || job::run(&work, None, &progress)).unwrap_err();
        assert_eq!(error.kind(), &xc_core::ErrorKind::Cancelled);
        assert_eq!(fs::read(&archive).unwrap(), before);
        assert_eq!(fs::read(zone(&archive)).unwrap(), mark);
        assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), entries);
        engine.run(work.clone()).into_outcome().unwrap();

        // A stale edit from another tab cannot replace the newer archive.
        let after = fs::read(&archive).unwrap();
        let error = engine.run(work).into_outcome().unwrap_err();
        assert!(matches!(error.kind(), xc_core::ErrorKind::SourceChanged));
        assert_eq!(fs::read(&archive).unwrap(), after);
        assert_eq!(fs::read(zone(&archive)).unwrap(), mark);

        if let Some(seven_zip) = std::env::var_os("XXTRACT_TEST_7ZIP") {
            let reference = std::process::Command::new(seven_zip)
                .arg("t")
                .arg(&archive)
                .output()
                .unwrap();
            assert!(
                reference.status.success(),
                "{}",
                String::from_utf8_lossy(&reference.stdout)
            );
        }
        let output = scratch.path().join(format!("out-{extension}"));
        engine
            .run(extract(&archive, &output))
            .into_outcome()
            .unwrap();
        let output = output.join("source");
        assert_eq!(
            fs::read(output.join("雪 notes.txt")).unwrap(),
            b"preserve me"
        );
        assert_eq!(
            fs::read(output.join("replace.txt")).unwrap(),
            b"replacement bytes"
        );
        assert_eq!(fs::read(output.join("new file.txt")).unwrap(), b"new bytes");
        assert_eq!(fs::read_dir(output).unwrap().count(), 3);
        assert_eq!(
            fs::read(source.join("replace.txt")).unwrap(),
            b"previous bytes"
        );

        // Windows retains a separate change time even if another editor restores the mtime.
        let current_index = ArchiveIndex::open(&archive).unwrap();
        let stale = Request::CheckedEdit(
            CheckedEdit::new(
                &current_index,
                Edit {
                    archive: archive.clone(),
                    add: vec![],
                    add_as: vec![],
                    remove: vec!["source/replace.txt".into()],
                    rename: vec![],
                    comment: None,
                    verify: true,
                },
            )
            .unwrap(),
        );
        drop(current_index);
        let modified = archive.metadata().unwrap().modified().unwrap();
        let mut state = fs::OpenOptions::new().write(true).open(&archive).unwrap();
        state.write_all(&[after[0] ^ 1]).unwrap();
        state
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        drop(state);
        let changed = fs::read(&archive).unwrap();
        let error = engine.run(stale).into_outcome().unwrap_err();
        assert!(matches!(error.kind(), xc_core::ErrorKind::SourceChanged));
        assert_eq!(fs::read(&archive).unwrap(), changed);
    }
}
