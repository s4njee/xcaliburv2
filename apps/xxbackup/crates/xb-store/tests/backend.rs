use std::fs;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use xb_store::{Backend, Limited, LocalStore, RemoteStore, SftpStore, Store};

fn bytes(mut reader: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    reader.read_to_end(&mut data).unwrap();
    data
}

fn expect_error<T>(result: io::Result<T>, kind: ErrorKind) {
    match result {
        Ok(_) => panic!("expected {kind:?}"),
        Err(error) => assert_eq!(error.kind(), kind, "{error}"),
    }
}

fn conformance(backend: &dyn Backend) {
    assert!(backend.list("").unwrap().is_empty());

    let key = "parts/ab/first.tar";
    let sibling = "parts/ab/first.idx";
    let other = "parts/abc/second.tar";
    for (path, mut data) in [
        (key, b"abcdef".as_slice()),
        (sibling, b"index"),
        (other, b""),
    ] {
        backend.put_once(path, &mut data).unwrap();
    }
    expect_error(
        backend.put_once(key, &mut b"replacement".as_slice()),
        ErrorKind::AlreadyExists,
    );
    let size = backend.stat(key).unwrap().size;
    assert_eq!(size, 6);
    assert_eq!(bytes(backend.get(key).unwrap()), b"abcdef");
    assert_eq!(bytes(backend.get_range(key, 1..4).unwrap()), b"bcd");
    assert_eq!(bytes(backend.get_range(key, 6..6).unwrap()), b"");
    assert_eq!(bytes(backend.get_range(other, 0..0).unwrap()), b"");
    expect_error(backend.get_range(key, 1..7), ErrorKind::UnexpectedEof);
    expect_error(backend.get_range(key, 7..7), ErrorKind::UnexpectedEof);
    expect_error(backend.get_range(key, size..2), ErrorKind::InvalidInput);

    assert_eq!(backend.list("parts/ab/").unwrap(), [sibling, key]);
    assert_eq!(backend.list("parts/ab/fir").unwrap(), [sibling, key]);
    assert_eq!(backend.list("parts/ab").unwrap(), [sibling, key, other]);
    assert!(backend.list("parts/missing/").unwrap().is_empty());
    assert!(backend.list("parts/ab/first.tar/").unwrap().is_empty());
    for invalid in ["/parts/ab", "../outside", "parts//ab", "parts/./ab"] {
        expect_error(backend.get(invalid), ErrorKind::InvalidInput);
        expect_error(backend.list(invalid), ErrorKind::InvalidInput);
        expect_error(backend.delete(invalid), ErrorKind::InvalidInput);
    }
    backend.delete(key).unwrap();
    assert_eq!(backend.list("").unwrap(), [sibling, other]);
    expect_error(backend.get(key), ErrorKind::NotFound);
    expect_error(backend.stat(key), ErrorKind::NotFound);
    expect_error(backend.delete(key), ErrorKind::NotFound);

    assert!(backend.snapshot_names().unwrap().is_empty());
    assert!(backend.checkpoint_names().unwrap().is_empty());
    for path in [
        "snapshots/one/a",
        "snapshots/one/b",
        "snapshots/two.1.checkpoint.zst",
    ] {
        backend.put_once(path, &mut b"x".as_slice()).unwrap();
    }
    assert_eq!(backend.snapshot_names().unwrap(), ["one"]);
    assert_eq!(
        backend.checkpoint_names().unwrap(),
        ["two.1.checkpoint.zst"]
    );
}

/// `root` is where the backend keeps its files.
fn cleaning(backend: &dyn Backend, root: &Path) {
    let snapshots = root.join("snapshots");
    for name in ["empty", "used", "left"] {
        std::fs::create_dir_all(snapshots.join(name)).unwrap();
    }
    std::fs::create_dir_all(root.join("parts/00")).unwrap();
    std::fs::write(snapshots.join("used/a"), "a").unwrap();
    std::fs::write(snapshots.join("used/.pending-1"), "a").unwrap();
    std::fs::write(snapshots.join("left/.pending-2"), "a").unwrap();
    let now = std::time::SystemTime::now();
    let hour = std::time::Duration::from_secs(3600);
    assert_eq!(backend.clean(now - hour).unwrap(), 0);
    assert!(snapshots.join("used/.pending-1").exists());
    assert!(!snapshots.join("empty").exists());
    assert_eq!(backend.clean(now + hour).unwrap(), 2);
    assert!(!snapshots.join("left").exists());
    assert!(root.join("parts/00").exists());
    assert_eq!(backend.list("snapshots/").unwrap(), ["snapshots/used/a"]);
}

