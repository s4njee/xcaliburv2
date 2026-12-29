use std::{fs, path::Path, time::SystemTime};

use xc_core::{
    archive::Format,
    job::{Create, Engine, Request, Status, Test},
};
use xt_core::{
    browse::ArchiveSession,
    integrity::{ResultKind, TestReport},
};

#[test]
fn a_damaged_member_gets_one_row() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first.txt");
    let second = temp.path().join("second.txt");
    let archive = temp.path().join("plain.zip");
    let payload = b"ordinary second member";
    fs::write(&first, b"ordinary first member").unwrap();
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
    let mut bytes = fs::read(&archive).unwrap();
    let at = bytes
        .windows(payload.len())
        .position(|window| window == payload)
        .unwrap();
    bytes[at] ^= 1; // Change one stored payload byte without updating its CRC.
    fs::write(&archive, bytes).unwrap();

    let session = ArchiveSession::open(&archive).unwrap();
    let result = engine.run(Request::Test(Test { archive }));
    assert_eq!(result.status, Status::Failed);
    let report = TestReport::build(&session, &result, None, SystemTime::now());
    let problems: Vec<_> = report.visible_rows(true).collect();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].kind, ResultKind::Error);
    assert_eq!(
        problems[0].member.as_deref().and_then(Path::file_name),
        Some("second.txt".as_ref())
    );
}

#[test]
fn test_requires_the_zip_directory_end_even_with_intact_members() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("first.txt");
    let archive = temp.path().join("renamed.download");
    fs::write(&source, b"intact member").unwrap();
    let engine = Engine::new();
    engine
        .run(Request::Create(Create {
            archive: archive.clone(),
            sources: vec![source],
            format: Some(Format::Zip),
            level: Some(0),
            overwrite: false,
        }))
        .into_outcome()
        .unwrap();
    let test = || {
        Request::Test(Test {
            archive: archive.clone(),
        })
    };
    assert!(engine.run(test()).succeeded());

    let mut bytes = fs::read(&archive).unwrap();
    let end = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .unwrap();
    bytes.truncate(end);
    fs::write(&archive, bytes).unwrap();
    let error = engine
        .run(test())
        .error
        .expect("a truncated ZIP must fail Test");
    assert_eq!(error.kind, xc_core::ErrorKind::Truncated);
}
