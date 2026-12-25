//! F12: object storage as an endpoint, `xs SRC/ s3://BUCKET/PREFIX/` and back.
//!
//! The tests run against a small S3 stand-in in this process (plain HTTP, path-style, one
//! bucket), reached through `AWS_ENDPOINT_URL_S3`. It checks that requests are signed but not
//! the signature (s3.rs tests that against AWS's own example), lists in pages of three to
//! exercise continuation, and can fail requests to exercise retries.
//!
//! `real_bucket_round_trip` runs against real S3 when `XS_TEST_S3_URL` names a prefix to use
//! (`s3://BUCKET/some/prefix/`), with credentials from the environment or ~/.aws. It writes
//! under that prefix and deletes what it wrote.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BUCKET: &str = "test-bucket";

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

#[derive(Clone, Default)]
struct Obj {
    data: Vec<u8>,
    etag: String,
    meta: BTreeMap<String, String>,
}

#[derive(Default)]
struct Store {
    objects: Mutex<BTreeMap<String, Obj>>,
    uploads: Mutex<HashMap<String, BTreeMap<u32, Vec<u8>>>>,
    /// Requests by method and kind, e.g. "PUT", "PUT part", "GET list".
    counts: Mutex<HashMap<String, usize>>,
    /// Answer this many of the next PUTs with 503 SlowDown.
    fail_puts: AtomicUsize,
    /// Refuse everything, as a store that is down.
    fail_all: AtomicBool,
    requests: AtomicUsize,
    unsigned: AtomicUsize,
}

impl Store {
    fn count(&self, what: &str) -> usize {
        self.counts.lock().unwrap().get(what).copied().unwrap_or(0)
    }

    fn keys(&self) -> Vec<String> {
        self.objects.lock().unwrap().keys().cloned().collect()
    }
}

fn hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            out.push(u8::from_str_radix(&text[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn encode_key(key: &str) -> String {
    key.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

struct Request {
    method: String,
    key: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
    }
    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(k), decode(v))
        })
        .collect();
    let path = decode(path);
    let rest = path.strip_prefix('/')?;
    let (bucket, key) = rest.split_once('/').unwrap_or((rest, ""));
    if bucket != BUCKET {
        return Some(Request { method, key: "\u{0}no-bucket".into(), query, headers, body });
    }
    Some(Request { method, key: key.to_string(), query, headers, body })
}

