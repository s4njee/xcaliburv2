//! An S3 server that refuses an object before it has read it, and closes the
//! connection. The client may then see just the broken connection.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use xb_store::{Backend, RemoteStore, Store};

#[derive(Default)]
struct Server {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    /// Keep the next object, but say nothing about it.
    silent: AtomicBool,
}

impl Server {
    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut input = BufReader::new(stream.try_clone()?);
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let mut words = line.split_whitespace();
            let method = words.next().unwrap_or_default().to_owned();
            let path = words.next().unwrap_or_default();
            let path = path.split('?').next().unwrap().to_owned();
            let mut headers = BTreeMap::new();
            loop {
                let mut line = String::new();
                input.read_line(&mut line)?;
                let Some((name, value)) = line.trim().split_once(':') else {
                    break;
                };
                headers.insert(name.to_lowercase(), value.trim().to_owned());
            }
            let kept = self.objects.lock().unwrap().get(&path).cloned();
            if method == "PUT" {
                assert_eq!(headers["if-none-match"], "*");
                if kept.is_some() {
                    // Dropping what has not been read resets the connection,
                    // and the answer is lost with it.
                    return Ok(());
                }
                let mut body = vec![0; headers["content-length"].parse().unwrap()];
                input.read_exact(&mut body)?;
                self.objects.lock().unwrap().insert(path, body);
                if self.silent.swap(false, Ordering::Relaxed) {
                    return Ok(());
                }
                write!(
                    stream,
                    "HTTP/1.1 200 x\r\ncontent-length: 0\r\netag: \"x\"\r\n\r\n"
                )?;
                continue;
            }
            let range = headers
                .get("range")
                .and_then(|range| range.strip_prefix("bytes=")?.split_once('-'));
            let (status, place, data) = match (kept, range) {
                (Some(data), Some((from, to))) => {
                    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                    let place = format!("content-range: bytes {from}-{to}/{}\r\n", data.len());
                    (206, place, data[from..=to].to_vec())
                }
                (Some(data), None) => (200, String::new(), data),
                (None, _) => (404, String::new(), Vec::new()),
            };
            write!(
                stream,
                "HTTP/1.1 {status} x\r\ncontent-length: {}\r\netag: \"x\"\r\n\
                 last-modified: Thu, 24 Dec 2026 00:00:00 GMT\r\n{place}\r\n",
                data.len()
            )?;
            if method != "HEAD" {
                stream.write_all(&data)?;
            }
        }
    }
}

#[test]
fn a_refusal_that_breaks_the_connection_is_understood() {
    let server = Arc::new(Server::default());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let own = Arc::clone(&server);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let own = Arc::clone(&own);
            std::thread::spawn(move || own.answer(stream.unwrap()));
        }
    });
    // SAFETY: this is the only test of this program, and no other thread reads
    // the environment.
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "test");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "test");
        std::env::set_var("AWS_EC2_METADATA_DISABLED", "true");
    }
    let store = RemoteStore::open(&format!(
        "s3://bucket/repo?endpoint=http://127.0.0.1:{port}"
    ))
    .unwrap();
    let data: Vec<u8> = (0..8 << 20).map(|n: u32| (n / 7) as u8).collect();
    let start = Instant::now();

    store.put_once("parts/00/a.tar", &mut &data[..]).unwrap();
    let error = store
        .put_once("parts/00/a.tar", &mut &data[1..])
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists, "{error}");

    // Here the object is the own one, from the attempt before.
    server.silent.store(true, Ordering::Relaxed);
    store.put_once("parts/00/b.tar", &mut &data[..]).unwrap();
    assert!(!server.silent.load(Ordering::Relaxed));
    assert_eq!(
        store.stat("parts/00/b.tar").unwrap().size,
        data.len() as u64
    );
    // All eight attempts would take minutes.
    let time = start.elapsed();
    assert!(time < Duration::from_secs(30), "{time:?}");
}
