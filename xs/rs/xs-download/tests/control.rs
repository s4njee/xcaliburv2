//! Two downloads in one process, against a loopback server: one is paused, resumed or
//! cancelled, and the other never notices.
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use xs_download::{Client, Download, Error, Request, Settings, SpeedLimit, StreamState, ValidatorKind};

const SIZE: usize = 4 << 20;
const PIECE: usize = SIZE / 4;

#[derive(Default)]
struct State {
    /// Path and first byte of every ranged request but the one-byte probe.
    ranges: Mutex<Vec<(String, usize)>>,
    /// Trickle bodies out, so a test can act in the middle of one.
    slow: AtomicBool,
}

struct Server {
    url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(bytes: Vec<u8>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (state, stop) = (Arc::new(State::default()), Arc::new(AtomicBool::new(false)));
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

    fn request(&self, name: &str, dir: &Path) -> Request {
        Request { url: format!("{}/{name}", self.url).parse().unwrap(), path: dir.join(name), rename: false }
    }

    fn starts(&self, name: &str) -> Vec<usize> {
        let path = format!("/{name}");
        self.state.ranges.lock().unwrap().iter().filter(|(p, _)| *p == path).map(|&(_, first)| first).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.slow.store(false, SeqCst);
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
    let path = line.split_whitespace().nth(1).unwrap().to_owned();
    let mut range = None;
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let (name, value) = line.trim().split_once(':').unwrap();
        if name.eq_ignore_ascii_case("range") {
            let (first, last) = value.trim().strip_prefix("bytes=").unwrap().split_once('-').unwrap();
            range = Some((first.parse::<usize>().unwrap(), last.parse::<usize>().unwrap()));
        }
    }
    // /whole is served as if the server knew nothing of ranges.
    let Some((first, last)) = range.filter(|_| !path.starts_with("/whole")) else {
        let _ = write!(connection, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
        let _ = connection.write_all(bytes);
        return;
    };
    if (first, last) != (0, 0) {
        state.ranges.lock().unwrap().push((path, first));
    }
    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {first}-{last}/{}\r\nETag: \"same\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len(),
        last - first + 1
    );
    if connection.write_all(head.as_bytes()).is_err() {
        return;
    }
    for chunk in bytes[first..=last].chunks(16 << 10) {
        if state.slow.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        if connection.write_all(chunk).is_err() {
            return;
        }
    }
}

fn fixture() -> Vec<u8> {
    (0..SIZE).map(|i| ((i * 7 + i / 251) % 251) as u8).collect()
}

fn client() -> Arc<Client> {
    Arc::new(Client::new(Settings { retry_wait: Duration::from_millis(50), ..Settings::default() }))
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn start(download: &Arc<Download>, client: &Arc<Client>) -> std::thread::JoinHandle<Result<u64, Error>> {
    let (download, client) = (download.clone(), client.clone());
    std::thread::spawn(move || download.run(&client))
}

#[test]
fn a_paused_download_picks_up_where_it_stopped_and_the_other_runs_on() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture();
    let server = Server::new(bytes.clone());
    server.state.slow.store(true, SeqCst);
    let client = client();
    let paused = Arc::new(Download::new(server.request("paused.img", root.path())));
    let other = Arc::new(Download::new(server.request("other.img", root.path())));
    let (paused_run, other_run) = (start(&paused, &client), start(&other, &client));

    until("both are receiving", || paused.progress().done() > 64 << 10 && other.progress().done() > 64 << 10);
    let snapshot = paused.progress().snapshot();
    assert_eq!(snapshot.total, Some(SIZE as u64));
    assert_eq!(snapshot.server.ranges, Some(true));
    assert_eq!(snapshot.server.validator, Some(ValidatorKind::Etag));
    let pieces: Vec<_> = snapshot.streams.iter().map(|s| (s.first, s.len)).collect();
    assert_eq!(pieces, (0..4).map(|i| ((i * PIECE) as u64, Some(PIECE as u64))).collect::<Vec<_>>());

    paused.control().pause();
    until("every stream is paused", || paused.progress().snapshot().streams.iter().all(|s| s.state == StreamState::Paused));
    let held = paused.progress().snapshot();
    assert_eq!(held.done, held.streams.iter().map(|s| s.done).sum::<u64>());
    assert!(held.done < SIZE as u64);

    // The other download finishes while this one waits, and this one takes nothing meanwhile.
    server.state.slow.store(false, SeqCst);
    assert_eq!(other_run.join().unwrap().unwrap(), SIZE as u64);
    assert_eq!(std::fs::read(root.path().join("other.img")).unwrap(), bytes);
    assert!(other.progress().snapshot().finished);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!paused_run.is_finished());
    assert_eq!(paused.progress().done(), held.done);
    assert!(!root.path().join("paused.img").exists());

