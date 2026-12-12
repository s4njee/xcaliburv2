#![cfg(feature = "libarchive")]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use xc_core::ErrorKind;
use xc_core::archive_secret::{self, ZipEncryption};
use xc_core::browse::{ArchiveIndex, OpenOptions};
use xc_core::job::{self, CreateMapped, Engine, Extract, Request, SourceMapping};
use xc_core::progress::{Event, Progress};
use xc_core::questions::{Answer, Options, QuestionKind, Secret};

const PASSWORD: &[u8] = b"fixture password";

fn fixture(dir: &Path) -> PathBuf {
    let file = dir.join("inside");
    let archive = dir.join("locked.zip");
    fs::write(&file, b"private contents").unwrap();
    let password = archive_secret::Secret::from_input(PASSWORD.to_vec()).unwrap();
    archive_secret::with(Some(Arc::new(password)), Some(ZipEncryption::Aes), || {
        job::run(
            &Request::CreateMapped(CreateMapped {
                archive: archive.clone(),
                sources: vec![SourceMapping {
                    source: file,
                    member: "inside".into(),
                }],
                excludes: vec![],
                follow_symlinks: false,
                one_file_system: false,
                encoding: Default::default(),
                overwrite: Default::default(),
            }),
            None,
            &Progress::default(),
        )
    })
    .unwrap();
    archive
}

fn extract(archive: &Path, destination: &Path) -> Request {
    Request::Extract(Extract {
        archive: archive.to_owned(),
        destination: destination.to_owned(),
        conflicts: Default::default(),
        strip_components: 0,
        members: vec![],
        keep_going: false,
    })
}

#[test]
fn a_wrong_password_is_typed_and_creates_no_destination() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture(dir.path());
    let output = dir.path().join("output");
    let engine = Engine::new();
    let missing = engine.run(extract(&archive, &output));
    assert_eq!(missing.error.unwrap().kind, ErrorKind::PasswordRequired);
    assert!(!output.exists());

    let wrong = engine.run_with_password(extract(&archive, &output), Secret::new(b"wrong"));
    assert_eq!(wrong.error.unwrap().kind, ErrorKind::WrongPassword);
    assert!(!output.exists());

    let planned = engine
        .plan_with_password(extract(&archive, &output), Secret::new(PASSWORD))
        .unwrap();
    assert!(!output.exists());
    let finished = engine.start_planned(planned).unwrap().wait();
    assert!(finished.succeeded(), "{finished:?}");
    assert_eq!(
        fs::read(output.join("inside")).unwrap(),
        b"private contents"
    );
}

#[test]
fn an_interactive_retry_keeps_the_original_open_archive() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture(dir.path());
    let output = dir.path().join("output");
    let job = Engine::new()
        .start_with(
            extract(&archive, &output),
            Options {
                timeout: Some(Duration::from_secs(10)),
                ..Options::default()
            },
        )
        .unwrap();
    let mut attempts = Vec::new();
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            let QuestionKind::Password {
                member, attempt, ..
            } = question.kind
            else {
                panic!("expected a password question");
            };
            assert_eq!(member.as_deref(), Some(Path::new("inside")));
            assert!(!output.exists());
            attempts.push(attempt);
            let password = if attempt == 1 {
                fs::rename(&archive, dir.path().join("retained.zip")).unwrap();
                fs::write(&archive, b"replacement").unwrap();
                Secret::new(b"wrong")
            } else {
                Secret::new(PASSWORD)
            };
            job.answer(question.id, Answer::Password { password })
                .unwrap();
        }
    }
    let finished = job.wait();
    assert!(finished.succeeded(), "{finished:?}");
    assert_eq!(attempts, vec![1, 2]);
    assert_eq!(
        fs::read(output.join("inside")).unwrap(),
        b"private contents"
    );
}

#[test]
fn an_index_can_retry_on_the_same_entry_and_keep_a_supplied_password() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture(dir.path());
    let index = ArchiveIndex::open(&archive).unwrap();
    let id = index.entries().next().unwrap().id;
    let options = OpenOptions::new().password(Secret::new(PASSWORD)).unwrap();
    let configured = ArchiveIndex::open_with(&archive, &options).unwrap();
    assert_eq!(
        index.read(id).unwrap_err().kind(),
        &ErrorKind::PasswordRequired
    );

    fs::remove_file(&archive).unwrap();
    for mut reader in [
        configured.read(id).unwrap(),
        index.read_with_password(id, Secret::new(PASSWORD)).unwrap(),
    ] {
        let mut contents = Vec::new();
        reader.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"private contents");
    }
}

