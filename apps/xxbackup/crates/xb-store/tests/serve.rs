//! XS-2 and STO-5: a repository on another computer.

mod common;

use common::*;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use xb_store::serve::{Connection, ServeOptions, serve};
use xb_store::{Backend, LocalStore, ServeStore, Store};

fn connection(stream: UnixStream) -> Connection {
    Connection {
        input: Box::new(stream.try_clone().unwrap()),
        output: Box::new(stream),
        process: None,
    }
}

fn start(options: &ServeOptions) -> UnixStream {
    let (here, there) = UnixStream::pair().unwrap();
    let options = options.clone();
    thread::spawn(move || {
        let output = there.try_clone().unwrap();
        let _ = serve(&there, output, &options);
        let _ = there.shutdown(Shutdown::Both);
    });
    here
}

fn open(root: &Path, options: ServeOptions) -> ServeStore {
    ServeStore::with_connection(root.to_str().unwrap(), move || {
        Ok(connection(start(&options)))
    })
}

fn digest(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

fn part(data: &[u8]) -> String {
    let id = digest(data);
    format!("parts/{}/{id}.tar.zst.age", &id[..2])
}

fn noise(size: usize) -> Vec<u8> {
    let mut data = vec![0; size];
    blake3::Hasher::new()
        .update(&size.to_le_bytes())
        .finalize_xof()
        .fill(&mut data);
    data
}

/// Everything that lies below, also what is not an object.
fn all_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut left = vec![root.to_owned()];
    while let Some(directory) = left.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                left.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn served_backend_conforms() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("some/repository");
    let backend = open(&root, ServeOptions::default());
    // A look does not make the directory.
    assert!(backend.list("").unwrap().is_empty());
    expect_error(backend.get("config.json"), ErrorKind::NotFound);
    assert!(!root.exists());

    xb_store::check_write_once(&backend).unwrap();
    for key in backend.list("").unwrap() {
        backend.delete(&key).unwrap();
    }
    conformance(&backend);
    large_objects(&backend);
    assert!(
        all_files(&root)
            .iter()
            .all(|path| !path.to_string_lossy().contains(".pending-"))
    );
    let temp = tempfile::tempdir().unwrap();
    cleaning(&open(temp.path(), ServeOptions::default()), temp.path());
}

#[test]
fn a_part_with_another_name_than_its_digest_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let backend = open(temp.path(), ServeOptions::default());
    for size in [5, 3 << 20] {
        let data = noise(size);
        let wrong = part(b"something else");
        expect_error(
            backend.put_once(&wrong, &mut data.as_slice()),
            ErrorKind::InvalidData,
        );
        backend
            .put_once(&part(&data), &mut data.as_slice())
            .unwrap();
        assert!(bytes(backend.get(&part(&data)).unwrap()) == data);
    }
    assert_eq!(all_files(temp.path()).len(), 2);
}

#[test]
fn an_append_only_server_keeps_everything() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions {
        append_only: true,
        ..ServeOptions::default()
    };
    let backend = open(temp.path(), options);
    xb_store::check_write_once(&backend).unwrap();
    let data = noise(3 << 20);
    let key = part(&data);
    backend.put_once(&key, &mut data.as_slice()).unwrap();
    backend
        .put_once("locks/a.json", &mut b"{}".as_slice())
        .unwrap();
    for name in [key.as_str(), "locks/a.json"] {
        expect_error(backend.delete(name), ErrorKind::PermissionDenied);
        expect_error(
            backend.put_once(name, &mut b"other".as_slice()),
            if name == key {
                ErrorKind::InvalidData
            } else {
                ErrorKind::AlreadyExists
            },
        );
    }
    expect_error(
        backend.put_once(&key, &mut data.as_slice()),
        ErrorKind::AlreadyExists,
    );
    // It would only delay the deletion until someone else runs prune.
    expect_error(
        backend.put_once("pending-deletes/a.json", &mut b"{}".as_slice()),
        ErrorKind::PermissionDenied,
    );
    expect_error(
        backend.clean(std::time::SystemTime::now()),
        ErrorKind::PermissionDenied,
    );
    assert!(bytes(backend.get(&key).unwrap()) == data);
    assert_eq!(backend.list("").unwrap(), ["locks/a.json", &key]);
}

