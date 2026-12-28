//! Full CLI coverage against a loopback-only HTTP server, no public downloads.
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
struct Request {
    path: String,
    range: Option<(usize, usize)>,
    auth: bool,
    if_range: bool,
}

#[derive(Default)]
struct State {
    requests: Mutex<Vec<Request>>,
    disconnect: AtomicBool,
    change: AtomicBool,
    active: AtomicUsize,
    peak: AtomicUsize,
    /// Requests that are to run at once: each waits for that many, however slow the computer.
    together: AtomicUsize,
    slow: AtomicBool,
    sent_prefix: AtomicBool,
}

struct Server {
    url: String,
    state: Arc<State>,
    thread: Option<std::thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}

impl Server {
    fn new(bytes: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(State::default());
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop, bytes) = (state.clone(), stop.clone(), Arc::new(bytes));
            std::thread::spawn(move || {
                std::thread::scope(|threads| {
                    while !stop.load(SeqCst) {
                        match listener.accept() {
                            Ok((connection, _)) => {
                                let (state, bytes) = (state.clone(), bytes.clone());
                                threads.spawn(move || serve(connection, &state, &bytes));
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(2)),
                            Err(e) => panic!("{e}"),
                        }
                    }
                });
            })
        };
        Self { url, state, stop, thread: Some(thread) }
    }
    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.url)
    }
    fn requests(&self) -> Vec<Request> {
        self.state.requests.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.state.requests.lock().unwrap().clear();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn serve(mut connection: TcpStream, state: &State, bytes: &[u8]) {
    // On a Mac an accepted socket is non-blocking, as its listener is.
    connection.set_nonblocking(false).unwrap();
    connection.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    connection.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(&mut connection);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut request = Request { path: line.split_whitespace().nth(1).unwrap().into(), range: None, auth: false, if_range: false };
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let (name, value) = line.trim().split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "range" => {
                let (start, end) = value.trim().strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                request.range = Some((start.parse().unwrap(), end.parse().unwrap()));
            }
            "x-test-auth" => request.auth = value.trim() == "secret",
            "if-range" => request.if_range = true,
            _ => {}
        }
    }
    state.requests.lock().unwrap().push(request.clone());
    if let Some(location) = request.path.strip_prefix("/redirect?") {
        let _ =
            write!(connection, "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let mutate = state.change.load(SeqCst);
    let tag = if mutate { "second" } else { "first" };
    // As servers name a file whose URL doesn't.
    let named = if request.path.starts_with("/named") {
        "Content-Disposition: attachment; filename=\"report.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf\r\n"
    } else {
        ""
    };
    let whole =
        request.path.starts_with("/no-range") || request.path.starts_with("/ignore-segments") && request.range != Some((0, 0));
    if let Some((first, last)) = request.range.filter(|_| !whole) {
        if bytes.is_empty() {
            let _ = write!(connection, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
        let is_probe = (first, last) == (0, 0);
        if !is_probe {
            let active = state.active.fetch_add(1, SeqCst) + 1;
            state.peak.fetch_max(active, SeqCst);
            let until = std::time::Instant::now() + Duration::from_secs(10);
            while state.peak.load(SeqCst) < state.together.load(SeqCst) && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            // Time for one too many to show itself.
            std::thread::sleep(Duration::from_millis(170));
        }
        let len = last - first + 1;
        let response = write!(connection, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {first}-{last}/{}\r\nETag: \"{tag}\"\r\n{named}Content-Length: {len}\r\nConnection: close\r\n\r\n", bytes.len());
        if response.is_ok() {
            if state.slow.load(SeqCst) && !is_probe {
                let middle = first + len / 3;
                let _ = send(&mut connection, &bytes[first..middle], mutate);
                state.sent_prefix.store(true, SeqCst);
                std::thread::sleep(Duration::from_secs(2));
                let _ = send(&mut connection, &bytes[middle..=last], mutate);
            } else if state.disconnect.load(SeqCst) && !is_probe {
                let cut = first + (len / 3).max(1);
                let _ = send(&mut connection, &bytes[first..cut], mutate);
            } else {
                let _ = send(&mut connection, &bytes[first..=last], mutate);
            }
        }
        if !is_probe {
            state.active.fetch_sub(1, SeqCst);
        }
    } else {
        let _ = write!(connection, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
        let _ = send(&mut connection, bytes, mutate);
    }
}

fn send(socket: &mut TcpStream, data: &[u8], mutate: bool) -> std::io::Result<()> {
    if mutate {
        socket.write_all(&data.iter().map(|n| n ^ 0xff).collect::<Vec<_>>())
    } else {
        socket.write_all(data)
    }
}

fn fixture(n: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * 7 + i / 251) % 251) as u8).collect()
}

fn xs(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xs")).current_dir(dir).env("NO_PROXY", "*").env("no_proxy", "*").args(args).output().unwrap()
}

fn ok(out: &Output) {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn four_connections_by_default_and_configurable_limits() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(5 << 20);
    let server = Server::new(bytes.clone());
    server.state.together.store(4, SeqCst);
    ok(&xs(root.path(), &[&server.at("/some%20file.img"), "--progress=json"]));
    assert_eq!(fs::read(root.path().join("some file.img")).unwrap(), bytes);
    assert_eq!(server.state.peak.load(SeqCst), 4);
    assert!(server.requests().iter().filter(|r| r.range != Some((0, 0))).all(|r| r.if_range));
    server.state.peak.store(0, SeqCst);
    server.state.together.store(2, SeqCst);
    ok(&xs(root.path(), &["-j6", "-x2", &server.at("/different.img"), "renamed.img"]));
    assert_eq!(server.state.peak.load(SeqCst), 2);
    assert_eq!(fs::read(root.path().join("renamed.img")).unwrap(), bytes);
}

#[test]
fn accepts_a_full_response_and_validates_before_publishing() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(b"abc".to_vec());
    let url = server.at("/no-range-file");
    let digest = "sha-256=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let out = xs(root.path(), &["--checksum", digest, "--progress=json", &url]);
    ok(&out);
    let lines = String::from_utf8(out.stderr).unwrap();
    assert!(lines.contains(r#""type":"start""#) && lines.contains(r#""type":"done""#));
    assert_eq!(server.requests().len(), 1, "the range probe's 200 response should be reused");
    assert_eq!(fs::read(root.path().join("no-range-file")).unwrap(), b"abc");
    assert!(!xs(root.path(), &[&url]).status.success(), "will not clobber an existing file");
    let wrong = format!("sha512:{}", "0".repeat(128));
    assert!(!xs(root.path(), &["--checksum", &wrong, &url, "wrong.bin"]).status.success());
    assert!(!root.path().join("wrong.bin").exists());
    ok(&xs(root.path(), &["--allow-overwrite", &url]));
}

#[test]
fn a_valid_prefix_resumes_and_a_bad_one_is_fetched_again() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(3 << 20);
    let server = Server::new(bytes.clone());
    for corrupt in [false, true] {
        let name = if corrupt { "damaged.img" } else { "resumed.img" };
        let url = server.at(&format!("/{name}"));
        server.state.disconnect.store(true, SeqCst);
        let out = xs(root.path(), &["-j1", "--max-tries=1", &url]);
        assert!(!out.status.success());
        assert!(!root.path().join(name).exists());
        if corrupt {
            use std::os::unix::fs::FileExt;
            let stage = fs::read_dir(root.path()).unwrap().flatten().find(|e| e.path().is_dir()).unwrap();
            let file = fs::OpenOptions::new().write(true).open(stage.path().join("payload")).unwrap();
            file.write_all_at(b"wrong", 0).unwrap();
        }
        server.clear();
        server.state.disconnect.store(false, SeqCst);
        ok(&xs(root.path(), &["-j1", "--max-tries=1", &url]));
        let ranges = server.requests();
        assert_eq!(ranges[1].range.unwrap().0, if corrupt { 0 } else { bytes.len() / 3 });
        assert_eq!(fs::read(root.path().join(name)).unwrap(), bytes);
    }
}

#[test]
fn ctrl_c_saves_a_prefix_smaller_than_the_periodic_checkpoint() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(3 << 20);
    let server = Server::new(bytes.clone());
    server.state.slow.store(true, SeqCst);
    let url = server.at("/interrupted.img");
    let mut child = Command::new(env!("CARGO_BIN_EXE_xs"))
        .current_dir(root.path())
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .args(["-j1", &url])
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(30);
    while !server.state.sent_prefix.load(SeqCst) {
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("download did not begin");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(20));
    assert!(!root.path().join("interrupted.img").exists());
    server.clear();
    server.state.slow.store(false, SeqCst);
    ok(&xs(root.path(), &["-j1", &url]));
    assert!(server.requests()[1].range.unwrap().0 > 0);
    assert_eq!(fs::read(root.path().join("interrupted.img")).unwrap(), bytes);
}

