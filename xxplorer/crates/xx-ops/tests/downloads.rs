//! The download queue against a loopback server that misbehaves on request (DL-02).
#![cfg(unix)]
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use xx_ops::downloads::*;

#[cfg(target_os = "macos")]
mod disk_image;

const MIB: usize = 1 << 20;

/// What the server does with a request.
#[derive(Clone)]
struct Reply {
    status: u16,
    headers: String,
    ranges: bool,
    etag: Option<String>,
    /// Say how long a whole file is.
    length: bool,
    /// Claim this size instead of the real one.
    claim: Option<u64>,
    /// Drop the connection after this many bytes of body.
    cut: Option<usize>,
    /// Bytes a second, or 0 for as fast as it goes.
    speed: usize,
}

fn good() -> Reply {
    Reply {
        status: 200,
        headers: String::new(),
        ranges: true,
        etag: Some("\"one\"".into()),
        length: true,
        claim: None,
        cut: None,
        speed: 0,
    }
}

fn status(status: u16) -> Reply {
    Reply { status, ..good() }
}

fn slow(speed: usize) -> Reply {
    Reply { speed, ..good() }
}

/// Called with the path and how many requests for it came before, probes included.
type Plan = Box<dyn Fn(&str, usize) -> Reply + Send + Sync>;

struct State {
    bytes: Vec<u8>,
    plan: Plan,
    requests: Mutex<Vec<String>>,
    /// Each request's path and `Authorization` header.
    tokens: Mutex<Vec<(String, Option<String>)>>,
    /// First and last byte of every range asked for.
    ranges: Mutex<Vec<(usize, usize)>>,
    sent: AtomicU64,
    open: Mutex<Vec<Arc<TcpStream>>>,
    most_open: AtomicUsize,
    stop: AtomicBool,
}