#[test]
fn local_backend_conforms() {
    let root = tempfile::tempdir().unwrap();
    let backend = LocalStore::open(root.path()).unwrap();
    let capabilities = backend.capabilities();
    assert!(capabilities.atomic_create);
    assert!(capabilities.range_read);
    assert!(!capabilities.object_lock);
    assert!(!capabilities.storage_classes);
    conformance(&backend);
}

/// Objects of every size that is uploaded in another way, read back in order
/// and in pieces.
fn large_objects(backend: &dyn Backend) {
    const MIB: usize = 1 << 20;
    let data: Vec<u8> = (0..20 * MIB as u32 / 4)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    for size in [8 * MIB - 1, 8 * MIB, 8 * MIB + 1, 20 * MIB] {
        let key = format!("parts/00/{size}.tar");
        backend.put_once(&key, &mut &data[..size]).unwrap();
        assert_eq!(backend.stat(&key).unwrap().size, size as u64);
        assert!(bytes(backend.get(&key).unwrap()) == data[..size], "{size}");
        expect_error(
            backend.put_once(&key, &mut &data[1..size]),
            ErrorKind::AlreadyExists,
        );
        let mut object = backend.get(&key).unwrap();
        for at in [size - 5, 3, 5 * MIB, 5 * MIB + 7, 0] {
            object.seek(SeekFrom::Start(at as u64)).unwrap();
            let mut piece = [0; 5];
            object.read_exact(&mut piece).unwrap();
            assert_eq!(piece, data[at..at + 5], "{size} at {at}");
        }
        backend.delete(&key).unwrap();
    }
}

#[test]
fn a_limit_holds_for_all_uploads_together() {
    let root = tempfile::tempdir().unwrap();
    let limited = Limited::new(LocalStore::open(root.path()).unwrap(), 1 << 20);
    conformance(&limited);
    let start = Instant::now();
    std::thread::scope(|scope| {
        for name in ["a", "b"] {
            let limited = &limited;
            scope.spawn(move || limited.put_once(name, &mut [7u8; 256 << 10].as_slice()));
        }
    });
    // Half a MiB in all, at one MiB per second.
    assert!(start.elapsed() >= Duration::from_millis(480));
    assert_eq!(bytes(limited.get("a").unwrap()).len(), 256 << 10);
}

fn memory() -> opendal::Operator {
    opendal::Operator::new(opendal::services::Memory::default()).unwrap()
}

#[test]
fn remote_backend_conforms_in_memory() {
    let backend = RemoteStore::with_operator(memory()).unwrap();
    xb_store::check_write_once(&backend).unwrap();
    conformance(&backend);
    large_objects(&backend);
}

#[test]
fn remote_backend_survives_errors() {
    use opendal::layers::{ChaosLayer, RetryLayer};
    let wait = Duration::from_millis(1);
    let retry = RetryLayer::new()
        .with_min_delay(wait)
        .with_max_delay(wait)
        .with_max_times(40);
    let backend = RemoteStore::with_operator(memory().layer(ChaosLayer::new(0.3)))
        .unwrap()
        .with_retry(retry);
    conformance(&backend);
    large_objects(&backend);
}

/// Run the system's SFTP server without ssh. `None` if there is none.
fn sftp(root: &Path, before: &str) -> Option<SftpStore> {
    let server = [
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/libexec/sftp-server",
    ]
    .into_iter()
    .find(|path| Path::new(path).exists());
    let Some(server) = server else {
        eprintln!("skipped: there is no sftp-server");
        return None;
    };
    let program = root.join("ssh");
    fs::write(&program, format!("#!/bin/sh\n{before}\nexec {server}\n")).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let address = format!("sftp://test{}/some/repository", root.display());
    Some(SftpStore::with_program(&address, program.into()).unwrap())
}