fn respond(stream: &mut TcpStream, status: u16, headers: &[(String, String)], body: &[u8], head: bool, length: usize) {
    let mut out = format!("HTTP/1.1 {status} X\r\nContent-Length: {length}\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    if !head {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn serve(store: Arc<Store>, stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut stream = stream;
    while let Some(request) = read_request(&mut reader) {
        let (status, headers, body) = handle(&store, &request);
        let head = request.method == "HEAD";
        let length = if head {
            headers.iter().find(|(n, _)| n == "x-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0)
        } else {
            body.len()
        };
        let headers: Vec<_> = headers.into_iter().filter(|(n, _)| n != "x-length").collect();
        respond(&mut stream, status, &headers, &body, head, length);
    }
}

fn error(status: u16, code: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    (status, Vec::new(), format!("<Error><Code>{code}</Code><Message>{code}</Message></Error>").into_bytes())
}

fn handle(store: &Store, r: &Request) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let auth = r.headers.get("authorization").cloned().unwrap_or_default();
    if !auth.starts_with("AWS4-HMAC-SHA256 Credential=") || !r.headers.contains_key("x-amz-content-sha256") {
        store.unsigned.fetch_add(1, Ordering::Relaxed);
        return error(403, "AccessDenied");
    }
    store.requests.fetch_add(1, Ordering::Relaxed);
    if store.fail_all.load(Ordering::Relaxed) {
        return error(403, "AccessDenied");
    }
    if r.key == "\u{0}no-bucket" {
        return error(404, "NoSuchBucket");
    }
    let part = r.query.contains_key("partNumber");
    let kind = match (r.method.as_str(), r.key.is_empty()) {
        ("GET", true) => "GET list".to_string(),
        (method, _) if part => format!("{method} part"),
        (method, _) => method.to_string(),
    };
    *store.counts.lock().unwrap().entry(kind).or_default() += 1;
    if r.method == "PUT" && store.fail_puts.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() {
        return error(503, "SlowDown");
    }
    match (r.method.as_str(), r.key.is_empty()) {
        ("HEAD", true) => (200, Vec::new(), Vec::new()),
        ("GET", true) => {
            let prefix = r.query.get("prefix").cloned().unwrap_or_default();
            let after = r.query.get("continuation-token").cloned().unwrap_or_default();
            let objects = store.objects.lock().unwrap();
            let matching: Vec<(&String, &Obj)> =
                objects.iter().filter(|(k, _)| k.starts_with(&prefix) && (after.is_empty() || **k > after)).collect();
            let page = &matching[..matching.len().min(3)];
            let mut xml = String::from("<ListBucketResult>");
            for (key, obj) in page {
                xml.push_str(&format!(
                    "<Contents><Key>{}</Key><LastModified>2024-01-02T03:04:05.000Z</LastModified><ETag>&quot;{}&quot;</ETag><Size>{}</Size></Contents>",
                    encode_key(key),
                    obj.etag,
                    obj.data.len()
                ));
            }
            let truncated = matching.len() > page.len();
            xml.push_str(&format!("<IsTruncated>{truncated}</IsTruncated>"));
            if truncated {
                xml.push_str(&format!("<NextContinuationToken>{}</NextContinuationToken>", page.last().unwrap().0));
            }
            xml.push_str("</ListBucketResult>");
            (200, Vec::new(), xml.into_bytes())
        }
        ("HEAD", false) | ("GET", false) => {
            let Some(obj) = store.objects.lock().unwrap().get(&r.key).cloned() else {
                return error(404, "NoSuchKey");
            };
            if let Some(want) = r.headers.get("if-match") {
                if want.trim_matches('"') != obj.etag {
                    return error(412, "PreconditionFailed");
                }
            }
            let mut headers = vec![
                ("ETag".to_string(), format!("\"{}\"", obj.etag)),
                ("Last-Modified".to_string(), "Tue, 02 Jan 2024 03:04:05 GMT".to_string()),
                ("x-length".to_string(), obj.data.len().to_string()),
            ];
            for (name, value) in &obj.meta {
                headers.push((format!("x-amz-meta-{name}"), value.clone()));
            }
            let range = r.headers.get("range").and_then(|range| {
                let (a, b) = range.strip_prefix("bytes=")?.split_once('-')?;
                Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
            });
            match range {
                Some((start, end)) if r.method == "GET" => {
                    let end = end.min(obj.data.len().saturating_sub(1));
                    (206, headers, obj.data[start..=end].to_vec())
                }
                _ => (200, headers, if r.method == "GET" { obj.data } else { Vec::new() }),
            }
        }
        ("PUT", false) if part => {
            let id = r.query["uploadId"].clone();
            let number: u32 = r.query["partNumber"].parse().unwrap();
            let mut uploads = store.uploads.lock().unwrap();
            let Some(parts) = uploads.get_mut(&id) else {
                return error(404, "NoSuchUpload");
            };
            parts.insert(number, r.body.clone());
            (200, vec![("ETag".into(), format!("\"{}\"", hash(&r.body)))], Vec::new())
        }
        ("PUT", false) => {
            let meta =
                r.headers.iter().filter_map(|(n, v)| n.strip_prefix("x-amz-meta-").map(|n| (n.to_string(), v.clone()))).collect();
            let etag = hash(&r.body);
            store.objects.lock().unwrap().insert(r.key.clone(), Obj { data: r.body.clone(), etag: etag.clone(), meta });
            (200, vec![("ETag".into(), format!("\"{etag}\""))], Vec::new())
        }
        ("POST", false) if r.query.contains_key("uploads") => {
            let id = format!("up{}", store.uploads.lock().unwrap().len() + 1);
            store.uploads.lock().unwrap().insert(id.clone(), BTreeMap::new());
            let meta: BTreeMap<String, String> =
                r.headers.iter().filter_map(|(n, v)| n.strip_prefix("x-amz-meta-").map(|n| (n.to_string(), v.clone()))).collect();
            // The metadata is kept with the upload, under a name no part can have.
            let mut uploads = store.uploads.lock().unwrap();
            let mut encoded = Vec::new();
            for (n, v) in &meta {
                encoded.extend_from_slice(format!("{n}\n{v}\n").as_bytes());
            }
            uploads.get_mut(&id).unwrap().insert(0, encoded);
            (
                200,
                Vec::new(),
                format!("<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>").into_bytes(),
            )
        }
        ("POST", false) if r.query.contains_key("uploadId") => {
            let id = &r.query["uploadId"];
            let Some(mut parts) = store.uploads.lock().unwrap().remove(id) else {
                return error(404, "NoSuchUpload");
            };
            let meta_bytes = parts.remove(&0).unwrap_or_default();
            let text = String::from_utf8(meta_bytes).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            let meta = lines.chunks(2).map(|pair| (pair[0].to_string(), pair[1].to_string())).collect();
            let body = String::from_utf8_lossy(&r.body).into_owned();
            let numbers: Vec<u32> =
                body.split("<PartNumber>").skip(1).map(|rest| rest.split('<').next().unwrap().parse().unwrap()).collect();
            if numbers.iter().any(|n| !parts.contains_key(n)) || numbers.windows(2).any(|w| w[0] >= w[1]) {
                return error(400, "InvalidPart");
            }
            if numbers.iter().take(numbers.len().saturating_sub(1)).any(|n| parts[n].len() < 5 << 20) {
                return error(400, "EntityTooSmall");
            }
            let data: Vec<u8> = numbers.iter().flat_map(|n| parts[n].clone()).collect();
            let etag = format!("{}-{}", hash(&data), numbers.len());
            store.objects.lock().unwrap().insert(r.key.clone(), Obj { data, etag: etag.clone(), meta });
            (
                200,
                Vec::new(),
                format!("<CompleteMultipartUploadResult><ETag>&quot;{etag}&quot;</ETag></CompleteMultipartUploadResult>")
                    .into_bytes(),
            )
        }
        ("DELETE", false) if r.query.contains_key("uploadId") => {
            store.uploads.lock().unwrap().remove(&r.query["uploadId"]);
            (204, Vec::new(), Vec::new())
        }
        ("DELETE", false) => {
            store.objects.lock().unwrap().remove(&r.key);
            (204, Vec::new(), Vec::new())
        }
        _ => error(405, "MethodNotAllowed"),
    }
}

/// A stand-in S3 endpoint, serving until the test ends.
fn stand_in() -> (Arc<Store>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let store = Arc::new(Store::default());
    let serving = store.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let store = serving.clone();
            std::thread::spawn(move || serve(store, stream));
        }
    });
    (store, address)
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn command(endpoint: Option<&str>, args: &[&str]) -> Command {
    let mut command = Command::new(xs_rs());
    command.args(args);
    if let Some(endpoint) = endpoint {
        command
            .env("AWS_ENDPOINT_URL_S3", endpoint)
            .env("AWS_ACCESS_KEY_ID", "AKIDTEST")
            .env("AWS_SECRET_ACCESS_KEY", "secret")
            .env("AWS_REGION", "us-east-1")
            .env_remove("AWS_SESSION_TOKEN")
            .env_remove("AWS_PROFILE");
    }
    command
}

