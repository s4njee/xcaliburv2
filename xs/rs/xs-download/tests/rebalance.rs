//! A stream that finishes takes work from one that hasn't, against a loopback server whose
//! connections run at set speeds.
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use xs_download::{Client, Download, Error, Request, Settings, StreamState};

const MIB: usize = 1 << 20;

/// What the server does with the `n`th request for a range, the one-byte probe not counted.
#[derive(Clone, Copy)]
struct Serve {
    /// Bytes a second; 0 for as fast as it goes.
    speed: usize,
    /// Drop the connection after this many bytes.
    cut: Option<usize>,
}

type Plan = Box<dyn Fn(usize) -> Serve + Send + Sync>;

struct State {
    bytes: Arc<Vec<u8>>,
    plan: Plan,
    etag: bool,
    count: AtomicUsize,
    /// First and last byte of every range asked for.
    ranges: Mutex<Vec<(usize, usize)>>,
}

struct Server {
    url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(bytes: impl Into<Arc<Vec<u8>>>, etag: bool, plan: impl Fn(usize) -> Serve + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(State {
            bytes: bytes.into(),
            plan: Box::new(plan),
            etag,
            count: AtomicUsize::new(0),
            ranges: Mutex::default(),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop) = (state.clone(), stop.clone());
            std::thread::spawn(move || {
                std::thread::scope(|threads| {
                    while !stop.load(SeqCst) {
                        match listener.accept() {
                            Ok((connection, _)) => {
                                let (state, stop) = (&state, &stop);
                                threads.spawn(move || serve(connection, state, stop));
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

    fn download(&self, path: &Path) -> Arc<Download> {
        Arc::new(Download::new(Request { url: format!("{}/file", self.url).parse().unwrap(), path: path.into(), rename: false }))
    }

    fn ranges(&self) -> Vec<(usize, usize)> {
        self.state.ranges.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn serve(mut connection: TcpStream, state: &State, stop: &AtomicBool) {
    // On a Mac an accepted socket is non-blocking, as its listener is.
    connection.set_nonblocking(false).unwrap();
    connection.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    connection.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut reader = BufReader::new(&mut connection);
    let (mut line, mut range) = (String::new(), None);
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.trim().split_once(':') {
            if name.eq_ignore_ascii_case("range") {
                let (first, last) = value.trim().strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                range = Some((first.parse::<usize>().unwrap(), last.parse::<usize>().unwrap()));
            }
        }
    }
    let Some((first, last)) = range else { return };
    let mut how = Serve { speed: 0, cut: None };
    if (first, last) != (0, 0) {
        how = (state.plan)(state.count.fetch_add(1, SeqCst));
        state.ranges.lock().unwrap().push((first, last));
    }
    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {first}-{last}/{}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
        state.bytes.len(),
        if state.etag { "ETag: \"same\"\r\n" } else { "" },
        last - first + 1
    );
    if connection.write_all(head.as_bytes()).is_err() {
        return;
    }
    let (began, mut sent) = (Instant::now(), 0);
    let body = &state.bytes[first..=last];
    for chunk in body[..how.cut.unwrap_or(body.len()).min(body.len())].chunks(16 << 10) {
        if stop.load(SeqCst) || connection.write_all(chunk).is_err() {
            return;
        }
        sent += chunk.len();
        if how.speed > 0 {
            let due = Duration::from_secs_f64(sent as f64 / how.speed as f64);
            std::thread::sleep(due.saturating_sub(began.elapsed()));
        }
    }
}

/// Bytes that differ from place to place, so a piece written in the wrong spot shows.
fn fixture(n: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut bytes = Vec::with_capacity(n + 8);
    while bytes.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    bytes.truncate(n);
    bytes
}

fn client(connections: usize, tries: usize) -> Client {
    Client::new(Settings { connections, tries, retry_wait: Duration::from_millis(5), ..Settings::default() })
}

fn same(path: &Path, bytes: &[u8]) {
    assert!(std::fs::read(path).unwrap() == bytes, "the file differs");
}

fn stage(dir: &Path) -> PathBuf {
    std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).expect("no stage folder")
}

/// The story's measure: one slow connection of four costs at most 10% over three fast ones.
#[test]
fn one_slow_connection_barely_slows_the_file() {
    const FAST: usize = 8 * MIB;
    let bytes = Arc::new(fixture(96 * MIB));
    let root = tempfile::tempdir().unwrap();
    let time = |name: &str, connections: usize, slow: usize| {
        let server = Server::new(bytes.clone(), true, move |n| Serve { speed: if n == 0 { slow } else { FAST }, cut: None });
        let path = root.path().join(name);
        let download = server.download(&path);
        let began = Instant::now();
        download.run(&client(connections, 3)).unwrap();
        let took = began.elapsed().as_secs_f64();
        same(&path, &bytes);
        let streams = download.progress().snapshot().streams;
        assert!(streams.iter().all(|s| s.state == StreamState::Done && s.len == Some(s.done)), "{streams:?}");
        eprintln!("{name}: {took:.2} s in {} pieces", streams.len());
        took
    };
    // Side by side, so whatever else the machine is doing weighs on all of them alike. A busy one
    // still tips a round now and then; a download that is really slower fails every round.
    let mut missed = Vec::new();
    for round in 0..3 {
        let (three, fours) = std::thread::scope(|s| {
            let time = &time;
            let three = s.spawn(move || time(&format!("{round}-three"), 3, FAST));
            let fours = [FAST / 4, FAST / 40].map(|slow| (slow, s.spawn(move || time(&format!("{round}-four-{slow}"), 4, slow))));
            (three.join().unwrap(), fours.map(|(slow, run)| (slow, run.join().unwrap())))
        });
        let slower = fours.into_iter().filter(|(_, four)| *four > three * 1.1);
        let slower: Vec<_> = slower
            .map(|(slow, four)| format!("{four:.2} s with a slow connection at {slow}, {three:.2} s with three fast ones"))
            .collect();
        if slower.is_empty() {
            return;
        }
        missed.extend(slower);
    }
    panic!("{missed:#?}");
}

/// A download stopped after its pieces were split asks only for what is missing.
#[test]
fn a_split_download_resumes_where_each_piece_stopped() {
    let bytes = fixture(32 * MIB);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("file");
    // The first connection crawls, so the others finish and split its piece.
    let server = Server::new(bytes.clone(), true, |n| Serve { speed: if n == 0 { MIB / 2 } else { 16 * MIB }, cut: None });
    let download = server.download(&path);
    let run = {
        let download = download.clone();
        std::thread::spawn(move || download.run(&client(4, 3)))
    };
    let until = Instant::now() + Duration::from_secs(20);
    while download.progress().snapshot().streams.len() < 6 {
        assert!(Instant::now() < until, "nothing was split");
        std::thread::sleep(Duration::from_millis(1));
    }
    download.control().cancel();
    assert!(matches!(run.join().unwrap(), Err(Error::Cancelled)));
    let stopped = download.progress().snapshot();
    assert!(stopped.done < bytes.len() as u64);
    assert!(stage(root.path()).join("layout").exists());

    let before = server.ranges().len();
    let again = server.download(&path);
    again.run(&client(4, 3)).unwrap();
    same(&path, &bytes);
    // Later requests may overlap where a piece was split again, so count bytes, not requests.
    let mut asked = vec![false; bytes.len()];
    server.ranges()[before..].iter().for_each(|&(first, last)| asked[first..=last].fill(true));
    let asked = asked.iter().filter(|&&b| b).count() as u64;
    assert_eq!(asked, bytes.len() as u64 - stopped.done);
    assert!(!root.path().read_dir().unwrap().flatten().any(|e| e.path().is_dir()), "the stage folder is left behind");
}

/// Neither a damaged layout nor records of pieces that have since moved can spoil the file.
#[test]
fn a_bad_layout_is_not_trusted() {
    let bytes = fixture(16 * MIB);
    for (name, layout) in [
        ("nonsense", "0 x\n"),
        ("gap", "0 5\n6 16777210\n"),
        ("moved", "0 4194304\n4194304 4194304\n8388608 4194304\n12582912 2000000\n14582912 2194304\n"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        let server = Server::new(bytes.clone(), true, |n| Serve { speed: 0, cut: (n < 4).then_some(3 * MIB / 2) });
        assert!(server.download(&path).run(&client(4, 1)).is_err());
        let stage = stage(root.path());
        std::fs::write(stage.join("layout"), layout).unwrap();
        // A record of a fifth piece from another layout, right for the zeros it was made from:
        // unwritten parts of the staged file are zeros too.
        let zeros = xxhash_rust::xxh3::xxh3_128(&[0; 4096]);
        std::fs::write(stage.join("range-4"), format!("4096 {} {} 13000000\n", zeros as u64, (zeros >> 64) as u64)).unwrap();
        server.download(&path).run(&client(4, 3)).unwrap_or_else(|e| panic!("{name}: {e}"));
        same(&path, &bytes);
    }
}

/// Dropped connections, uneven speeds, pauses and restarts, with and without a validator.
#[test]
fn faults_during_splits_never_spoil_the_file() {
    let bytes = fixture(24 * MIB + 12_345);
    for seed in 0..12u64 {
        let random = move |n: usize| {
            let mut x = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (n as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x ^= x >> 31;
            x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
            (x ^ (x >> 29)) as usize
        };
        let etag = seed % 3 != 0;
        let server = Server::new(bytes.clone(), etag, move |n| {
            let r = random(n);
            let cut = (r % 4 == 0 && (etag || n < 6)).then_some((r >> 8) % (6 * MIB));
            Serve { speed: [4, 16, 64, 0][(r >> 4) % 4] * MIB, cut }
        });
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file");
        let mut runs = 0;
        loop {
            runs += 1;
            assert!(runs < 40, "seed {seed} never finished");
            let download = server.download(&path);
            let run = {
                let download = download.clone();
                std::thread::spawn(move || download.run(&client(4, 8)))
            };
            std::thread::sleep(Duration::from_millis(60 + 20 * (seed % 5)));
            download.control().pause();
            std::thread::sleep(Duration::from_millis(20));
            let held = download.progress().snapshot();
            assert!(held.streams.iter().all(|s| s.done <= s.len.unwrap()), "seed {seed}: {held:?}");
            download.control().resume();
            if etag && runs < 3 {
                std::thread::sleep(Duration::from_millis(100));
                download.control().cancel();
            }
            match run.join().unwrap() {
                Ok(_) => break,
                Err(Error::Cancelled | Error::Network(_)) => {}
                Err(e) => panic!("seed {seed}: {e}"),
            }
        }
        same(&path, &bytes);
        eprintln!("seed {seed}: {runs} runs, {} requests", server.ranges().len());
    }
}