#[test]
fn sftp_backend_conforms() {
    let root = tempfile::tempdir().unwrap();
    let Some(backend) = sftp(root.path(), "") else {
        return;
    };
    xb_store::check_write_once(&backend).unwrap();
    conformance(&backend);
    large_objects(&backend);
    // Nothing unfinished stays.
    let mut left = vec![root.path().join("some/repository")];
    while let Some(directory) = left.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            assert!(!path.to_string_lossy().contains(".pending-"), "{path:?}");
            if path.is_dir() {
                left.push(path);
            }
        }
    }
}

#[test]
fn sftp_backend_survives_lost_connections() {
    let root = tempfile::tempdir().unwrap();
    let count = root.path().join("connections");
    let before = format!("echo >> {}\n(sleep 0.5; kill -9 $$) &", count.display());
    let Some(backend) = sftp(root.path(), &before) else {
        return;
    };
    let start = Instant::now();
    let mut round = 0;
    while start.elapsed() < Duration::from_secs(4) {
        round += 1;
        let data = vec![round; 9 << 20];
        let key = format!("parts/00/{round}.tar");
        backend.put_once(&key, &mut data.as_slice()).unwrap();
        assert!(bytes(backend.get(&key).unwrap()) == data);
        assert_eq!(backend.list("parts/").unwrap(), [key.as_str()]);
        backend.delete(&key).unwrap();
    }
    assert!(fs::read(count).unwrap().len() > 3);
}

#[test]
fn a_wrong_sftp_server_fails_at_once() {
    let root = tempfile::tempdir().unwrap();
    let Some(backend) = sftp(root.path(), "exit 255") else {
        return;
    };
    let start = Instant::now();
    expect_error(backend.list(""), ErrorKind::ConnectionRefused);
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// `scripts/test-sftp.sh` starts a server and sets the address of a new
/// directory.
#[test]
#[ignore = "needs an SSH server"]
fn sftp_backend_conforms_over_ssh() {
    let address = std::env::var("XXB_TEST_SFTP").expect("XXB_TEST_SFTP names the repository");
    let backend = SftpStore::open(&address).unwrap();
    xb_store::check_write_once(&backend).unwrap();
    conformance(&backend);
    large_objects(&backend);
    for key in backend.list("").unwrap() {
        backend.delete(&key).unwrap();
    }
}

/// `scripts/test-s3.sh` starts a server and sets the address of an empty
/// bucket or prefix.
#[test]
#[ignore = "needs an S3 server"]
fn s3_backend_conforms() {
    let address = std::env::var("XXB_TEST_S3").expect("XXB_TEST_S3 names the repository");
    let backend = RemoteStore::open(&address).unwrap();
    xb_store::check_write_once(&backend).unwrap();
    conformance(&backend);
    large_objects(&backend);
    for key in backend.list("").unwrap() {
        backend.delete(&key).unwrap();
    }
}

/// The same script makes a bucket with Object Lock.
#[test]
#[ignore = "needs an S3 server with Object Lock"]
fn locked_objects_stay_in_s3() {
    use xb_format::snapshot::{LockMode, ObjectLock};
    let address = std::env::var("XXB_TEST_S3_LOCK").expect("XXB_TEST_S3_LOCK names the repository");
    let open = |days| {
        let backend = RemoteStore::open(&address).unwrap();
        let mode = LockMode::Governance;
        backend.lock_objects(ObjectLock { mode, days }).unwrap();
        backend
    };
    let backend = open(4);
    // One is sent whole, the other in chunks.
    let large = vec![7; 9 << 20];
    for (key, data) in [
        ("parts/aa/1.tar", b"small".as_slice()),
        ("keys/a.age", &large),
    ] {
        backend.put_once(key, &mut &*data).unwrap();
        expect_error(backend.delete(key), ErrorKind::PermissionDenied);
        expect_error(
            backend.put_once(key, &mut b"other".as_slice()),
            ErrorKind::AlreadyExists,
        );
        assert!(bytes(backend.get(key).unwrap()) == data);
        // The time is new, and later most of it is over.
        assert!(!backend.extend_lock(key).unwrap());
        assert!(open(8).extend_lock(key).unwrap());
        assert!(!open(8).extend_lock(key).unwrap());
        expect_error(backend.delete(key), ErrorKind::PermissionDenied);
    }
    // Running commands remove their own records.
    for key in [
        "locks/a.json",
        "pending-deletes/a.json",
        "snapshots/a.1.checkpoint.zst",
    ] {
        backend.put_once(key, &mut b"{}".as_slice()).unwrap();
        assert!(!backend.extend_lock(key).unwrap());
        backend.delete(key).unwrap();
        expect_error(backend.get(key), ErrorKind::NotFound);
    }

    // Someone with the same credentials and other software: what they delete
    // or replace is hidden, and the version from before is still there.
    let plain = RemoteStore::open(&address).unwrap();
    plain.delete("parts/aa/1.tar").unwrap();
    expect_error(plain.get("parts/aa/1.tar"), ErrorKind::NotFound);
    let versions = plain.versions("parts/aa/1.tar").unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(
        plain.read_version("parts/aa/1.tar", &versions[0]).unwrap(),
        b"small"
    );
    expect_error(
        plain.delete_version("parts/aa/1.tar", &versions[0]),
        ErrorKind::PermissionDenied,
    );
}

const CRASH_KEY: &str = "parts/a0/object.tar";
const CRASH_BYTES: &[u8] = b"original object bytes";

struct StalledWrite {
    path: PathBuf,
    prefix: &'static [u8],
}

impl Read for StalledWrite {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if !self.prefix.is_empty() {
            return self.prefix.read(output);
        }
        announce_and_wait(&self.path)
    }
}

