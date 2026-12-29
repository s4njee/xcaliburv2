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

#[test]
fn whole_archive_test_asks_for_encrypted_zip_and_7z_passwords() {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes, password) in [
        (
            "locked-aes.zip",
            include_bytes!("fixtures/winzip-aes256.zip").as_slice(),
            b"password".as_slice(),
        ),
        (
            "locked-zipcrypto.zip",
            include_bytes!("fixtures/zipcrypto.zip").as_slice(),
            b"12345678".as_slice(),
        ),
        (
            "locked-headers.7z",
            include_bytes!("fixtures/locked-headers.7z").as_slice(),
            PASSWORD,
        ),
        (
            "locked-data.7z",
            include_bytes!("fixtures/locked-data.7z").as_slice(),
            PASSWORD,
        ),
    ] {
        let archive = dir.path().join(name);
        fs::write(&archive, bytes).unwrap();
        let request = Request::Test(job::Test { archive });
        let engine = Engine::new();
        let missing = engine.run(request.clone());
        assert_eq!(
            missing.error.unwrap().kind,
            ErrorKind::PasswordRequired,
            "{name}"
        );
        let test = engine.start(request.clone()).unwrap();
        let mut attempts = Vec::new();
        while let Some(event) = test.events().recv() {
            if let Event::Question(question) = event {
                let QuestionKind::Password { attempt, .. } = question.kind else {
                    panic!("unexpected question while testing {name}");
                };
                attempts.push(attempt);
                let password = Secret::new(if attempt == 1 {
                    b"wrong fixture password"
                } else {
                    password
                });
                test.answer(question.id, Answer::Password { password })
                    .unwrap();
            }
        }
        let result = test.wait();
        assert_eq!(attempts, [1, 2], "{name}");
        assert!(result.succeeded(), "{name}: {:?}", result.error);
        assert!(matches!(result.outcome, Some(job::Outcome::Tested { entries }) if entries > 0));
        assert!(result.written.is_empty());

        let skipped = engine.start(request).unwrap();
        while let Some(event) = skipped.events().recv() {
            if let Event::Question(question) = event {
                skipped.answer(question.id, Answer::Skip).unwrap();
            }
        }
        let skipped = skipped.wait();
        assert_eq!(
            skipped.error.unwrap().kind,
            ErrorKind::PasswordRequired,
            "{name}"
        );
        assert!(skipped.written.is_empty());
    }
}

#[test]
fn verified_create_with_a_password_preserves_the_intent_and_hides_7z_names() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("résumé.txt");
    fs::write(&input, b"protected contents").unwrap();
    for extension in ["zip", "7z"] {
        let archive = dir.path().join(format!("created.{extension}"));
        let mut create = CreateMapped {
            archive: archive.clone(),
            sources: vec![SourceMapping {
                source: input.clone(),
                member: input.file_name().unwrap().into(),
            }],
            excludes: vec![],
            follow_symlinks: false,
            one_file_system: false,
            encoding: Default::default(),
            overwrite: Default::default(),
        };
        create.encoding.encrypt_with_password = true;
        let request = Request::CreateMapped(create);
        let recorded = serde_json::to_vec(&request).unwrap();
        let replayed = serde_json::from_slice::<Request>(&recorded).unwrap();
        let engine = Engine::new();
        let missing = engine.run(replayed);
        assert_eq!(missing.error.unwrap().kind, ErrorKind::PasswordRequired);
        assert!(!archive.exists());

        let password = Secret::new("fixture káva 雪".as_bytes());
        let job = engine
            .start_with_password(request, password.clone(), Default::default())
            .unwrap();
        let mut verified = false;
        while let Some(event) = job.events().recv() {
            if matches!(event, Event::Phase(xc_core::progress::Phase::Verifying)) {
                verified = true;
            }
        }
        let result = job.wait();
        assert!(result.succeeded(), "{:?}", result.error);
        assert!(verified);
        assert!(
            !recorded
                .windows(password.expose().len())
                .any(|w| w == password.expose())
        );

        if extension == "7z" {
            assert_eq!(
                ArchiveIndex::open(&archive).unwrap_err().kind(),
                &ErrorKind::PasswordRequired
            );
        } else {
            let visible = ArchiveIndex::open(&archive).unwrap();
            let member = visible.entries().next().unwrap();
            assert_eq!(member.name, "résumé.txt");
            assert!(member.encrypted);
        }
        let index =
            ArchiveIndex::open_with(&archive, &OpenOptions::new().password(password).unwrap())
                .unwrap();
        assert_eq!(index.info().encrypted_headers, extension == "7z");
        let member = index.entries().next().unwrap();
        assert_eq!(member.name, "résumé.txt");
        assert!(member.encrypted);
        assert_eq!(index.preview(member.id, 64).unwrap(), b"protected contents");
    }
}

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
        limits: Default::default(),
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
fn encrypted_rar5_reports_the_backend_gap() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("locked.rar");
    fs::write(&archive, include_bytes!("fixtures/rar5-encrypted.rar")).unwrap();
    let output = dir.path().join("out");
    let result = Engine::new().run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
    let kind = result.error.unwrap().kind;
    assert!(
        matches!(kind, ErrorKind::UnsupportedMethod { .. }),
        "{kind:?}"
    );
    assert!(!output.exists());
}