    paused.control().resume();
    assert_eq!(paused_run.join().unwrap().unwrap(), SIZE as u64);
    assert_eq!(std::fs::read(root.path().join("paused.img")).unwrap(), bytes);
    let done = paused.progress().snapshot();
    assert!(done.finished && done.streams.iter().all(|s| s.state == StreamState::Done));
    // Each stream asked again from where it stopped, not from the start of its piece.
    let resumed: Vec<_> = server.starts("paused.img").into_iter().filter(|first| first % PIECE != 0).collect();
    assert_eq!(resumed.len(), 4, "{:?}", server.starts("paused.img"));
}

#[test]
fn a_cancelled_download_ends_and_the_other_finishes() {
    let root = tempfile::tempdir().unwrap();
    let bytes = fixture();
    let server = Server::new(bytes.clone());
    server.state.slow.store(true, SeqCst);
    let client = client();
    let cancelled = Arc::new(Download::new(server.request("cancelled.img", root.path())));
    let other = Arc::new(Download::new(server.request("other.img", root.path())));
    let (cancelled_run, other_run) = (start(&cancelled, &client), start(&other, &client));

    until("both are receiving", || cancelled.progress().done() > 0 && other.progress().done() > 0);
    let asked = Instant::now();
    cancelled.control().cancel();
    assert!(matches!(cancelled_run.join().unwrap(), Err(Error::Cancelled)));
    assert!(asked.elapsed() < Duration::from_secs(2), "{:?}", asked.elapsed());
    assert!(cancelled.progress().snapshot().streams.iter().all(|s| s.state == StreamState::Stopped));
    assert!(!root.path().join("cancelled.img").exists());
    assert!(!other_run.is_finished(), "the other download stopped too");

    server.state.slow.store(false, SeqCst);
    assert_eq!(other_run.join().unwrap().unwrap(), SIZE as u64);
    assert_eq!(std::fs::read(root.path().join("other.img")).unwrap(), bytes);

    // What the cancelled one received stays staged: the next run asks only for the rest.
    let again = Download::new(server.request("cancelled.img", root.path()));
    let before = server.starts("cancelled.img").len();
    assert_eq!(again.run(&client).unwrap(), SIZE as u64);
    assert_eq!(std::fs::read(root.path().join("cancelled.img")).unwrap(), bytes);
    assert!(server.starts("cancelled.img")[before..].iter().any(|first| first % PIECE != 0));
}

#[test]
fn a_server_without_ranges_shows_one_stream() {
    let root = tempfile::tempdir().unwrap();
    let server = Server::new(b"abc".to_vec());
    let client = client();
    let download = Download::new(Request {
        url: format!("{}/whole", server.url).parse().unwrap(),
        path: root.path().join("whole"),
        rename: false,
    });
    assert_eq!(download.run(&client).unwrap(), 3);
    let snapshot = download.progress().snapshot();
    assert_eq!(snapshot.total, Some(3));
    assert_eq!(snapshot.streams.len(), 1);
    assert_eq!(snapshot.streams[0].state, StreamState::Done);
}

#[test]
fn two_downloads_share_one_speed_limit_until_it_is_lifted() {
    let server = Server::new(fixture());
    let dir = tempfile::tempdir().unwrap();
    let rate = SIZE as u64 * 2;
    let speed = Arc::new(SpeedLimit::new(Some(rate)));
    let client = Client::new(Settings { speed: Some(speed.clone()), ..Settings::default() });
    let run = |names: [&str; 2]| {
        let start = Instant::now();
        std::thread::scope(|s| {
            for name in names {
                let (client, request) = (&client, server.request(name, dir.path()));
                s.spawn(move || Download::new(request).run(client).unwrap());
            }
        });
        for name in names {
            assert!(std::fs::read(dir.path().join(name)).unwrap() == fixture());
        }
        start.elapsed()
    };
    // Both together are a second's worth. /whole comes over one stream, without ranges.
    let took = run(["one", "whole"]);
    assert!(took > Duration::from_millis(800), "{took:?}");

    // At a crawl, then with no limit: the waiting streams go on at once.
    speed.set(Some(SIZE as u64 / 100));
    let lift = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        speed.set(None);
    });
    let took = run(["two", "three"]);
    lift.join().unwrap();
    assert!((Duration::from_millis(250)..Duration::from_secs(20)).contains(&took), "{took:?}");
}