struct Server {
    url: String,
    state: Arc<State>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(size: usize, plan: impl Fn(&str, usize) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(State {
            bytes: (0..size).map(|i| ((i * 7 + i / 251) % 251) as u8).collect(),
            plan: Box::new(plan),
            requests: Mutex::default(),
            tokens: Mutex::default(),
            ranges: Mutex::default(),
            sent: AtomicU64::new(0),
            open: Mutex::default(),
            most_open: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        });
        let shared = state.clone();
        let thread = std::thread::spawn(move || {
            std::thread::scope(|threads| {
                while !shared.stop.load(SeqCst) {
                    match listener.accept() {
                        Ok((connection, _)) => {
                            let state = &shared;
                            let connection = Arc::new(connection);
                            let mut open = state.open.lock().unwrap();
                            // Those the client has closed can still be ending here.
                            open.retain(|connection| !closed_by_client(connection));
                            open.push(connection.clone());
                            state.most_open.fetch_max(open.len(), SeqCst);
                            drop(open);
                            threads.spawn(move || {
                                let _ = serve(&connection, state);
                                // Counted as closed before the client can know that it is.
                                let mut open = state.open.lock().unwrap();
                                open.retain(|other| !Arc::ptr_eq(other, &connection));
                            });
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
            });
        });
        Self {
            url,
            state,
            thread: Some(thread),
        }
    }

    fn link(&self, path: &str, folder: &Path) -> NewDownload {
        NewDownload {
            url: parse_url(&format!("{}/{path}", self.url)).unwrap(),
            folder: folder.into(),
            name: None,
            paused: false,
            streams: None,
            check: None,
        }
    }

    fn requests(&self, path: &str) -> usize {
        let requests = self.state.requests.lock().unwrap();
        requests.iter().filter(|p| *p == path).count()
    }

    fn sent(&self) -> u64 {
        self.state.sent.load(SeqCst)
    }

    #[track_caller]
    fn assert_whole(&self, file: &Path) {
        assert!(
            fs::read(file).unwrap() == self.state.bytes,
            "{file:?} differs"
        );
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.stop.store(true, SeqCst);
        let _ = self.thread.take().unwrap().join();
    }
}

fn closed_by_client(connection: &TcpStream) -> bool {
    use rustix::net::{RecvFlags, recv};
    let look = RecvFlags::PEEK | RecvFlags::DONTWAIT;
    match recv(connection, &mut [0; 1], look) {
        Ok((_, received)) => received == 0,
        Err(error) => error != rustix::io::Errno::AGAIN,
    }
}

fn serve(mut connection: &TcpStream, state: &State) -> std::io::Result<()> {
    // On a Mac an accepted socket is non-blocking, as its listener is.
    connection.set_nonblocking(false)?;
    connection.set_read_timeout(Some(Duration::from_secs(5)))?;
    connection.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(connection);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let path = line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .trim_start_matches('/')
        .to_owned();
    let (mut range, mut token) = (None, None);
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        let lower = line.trim().to_ascii_lowercase();
        if lower.starts_with("authorization: ") {
            token = Some(line.trim()[15..].to_owned());
        }
        if let Some((first, last)) = lower
            .strip_prefix("range: bytes=")
            .and_then(|r| r.split_once('-'))
        {
            range = Some((
                first.parse::<usize>().unwrap(),
                last.parse::<usize>().unwrap(),
            ));
        }
    }
    state.tokens.lock().unwrap().push((path.clone(), token));
    let before = {
        let mut requests = state.requests.lock().unwrap();
        let before = requests.iter().filter(|p| **p == path).count();
        requests.push(path.clone());
        before
    };
    let reply = (state.plan)(&path, before);
    let etag = reply
        .etag
        .map(|tag| format!("ETag: {tag}\r\n"))
        .unwrap_or_default();
    let head = format!("{}{etag}Connection: close\r\n", reply.headers);
    if reply.status != 200 {
        return write!(
            connection,
            "HTTP/1.1 {} No\r\n{head}Content-Length: 0\r\n\r\n",
            reply.status
        );
    }
    let size = reply.claim.unwrap_or(state.bytes.len() as u64);
    let body = match range.filter(|_| reply.ranges) {
        Some((first, last)) => {
            state.ranges.lock().unwrap().push((first, last));
            write!(
                connection,
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {first}-{last}/{size}\r\nContent-Length: {}\r\n{head}\r\n",
                last - first + 1
            )?;
            &state.bytes[first..=last]
        }
        None => {
            let length = if reply.length {
                format!("Content-Length: {size}\r\n")
            } else {
                String::new()
            };
            write!(connection, "HTTP/1.1 200 OK\r\n{length}{head}\r\n")?;
            &state.bytes[..]
        }
    };
    let (began, mut sent) = (Instant::now(), 0);
    let end = reply.cut.unwrap_or(body.len()).min(body.len());
    for chunk in body[..end].chunks(16 << 10) {
        if state.stop.load(SeqCst) {
            return Ok(());
        }
        connection.write_all(chunk)?;
        state.sent.fetch_add(chunk.len() as u64, SeqCst);
        sent += chunk.len();
        if reply.speed > 0 {
            let due = Duration::from_secs_f64(sent as f64 / reply.speed as f64);
            std::thread::sleep(due.saturating_sub(began.elapsed()));
        }
    }
    Ok(())
}

fn options() -> DownloadOptions {
    DownloadOptions {
        tries: 3,
        retry_wait: Duration::from_millis(20),
        timeout: Duration::from_secs(5),
        recheck: Duration::from_millis(50),
        ..DownloadOptions::default()
    }
}

/// A queue with its database, and a folder to download into.
struct Setup {
    queue: DownloadQueue,
    folder: PathBuf,
    root: tempfile::TempDir,
}

fn setup(options: DownloadOptions) -> Setup {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("into");
    fs::create_dir(&folder).unwrap();
    let queue = DownloadQueue::open(&root.path().join("state.sqlite"), options).unwrap();
    Setup {
        queue,
        folder,
        root,
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.queue.close(Duration::from_secs(5));
    }
}

impl Setup {
    fn row(&self, id: DownloadId) -> DownloadRow {
        let rows = self.queue.rows();
        rows.into_iter().find(|row| row.id == id).expect("listed")
    }

    #[track_caller]
    fn until(&self, id: DownloadId, what: impl Fn(&DownloadRow) -> bool) -> DownloadRow {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let row = self.row(id);
            if what(&row) {
                return row;
            }
            assert!(Instant::now() < deadline, "still {row:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[track_caller]
    fn done(&self, id: DownloadId) -> DownloadRow {
        self.until(id, |row| {
            assert!(!matches!(row.state, DownloadState::Failed(_)), "{row:?}");
            row.state == DownloadState::Done
        })
    }

    #[track_caller]
    fn failed(&self, id: DownloadId) -> String {
        let row = self.until(id, |row| matches!(row.state, DownloadState::Failed(_)));
        let DownloadState::Failed(message) = row.state else {
            unreachable!()
        };
        message
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_few_run_at_once_and_all_arrive() {
    let server = Server::new(300_000, |_, _| slow(3_000_000));
    let setup = setup(DownloadOptions {
        at_once: 2,
        ..options()
    });
    let links = (0..6).map(|n| server.link(&format!("file{n}"), &setup.folder));
    let ids = setup.queue.add(links.collect()).unwrap();
    // The last goes to the front of those that wait.
    setup.queue.move_to(ids[5], 0).unwrap();
    assert_eq!(setup.queue.rows()[0].id, ids[5]);
    let mut finished = Vec::new();
    while finished.len() < ids.len() {
        let rows = setup.queue.rows();
        let running = rows
            .iter()
            .filter(|row| row.is_active() && row.state != DownloadState::Waiting);
        assert!(running.count() <= 2);
        for row in rows.iter().filter(|row| row.state == DownloadState::Done) {
            if !finished.contains(&row.id) {
                finished.push(row.id);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let place = |id| finished.iter().position(|other| *other == id).unwrap();
    assert!(place(ids[5]) < place(ids[4]), "{finished:?}");
    for n in 0..6 {
        server.assert_whole(&setup.folder.join(format!("file{n}")));
    }
    // More can be added after the rest are done.
    let id = setup
        .queue
        .add(vec![server.link("late", &setup.folder)])
        .unwrap()[0];
    let row = setup.done(id);
    assert_eq!((row.done, row.total), (300_000, Some(300_000)));
}

#[test]
fn nothing_is_overwritten_even_by_two_at_once() {
    let server = Server::new(2 * MIB, |path, _| Reply {
        headers: if path == "named" {
            "Content-Disposition: attachment; filename=\"a.tar.gz\"\r\n".into()
        } else {
            String::new()
        },
        ..slow(8 * MIB)
    });
    let setup = setup(options());
    fs::write(setup.folder.join("a.tar.gz"), "mine").unwrap();
    let ids = setup
        .queue
        .add(vec![
            server.link("x/a.tar.gz", &setup.folder),
            server.link("named", &setup.folder),
        ])
        .unwrap();
    for id in ids {
        let row = setup.done(id);
        server.assert_whole(&row.path());
    }
    assert_eq!(setup.names(), ["a (1).tar.gz", "a (2).tar.gz", "a.tar.gz"]);
    assert_eq!(fs::read(setup.folder.join("a.tar.gz")).unwrap(), b"mine");
}

#[test]
fn a_name_taken_while_it_downloads_is_left_alone() {
    let server = Server::new(4 * MIB, |_, _| slow(2 * MIB));
    let setup = setup(options());
    let id = setup
        .queue
        .add(vec![server.link("a.bin", &setup.folder)])
        .unwrap()[0];
    setup.until(id, |row| row.done > 0);
    fs::write(setup.folder.join("a.bin"), "mine").unwrap();
    let row = setup.done(id);
    assert_eq!(row.name, "a (1).bin");
    server.assert_whole(&row.path());
    assert_eq!(setup.names(), ["a (1).bin", "a.bin"]);
    assert_eq!(fs::read(setup.folder.join("a.bin")).unwrap(), b"mine");
}

#[test]
fn a_pause_keeps_what_came_and_lets_the_next_one_run() {
    let server = Server::new(
        16 * MIB,
        |path, _| {
            if path == "big" { slow(4 * MIB) } else { good() }
        },
    );
    let setup = setup(DownloadOptions {
        at_once: 1,
        ..options()
    });
    let ids = setup
        .queue
        .add(vec![
            server.link("big", &setup.folder),
            server.link("next", &setup.folder),
        ])
        .unwrap();
    setup.until(ids[0], |row| row.done > 6 * MIB as u64);
    assert_eq!(setup.row(ids[1]).state, DownloadState::Waiting);
    setup.queue.pause(ids[0]).unwrap();
    assert_eq!(setup.row(ids[0]).state, DownloadState::Paused);
    setup.done(ids[1]);
    let before = server.sent();
    let kept = setup.row(ids[0]).done;
    assert!(kept > 6 * MIB as u64);
    setup.queue.resume(ids[0]).unwrap();
    let row = setup.done(ids[0]);
    server.assert_whole(&row.path());
    let again = server.sent() - before;
    let missing = (16 * MIB) as u64 - kept;
    assert!(again <= missing + MIB as u64, "{again} for {missing}");
    // Pausing and resuming in quick succession settles on the last one asked for.
    let id = setup
        .queue
        .add(vec![server.link("big", &setup.folder)])
        .unwrap()[0];
    for _ in 0..20 {
        setup.queue.pause(id).unwrap();
        setup.queue.resume(id).unwrap();
    }
    server.assert_whole(&setup.done(id).path());
}

#[test]
fn removing_deletes_the_partial_file_and_keeps_a_finished_one() {
    let server = Server::new(8 * MIB, |path, _| {
        if path == "big" {
            slow(MIB / 16)
        } else {
            good()
        }
    });
    // Room for the small one beside the two slow ones.
    let setup = setup(DownloadOptions {
        per_server: 12,
        ..options()
    });
    let links = ["big", "big", "small"].map(|path| server.link(path, &setup.folder));
    let ids = setup.queue.add(links.into()).unwrap();
    setup.done(ids[2]);
    setup.until(ids[0], |row| row.done > 0);
    setup.until(ids[1], |row| row.done > 0);
    setup.queue.pause(ids[1]).unwrap();
    for id in ids {
        setup.queue.remove(id).unwrap();
        assert!(setup.queue.remove(id).is_err());
    }
    assert!(setup.queue.rows().is_empty());
    let deadline = Instant::now() + Duration::from_secs(10);
    while setup.names() != ["small"] {
        assert!(Instant::now() < deadline, "{:?}", setup.names());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn one_server_never_gets_more_than_its_share() {
    let server = Server::new(4 * MIB, |_, _| slow(6 * MIB));
    let setup = setup(DownloadOptions {
        per_server: 5,
        ..options()
    });
    let links = (0..4).map(|n| server.link(&format!("f{n}"), &setup.folder));
    let ids = setup.queue.add(links.collect()).unwrap();
    for id in ids {
        server.assert_whole(&setup.done(id).path());
    }
    let most = server.state.most_open.load(SeqCst);
    assert!((4..=5).contains(&most), "{most} at once");
}

#[test]
fn it_waits_for_space_and_starts_when_there_is_some() {
    static FREE: AtomicU64 = AtomicU64::new(1_000_000);
    let server = Server::new(MIB, |_, _| good());
    let setup = setup(DownloadOptions {
        free_space: |_| Ok(FREE.load(SeqCst)),
        ..options()
    });
    let id = setup
        .queue
        .add(vec![server.link("file", &setup.folder)])
        .unwrap()[0];
    let row = setup.until(id, |row| matches!(row.state, DownloadState::NoSpace { .. }));
    assert_eq!(
        row.state,
        DownloadState::NoSpace {
            needed: MIB as u64,
            free: 1_000_000,
            here: false
        }
    );
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        server.requests("file"),
        1,
        "it asks the disk, not the server"
    );
    assert!(setup.names().is_empty());
    FREE.store(2_000_000, SeqCst);
    server.assert_whole(&setup.done(id).path());
}

/// A queue whose folder can't hold a partial file, as on some shares and phones (DL-04.4).
fn apart() -> DownloadOptions {
    DownloadOptions {
        can_stage: |_| Ok(false),
        ..options()
    }
}

/// What is left of the partial files kept on this computer.
fn parts(setup: &Setup) -> usize {
    fs::read_dir(setup.root.path().join("download-parts")).map_or(0, Iterator::count)
}

#[test]
fn a_folder_that_cant_hold_a_partial_file_gets_the_whole_one() {
    let server = Server::new(8 * MIB, |_, _| slow(4 * MIB));
    let setup = setup(apart());
    fs::write(setup.folder.join("file"), "mine").unwrap();
    let links = vec![server.link("file", &setup.folder); 2];
    let ids = setup.queue.add(links).unwrap();
    for &id in &ids {
        setup.until(id, |row| row.done > 0);
        assert_eq!(
            setup.names(),
            ["file"],
            "nothing is there until it is whole"
        );
    }
    for &id in &ids {
        server.assert_whole(&setup.done(id).path());
    }
    assert_eq!(setup.names(), ["file", "file (1)", "file (2)"]);
    assert_eq!(fs::read(setup.folder.join("file")).unwrap(), b"mine");
    let mode = fs::metadata(setup.folder.join("file (1)")).unwrap();
    assert_ne!(mode.permissions().mode() & 0o044, 0, "readable as any file");
    assert_eq!(parts(&setup), 0);
}

#[test]
fn a_file_kept_here_continues_after_a_restart_and_goes_when_cancelled() {
    const SIZE: usize = 48 * MIB;
    let server = Server::new(SIZE, |_, n| if n < 5 { slow(8 * MIB) } else { good() });
    let mut setup = setup(apart());
    let id = setup
        .queue
        .add(vec![server.link("big", &setup.folder)])
        .unwrap()[0];
    setup.until(id, |row| row.done > 20 * MIB as u64);
    setup.queue.close(Duration::from_secs(5));
    assert!(setup.names().is_empty());
    assert_eq!(parts(&setup), 1);
    let database = setup.root.path().join("state.sqlite");
    // The list's lock is free once every clone of the queue is gone.
    let deadline = Instant::now() + Duration::from_secs(5);
    let other = DownloadQueue::open(&setup.root.path().join("other/state.sqlite"), apart());
    drop(std::mem::replace(&mut setup.queue, other.unwrap()));
    setup.queue = loop {
        match DownloadQueue::open(&database, apart()) {
            Ok(queue) => break queue,
            Err(e) => assert!(Instant::now() < deadline, "{e:#}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let row = setup.until(id, |row| row.done > 0);
    assert!(row.done >= 16 * MIB as u64, "{row:?}");
    let before = server.sent();
    setup.queue.resume(id).unwrap();
    server.assert_whole(&setup.done(id).path());
    assert!(
        server.sent() - before < (SIZE - 8 * MIB) as u64,
        "it began again"
    );
    assert_eq!(parts(&setup), 0);

    let server = Server::new(8 * MIB, |_, _| slow(MIB));
    let id = setup
        .queue
        .add(vec![server.link("off", &setup.folder)])
        .unwrap()[0];
    setup.until(id, |row| row.done > 0);
    assert_eq!(parts(&setup), 1);
    setup.queue.remove(id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while parts(&setup) > 0 {
        assert!(Instant::now() < deadline, "the partial file is still here");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(setup.names(), ["big"]);
}

#[test]
fn both_the_folder_and_this_computer_need_space_for_it() {
    static HERE: AtomicU64 = AtomicU64::new(1000);
    let server = Server::new(MIB, |_, _| good());
    let setup = setup(DownloadOptions {
        free_space: |folder| {
            let here = folder.ends_with("download-parts");
            Ok(if here { HERE.load(SeqCst) } else { u64::MAX })
        },
        ..apart()
    });
    let id = setup
        .queue
        .add(vec![server.link("file", &setup.folder)])
        .unwrap()[0];
    let row = setup.until(id, |row| matches!(row.state, DownloadState::NoSpace { .. }));
    assert!(
        matches!(
            row.state,
            DownloadState::NoSpace {
                free: 1000,
                here: true,
                ..
            }
        ),
        "{row:?}"
    );
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.requests("file"), 1);
    HERE.store(u64::MAX, SeqCst);
    server.assert_whole(&setup.done(id).path());
}

/// On exFAT there is no rename that refuses to replace, nor a hard link to stand in for it.
#[cfg(target_os = "macos")]
#[test]
fn a_download_onto_exfat_gets_its_name() {
    let server = Server::new(8 * MIB, |_, _| good());
    let mut setup = setup(options());
    let image = setup.root.path().join("disk.dmg");
    let mount = setup.root.path().join("disk");
    fs::create_dir(&mount).unwrap();
    let hdiutil = |args: &[&str], last: &Path| {
        let run = || {
            std::process::Command::new("hdiutil")
                .args(args)
                .arg(last)
                .output()
                .unwrap()
        };
        // Now and then a busy Mac fails to make one.
        let ok = (0..5).any(|n| {
            std::thread::sleep(Duration::from_secs(n));
            run().status.success()
        });
        assert!(ok, "hdiutil {args:?}");
    };
    let create = [
        "create", "-ov", "-size", "40m", "-fs", "ExFAT", "-volname", "xxtest",
    ];
    hdiutil(&create, &image);
    let at = mount.to_str().unwrap();
    let detach = disk_image::Detach::at_the_end(&image);
    hdiutil(
        &["attach", "-quiet", "-nobrowse", "-mountpoint", at],
        &image,
    );
    setup.folder.clone_from(&mount);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let links = vec![server.link("file", &mount); 2];
        for id in setup.queue.add(links).unwrap() {
            server.assert_whole(&setup.done(id).path());
        }
        setup.names()
    }));
    drop(detach);
    let names = result.unwrap_or_else(|e| std::panic::resume_unwind(e));
    // The marks of where it came from are in files of their own here.
    let ours = |name: &String| !name.starts_with("._") && name != ".fseventsd";
    let names: Vec<_> = names.into_iter().filter(ours).collect();
    assert_eq!(names, ["file", "file (1)"]);
}

#[test]
fn network_faults_are_ridden_out() {
    // Every third request drops its connection part way.
    let server = Server::new(8 * MIB, |_, n| Reply {
        cut: (n % 3 == 2).then_some(300_000),
        ..good()
    });
    let setup1 = setup(options());
    let id = setup1
        .queue
        .add(vec![server.link("cut", &setup1.folder)])
        .unwrap()[0];
    server.assert_whole(&setup1.done(id).path());

    // Another version of the file appears between the streams.
    let server = Server::new(8 * MIB, |_, n| Reply {
        etag: Some(if n < 3 { "\"one\"" } else { "\"two\"" }.into()),
        ..good()
    });
    let setup2 = setup(options());
    let id = setup2
        .queue
        .add(vec![server.link("changed", &setup2.folder)])
        .unwrap()[0];
    server.assert_whole(&setup2.done(id).path());

    // No ranges: one stream, and the row says so.
    let server = Server::new(4 * MIB, |_, _| Reply {
        ranges: false,
        ..slow(8 * MIB)
    });
    let id = setup2
        .queue
        .add(vec![server.link("whole", &setup2.folder)])
        .unwrap()[0];
    let row = setup2.until(id, |row| row.state == DownloadState::Downloading);
    assert_eq!((row.ranges, row.streams.len()), (Some(false), 1));
    server.assert_whole(&setup2.done(id).path());

    // Busy twice, then well again, after the wait it asked for.
    let server = Server::new(MIB, |_, n| match n {
        0 => Reply {
            headers: "Retry-After: 1\r\n".into(),
            ..status(429)
        },
        1 => status(503),
        _ => good(),
    });
    let started = Instant::now();
    let id = setup2
        .queue
        .add(vec![server.link("busy", &setup2.folder)])
        .unwrap()[0];
    server.assert_whole(&setup2.done(id).path());
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[test]
fn refusals_say_why_and_only_passing_ones_are_tried_again() {
    let server = Server::new(1000, |path, _| match path {
        "loop" => Reply {
            headers: "Location: /loop\r\n".into(),
            ..status(302)
        },
        "elsewhere" => Reply {
            headers: "Location: ftp://host/file\r\n".into(),
            ..status(302)
        },
        path => status(path.parse().unwrap()),
    });
    let setup = setup(options());
    for (path, requests, words) in [
        ("401", 1, "sign-in"),
        ("403", 1, "sign-in"),
        ("404", 1, "no file at this link"),
        ("410", 1, "no longer"),
        ("416", 2, "refused"),
        ("429", 3, "too many requests"),
        ("500", 3, "had a problem"),
        ("503", 3, "had a problem"),
        ("loop", 11, "too many HTTP redirects"),
        ("elsewhere", 1, "expected an HTTP(S) URL"),
    ] {
        let id = setup
            .queue
            .add(vec![server.link(path, &setup.folder)])
            .unwrap()[0];
        let message = setup.failed(id);
        assert!(message.contains(words), "{path}: {message}");
        assert!(message.ends_with('.') && !message.contains("http://"));
        assert_eq!(server.requests(path), requests, "{path}");
    }
    assert!(setup.names().is_empty(), "{:?}", setup.names());
    // Nobody there at all.
    let gone = Server::new(1, |_, _| good());
    let link = gone.link("file", &setup.folder);
    drop(gone);
    let id = setup.queue.add(vec![link]).unwrap()[0];
    let message = setup.failed(id);
    assert!(message.contains("connection"), "{message}");
}

#[test]
fn a_failed_one_can_be_retried() {
    let server = Server::new(MIB, |_, n| if n == 0 { status(404) } else { good() });
    let setup = setup(options());
    let id = setup
        .queue
        .add(vec![server.link("file", &setup.folder)])
        .unwrap()[0];
    setup.failed(id);
    setup.queue.resume(id).unwrap();
    server.assert_whole(&setup.done(id).path());
}

#[test]
fn a_folder_that_goes_away_is_not_made_again() {
    let server = Server::new(4 * MIB, |_, _| slow(MIB));
    let setup = setup(options());
    let gone = setup.root.path().join("gone");
    let id = setup.queue.add(vec![server.link("a", &gone)]).unwrap()[0];
    assert!(setup.failed(id).contains("“gone” is no longer there"));
    assert_eq!(server.requests("a"), 0);

    fs::create_dir(&gone).unwrap();
    let id = setup.queue.add(vec![server.link("b", &gone)]).unwrap()[0];
    setup.until(id, |row| row.done > 0);
    fs::remove_dir_all(&gone).unwrap();
    assert!(setup.failed(id).contains("“gone” is no longer there"));
    assert!(!gone.exists());

    use std::os::unix::fs::PermissionsExt;
    fs::create_dir(&gone).unwrap();
    fs::set_permissions(&gone, fs::Permissions::from_mode(0o500)).unwrap();
    let id = setup.queue.add(vec![server.link("c", &gone)]).unwrap()[0];
    let message = setup.failed(id);
    fs::set_permissions(&gone, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(message.contains("can't write"), "{message}");
}

/// DL-02.6: only a file that matches gets its name, and nothing of another is left.
#[test]
fn a_file_is_kept_only_if_it_matches_its_checksum() {
    use sha2::{Digest, Sha256};
    let body = |server: &Server| format!("{:x}", Sha256::digest(&server.state.bytes));
    let server = Server::new(MIB, |path, _| {
        if path == "alone.sha256" {
            status(404)
        } else {
            good()
        }
    });
    let setup = setup(options());
    let link = |name: &str, digest: &str| {
        let mut link = server.link(name, &setup.folder);
        link.check = Some(Check::Digest(Checksum::parse(digest).unwrap()));
        link.streams = Some(2);
        link
    };
    let right = format!("sha256:{}", body(&server));
    let id = setup.queue.add(vec![link("right", &right)]).unwrap()[0];
    server.assert_whole(&setup.done(id).path());

    let wrong = format!("sha256:{}", "0".repeat(64));
    let id = setup.queue.add(vec![link("wrong", &wrong)]).unwrap()[0];
    let message = setup.failed(id);
    assert!(message.contains("doesn't match its checksum"), "{message}");

    // No checksum file next to it: not downloaded unchecked.
    let mut alone = server.link("alone", &setup.folder);
    alone.check = Some(Check::Beside);
    let id = setup.queue.add(vec![alone]).unwrap()[0];
    let message = setup.failed(id);
    assert!(message.contains("no .sha256 file"), "{message}");
    assert_eq!(server.requests("alone"), 0);
    // One that holds something else.
    let mut other = server.link("other", &setup.folder);
    other.check = Some(Check::Beside);
    let id = setup.queue.add(vec![other]).unwrap()[0];
    assert!(setup.failed(id).contains("no checksum for this file"));
    assert_eq!(setup.names(), ["right"]);
}

/// The digest beside the file is used, and what was asked for is still checked after a restart.
#[test]
fn a_checksum_is_found_beside_the_file_and_outlives_a_restart() {
    use sha2::{Digest, Sha256};
    let hex = format!("{:x}", Sha256::digest(b"the file"));
    for (listed, kept) in [(hex, true), ("0".repeat(64), false)] {
        let url = serve_with_checksum(format!("{listed}  file.iso\n"));
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("state.sqlite");
        let queue = DownloadQueue::open(&database, options()).unwrap();
        let ids = queue
            .add(vec![NewDownload {
                url: parse_url(&format!("{url}/file.iso?token=1")).unwrap(),
                folder: root.path().into(),
                name: None,
                paused: true,
                streams: None,
                check: Some(Check::Beside),
            }])
            .unwrap();
        queue.close(Duration::from_secs(5));
        drop(queue);
        let queue = DownloadQueue::open(&database, options()).unwrap();
        queue.resume(ids[0]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while queue.rows()[0].is_active() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(queue.rows()[0].state == DownloadState::Done, kept);
        assert_eq!(root.path().join("file.iso").exists(), kept);
        queue.close(Duration::from_secs(5));
    }
}

/// Serves "the file", and `checksums` for any path ending in `.sha256`, until the process ends.
fn serve_with_checksum(checksums: String) -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut lines = BufReader::new(connection.try_clone().unwrap()).lines();
            let first = lines.next().unwrap().unwrap();
            while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
            let path = first.split(' ').nth(1).unwrap();
            let body = if path.ends_with(".sha256") {
                &checksums[..]
            } else {
                "the file"
            };
            let _ = write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

#[test]
fn unusable_links_and_names_are_refused_together() {
    let server = Server::new(10, |_, _| good());
    let setup = setup(options());
    let good_link = server.link("ok", &setup.folder);
    let mut bad = good_link.clone();
    bad.name = Some("../escape".into());
    assert!(setup.queue.add(vec![good_link.clone(), bad]).is_err());
    let mut bad = good_link.clone();
    bad.url.set_username("me").unwrap();
    assert!(setup.queue.add(vec![good_link.clone(), bad]).is_err());
    let mut bad = good_link;
    bad.folder = "relative".into();
    assert!(setup.queue.add(vec![bad]).is_err());
    assert!(setup.queue.rows().is_empty());
}

#[test]
fn the_file_says_where_it_came_from() {
    let server = Server::new(1000, |_, _| good());
    let setup = setup(options());
    let link = server.link("app.dmg", &setup.folder);
    let url = link.url.to_string();
    let id = setup.queue.add(vec![link]).unwrap()[0];
    let path = setup.done(id).path();
    // The partial file was private; the finished one is like any other new file.
    std::fs::write(setup.folder.join("new"), "").unwrap();
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), mode(&setup.folder.join("new")));
    let read = |name: &str| {
        let mut value = vec![0; 4096];
        let n = rustix::fs::getxattr(&path, name, &mut value[..]).unwrap();
        value.truncate(n);
        value
    };
    if cfg!(target_os = "macos") {
        let quarantine = String::from_utf8(read("com.apple.quarantine")).unwrap();
        assert!(quarantine.contains("xxplorer"), "{quarantine}");
        let from = read("com.apple.metadata:kMDItemWhereFroms");
        assert!(from.starts_with(b"bplist00"));
        assert!(from.windows(url.len()).any(|part| part == url.as_bytes()));
    } else {
        assert_eq!(read("user.xdg.origin.url"), url.as_bytes());
    }
}

#[test]
fn an_untrusted_certificate_ends_it_at_once() {
    let key = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![key.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let tries = Arc::new(AtomicUsize::new(0));
    let (config, counted) = (Arc::new(config), tries.clone());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            counted.fetch_add(1, SeqCst);
            let mut tls = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut connection = connection.unwrap();
            let _ = rustls::Stream::new(&mut tls, &mut connection).read(&mut [0; 100]);
        }
    });
    let setup = setup(options());
    let id = setup
        .queue
        .add(vec![NewDownload {
            url: parse_url(&format!("https://127.0.0.1:{port}/file")).unwrap(),
            folder: setup.folder.clone(),
            name: None,
            paused: false,
            streams: None,
            check: None,
        }])
        .unwrap()[0];
    let message = setup.failed(id);
    assert!(message.contains("isn't trusted"), "{message}");
    assert_eq!(tries.load(SeqCst), 1);
}

/// The process that `a_killed_download_continues` kills. Does nothing in a normal run.
#[test]
fn child_that_is_killed() {
    let Some(root) = std::env::var_os("XX_DOWNLOAD_CHILD") else {
        return;
    };
    let root = Path::new(&root);
    let url = std::env::var("XX_DOWNLOAD_URL").unwrap();
    let queue = DownloadQueue::open(&root.join("state.sqlite"), options()).unwrap();
    queue
        .add(vec![NewDownload {
            url: parse_url(&url).unwrap(),
            folder: root.join("into"),
            name: None,
            paused: false,
            streams: None,
            check: None,
        }])
        .unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn a_killed_download_continues() {
    const SIZE: usize = 64 * MIB;
    let server = Server::new(SIZE, |_, n| if n < 5 { slow(16 * MIB) } else { good() });
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("into");
    fs::create_dir(&folder).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child_that_is_killed"])
        .env("XX_DOWNLOAD_CHILD", root.path())
        .env("XX_DOWNLOAD_URL", format!("{}/big.iso", server.url))
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    // Until each of the four streams has a 4 MiB checkpoint on disk. What the server has sent
    // says little on a busy machine: much of it can still be on its way.
    let saved = || xs_download::saved(&folder.join("big.iso")).unwrap_or(0);
    while saved() < 16 * MIB as u64 {
        assert!(Instant::now() < deadline, "{} sent", server.sent());
        std::thread::sleep(Duration::from_millis(5));
    }
    // SIGKILL.
    child.kill().unwrap();
    child.wait().unwrap();

    let queue = DownloadQueue::open(&root.path().join("state.sqlite"), options()).unwrap();
    let setup = Setup {
        queue,
        folder,
        root,
    };
    let id = setup.queue.rows()[0].id;
    let row = setup.until(id, |row| row.done > 0);
    assert_eq!(row.state, DownloadState::Paused);
    assert_eq!(
        (row.name.as_os_str(), row.total),
        (OsStr::new("big.iso"), Some(SIZE as u64))
    );
    // What was saved is still there.
    assert!(row.done >= 16 * MIB as u64, "{row:?}");
    std::thread::sleep(Duration::from_millis(200));
    let before = server.state.ranges.lock().unwrap().len();
    setup.queue.resume(id).unwrap();
    server.assert_whole(&setup.done(id).path());
    // It asked only for what was missing. What the server sent would say less: a stream that another
    // takes work from is cut off with some of it still on its way. The probe asks for one byte.
    let ranges = server.state.ranges.lock().unwrap()[before..].to_vec();
    let mut asked = vec![false; SIZE];
    for &(first, last) in ranges.iter().filter(|range| **range != (0, 0)) {
        asked[first..=last].fill(true);
    }
    let asked = asked.iter().filter(|asked| **asked).count() as u64;
    assert_eq!(asked, SIZE as u64 - row.done, "{ranges:?} for {row:?}");
    assert_eq!(setup.names(), ["big.iso"]);
}

#[test]
fn the_list_survives_a_restart() {
    let server = Server::new(
        1000,
        |path, _| {
            if path == "bad" { status(404) } else { good() }
        },
    );
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("state.sqlite");
    let queue = DownloadQueue::open(&database, options()).unwrap();
    assert!(
        DownloadQueue::open(&database, options()).is_err(),
        "one process at a time"
    );
    let mut held = server.link("held", root.path());
    held.paused = true;
    let links = vec![
        server.link("good", root.path()),
        server.link("bad", root.path()),
        held,
    ];
    let ids = queue.add(links).unwrap();
    queue.move_to(ids[2], 0).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while queue.rows().iter().any(DownloadRow::is_active) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let rows = |queue: &DownloadQueue| {
        let rows = queue.rows();
        rows.into_iter()
            .map(|row| (row.id, row.name, row.state, row.done, row.total))
            .collect::<Vec<_>>()
    };
    let before = rows(&queue);
    queue.close(Duration::from_secs(5));
    drop(queue);
    let queue = DownloadQueue::open(&database, options()).unwrap();
    assert_eq!(rows(&queue), before);
    assert_eq!(before[0].0, ids[2]);
    assert_eq!(before[0].2, DownloadState::Paused);
    queue.close(Duration::from_secs(5));
}

/// Quitting and starting again at once: the new window gets the list, not "in use".
#[test]
fn the_next_start_waits_for_the_last_one_to_go() {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("state.sqlite");
    let queue = DownloadQueue::open(&database, options()).unwrap();
    std::thread::scope(|threads| {
        let next = threads.spawn(|| DownloadQueue::open(&database, options()).map(drop));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!next.is_finished());
        queue.close(Duration::from_secs(5));
        drop(queue);
        next.join().unwrap().unwrap();
    });
}

/// A real full disk: a server that doesn't say the size gets past the check beforehand.
/// `cargo test -p xx-ops --test downloads -- --ignored`
#[test]
#[ignore = "attaches a disk image"]
#[cfg(target_os = "macos")]
fn a_full_disk_says_so_and_can_continue_elsewhere() {
    let hdiutil = |args: &[&str]| {
        let out = std::process::Command::new("/usr/bin/hdiutil")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let server = Server::new(24 * MIB, |_, _| Reply {
        ranges: false,
        length: false,
        ..good()
    });
    let setup = setup(options());
    let (image, mount) = (
        setup.root.path().join("small.dmg"),
        setup.root.path().join("small"),
    );
    fs::create_dir(&mount).unwrap();
    let (image, mounted) = (image.to_str().unwrap(), mount.to_str().unwrap());
    hdiutil(&[
        "create", "-quiet", "-size", "16m", "-fs", "HFS+", "-volname", "small", image,
    ]);
    hdiutil(&[
        "attach",
        "-quiet",
        "-nobrowse",
        "-mountpoint",
        mounted,
        image,
    ]);
    let id = setup.queue.add(vec![server.link("big", &mount)]).unwrap()[0];
    let message = setup.failed(id);
    let named = mount.join("big").exists();
    setup.queue.remove(id).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let left = fs::read_dir(&mount)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".xs-download")
        })
        .count();
    hdiutil(&["detach", "-quiet", "-force", mounted]);
    assert!(message.contains("no space left"), "{message}");
    assert!(!named, "half a file got the real name");
    assert_eq!(left, 0, "the partial file still fills the disk");
}

#[test]
fn finished_ones_can_leave_the_list_by_age() {
    let server = Server::new(
        1000,
        |path, _| {
            if path == "bad" { status(404) } else { good() }
        },
    );
    let setup = setup(options());
    let links = ["good", "bad"].map(|path| server.link(path, &setup.folder));
    let ids = setup.queue.add(links.into()).unwrap();
    setup.done(ids[0]);
    setup.failed(ids[1]);
    setup
        .queue
        .clear_finished(Duration::from_secs(3600))
        .unwrap();
    assert_eq!(setup.queue.rows().len(), 2);
    setup.queue.clear_finished(Duration::ZERO).unwrap();
    let left: Vec<_> = setup.queue.rows().iter().map(|row| row.id).collect();
    assert_eq!(left, [ids[1]], "what failed is still to be dealt with");
    assert_eq!(setup.names(), ["good"], "the file stays");
}

/// Headers for sites from a function.
fn signed_in(
    lookup: impl Fn(&str) -> Result<Vec<(String, String)>, String> + Send + Sync + 'static,
) -> DownloadOptions {
    DownloadOptions {
        sign_in: Some(SignIn(Arc::new(lookup))),
        ..options()
    }
}

#[test]
fn a_saved_header_goes_to_its_own_site_only() {
    let away = Server::new(2 * MIB, |_, _| good());
    let location = format!("Location: {}/elsewhere\r\n", away.url);
    let home = Server::new(5 * MIB, move |path, _| match path {
        "away" => Reply {
            headers: location.clone(),
            ..status(302)
        },
        _ => good(),
    });
    let site = home.url.trim_start_matches("http://").to_owned();
    let s = setup(signed_in(move |asked| {
        assert_eq!(asked, site);
        Ok(vec![("Authorization".into(), "Bearer one".into())])
    }));
    let links = vec![home.link("file", &s.folder), home.link("away", &s.folder)];
    for id in s.queue.add(links).unwrap() {
        s.done(id);
    }
    let tokens = home.state.tokens.lock().unwrap();
    assert!(tokens.len() > 3, "{tokens:?}");
    for (path, token) in tokens.iter() {
        assert_eq!(token.as_deref(), Some("Bearer one"), "{path}");
    }
    let tokens = away.state.tokens.lock().unwrap();
    assert!(!tokens.is_empty() && tokens.iter().all(|(_, token)| token.is_none()));
}

#[test]
fn a_new_token_does_not_start_a_paused_download_over() {
    let server = Server::new(4 * MIB, |_, _| slow(MIB));
    let token = Arc::new(Mutex::new("one"));
    let s = setup(signed_in({
        let token = token.clone();
        move |_| {
            Ok(vec![(
                "Authorization".into(),
                (*token.lock().unwrap()).into(),
            )])
        }
    }));
    let id = s.queue.add(vec![server.link("file", &s.folder)]).unwrap()[0];
    s.until(id, |row| row.done > MIB as u64);
    s.queue.pause(id).unwrap();
    s.until(id, |row| row.state == DownloadState::Paused);
    *token.lock().unwrap() = "two";
    s.queue.resume(id).unwrap();
    server.assert_whole(&s.done(id).path());
    // What was in flight at the pause may come twice.
    assert!(server.sent() < 6 * MIB as u64, "{}", server.sent());
    let tokens = server.state.tokens.lock().unwrap();
    assert_eq!(tokens.first().unwrap().1.as_deref(), Some("one"));
    assert_eq!(tokens.last().unwrap().1.as_deref(), Some("two"));
}

#[test]
fn a_header_that_cannot_be_read_or_sent_fails_the_download_without_a_request() {
    let server = Server::new(MIB, |_, _| good());
    let s = setup(signed_in(|_| Err("the keyring is locked".into())));
    let id = s.queue.add(vec![server.link("file", &s.folder)]).unwrap()[0];
    let message = s.failed(id);
    assert!(message.contains("the keyring is locked"), "{message}");
    let s = setup(signed_in(|_| {
        Ok(vec![("Authorization".into(), "hunter2\r\nX: y".into())])
    }));
    let id = s.queue.add(vec![server.link("file", &s.folder)]).unwrap()[0];
    let message = s.failed(id);
    assert!(!message.contains("hunter2"), "{message}");
    assert_eq!(server.requests("file"), 0);
    assert!(s.names().is_empty());
}
