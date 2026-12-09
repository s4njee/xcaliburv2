use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

const XC: &str = env!("CARGO_BIN_EXE_xc");
struct Server {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    ranges: Arc<Mutex<Vec<(u64, u64)>>>,
    join: Option<thread::JoinHandle<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        self.join.take().unwrap().join().unwrap();
    }
}
fn server(path: PathBuf, ranges_on: bool) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let signal = stop.clone();
    let stats = ranges.clone();
    let join = thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            if signal.load(Ordering::Relaxed) {
                break;
            }
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = BufReader::new(&stream);
            let mut wanted = None;
            loop {
                let mut line = String::new();
                if request.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((field, value)) = line.trim().split_once(':') {
                    if field.eq_ignore_ascii_case("range") && ranges_on {
                        let (start, end) = value
                            .trim()
                            .strip_prefix("bytes=")
                            .unwrap()
                            .split_once('-')
                            .unwrap();
                        wanted = Some((start.parse::<u64>().unwrap(), end.parse::<u64>().unwrap()));
                    }
                }
            }
            let mut file = File::open(&path).unwrap();
            let len = file.metadata().unwrap().len();
            let result: io::Result<()> = (|| {
                if let Some((a, b)) = wanted {
                    let b = b.min(len - 1);
                    stats.lock().unwrap().push((a, b));
                    write!(
                        stream,
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{len}\r\nContent-Length: {}\r\nETag: \"fixture-1\"\r\nConnection: close\r\n\r\n",
                        b - a + 1
                    )?;
                    file.seek(SeekFrom::Start(a))?;
                    io::copy(&mut file.take(b - a + 1), &mut stream)?;
                } else {
                    stats.lock().unwrap().push((0, len - 1));
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nETag: \"fixture-1\"\r\nConnection: close\r\n\r\n"
                    )?;
                    io::copy(&mut file, &mut stream)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                assert!(matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                ));
            }
        }
    });
    Server {
        addr,
        stop,
        ranges,
        join: Some(join),
    }
}
fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(XC)
        .current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn lists_a_ten_gigabyte_zip_using_less_than_a_mebibyte() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.zip");
    let mut file = File::create(&path).unwrap();
    file.write_all(b"MZ").unwrap();
    file.seek(SeekFrom::Start(10 * 1024 * 1024 * 1024)).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    writer
        .start_file("hello", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"hello bytes").unwrap();
    writer.finish().unwrap();
    let host = server(path, true);
    let url = format!("http://{}/archive", host.addr);
    let result = run(dir.path(), &["list", &url]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"hello\n");
    let bytes: u64 = host
        .ranges
        .lock()
        .unwrap()
        .iter()
        .map(|&(a, b)| b - a + 1)
        .sum();
    assert!(bytes < 1024 * 1024, "downloaded {bytes}");
    let cat = run(dir.path(), &["cat", &url, "hello"]);
    assert!(cat.status.success(), "{cat:?}");
    assert_eq!(cat.stdout, b"hello bytes");
}

#[test]
fn reads_only_the_selected_frame_with_a_warm_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), vec![b'a'; 21 * 1024 * 1024]).unwrap();
    fs::write(root.join("b"), vec![b'b'; 21 * 1024 * 1024]).unwrap();
    fs::write(root.join("c"), b"last member").unwrap();
    let create = run(
        root,
        &["create", "data.tar.zst", "--level", "1", "a", "b", "c"],
    );
    assert!(create.status.success(), "{create:?}");
    let host = server(root.join("data.tar.zst"), true);
    let url = format!("http://{}/archive", host.addr);
    let listed = run(root, &["list", &url]);
    assert!(listed.status.success(), "{listed:?}");
    let mut cold = std::mem::take(&mut *host.ranges.lock().unwrap());
    let cat = run(root, &["cat", &url, "c"]);
    assert!(cat.status.success(), "{cat:?}");
    assert_eq!(cat.stdout, b"last member");
    let warm = std::mem::take(&mut *host.ranges.lock().unwrap());
    cold.sort_unstable_by_key(|&(start, end)| std::cmp::Reverse(end - start));
    assert!(warm.len() < cold.len(), "cold {cold:?}, warm {warm:?}");
    let bytes = fs::read(root.join("data.tar.zst")).unwrap();
    let footer = &bytes[bytes.len() - 9..];
    let count = u32::from_le_bytes(footer[..4].try_into().unwrap()) as usize;
    let width = if footer[4] & 0x80 != 0 { 12 } else { 8 };
    let table = &bytes[bytes.len() - 9 - count * width..bytes.len() - 9];
    let sizes: Vec<u64> = table
        .chunks_exact(width)
        .map(|frame| u64::from(u32::from_le_bytes(frame[..4].try_into().unwrap())))
        .collect();
    assert!(sizes.len() > 1);
    let last_start: u64 = sizes[..sizes.len() - 1].iter().sum();
    let body_end: u64 = sizes.iter().sum();
    assert!(
        warm.contains(&(last_start, body_end - 1)),
        "warm {warm:?}, frames {sizes:?}"
    );
    assert!(
        warm.iter()
            .all(|&(start, end)| start >= last_start || (start == 0 && end < 8)),
        "warm {warm:?}"
    );
}

#[test]
fn explains_missing_ranges_and_streams_a_gzip_tar() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("source"), b"test").unwrap();
    let path = root.join("short.zip");
    let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
    writer
        .start_file("source", zip::write::SimpleFileOptions::default())
        .unwrap();
    writer.write_all(b"test").unwrap();
    writer.finish().unwrap();
    let host = server(path, false);
    let url = format!("http://{}/archive", host.addr);
    let list = run(root, &["list", &url]);
    assert!(!list.status.success());
    assert!(String::from_utf8_lossy(&list.stderr).contains("does not support HTTP byte ranges"));
    let create = run(root, &["create", "archive.tar.gz", "source"]);
    assert!(create.status.success(), "{create:?}");
    let host = server(root.join("archive.tar.gz"), false);
    let url = format!("http://{}/archive", host.addr);
    let cat = run(root, &["cat", &url, "source"]);
    assert!(cat.status.success(), "{cat:?}");
    assert_eq!(cat.stdout, b"test");
}

#[test]
fn sends_an_exact_size_hint_for_a_compressed_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("in"), b"pipe data").unwrap();
    let stream = run(
        root,
        &["create", "-", "-f", "tar.gz", "--print-size-hint", "in"],
    );
    assert!(stream.status.success(), "{stream:?}");
    let hint = stream.stdout.len().to_string();
    assert!(String::from_utf8_lossy(&stream.stderr).contains(&format!("--size-hint {hint}")));
    let mut child = Command::new(XC)
        .current_dir(root)
        .args(["extract", "-", "-C", "out", "--size-hint", &hint])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&stream.stdout)
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert_eq!(fs::read(root.join("out/in")).unwrap(), b"pipe data");
}