fn announce_and_wait(path: &Path) -> ! {
    fs::write(path, b"ready").unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
#[ignore = "subprocess for writer interruption tests"]
fn local_crash_worker() {
    let Some(root) = std::env::var_os("XXBACKUP_CRASH_REPO").map(PathBuf::from) else {
        return;
    };
    let signal = root.with_extension("ready");
    let backend = LocalStore::open(&root).unwrap();
    match std::env::var("XXBACKUP_CRASH_STAGE").unwrap().as_str() {
        "writing" => backend
            .put_once(
                CRASH_KEY,
                &mut StalledWrite {
                    path: signal,
                    prefix: &CRASH_BYTES[..4],
                },
            )
            .unwrap(),
        "published" => {
            let mut data = CRASH_BYTES;
            backend.put_once(CRASH_KEY, &mut data).unwrap();
            announce_and_wait(&signal);
        }
        stage => panic!("unknown crash stage {stage}"),
    }
}

fn kill_writer(root: &Path, stage: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "local_crash_worker"])
        .env("XXBACKUP_CRASH_REPO", root)
        .env("XXBACKUP_CRASH_STAGE", stage)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let signal = root.with_extension("ready");
    let ready = loop {
        if signal.is_file() {
            break true;
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let killed = child.kill();
    let status = child.wait().unwrap();
    assert!(ready, "writer did not reach {stage}: {status}");
    killed.unwrap();
    assert!(!status.success());
}

#[test]
fn killed_writer_leaves_no_visible_partial_object() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("repo");
    fs::create_dir(&root).unwrap();
    kill_writer(&root, "writing");

    let backend = LocalStore::open(&root).unwrap();
    assert!(backend.list("").unwrap().is_empty());
    expect_error(backend.get(CRASH_KEY), ErrorKind::NotFound);
    assert!(fs::read_dir(root.join("parts/a0")).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".pending-")
    }));
    let mut data = CRASH_BYTES;
    backend.put_once(CRASH_KEY, &mut data).unwrap();
    assert_eq!(backend.list("parts/").unwrap(), [CRASH_KEY]);
    assert_eq!(bytes(backend.get(CRASH_KEY).unwrap()), CRASH_BYTES);
}

#[test]
fn killed_writer_keeps_acknowledged_object() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("repo");
    fs::create_dir(&root).unwrap();
    kill_writer(&root, "published");

    let backend = LocalStore::open(&root).unwrap();
    assert_eq!(backend.list("parts/").unwrap(), [CRASH_KEY]);
    assert_eq!(bytes(backend.get(CRASH_KEY).unwrap()), CRASH_BYTES);
    expect_error(
        backend.put_once(CRASH_KEY, &mut b"replacement".as_slice()),
        ErrorKind::AlreadyExists,
    );
}

#[test]
fn cleaning_takes_only_what_is_no_object() {
    let root = tempfile::tempdir().unwrap();
    cleaning(&LocalStore::open(root.path()).unwrap(), root.path());
    let root = tempfile::tempdir().unwrap();
    if let Some(backend) = sftp(root.path(), "") {
        cleaning(&backend, &root.path().join("some/repository"));
    }
}
