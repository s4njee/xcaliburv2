//! A browse session end to end: the server on one end of a socket pair, the client on the other.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;

use xs_browse::{Client, Failure, Kind};

fn session() -> Client {
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    thread::spawn(move || {
        let _ = xs_browse::server::serve(far, far_out);
    });
    let near_out = near.try_clone().unwrap();
    Client::over(near, near_out, "test").unwrap()
}

fn b(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}

#[test]
fn lists_stats_and_reads_with_byte_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Linux keeps any bytes; APFS refuses names that aren't UTF-8 (EILSEQ).
    let mut odd = OsStr::from_bytes(b"caf\xe9 \xff.txt");
    if fs::write(root.join(odd), b"hello, remote").is_err() {
        odd = OsStr::new("café ✓.txt");
        fs::write(root.join(odd), b"hello, remote").unwrap();
    }
    fs::create_dir(root.join("sub")).unwrap();
    std::os::unix::fs::symlink("sub", root.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", root.join("dangling")).unwrap();

    let client = session();
    assert_eq!(client.server_version(), env!("CARGO_PKG_VERSION"));
    assert!(!client.home().is_empty());

    let mut names: Vec<(Vec<u8>, Kind, Vec<u8>)> =
        client.list(b(root)).unwrap().into_iter().map(|e| (e.name, e.kind, e.link)).collect();
    names.sort();
    assert_eq!(
        names,
        [
            (odd.as_bytes().to_vec(), Kind::File, vec![]),
            (b"dangling".to_vec(), Kind::Symlink, b"nowhere".to_vec()),
            (b"link".to_vec(), Kind::Symlink, b"sub".to_vec()),
            (b"sub".to_vec(), Kind::Dir, vec![]),
        ]
    );

    let file = root.join(odd);
    let entry = client.stat(b(&file), false).unwrap();
    assert_eq!(entry.size, 13);
    assert_eq!(entry.mode & 0o170000, 0o100000);
    assert_eq!(client.stat(b(&root.join("link")), true).unwrap().kind, Kind::Dir);
    assert_eq!(client.stat(b(&root.join("link")), false).unwrap().kind, Kind::Symlink);

    assert_eq!(client.read(b(&file), 0, 100).unwrap(), b"hello, remote");
    assert_eq!(client.read(b(&file), 7, 3).unwrap(), b"rem");
    assert_eq!(client.read(b(&file), 50, 3).unwrap(), b"");

    let space = client.statfs(b(root)).unwrap();
    assert!(space.blocks > 0 && space.block_size > 0);
}

