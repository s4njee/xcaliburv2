use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;
use xc_core::ErrorKind;
use xc_core::codec::Filter;
use xc_core::job::{Engine, MemberSelector, Outcome, Request, Status, Test, TestSelected};

fn tar(path: &Path) {
    let mut archive = tar::Builder::new(File::create(path).unwrap());
    for (name, payload) in [("dir/first", b"first"), ("dir/second", b"later")] {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(payload.len() as u64);
        archive
            .append_data(&mut header, name, &payload[..])
            .unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn full_test_reads_once_and_selection_reports_matching_members() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("fixture.tar");
    tar(&archive);
    let engine = Engine::new();
    let result = engine.run(Request::Test(Test {
        archive: archive.clone(),
    }));
    assert_eq!(result.entries, 2);
    assert_eq!(result.bytes_in, fs::metadata(&archive).unwrap().len());
    assert!(result.written.is_empty());
    assert_eq!(
        result.into_outcome().unwrap(),
        Outcome::Tested { entries: 2 }
    );

    let result = engine.run(Request::TestSelected(TestSelected {
        archive: archive.clone(),
        selection: vec![
            MemberSelector::Path("dir/first".into()),
            MemberSelector::Glob("**/first".into()),
        ],
        matching: Default::default(),
    }));
    assert_eq!(result.entries, 1);
    assert_eq!(
        result.into_outcome().unwrap(),
        Outcome::Tested { entries: 1 }
    );
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

    let result = engine.run(Request::TestSelected(TestSelected {
        archive,
        selection: vec![MemberSelector::Path("missing".into())],
        matching: Default::default(),
    }));
    assert_eq!(result.error.unwrap().kind, ErrorKind::InvalidRequest);
}

fn write_stream(path: &Path, filter: Filter, payload: &[u8]) {
    let mut encoder = filter.encoder(File::create(path).unwrap(), None).unwrap();
    encoder.write_all(payload).unwrap();
    encoder.finish().unwrap();
}

#[test]
fn whole_test_verifies_named_streams_without_writing_files() {
    let temp = tempfile::tempdir().unwrap();
    let engine = Engine::new();
    for filter in Filter::STREAMS {
        if filter.check_available().is_err() {
            continue;
        }
        let name = format!("archive 日本語{}", filter.suffixes()[0]);
        let archive = temp.path().join(name);
        write_stream(&archive, filter, b"one compressed file");
        let before = fs::read(&archive).unwrap();
        let result = engine.run(Request::Test(Test {
            archive: archive.clone(),
        }));
        assert_eq!(result.entries, 1, "{filter:?}");
        assert_eq!(result.bytes_in, before.len() as u64, "{filter:?}");
        assert_eq!(result.bytes_out, 0, "{filter:?}");
        assert!(result.written.is_empty(), "{filter:?}");
        assert_eq!(
            result.into_outcome().unwrap(),
            Outcome::Tested { entries: 1 },
            "{filter:?}"
        );
        assert_eq!(fs::read(&archive).unwrap(), before);
        fs::remove_file(&archive).unwrap();
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}

#[test]
fn whole_test_checks_the_gzip_trailer_after_the_stream_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("damaged.gz");
    write_stream(&archive, Filter::Gzip, &vec![b'x'; 2 << 20]);
    let mut bytes = fs::read(&archive).unwrap();
    let crc = bytes.len() - 8;
    bytes[crc] ^= 1;
    fs::write(&archive, &bytes).unwrap();

    let result = Engine::new().run(Request::Test(Test {
        archive: archive.clone(),
    }));
    assert_eq!(result.status, Status::Failed);
    assert_eq!(result.entries, 0);
    assert!(result.written.is_empty());
    let error = result.error.unwrap();
    assert_eq!(error.archive.as_deref(), Some(archive.as_path()));
    assert_eq!(fs::read(&archive).unwrap(), bytes);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn whole_test_keeps_tar_validation_with_a_bare_compression_suffix() {
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("source.tar");
    tar(&plain);
    let archive = temp.path().join("renamed.gz");
    let mut bytes = fs::read(plain).unwrap();
    let engine = Engine::new();
    let request = Request::Test(Test {
        archive: archive.clone(),
    });
    write_stream(&archive, Filter::Gzip, &bytes);
    assert_eq!(
        engine.run(request.clone()).into_outcome().unwrap(),
        Outcome::Tested { entries: 2 }
    );

    bytes[100] ^= 1;
    write_stream(&archive, Filter::Gzip, &bytes);
    let result = engine.run(request);
    assert_eq!(result.status, Status::Failed);
    assert!(matches!(
        result.error.unwrap().kind,
        ErrorKind::Corrupt { .. }
    ));

    let explicit = temp.path().join("still-an-archive.tar.gz");
    write_stream(&explicit, Filter::Gzip, b"plain data without a tar header");
    let result = engine.run(Request::Test(Test { archive: explicit }));
    assert_eq!(result.status, Status::Failed);
    assert_eq!(result.error.unwrap().kind, ErrorKind::NotAnArchive);
}

#[test]
fn a_bad_tar_header_identifies_the_member_and_offset() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("fixture.tar");
    tar(&archive);
    let mut bytes = fs::read(&archive).unwrap();
    bytes[1024 + 100] ^= 1; // Change a mode byte without updating the checksum.
    fs::write(&archive, bytes).unwrap();

    let result = Engine::new().run(Request::Test(Test { archive }));
    assert_eq!(result.status, Status::Failed);
    assert_eq!(result.entries, 1);
    let report = result.error.unwrap();
    assert_eq!(report.member.as_deref(), Some(Path::new("dir/second")));
    assert!(matches!(
        report.kind,
        ErrorKind::Corrupt {
            offset: Some(1024),
            ..
        }
    ));
    assert_eq!(result.failed[0].path, Path::new("dir/second"));
}

#[cfg(feature = "libarchive")]
#[test]
fn selected_zip_members_are_checked_independently() {
    use xc_core::archive::Format;
    use xc_core::browse::ArchiveIndex;
    use xc_core::job::Create;

    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first.txt");
    let second = temp.path().join("second.txt");
    let archive = temp.path().join("plain.zip");
    fs::write(&first, b"ordinary first member").unwrap();
    let payload = b"ordinary second member";
    fs::write(&second, payload).unwrap();
    let engine = Engine::new();
    engine
        .run(Request::Create(Create {
            archive: archive.clone(),
            sources: vec![first, second],
            format: Some(Format::Zip),
            level: Some(0),
            overwrite: false,
        }))
        .into_outcome()
        .unwrap();

    let names: Vec<_> = ArchiveIndex::open(&archive).unwrap().entries().collect();
    let good = names
        .iter()
        .find(|entry| {
            Path::new(&entry.name)
                .file_name()
                .is_some_and(|name| name == "first.txt")
        })
        .unwrap();
    let bad = names
        .iter()
        .find(|entry| {
            Path::new(&entry.name)
                .file_name()
                .is_some_and(|name| name == "second.txt")
        })
        .unwrap();
    let mut bytes = fs::read(&archive).unwrap();
    let at = bytes
        .windows(payload.len())
        .position(|window| window == payload)
        .unwrap();
    bytes[at] ^= 1; // Change one stored payload byte without updating its CRC.
    fs::write(&archive, bytes).unwrap();

    let result = engine.run(Request::TestSelected(TestSelected {
        archive: archive.clone(),
        selection: vec![MemberSelector::Id(good.id)],
        matching: Default::default(),
    }));
    assert_eq!(
        result.into_outcome().unwrap(),
        Outcome::Tested { entries: 1 }
    );
    let result = engine.run(Request::Test(Test { archive }));
    assert_eq!(result.status, Status::Failed);
    let member = result.error.unwrap().member.unwrap();
    assert_eq!(member, Path::new(&bad.name));
    assert_eq!(result.failed[0].path, member);
}