#[test]
fn seven_zip_reads_encrypted_data_and_headers_from_7zip() {
    for (bytes, headers_encrypted) in [
        (include_bytes!("fixtures/locked-data.7z").as_slice(), false),
        (
            include_bytes!("fixtures/locked-headers.7z").as_slice(),
            true,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("locked.7z");
        fs::write(&archive, bytes).unwrap();
        let output = dir.path().join("out");
        let engine = Engine::new();

        if headers_encrypted {
            assert_eq!(
                ArchiveIndex::open(&archive).unwrap_err().kind(),
                &ErrorKind::PasswordRequired
            );
        } else {
            assert!(
                ArchiveIndex::open(&archive)
                    .unwrap()
                    .entries()
                    .next()
                    .unwrap()
                    .encrypted
            );
        }

        let wrong = engine.run_with_password(extract(&archive, &output), Secret::new(b"wrong"));
        assert_eq!(wrong.error.unwrap().kind, ErrorKind::WrongPassword);
        assert!(!output.exists());

        let options = OpenOptions::new().password(Secret::new(PASSWORD)).unwrap();
        let index = ArchiveIndex::open_with(&archive, &options).unwrap();
        assert_eq!(index.info().encrypted_headers, headers_encrypted);
        let id = index
            .entries()
            .find(|entry| entry.name == "inside")
            .unwrap()
            .id;
        assert_eq!(index.preview(id, 32).unwrap(), b"private contents");
        let extracted = engine.run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
        assert!(extracted.succeeded(), "{extracted:?}");
        assert_eq!(
            fs::read(output.join("inside")).unwrap(),
            b"private contents"
        );
    }
}

#[test]
fn seven_zip_header_password_is_requested_before_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.7z");
    let output = dir.path().join("out");
    fs::write(&archive, include_bytes!("fixtures/locked-headers.7z")).unwrap();
    let job = Engine::new()
        .start_with(
            extract(&archive, &output),
            Options {
                timeout: Some(Duration::from_secs(10)),
                ..Options::default()
            },
        )
        .unwrap();
    let mut attempts = 0;
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            let QuestionKind::Password {
                member,
                attempt,
                headers_encrypted,
                ..
            } = question.kind
            else {
                panic!("expected a password question");
            };
            assert!(member.is_none());
            assert!(headers_encrypted);
            assert!(!output.exists());
            attempts += 1;
            assert_eq!(attempts, attempt);
            let password = Secret::new(if attempt == 1 {
                b"wrong".as_slice()
            } else {
                PASSWORD
            });
            job.answer(question.id, Answer::Password { password })
                .unwrap();
        }
    }
    let finished = job.wait();
    assert!(finished.succeeded(), "{finished:?}");
    assert_eq!(attempts, 2);
    assert_eq!(
        fs::read(output.join("inside")).unwrap(),
        b"private contents"
    );
}

#[test]
fn reads_winzip_aes128_aes256_and_traditional_zipcrypto() {
    for (bytes, password, weak) in [
        (
            include_bytes!("fixtures/winzip-aes128.zip").as_slice(),
            b"password".as_slice(),
            false,
        ),
        (
            include_bytes!("fixtures/winzip-aes256.zip").as_slice(),
            b"password".as_slice(),
            false,
        ),
        (
            include_bytes!("fixtures/winzip-aes256-ae1.zip").as_slice(),
            b"password".as_slice(),
            false,
        ),
        (
            include_bytes!("fixtures/infozip.zip").as_slice(),
            PASSWORD,
            true,
        ),
        (
            include_bytes!("fixtures/zipcrypto.zip").as_slice(),
            b"12345678".as_slice(),
            true,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("locked.zip");
        fs::write(&archive, bytes).unwrap();
        let index = ArchiveIndex::open(&archive).unwrap();
        let locked: Vec<_> = index.entries().filter(|info| info.encrypted).collect();
        assert!(!locked.is_empty());
        assert!(locked.iter().all(|info| info.weak_encryption == weak));
        let output = dir.path().join("out");
        let engine = Engine::new();
        let wrong = engine.run_with_password(extract(&archive, &output), Secret::new(b"wrong"));
        assert_eq!(wrong.error.unwrap().kind, ErrorKind::WrongPassword);
        assert!(!output.exists());
        let success = engine.run_with_password(extract(&archive, &output), Secret::new(password));
        assert!(success.succeeded(), "{success:?}");
        for member in locked {
            assert_eq!(
                fs::metadata(output.join(&member.name)).unwrap().len(),
                member.size
            );
        }
    }
}

#[test]
fn zip_authentication_failure_leaves_no_output() {
    let dir = tempfile::tempdir().unwrap();
    let archive = fixture(dir.path());
    let mut bytes = fs::read(&archive).unwrap();
    let central = bytes.windows(4).position(|m| m == b"PK\x01\x02").unwrap();
    let packed = u32::from_le_bytes(bytes[central + 20..central + 24].try_into().unwrap()) as usize;
    let name = u16::from_le_bytes(bytes[26..28].try_into().unwrap()) as usize;
    let extra = u16::from_le_bytes(bytes[28..30].try_into().unwrap()) as usize;
    bytes[30 + name + extra + packed - 1] ^= 1;
    fs::write(&archive, bytes).unwrap();
    let output = dir.path().join("out");
    let result = Engine::new().run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
    assert!(!result.succeeded(), "{result:?}");
    assert!(!output.exists());
}

#[test]
fn protected_seven_zip_obeys_the_decoder_memory_limit() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.7z");
    fs::write(&archive, include_bytes!("fixtures/locked-headers.7z")).unwrap();
    let output = dir.path().join("out");
    let mut limits = xc_core::job::ExtractionLimits::default();
    limits.decoder_memory_bytes = 8;
    let result = Engine::new()
        .with_extraction_limits(limits)
        .run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
    assert!(matches!(
        result.error.unwrap().kind,
        ErrorKind::LimitExceeded { .. }
    ));
    assert!(!output.exists());
}

#[test]
fn encrypted_rar5_reports_the_backend_gap() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.rar");
    fs::write(&archive, include_bytes!("fixtures/rar5-encrypted.rar")).unwrap();
    let output = dir.path().join("out");
    let result = Engine::new().run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
    assert!(matches!(
        result.error.unwrap().kind,
        ErrorKind::UnsupportedMethod { .. }
    ),);
    assert!(!output.exists());
}