fn run(endpoint: Option<&str>, args: &[&str]) -> Run {
    let output = command(endpoint, args).output().unwrap();
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn scratch(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-objstore-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    root
}

/// A tree with what an object store has to stand for: modes, nanosecond times, a symlink, an
/// empty directory and file, names with spaces and non-ASCII, and a file of several parts.
fn make_tree(src: &Path) {
    fs::create_dir_all(src.join("sub/deeper")).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::create_dir_all(src.join("with space")).unwrap();
    fs::write(src.join("a.txt"), "hello\n").unwrap();
    fs::write(src.join("empty.txt"), "").unwrap();
    fs::write(src.join("with space/p+q é.txt"), "plus\n").unwrap();
    let mut big = Vec::with_capacity(20 << 20);
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    while big.len() < (20 << 20) + 12345 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        big.extend_from_slice(&x.to_le_bytes());
    }
    fs::write(src.join("sub/deeper/big.bin"), &big).unwrap();
    fs::write(src.join("sub/mid.bin"), &big[..700_000]).unwrap();
    // Something -z compresses.
    fs::write(src.join("sub/text.txt"), "a line of text\n".repeat(20_000)).unwrap();
    std::os::unix::fs::symlink("a.txt", src.join("link")).unwrap();
    fs::set_permissions(src.join("a.txt"), fs::Permissions::from_mode(0o600)).unwrap();
    let status = Command::new("touch").args(["-d", "2020-01-02 03:04:05.123456789"]).arg(src.join("a.txt")).status().unwrap();
    assert!(status.success());
}

/// Every path under `root` with its type, mode, mtime to the nanosecond and link target.
fn describe(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let what = if meta.file_type().is_symlink() {
                format!("link {}", fs::read_link(&path).unwrap().display())
            } else if meta.is_dir() {
                stack.push(path.clone());
                format!("dir {:o} {}", meta.mode() & 0o7777, meta.mtime())
            } else {
                format!(
                    "file {:o} {}.{} {}",
                    meta.mode() & 0o7777,
                    meta.mtime(),
                    meta.mtime_nsec(),
                    hash(&fs::read(&path).unwrap())
                )
            };
            found.insert(rel, what);
        }
    }
    found
}

fn slash(path: &Path) -> String {
    format!("{}/", path.display())
}

