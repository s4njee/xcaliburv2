//! Creating and opening repositories, and where passwords come from (SEC-6).

use std::cell::Cell;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use xb_core::job::{ErrorKind, Secret};
use xb_core::password::Source;
use xb_core::repository::{Caches, Limits, create, open};
use xb_format::snapshot::{Compression, Encryption};

const PASSWORD: &str = "correct horse";

#[test]
fn a_password_opens_what_it_encrypted_and_nothing_else_does() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new/repo");
    let password = Secret::new(PASSWORD);
    let made = create(&path, Compression::Auto, Some(&password), None).unwrap();
    assert_eq!(made.config().encryption, Encryption::Age);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let opened = open(&path, Limits::default(), &mut |_| {
        Ok(Some(Secret::new(PASSWORD)))
    })
    .unwrap();
    assert_eq!(opened.config(), made.config());

    let asked = Cell::new(0);
    let error = open(&path, Limits::default(), &mut |attempt| {
        asked.set(attempt);
        Ok(Some(Secret::new("wrong")))
    })
    .err()
    .unwrap();
    assert_eq!((error.kind(), asked.get()), (&ErrorKind::WrongPassword, 3));
    let error = open(&path, Limits::default(), &mut |_| Ok(None))
        .err()
        .unwrap();
    assert_eq!(error.kind(), &ErrorKind::PasswordRequired);

    // The password and the key are in no object.
    let mut stack = vec![path];
    while let Some(next) = stack.pop() {
        if next.is_dir() {
            stack.extend(
                fs::read_dir(next)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else {
            let bytes = fs::read(&next).unwrap();
            for secret in [PASSWORD, "AGE-SECRET-KEY-1"] {
                let found = bytes
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes());
                // The specification explains what a key looks like.
                assert!(!found || next.ends_with("XXBACKUP-FORMAT.md"), "{next:?}");
            }
        }
    }
}

#[test]
fn an_open_repository_never_asks_and_others_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repo");
    create(&path, Compression::Off, None, None).unwrap();
    open(&path, Limits::default(), &mut |_| panic!("nothing to ask")).unwrap();
    let again = create(&path, Compression::Off, None, None).err().unwrap();
    assert!(again.to_string().contains("already"), "{again}");
    let used = dir.path().join("used");
    fs::create_dir(&used).unwrap();
    fs::write(used.join("letter"), "mine").unwrap();
    assert!(create(&used, Compression::Off, None, None).is_err());
    assert_eq!(fs::read_dir(&used).unwrap().count(), 1);
    for path in [used, dir.path().join("missing")] {
        let error = open(&path, Limits::default(), &mut |_| Ok(None))
            .err()
            .unwrap();
        assert!(error.to_string().contains("no repository"), "{error}");
    }
}

#[test]
fn caches_are_private_and_apart() {
    let dir = tempfile::tempdir().unwrap();
    let a = Caches::new(Some(dir.path()), "a").unwrap();
    let b = Caches::new(Some(dir.path()), "b").unwrap();
    assert_ne!(a.directory(), b.directory());
    let mode = fs::metadata(a.directory()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    a.index().unwrap();
    a.files(&[Path::new("/x")], Default::default()).unwrap();
    a.files(&[Path::new("/y")], Default::default()).unwrap();
    assert_eq!(
        fs::read_dir(a.directory())
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_str().unwrap().starts_with("files-")
            })
            .count(),
        2
    );
}

#[test]
fn passwords_come_from_files_commands_and_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("password");
    let read = |source: &Source| source.read().map(|secret| secret.expose().to_vec());
    for text in ["secret", "secret\n", "secret\r\n"] {
        fs::write(&file, text).unwrap();
        assert_eq!(read(&Source::File(file.clone())).unwrap(), b"secret");
    }
    for text in [
        b"".as_slice(),
        b"\n",
        b"one\ntwo\n",
        b"\xff",
        &[b'x'; (64 << 10) + 1],
    ] {
        fs::write(&file, text).unwrap();
        let error = read(&Source::File(file.clone())).unwrap_err().to_string();
        assert!(!error.contains("one"), "{error}");
    }
    let command = |text: &str| read(&Source::Command(text.into()));
    assert_eq!(command("printf 'a b\\n'").unwrap(), b"a b");
    assert!(command("printf canary; exit 3").is_err());
    assert!(command("true").is_err());

    let credentials = dir.path().join("credentials");
    fs::create_dir(&credentials).unwrap();
    let environment = |file: Option<&Path>, directory: Option<&Path>| {
        Source::from_environment(|name| match name {
            "XXB_PASSWORD_FILE" => file.map(OsString::from),
            "CREDENTIALS_DIRECTORY" => directory.map(OsString::from),
            _ => None,
        })
    };
    assert_eq!(environment(None, None), None);
    assert_eq!(environment(None, Some(&credentials)), None);
    let credential = credentials.join("xxbackup.password");
    fs::write(&credential, "x").unwrap();
    assert_eq!(
        environment(None, Some(&credentials)),
        Some(Source::File(credential))
    );
    assert_eq!(
        environment(Some(&file), Some(&credentials)),
        Some(Source::File(file.clone()))
    );
}