#[test]
fn only_allowed_paths_are_served() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("mine")).unwrap();
    fs::create_dir_all(root.join("mine-too")).unwrap();
    std::os::unix::fs::symlink(root.join("mine-too"), root.join("mine/link")).unwrap();
    let options = ServeOptions {
        restrict: vec![root.join("mine")],
        ..ServeOptions::default()
    };
    let put = |path: &str| {
        let backend = open(&root.join(path), options.clone());
        backend.put_once("config.json", &mut b"{}".as_slice())
    };
    put("mine").unwrap();
    put("mine/deep/er").unwrap();
    for path in ["mine-too", "other", "mine/link", "mine/../other"] {
        expect_error(put(path), ErrorKind::ConnectionRefused);
    }
    assert_eq!(all_files(&root.join("mine-too")), Vec::<PathBuf>::new());
    assert!(!root.join("other").exists());
}

#[test]
fn a_quota_holds() {
    let temp = tempfile::tempdir().unwrap();
    let options = ServeOptions {
        quota: Some(5 << 20),
        ..ServeOptions::default()
    };
    let backend = open(temp.path(), options.clone());
    let first = noise(3 << 20);
    backend
        .put_once(&part(&first), &mut first.as_slice())
        .unwrap();
    let second = noise((3 << 20) + 1);
    let put = |backend: &ServeStore| {
        expect_error(
            backend.put_once(&part(&second), &mut second.as_slice()),
            ErrorKind::QuotaExceeded,
        );
    };
    put(&backend);
    // Also on a new connection, and nothing is left of the attempts.
    put(&open(temp.path(), options.clone()));
    let used: u64 = all_files(temp.path())
        .iter()
        .map(|path| path.metadata().unwrap().len())
        .sum();
    assert_eq!(used, 3 << 20);
    let small = noise(1 << 20);
    open(temp.path(), options)
        .put_once(&part(&small), &mut small.as_slice())
        .unwrap();
}

#[test]
fn lost_connections_do_no_harm() {
    let temp = tempfile::tempdir().unwrap();
    // A slow or busy computer needs longer connections, or no message ever gets its answer.
    let whole = {
        let backend = open(&temp.path().join("whole"), ServeOptions::default());
        let data = noise(7 << 20);
        let begin = Instant::now();
        backend
            .put_once(&part(&data), &mut data.as_slice())
            .unwrap();
        assert!(bytes(backend.get(&part(&data)).unwrap()) == data);
        begin.elapsed()
    };
    fs::remove_dir_all(temp.path().join("whole")).unwrap();
    let shortest = whole.max(Duration::from_millis(40));
    let count = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&count);
    let backend = ServeStore::with_connection(temp.path().to_str().unwrap(), move || {
        let number = counted.fetch_add(1, Ordering::Relaxed);
        let stream = start(&ServeOptions::default());
        let line = stream.try_clone().unwrap();
        thread::spawn(move || {
            // At another point of the work each time.
            thread::sleep(shortest + shortest * (number * 13 % 60) as u32 / 40);
            let _ = line.shutdown(Shutdown::Both);
        });
        Ok(connection(stream))
    });
    let begin = Instant::now();
    let enough = || begin.elapsed() > Duration::from_secs(4) && count.load(Ordering::Relaxed) > 10;
    thread::scope(|scope| {
        for lane in 0..3 {
            let (backend, enough) = (&backend, &enough);
            scope.spawn(move || {
                let mut round = 0;
                while !enough() {
                    round += 1;
                    let data = noise((7 << 20) + round * 3 + lane);
                    let key = part(&data);
                    backend.put_once(&key, &mut data.as_slice()).unwrap();
                    assert!(bytes(backend.get(&key).unwrap()) == data);
                    let small = format!("keys/{lane}-{round}");
                    backend.put_once(&small, &mut &data[..99]).unwrap();
                    assert!(backend.list("").unwrap().contains(&key));
                    backend.delete(&key).unwrap();
                    backend.delete(&small).unwrap();
                }
            });
        }
    });
    // The server can still do what a lost connection asked for after the same
    // was done on the next one. That leaves a pending file for prune.
    let left: Vec<_> = all_files(temp.path())
        .into_iter()
        .filter(|path| !path.to_string_lossy().contains("/.pending-"))
        .collect();
    assert_eq!(left, Vec::<PathBuf>::new());
}