#[test]
fn replaces_stale_prefixes_and_falls_back_when_later_ranges_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(3 << 20);
    let server = Server::new(bytes.clone());
    let url = server.at("/mutable.img");
    server.state.disconnect.store(true, SeqCst);
    assert!(!xs(root.path(), &["-j1", "--max-tries=1", &url]).status.success());
    server.clear();
    server.state.disconnect.store(false, SeqCst);
    server.state.change.store(true, SeqCst);
    ok(&xs(root.path(), &["-j1", &url]));
    assert_eq!(server.requests()[1].range.unwrap().0, 0);
    assert_eq!(fs::read(root.path().join("mutable.img")).unwrap(), bytes.iter().map(|n| n ^ 0xff).collect::<Vec<_>>());
    server.clear();
    server.state.change.store(false, SeqCst);
    ok(&xs(root.path(), &[&server.at("/ignore-segments.img")]));
    assert!(server.requests().iter().any(|r| r.range.is_none()));
    assert_eq!(fs::read(root.path().join("ignore-segments.img")).unwrap(), bytes);
}

#[test]
fn the_batch_runs_files_concurrently_and_redirects_do_not_forward_custom_headers() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(fixture(1 << 20));
    let other = Server::new(b"abc".to_vec());
    server.state.together.store(2, SeqCst);
    let list = root.path().join("urls.txt");
    fs::write(&list, format!("{}\n{}\n", server.at("/one"), server.at("/two"))).unwrap();
    ok(&xs(root.path(), &["--download", "--input-file", "urls.txt", "--dir", "downloads", "-s1"]));
    assert_eq!(server.state.peak.load(SeqCst), 2);
    assert!(root.path().join("downloads/two").exists());
    ok(&xs(
        root.path(),
        &["--header=X-Test-Auth: secret", "--out=redirected", &server.at(&format!("/redirect?{}", other.at("/no-range-target")))],
    ));
    assert!(server.requests().iter().any(|r| r.path.starts_with("/redirect") && r.auth));
    assert!(other.requests().iter().all(|r| !r.auth));
    assert_eq!(fs::read(root.path().join("redirected")).unwrap(), b"abc");
}

#[test]
fn the_servers_name_is_used_unless_one_was_given() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture(1 << 20);
    let server = Server::new(bytes.clone());
    let url = server.at("/named?id=7");
    let out = xs(root.path(), &["--progress=json", &url]);
    ok(&out);
    assert_eq!(fs::read(root.path().join("résumé.pdf")).unwrap(), bytes);
    assert!(!root.path().join("named").exists());
    assert!(String::from_utf8(out.stderr).unwrap().contains("résumé.pdf"), "the final name is reported");
    assert!(!xs(root.path(), &[&url]).status.success(), "will not clobber the server's name either");

    ok(&xs(root.path(), &["--dir=into", &url]));
    assert_eq!(fs::read(root.path().join("into/résumé.pdf")).unwrap(), bytes);
    ok(&xs(root.path(), &["--out=mine.pdf", &url]));
    assert_eq!(fs::read(root.path().join("mine.pdf")).unwrap(), bytes);
    ok(&xs(root.path(), &[&url, "exact.pdf"]));
    assert_eq!(fs::read(root.path().join("exact.pdf")).unwrap(), bytes);
}