#[test]
fn failures_arrive_as_this_machines_errors() {
    let dir = tempfile::tempdir().unwrap();
    let client = session();
    let missing = dir.path().join("missing");
    let error = client.stat(b(&missing), false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(client.list(b(&missing)).unwrap_err().raw_os_error(), None, "the message is kept");
    fs::write(dir.path().join("f"), b"x").unwrap();
    let error = client.list(b(&dir.path().join("f"))).unwrap_err();
    assert!(error.to_string().contains(&io::Error::from_raw_os_error(libc_enotdir()).to_string()));
    assert_eq!(
        client.read(b(dir.path()), 0, 10).unwrap_err().to_string(),
        Failure::IsADirectory.into_error(&io::Error::from_raw_os_error(Failure::IsADirectory.errno()).to_string()).to_string()
    );
    // A FIFO with no writer is refused at once, not waited on.
    let fifo = dir.path().join("pipe");
    let name = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert_eq!(client.read(b(&fifo), 0, 10).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    // A relative path is refused, not resolved against anything.
    assert_eq!(client.stat(b"relative", false).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    // The session is still usable after all that.
    assert_eq!(client.stat(b(dir.path()), false).unwrap().kind, Kind::Dir);
}

fn libc_enotdir() -> i32 {
    Failure::NotADirectory.errno()
}

#[test]
fn big_folders_and_big_files_while_other_requests_run() {
    let dir = tempfile::tempdir().unwrap();
    let many = dir.path().join("many");
    fs::create_dir(&many).unwrap();
    for i in 0..3000 {
        fs::write(many.join(format!("file-{i:05}")), b"").unwrap();
    }
    let big: Vec<u8> = (0..(9 << 20) + 123).map(|i| (i % 251) as u8).collect();
    fs::write(dir.path().join("big"), &big).unwrap();

    let client = Arc::new(session());
    let threads: Vec<_> = (0..6)
        .map(|i| {
            let client = client.clone();
            let root = dir.path().to_owned();
            let big = big.clone();
            thread::spawn(move || {
                if i % 2 == 0 {
                    let mut batches = 0;
                    let mut count = 0;
                    client
                        .list_each(b(&root.join("many")), |batch| {
                            batches += 1;
                            count += batch.len();
                        })
                        .unwrap();
                    assert_eq!(count, 3000);
                    assert!(batches >= 6, "sent in batches, not one frame: {batches}");
                } else {
                    // Longer than one server read: the client asks again.
                    let got = client.read(b(&root.join("big")), 1, u64::MAX / 2).unwrap();
                    assert_eq!(got, big[1..]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn a_lost_connection_fails_every_request_clearly() {
    let (near, far) = UnixStream::pair().unwrap();
    let far_out = far.try_clone().unwrap();
    let server = thread::spawn(move || {
        // Answer the hello, then hang up.
        let (a, b) = UnixStream::pair().unwrap();
        drop((a, b));
        let mut input = far;
        let frame = xs_wire::read_frame(&mut input).unwrap().unwrap();
        assert_eq!(frame.kind, xs_browse::HELLO);
        let mut e = xs_wire::Encoder::new();
        e.var(1).var(1 << 20).str("/home/x").str("9");
        xs_wire::write_frame(&mut &far_out, xs_browse::HELLO, &e.into_bytes()).unwrap();
    });
    let near_out = near.try_clone().unwrap();
    let client = Client::over(near, near_out, "mars").unwrap();
    server.join().unwrap();
    let error = client.stat(b"/", false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    assert!(error.to_string().contains("the connection to mars closed"), "{error}");
    assert!(client.is_closed());
    assert_eq!(client.list(b"/").unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
}

#[test]
fn starting_says_what_is_missing_on_the_other_end() {
    let mut none = Command::new("sh");
    none.args(["-c", "exit 127"]);
    let error = Client::spawn(none, "mars").err().unwrap();
    assert_eq!(error.to_string(), "xs isn't installed on mars");

    let mut old = Command::new("sh");
    old.args(["-c", "echo 'xs: --browse: unknown option' >&2; exit 1"]);
    let error = Client::spawn(old, "mars").err().unwrap();
    assert_eq!(error.to_string(), "the xs on mars is too old to browse; update it there");

    let mut other = Command::new("sh");
    other.args(["-c", "echo 'ssh: connect to host mars port 22: No route to host' >&2; exit 255"]);
    let error = Client::spawn(other, "mars").err().unwrap();
    assert!(error.to_string().contains("No route to host"), "{error}");
}

#[test]
fn the_remote_lookup_tries_the_named_program_first() {
    let script = xs_browse::client::lookup_script(Some(OsStr::new("~/bin/xs it's")));
    let text = script.to_string_lossy();
    assert!(text.starts_with("set -- --browse; export XS_BROWSE_WRITE=1; p='~/bin/xs it'\\''s';"), "{text}");
    assert!(text.ends_with("exit 127"));
    // Run it locally with nothing installed: it must end in 127, not run anything else.
    let status = Command::new("/bin/sh")
        .arg("-c")
        .arg(&script)
        .env("PATH", "/nonexistent")
        .env("HOME", "/nonexistent")
        .env_remove("XSYNC_REMOTE_PATH")
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(127));
}

/// The real program, on the command line `XS_BROWSE_COMMAND` gives (for example
/// `target/debug/xs --browse`, or `ssh mac ~/xs --browse`). A manual check.
#[test]
#[ignore]
fn a_real_server() {
    let Ok(line) = std::env::var("XS_BROWSE_COMMAND") else {
        return;
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut command = Command::new(words[0]);
    command.args(&words[1..]);
    let started = std::time::Instant::now();
    let client = Client::spawn(command, "real").unwrap();
    let opened = started.elapsed();
    let home = client.home().to_vec();
    let started = std::time::Instant::now();
    let entries = client.list(&home).unwrap();
    let listed = started.elapsed();
    let started = std::time::Instant::now();
    let space = client.statfs(&home).unwrap();
    let stat = client.stat(&home, true).unwrap();
    let round_trip = started.elapsed() / 2;
    eprintln!(
        "server {} · home {} · {} entries · opened in {opened:?}, listed in {listed:?}, \
         one request {round_trip:?} · {} GB free",
        client.server_version(),
        String::from_utf8_lossy(&home),
        entries.len(),
        space.available * space.block_size / 1_000_000_000,
    );
    assert_eq!(stat.kind, Kind::Dir);
    if let Some(file) = entries.iter().find(|e| e.kind == Kind::File && e.size > 0) {
        let mut path = home.clone();
        path.push(b'/');
        path.extend_from_slice(&file.name);
        let data = client.read(&path, 0, 1 << 20).unwrap();
        assert_eq!(data.len() as u64, file.size.min(1 << 20));
    }
}