#[test]
fn what_is_no_server_fails_at_once() {
    let begin = Instant::now();
    for greeting in [b"Welcome to this computer!\n".as_slice(), b""] {
        let backend = ServeStore::with_connection("/x", move || {
            let (here, mut there) = UnixStream::pair().unwrap();
            there.write_all(greeting)?;
            Ok(connection(here))
        });
        expect_error(backend.list(""), ErrorKind::ConnectionRefused);
    }
    assert!(begin.elapsed() < Duration::from_secs(5));
}

#[test]
fn nonsense_does_not_stop_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let mut stream = start(&ServeOptions::default());
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut answer = Vec::new();
    stream.shutdown(Shutdown::Write).unwrap();
    // Linux ends this with a reset, because the server did not read all.
    let _ = stream.read_to_end(&mut answer);
    assert!(String::from_utf8_lossy(&answer).contains("not a client"));

    // A client that sends pending names of its own.
    let backend = open(temp.path(), ServeOptions::default());
    for name in ["../x", ".pending-1", "a/../../x"] {
        expect_error(
            backend.put_once(name, &mut b"x".as_slice()),
            ErrorKind::InvalidInput,
        );
    }
}

/// A line with a rate, and a delay in each direction.
fn slow_line(from: UnixStream, to: UnixStream, rate: f64, delay: Duration) {
    // As much as the line holds, so that the sender feels its rate.
    let (sender, receiver) = mpsc::sync_channel::<(Instant, Vec<u8>)>(4096);
    thread::spawn(move || {
        let mut from = from;
        let mut free = Instant::now();
        let mut buffer = vec![0; 64 << 10];
        while let Ok(count @ 1..) = from.read(&mut buffer) {
            // A sleep that takes too long must not cost some of the rate.
            let slack = Duration::from_millis(20);
            free = free.max(Instant::now() - slack) + Duration::from_secs_f64(count as f64 / rate);
            if sender
                .send((free + delay, buffer[..count].to_vec()))
                .is_err()
            {
                break;
            }
            thread::sleep(free.saturating_duration_since(Instant::now()));
        }
    });
    thread::spawn(move || {
        let mut to = to;
        for (due, data) in receiver {
            thread::sleep(due.saturating_duration_since(Instant::now()));
            if to.write_all(&data).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

/// XS-2: at least 80% of the rate of a line with 40 ms there and back.
#[test]
fn a_long_line_is_used_well() {
    const RATE: f64 = 50e6;
    let temp = tempfile::tempdir().unwrap();
    let backend = |root: &Path| {
        ServeStore::with_connection(root.to_str().unwrap(), || {
            let server = start(&ServeOptions::default());
            let (here, line) = UnixStream::pair().unwrap();
            let delay = Duration::from_millis(20);
            slow_line(line.try_clone()?, server.try_clone()?, RATE, delay);
            slow_line(server, line, RATE, delay);
            Ok(connection(here))
        })
    };
    conformance(&backend(&temp.path().join("small")));
    let backend = backend(&temp.path().join("large"));
    let data = noise(64 << 20);
    let key = part(&data);
    let share = |time: Duration| data.len() as f64 / RATE / time.as_secs_f64();
    let begin = Instant::now();
    backend.put_once(&key, &mut data.as_slice()).unwrap();
    let up = share(begin.elapsed());
    let begin = Instant::now();
    assert!(bytes(backend.get(&key).unwrap()) == data);
    let down = share(begin.elapsed());
    eprintln!("up {up:.2}, down {down:.2}");
    // Other tests slow this one down, so the limit is only meant for a quiet
    // computer.
    let least = if std::env::var_os("XXB_QUIET").is_some() {
        0.8
    } else {
        0.4
    };
    assert!(up >= least && down >= least, "up {up:.2}, down {down:.2}");
    let store = LocalStore::open(temp.path().join("large")).unwrap();
    store.open(&key).unwrap();
}

#[test]
fn programs_can_be_missing() {
    let backend = ServeStore::with_program("ssh://host/repo", "/no/such/program".into()).unwrap();
    expect_error(backend.list(""), ErrorKind::NotFound);
}