#[test]
fn a_tree_goes_up_and_comes_back_the_same() {
    let (store, endpoint) = stand_in();
    let root = scratch("round");
    let (src, back) = (root.join("src"), root.join("back"));
    make_tree(&src);
    let url = format!("s3://{BUCKET}/backups/t1/");

    let up = run(Some(&endpoint), &["-a", "-i", &slash(&src), &url]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    for line in [
        "cd+++++++++ ./",
        "<f+++++++++ a.txt",
        "cL+++++++++ link -> a.txt",
        "cd+++++++++ empty/",
        "<f+++++++++ sub/deeper/big.bin",
    ] {
        assert!(up.stdout.contains(line), "missing {line:?} in:\n{}", up.stdout);
    }
    assert_eq!(
        store.keys(),
        [
            "backups/t1/.xs-index",
            "backups/t1/a.txt",
            "backups/t1/empty.txt",
            "backups/t1/link",
            "backups/t1/sub/deeper/big.bin",
            "backups/t1/sub/mid.bin",
            "backups/t1/sub/text.txt",
            "backups/t1/with space/p+q é.txt",
        ]
    );
    // The large file went up in parts; the object keeps rclone's mtime and the mode.
    assert_eq!(store.count("PUT part"), 3);
    let a = store.objects.lock().unwrap()["backups/t1/a.txt"].clone();
    assert_eq!(a.meta["mode"], "100600");
    assert!(a.meta["mtime"].ends_with(".123456789"));
    assert_eq!(store.objects.lock().unwrap()["backups/t1/link"].data, b"a.txt");
    assert_eq!(store.unsigned.load(Ordering::Relaxed), 0);

    let down = run(Some(&endpoint), &["-a", "-i", &url, &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(describe(&src), describe(&back));

    // Nothing changed: the listing and the index settle it, with no object read or written.
    let before: HashMap<String, usize> = store.counts.lock().unwrap().clone();
    let again = run(Some(&endpoint), &["-a", "-i", &slash(&src), &url]);
    assert_eq!(again.code, Some(0), "{}", again.stderr);
    assert_eq!(again.stdout.trim(), "", "an unchanged tree reported changes");
    let after = store.counts.lock().unwrap().clone();
    for kind in ["PUT", "PUT part", "HEAD", "DELETE"] {
        let (b, a) = (before.get(kind).copied().unwrap_or(0), after.get(kind).copied().unwrap_or(0));
        // One HEAD is the bucket's, at connect.
        let allowed = if kind == "HEAD" { 1 } else { 0 };
        assert!(a - b <= allowed, "{kind}: {b} -> {a}");
    }
    let _ = fs::remove_dir_all(&root);
}

/// `xs mirror` (UX-U5) to a bucket: without hard links, ACLs or xattrs, which a bucket
/// cannot keep, and refusing a prefix that has nothing the source has.
#[test]
fn mirror_to_a_bucket() {
    let (store, endpoint) = stand_in();
    let root = scratch("mirror");
    let (src, other) = (root.join("src"), root.join("other"));
    make_tree(&src);
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("unrelated.txt"), "x\n").unwrap();
    let url = format!("s3://{BUCKET}/mirror/");
    let first = run(Some(&endpoint), &["mirror", &slash(&src), &url]);
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let keys = store.keys();
    let refused = run(Some(&endpoint), &["mirror", &slash(&other), &url]);
    assert_eq!(refused.code, Some(25), "{}", refused.stderr);
    assert!(refused.stderr.contains(&format!("refusing to mirror into {url}")), "{}", refused.stderr);
    assert_eq!(store.keys(), keys);
    let _ = fs::remove_dir_all(&root);
}

/// --max-delete=N% (UX-U6) against a bucket: an empty source deletes nothing, and says why.
#[test]
fn a_deletion_share_guards_the_bucket() {
    let (store, endpoint) = stand_in();
    let root = scratch("share");
    let (src, empty) = (root.join("src"), root.join("empty"));
    make_tree(&src);
    fs::create_dir_all(&empty).unwrap();
    let url = format!("s3://{BUCKET}/share/");
    assert_eq!(run(Some(&endpoint), &["-a", &slash(&src), &url]).code, Some(0));
    let keys = store.keys();
    let refused = run(Some(&endpoint), &["-a", "--delete", "--max-delete=50%", &slash(&empty), &url]);
    assert_eq!(refused.code, Some(25), "{}", refused.stderr);
    assert!(refused.stderr.contains("the source has no files (is it mounted?); refusing to delete"), "{}", refused.stderr);
    assert!(refused.stderr.contains("(100%), more than --max-delete=50%"), "{}", refused.stderr);
    assert_eq!(store.keys(), keys);
    let allowed = run(Some(&endpoint), &["-a", "--delete", "--max-delete=100%", &slash(&empty), &url]);
    assert_eq!(allowed.code, Some(0), "{}", allowed.stderr);
    assert!(!store.keys().iter().any(|key| key.contains("/share/") && !key.ends_with("/share/")), "{:?}", store.keys());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn changes_and_deletions_go_both_ways() {
    let (store, endpoint) = stand_in();
    let root = scratch("delete");
    let (src, back) = (root.join("src"), root.join("back"));
    make_tree(&src);
    let url = format!("s3://{BUCKET}/t2/");
    assert_eq!(run(Some(&endpoint), &["-a", &slash(&src), &url]).code, Some(0));
    assert_eq!(run(Some(&endpoint), &["-a", &url, &slash(&back)]).code, Some(0));

    fs::write(src.join("a.txt"), "changed\n").unwrap();
    fs::remove_file(src.join("empty.txt")).unwrap();
    fs::remove_dir(src.join("empty")).unwrap();
    fs::remove_dir_all(src.join("sub/deeper")).unwrap();
    fs::write(src.join("sub/new.txt"), "new\n").unwrap();
    fs::set_permissions(src.join("sub/mid.bin"), fs::Permissions::from_mode(0o640)).unwrap();

    // A dry run reports and changes nothing.
    let keys = store.keys();
    let dry = run(Some(&endpoint), &["-a", "-i", "-n", "--delete", &slash(&src), &url]);
    assert_eq!(dry.code, Some(0), "{}", dry.stderr);
    assert!(dry.stdout.contains("*deleting   sub/deeper/big.bin"), "{}", dry.stdout);
    assert_eq!(store.keys(), keys);

    let up = run(Some(&endpoint), &["-a", "-i", "--delete", &slash(&src), &url]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    for line in [
        "<f.st...... a.txt",
        "*deleting   empty.txt",
        "*deleting   empty/",
        "*deleting   sub/deeper/",
        "<f+++++++++ sub/new.txt",
        ".f...p..... sub/mid.bin",
    ] {
        assert!(up.stdout.contains(line), "missing {line:?} in:\n{}", up.stdout);
    }
    assert!(!store.keys().iter().any(|key| key.contains("deeper") || key.ends_with("empty.txt")));

    let down = run(Some(&endpoint), &["-a", "--delete", &url, &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(describe(&src), describe(&back));

    // A pull of one directory of the tree finds its attributes in the tree's index.
    let part = root.join("part");
    let sub = run(Some(&endpoint), &["-a", &format!("s3://{BUCKET}/t2/sub"), &slash(&part)]);
    assert_eq!(sub.code, Some(0), "{}", sub.stderr);
    assert_eq!(describe(&src.join("sub")), describe(&part.join("sub")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn throttled_requests_are_retried() {
    let (store, endpoint) = stand_in();
    let root = scratch("retry");
    let src = root.join("src");
    make_tree(&src);
    store.fail_puts.store(3, Ordering::Relaxed);
    // With -z, the data arrives compressed.
    let up = run(Some(&endpoint), &["-a", "-z", &slash(&src), &format!("s3://{BUCKET}/t3/")]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    assert_eq!(store.fail_puts.load(Ordering::Relaxed), 0);
    assert!(store.keys().contains(&"t3/sub/deeper/big.bin".to_string()));
    let back = root.join("back");
    let down = run(Some(&endpoint), &["-a", "-z", &format!("s3://{BUCKET}/t3/"), &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(describe(&src), describe(&back));
    let _ = fs::remove_dir_all(&root);
}

/// `run`, in the directory `at`.
fn run_in(at: &Path, endpoint: &str, args: &[&str]) -> Run {
    let output = Command::new(xs_rs())
        .current_dir(at)
        .args(args)
        .env("AWS_ENDPOINT_URL_S3", endpoint)
        .env("AWS_ACCESS_KEY_ID", "AKIDTEST")
        .env("AWS_SECRET_ACCESS_KEY", "secret")
        .env("AWS_REGION", "us-east-1")
        .env("XSYNC_CONFIG", "")
        .output()
        .unwrap();
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// FEAT-F12: a bucket lists as the same tree on a disk does.
#[test]
fn a_bucket_lists_as_a_folder_does() {
    let (store, endpoint) = stand_in();
    let root = scratch("list");
    make_tree(&root.join("t"));
    fs::write(root.join("t/subway"), "not in sub\n").unwrap();
    fs::write(root.join("names"), "sub/text.txt\nempty\nsub/deeper/\n").unwrap();
    let up = run(Some(&endpoint), &["-a", &slash(&root.join("t")), &format!("s3://{BUCKET}/t/")]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    let uploads = store.count("PUT");
    for options in [
        &["-r"][..],
        &["-rl"],
        &[],
        &["-a", "--exclude=sub/deeper"],
        &["-a", "--include=*/", "--include=*.txt", "--exclude=*"],
        &["-rR"],
        &["-R"],
        &["-r", "--files-from=names"],
        &["--files-from=names"],
        &["-r", "--chmod=D700,F400"],
    ] {
        for source in ["t/", "t", "t/sub", "t/sub/", "t/a.txt", "t/link", "t/./sub"] {
            let named = options.contains(&"--files-from=names");
            if named && !matches!(source, "t" | "t/") {
                continue;
            }
            // A bucket has no `./`: it means something with -R only.
            if source.contains("/./") && !options.iter().any(|option| option.contains('R')) {
                continue;
            }
            let list = |source: &str| {
                let mut args = vec!["--list-only"];
                args.extend(options);
                args.push(source);
                run_in(&root, &endpoint, &args)
            };
            let (here, there) = (list(source), list(&format!("s3://{BUCKET}/{source}")));
            // What a folder's own size is, its disk says.
            let plain = |text: &str| -> Vec<String> {
                let line =
                    |line: &str| if line.starts_with('d') { format!("d{} {}", &line[1..10], &line[25..]) } else { line.into() };
                text.lines().map(line).collect()
            };
            assert_eq!(plain(&there.stdout), plain(&here.stdout), "{options:?} {source}: {}", there.stderr);
            assert_eq!((there.code, there.stderr.as_str()), (here.code, ""), "{options:?} {source}");
        }
    }
    assert_eq!(store.count("PUT"), uploads);
    let gone = run(Some(&endpoint), &["-r", &format!("s3://{BUCKET}/gone/")]);
    assert_eq!((gone.code, gone.stdout.lines().count()), (Some(0), 1), "{}", gone.stderr);
    let gone = run(Some(&endpoint), &["-rR", &format!("s3://{BUCKET}/t/gone")]);
    assert_eq!(gone.code, Some(23), "{}", gone.stdout);
    assert!(gone.stderr.contains("t/gone: no such object or prefix"), "{}", gone.stderr);
    let _ = fs::remove_dir_all(&root);
}

/// FEAT-F12: `-R` and `--files-from`, each way, leave what they leave between folders.
#[test]
fn names_go_up_and_down_as_between_folders() {
    let (_store, endpoint) = stand_in();
    let root = scratch("names");
    make_tree(&root.join("t"));
    fs::write(root.join("t/sub/deeper/big.bin"), vec![7; 1 << 20]).unwrap();
    fs::write(root.join("names"), "sub/text.txt\n./empty\nsub/deeper/\na.txt\nlink\n").unwrap();
    fs::write(root.join("some"), "a.txt\nnot-there\nsub\n").unwrap();
    fs::write(root.join("one"), "a.txt\n").unwrap();
    // The other side has more, and an older version, in and out of the way.
    fs::create_dir_all(root.join("old/sub/deeper/extra")).unwrap();
    fs::create_dir_all(root.join("old/t/sub/gone")).unwrap();
    for name in ["old/extra", "old/sub/extra", "old/sub/deeper/extra/x", "old/sub/text.txt", "old/t/extra", "old/t/sub/gone/x"] {
        fs::write(root.join(name), "old\n").unwrap();
    }
    let up = run(Some(&endpoint), &["-a", &slash(&root.join("t")), &format!("s3://{BUCKET}/t/")]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    let cases: &[&[&str]] = &[
        &["-a", "--files-from=names", "t/"],
        &["-a", "--files-from=names", "t"],
        &["-a", "-r", "--files-from=names", "t/"],
        &["-a", "-r", "--delete", "--files-from=names", "t/"],
        &["-a", "-r", "--files-from=some", "t/"],
        &["-a", "--files-from=one", "t/"],
        &["-aR", "t/sub"],
        &["-aR", "t/sub/"],
        &["-aR", "--delete", "t/sub/"],
        &["-aR", "--delete", "t/./sub"],
        &["-aR", "t/a.txt"],
        &["-aR", "--exclude=deeper", "t"],
        &["-aRn", "t/sub"],
    ];
    for (n, case) in cases.iter().enumerate() {
        let (options, source) = (&case[..case.len() - 1], case[case.len() - 1]);
        let remote = format!("s3://{BUCKET}/{source}");
        for destination in ["old", "new"] {
            let place = |kind: &str| {
                let path = root.join(format!("{kind}-{n}-{destination}"));
                if destination == "old" {
                    let status = Command::new("cp").arg("-Rp").arg(root.join("old")).arg(&path).status().unwrap();
                    assert!(status.success());
                }
                path
            };
            let copy = |source: &str, destination: &str| {
                let mut args = options.to_vec();
                args.extend([source, destination]);
                run_in(&root, &endpoint, &args)
            };
            let (here, down, up) = (place("here"), place("down"), place("up"));
            let expected = copy(source, &slash(&here));
            let pulled = copy(&remote, &slash(&down));
            assert_eq!(pulled.code, expected.code, "{case:?} to {destination}: {}", pulled.stderr);
            // Folders that a run wrote in and did not list have a time of their own.
            let names = |path: &Path| -> BTreeMap<String, String> {
                let tree = if path.exists() { describe(path) } else { BTreeMap::new() };
                tree.into_iter()
                    .map(|(name, what)| if what.starts_with("dir") { (name, "dir".into()) } else { (name, what) })
                    .collect()
            };
            assert_eq!(names(&down), names(&here), "pulled {case:?} to {destination}: {}", pulled.stderr);

            // And up: what was there first, the names, then all of it back.
            let bucket = format!("s3://{BUCKET}/up-{n}-{destination}/");
            if destination == "old" {
                let first = run(Some(&endpoint), &["-a", &slash(&up), &bucket]);
                assert_eq!(first.code, Some(0), "{}", first.stderr);
            }
            let pushed = copy(source, &bucket);
            assert_eq!(pushed.code, expected.code, "{case:?} to {destination}: {}", pushed.stderr);
            let back = root.join(format!("back-{n}-{destination}"));
            let all = run(Some(&endpoint), &["-a", &bucket, &slash(&back)]);
            assert_eq!(all.code, Some(0), "{}", all.stderr);
            assert_eq!(names(&back), names(&here), "pushed {case:?} to {destination}: {}", pushed.stderr);
        }
    }
    let _ = fs::remove_dir_all(&root);
}

/// FEAT-F12: from one prefix to another, and between a bucket and a host.
#[test]
fn from_bucket_to_bucket_and_host() {
    let (store, endpoint) = stand_in();
    let root = scratch("between");
    let src = root.join("src");
    make_tree(&src);
    let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
    let program = format!("--rsync-path={}", env!("CARGO_BIN_EXE_xs"));
    let there = |path: &str| format!("fake:{}/", root.join(path).display());
    let bucket = |path: &str| format!("s3://{BUCKET}/{path}/");
    let copy = |options: &[&str], from: &str, to: &str| {
        let mut args = vec!["-e", ssh.to_str().unwrap(), &program];
        args.extend(options);
        args.extend([from, to]);
        run_in(&root, &endpoint, &args)
    };
    for (from, to) in [(there("src"), bucket("one")), (bucket("one"), bucket("two")), (bucket("two"), there("back"))] {
        let first = copy(&["-ai", "--stats"], &from, &to);
        assert_eq!((first.code, first.stderr.as_str()), (Some(0), ""), "{from} to {to}");
        assert!(first.stdout.contains("+++++++++ sub/deeper/big.bin\n"), "{from} to {to}: {}", first.stdout);
        let size: u64 = ["a.txt", "with space/p+q é.txt", "sub/deeper/big.bin", "sub/mid.bin", "sub/text.txt"]
            .iter()
            .map(|name| fs::metadata(src.join(name)).unwrap().len())
            .sum();
        let sent = first.stdout.lines().find(|line| line.starts_with("Total transferred file size: ")).unwrap();
        assert_eq!(sent.replace(',', ""), format!("Total transferred file size: {size} bytes"), "{from} to {to}");
        assert!(first.stdout.contains("\nNumber of files: 12 (reg: 6, dir: 5, link: 1)\n"), "{from} to {to}: {}", first.stdout);
        let puts = store.count("PUT") + store.count("PUT part");
        let again = copy(&["-ai"], &from, &to);
        assert_eq!((again.code, again.stdout.as_str(), again.stderr.as_str()), (Some(0), "", ""), "{from} to {to}");
        assert!(store.count("PUT") + store.count("PUT part") <= puts + 1, "{from} to {to}: only the index may be written");
    }
    assert_eq!(describe(&root.join("back")), describe(&src));

    // Changes, deletions, a selection and a dry run, all of it between two prefixes.
    fs::write(src.join("a.txt"), "changed\n").unwrap();
    fs::remove_file(src.join("sub/text.txt")).unwrap();
    assert_eq!(copy(&["-a", "--delete"], &there("src"), &bucket("one")).code, Some(0));
    let before = store.keys();
    let dry = copy(&["-ain", "--delete"], &bucket("one"), &bucket("two"));
    assert_eq!(dry.code, Some(0), "{}", dry.stderr);
    assert!(dry.stdout.contains("*deleting   sub/text.txt\n"), "{}", dry.stdout);
    assert_eq!(store.keys(), before);
    let part = copy(&["-aR"], &format!("s3://{BUCKET}/one/./sub"), &bucket("part"));
    assert_eq!(part.code, Some(0), "{}", part.stderr);
    assert_eq!(copy(&["-a", "--delete"], &bucket("one"), &bucket("two")).code, Some(0));
    for (name, tree) in [("two", src.clone()), ("part/sub", src.join("sub"))] {
        let got = root.join("got").join(name);
        assert_eq!(copy(&["-a"], &bucket(name), &format!("{}/", got.display())).code, Some(0));
        assert_eq!(describe(&got), describe(&tree), "{name}");
    }
    // Into a part of itself, once: what was there when it began.
    let inside = copy(&["-a"], &bucket("part"), &bucket("part/again"));
    assert_eq!(inside.code, Some(0), "{}", inside.stderr);
    assert!(store.keys().contains(&"part/again/sub/mid.bin".to_string()));
    assert!(!store.keys().iter().any(|key| key.contains("again/again")));
    let _ = fs::remove_dir_all(&root);
}

/// The rest of FEAT-F12: `--watch` with a bucket as the destination.
#[test]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), ignore = "needs changes reported by the system")]
fn a_watch_keeps_a_bucket_up_to_date() {
    let (store, endpoint) = stand_in();
    let root = scratch("watch");
    let src = root.join("src");
    make_tree(&src);
    fs::create_dir(src.join("quiet")).unwrap();
    fs::write(src.join("quiet/file"), "as it was").unwrap();
    fs::write(src.join("leaves"), "soon gone").unwrap();
    let url = format!("s3://{BUCKET}/kept/");
    // macOS may still report what was made just before the watch.
    std::thread::sleep(Duration::from_secs(1));
    let log = root.join("log");
    let file = fs::File::create(&log).unwrap();
    let mut watch = Watch(
        command(Some(&endpoint), &["-av", "--delete", "--watch", "--watch-delay=0.2", &slash(&src), &url])
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap(),
    );
    let said = || fs::read_to_string(&log).unwrap();
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}:\n{}", said());
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let holds = |key: &str, data: &[u8]| store.objects.lock().unwrap().get(key).is_some_and(|object| object.data == data);
    wait_for("the first run", &|| said().contains("for changes"));
    assert!(holds("kept/quiet/file", b"as it was"));

    // Changed behind the watch's back, where the source stays as it is: no run may look there.
    store.objects.lock().unwrap().remove("kept/quiet/file");
    fs::write(src.join("sub/new.txt"), "new").unwrap();
    fs::create_dir_all(src.join("fresh/deep")).unwrap();
    fs::write(src.join("fresh/deep/file"), "deep").unwrap();
    fs::remove_file(src.join("leaves")).unwrap();
    wait_for("the changes", &|| {
        holds("kept/sub/new.txt", b"new")
            && holds("kept/fresh/deep/file", b"deep")
            && !store.keys().contains(&"kept/leaves".into())
    });
    fs::rename(src.join("fresh"), src.join("moved")).unwrap();
    wait_for("the move", &|| {
        holds("kept/moved/deep/file", b"deep") && !store.keys().iter().any(|key| key.starts_with("kept/fresh/"))
    });
    assert!(!store.keys().contains(&"kept/quiet/file".into()), "a run listed a folder that did not change:\n{}", said());
    assert!(said().contains("listing "), "{}", said());

    // A store that fails for a while: the run is tried again, in full.
    store.fail_all.store(true, Ordering::Relaxed);
    fs::write(src.join("sub/later.txt"), "later").unwrap();
    wait_for("the failure", &|| said().contains("the run failed"));
    store.fail_all.store(false, Ordering::Relaxed);
    wait_for("the next run", &|| holds("kept/sub/later.txt", b"later") && holds("kept/quiet/file", b"as it was"));
    // Between runs.
    let mut quiet = store.requests.load(Ordering::Relaxed);
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let now = store.requests.load(Ordering::Relaxed);
        if now == quiet {
            break;
        }
        quiet = now;
    }
    Command::new("kill").arg("-TERM").arg(watch.0.id().to_string()).status().unwrap();
    assert_eq!(watch.0.wait().unwrap().code(), Some(0), "{}", said());

    let full = run(Some(&endpoint), &["-ai", "--delete", &slash(&src), &url]);
    assert_eq!((full.code, full.stdout.as_str()), (Some(0), ""), "the watch left something to do: {}", full.stderr);
    let from = run(Some(&endpoint), &["-a", "--watch", &url, &slash(&root.join("back"))]);
    assert_eq!(from.code, Some(1));
    assert!(from.stderr.contains("a bucket does not say what changes"), "{}", from.stderr);
    let _ = fs::remove_dir_all(&root);
}

struct Watch(Child);

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn one_file_and_what_cannot_be_done() {
    let (store, endpoint) = stand_in();
    let root = scratch("single");
    let src = root.join("src");
    make_tree(&src);
    // A file named as the destination is that object.
    let file = src.join("a.txt");
    let up = run(Some(&endpoint), &["-a", file.to_str().unwrap(), &format!("s3://{BUCKET}/one.txt")]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    assert_eq!(store.objects.lock().unwrap()["one.txt"].data, b"hello\n");
    let back = root.join("back");
    let down = run(Some(&endpoint), &["-a", &format!("s3://{BUCKET}/one.txt"), &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(fs::read(back.join("one.txt")).unwrap(), b"hello\n");
    assert_eq!(fs::metadata(back.join("one.txt")).unwrap().mode() & 0o777, 0o600);

    // So is one in a tree, which that tree's index knows.
    let tree = run(Some(&endpoint), &["-a", &slash(&src), &format!("s3://{BUCKET}/tree/")]);
    assert_eq!(tree.code, Some(0), "{}", tree.stderr);
    let down = run(Some(&endpoint), &["-a", &format!("s3://{BUCKET}/tree/sub/text.txt"), &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(fs::read(back.join("text.txt")).unwrap(), fs::read(src.join("sub/text.txt")).unwrap());

    let missing = run(Some(&endpoint), &["-a", &format!("s3://{BUCKET}/no/such"), &slash(&back)]);
    assert_eq!(missing.code, Some(23), "{}", missing.stderr);
    assert!(missing.stderr.contains("no such object or prefix"), "{}", missing.stderr);
    let bucket = run(Some(&endpoint), &["-a", &slash(&src), "s3://other-bucket/x/"]);
    assert_eq!(bucket.code, Some(10), "{}", bucket.stderr);
    assert!(bucket.stderr.contains("no such bucket"), "{}", bucket.stderr);
    let two = run(Some(&endpoint), &["-a", &format!("s3://{BUCKET}/a/"), &format!("s3://{BUCKET}/b/"), &slash(&back)]);
    assert_eq!(two.code, Some(1), "{}", two.stderr);
    let links = run(Some(&endpoint), &["-a", "-H", &slash(&src), &format!("s3://{BUCKET}/h/")]);
    assert_eq!(links.code, Some(4), "{}", links.stderr);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[ignore = "needs XS_TEST_S3_URL=s3://BUCKET/PREFIX/ and AWS credentials"]
fn real_bucket_round_trip() {
    let Ok(url) = std::env::var("XS_TEST_S3_URL") else {
        return;
    };
    let url = if url.ends_with('/') { url } else { format!("{url}/") };
    let root = scratch("real");
    let (src, back) = (root.join("src"), root.join("back"));
    make_tree(&src);
    let up = run(None, &["-a", &slash(&src), &url]);
    assert_eq!(up.code, Some(0), "{}", up.stderr);
    let again = run(None, &["-a", "-i", &slash(&src), &url]);
    assert_eq!(again.code, Some(0), "{}", again.stderr);
    assert_eq!(again.stdout.trim(), "");
    let down = run(None, &["-a", &url, &slash(&back)]);
    assert_eq!(down.code, Some(0), "{}", down.stderr);
    assert_eq!(describe(&src), describe(&back));
    // Clean up: an empty source with --delete removes what this test wrote, then the index.
    let empty = root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let clean = run(None, &["-r", "--delete", &slash(&empty), &url]);
    assert_eq!(clean.code, Some(0), "{}", clean.stderr);
    let _ = fs::remove_dir_all(&root);
}