/// ENC-2: the names are hidden too, and empty files and links between the others change nothing.
#[test]
fn writes_7z_archives_that_only_the_password_opens() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("s");
    fs::create_dir_all(source.join("b/empty folder")).unwrap();
    let text: String = (0..200_000).map(|n| format!("{n} zanzibar\n")).collect();
    fs::write(source.join("a"), &text).unwrap();
    fs::write(source.join("b/none"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../a", source.join("b/zanzibar link")).unwrap();
    fs::write(source.join("c"), "short").unwrap();
    fs::write(source.join("d"), "").unwrap();
    let password = Arc::new(archive_secret::Secret::from_input(PASSWORD.to_vec()).unwrap());
    for (name, encryption) in [("locked.7z", Some(ZipEncryption::Aes)), ("open.7z", None)] {
        let archive = dir.path().join(name);
        let made = archive_secret::with(
            encryption.is_some().then(|| Arc::clone(&password)),
            encryption,
            || {
                job::run(
                    &Request::CreateMapped(CreateMapped {
                        archive: archive.clone(),
                        sources: vec![SourceMapping {
                            source: source.clone(),
                            member: "s".into(),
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
            },
        );
        made.unwrap();
        let locked = encryption.is_some();
        let bytes = fs::read(&archive).unwrap();
        let hidden: Vec<u8> = "none".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let shows = |what: &[u8]| bytes.windows(what.len()).any(|part| part == what);
        assert!(!locked || !shows(&hidden) && !shows(b"zanzibar"));

        let engine = Engine::new();
        let output = dir.path().join(name.strip_suffix(".7z").unwrap());
        let extracted = if locked {
            assert_eq!(
                ArchiveIndex::open(&archive).unwrap_err().kind(),
                &ErrorKind::PasswordRequired
            );
            let wrong = engine.run_with_password(extract(&archive, &output), Secret::new(b"no"));
            assert_eq!(wrong.error.unwrap().kind, ErrorKind::WrongPassword);
            assert!(!output.exists());
            engine.run_with_password(extract(&archive, &output), Secret::new(PASSWORD))
        } else {
            engine.run(extract(&archive, &output))
        };
        assert!(extracted.succeeded(), "{extracted:?}");
        let root = output.join("s");
        assert!(fs::read_to_string(root.join("a")).unwrap() == text);
        assert_eq!(fs::read(root.join("c")).unwrap(), b"short");
        assert_eq!(fs::metadata(root.join("b/none")).unwrap().len(), 0);
        assert_eq!(fs::metadata(root.join("d")).unwrap().len(), 0);
        assert!(root.join("b/empty folder").is_dir());
        #[cfg(unix)]
        assert_eq!(
            fs::read_link(root.join("b/zanzibar link")).unwrap(),
            Path::new("../a")
        );

        let options = OpenOptions::new().password(Secret::new(PASSWORD)).unwrap();
        let index = ArchiveIndex::open_with(&archive, &options).unwrap();
        for info in index.entries().filter(|info| info.size > 0) {
            let expected = match info.name.as_str() {
                "s/a" => text.as_bytes(),
                "s/c" => b"short",
                _ => continue,
            };
            assert_eq!(info.encrypted, locked);
            let mut contents = Vec::new();
            index
                .read(info.id)
                .unwrap()
                .read_to_end(&mut contents)
                .unwrap();
            assert!(contents == expected, "{}", info.name);
        }
    }
}

/// The whole block is unpacked once, not once for each file.
#[test]
fn many_files_in_an_encrypted_7z_take_no_longer_than_their_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("s");
    fs::create_dir(&source).unwrap();
    for n in 0..1500 {
        fs::write(source.join(n.to_string()), format!("{n} ").repeat(500)).unwrap();
    }
    let archive = dir.path().join("many.7z");
    let password = Arc::new(archive_secret::Secret::from_input(PASSWORD.to_vec()).unwrap());
    archive_secret::with(Some(password), Some(ZipEncryption::Aes), || {
        job::run(
            &Request::CreateMapped(CreateMapped {
                archive: archive.clone(),
                sources: vec![SourceMapping {
                    source,
                    member: "s".into(),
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
    let output = dir.path().join("out");
    let started = std::time::Instant::now();
    let done = Engine::new().run_with_password(extract(&archive, &output), Secret::new(PASSWORD));
    assert!(done.succeeded(), "{done:?}");
    // Deriving the key once takes seconds without optimization; 1500 times took an hour.
    assert!(started.elapsed() < Duration::from_secs(120));
    assert_eq!(
        fs::read_to_string(output.join("s/1499")).unwrap(),
        "1499 ".repeat(500)
    );
}
