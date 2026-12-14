//! HTTP(S) transfers. Every saved extent is tied to a representation and its
//! own XXH3-128 prefix hash. Only a complete, checked file gets its final name.
mod options;
mod stage;

use sha2::{Digest, Sha256, Sha512};
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use ureq::http::HeaderMap;
use ureq::Body;
use url::Url;

use crate::job_display::{self, Display};
use crate::signals::IO_CANCELLED;
use options::{Job, Options};
use stage::{check_destination, checkpoint, parent, resume_prefix, Stage};

const BUFFER: usize = 128 << 10;
const CHECKPOINT: u64 = 4 << 20;
const UNKNOWN: u64 = u64::MAX;

pub(super) fn has_url(args: &[OsString]) -> bool {
    args.iter().any(|arg| options::is_url(arg))
}

#[derive(Debug)]
enum Failure {
    Local(io::Error),
    Retry(String, Option<Duration>),
    Invalid(String),
    SingleStream,
    Interrupted,
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Local(e)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(e) => e.fmt(f),
            Self::Retry(message, _) | Self::Invalid(message) => f.write_str(message),
            Self::SingleStream => f.write_str("server did not honor the byte range"),
            Self::Interrupted => f.write_str("download interrupted"),
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;
type Response = ureq::http::Response<Body>;

fn check_cancel() -> Result<()> {
    if IO_CANCELLED.load(Relaxed) {
        Err(Failure::Interrupted)
    } else {
        Ok(())
    }
}

enum Algorithm {
    Sha256,
    Sha512,
    Blake3,
}
pub(super) struct Checksum {
    algorithm: Algorithm,
    hex: String,
}

impl Checksum {
    fn parse(text: &str) -> std::result::Result<Self, String> {
        let (label, hex) = text.split_once([':', '=']).ok_or("--checksum needs ALGORITHM:HEX")?;
        let (algorithm, n) = match label.to_ascii_lowercase().as_str() {
            "sha256" | "sha-256" => (Algorithm::Sha256, 64),
            "sha512" | "sha-512" => (Algorithm::Sha512, 128),
            "blake3" => (Algorithm::Blake3, 64),
            _ => return Err("checksum algorithm must be sha256, sha512 or blake3".into()),
        };
        if hex.len() != n || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("checksum must contain {n} hexadecimal digits"));
        }
        Ok(Self { algorithm, hex: hex.to_ascii_lowercase() })
    }

    fn verify(&self, mut file: &std::fs::File) -> Result<()> {
        fn read_hash(mut file: impl Read, mut update: impl FnMut(&[u8])) -> Result<()> {
            let mut buf = vec![0; BUFFER];
            loop {
                check_cancel()?;
                let n = file.read(&mut buf)?;
                if n == 0 {
                    return Ok(());
                }
                update(&buf[..n]);
            }
        }
        let actual = match self.algorithm {
            Algorithm::Sha256 => {
                let mut hash = Sha256::new();
                read_hash(&mut file, |bytes| hash.update(bytes))?;
                format!("{:x}", hash.finalize())
            }
            Algorithm::Sha512 => {
                let mut hash = Sha512::new();
                read_hash(&mut file, |bytes| hash.update(bytes))?;
                format!("{:x}", hash.finalize())
            }
            Algorithm::Blake3 => {
                let mut hash = blake3::Hasher::new();
                read_hash(&mut file, |bytes| {
                    hash.update(bytes);
                })?;
                hash.finalize().to_hex().to_string()
            }
        };
        if actual != self.hex {
            return Err(Failure::Invalid(format!("checksum mismatch (expected {}, got {actual})", self.hex)));
        }
        Ok(())
    }
}

struct Client<'a> {
    agent: ureq::Agent,
    opts: &'a Options,
}

impl<'a> Client<'a> {
    fn new(opts: &'a Options) -> Self {
        let config = ureq::Agent::config_builder()
            .tls_config(crate::transport::http_tls_config())
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_resolve(Some(opts.connect_timeout))
            .timeout_connect(Some(opts.connect_timeout))
            .timeout_recv_response(Some(opts.timeout))
            .timeout_per_read(Some(opts.timeout))
            .timeout_per_write(Some(opts.timeout))
            .user_agent(opts.user_agent.as_str())
            .build();
        Self { agent: config.into(), opts }
    }

    fn get(&self, url: &Url, range: Option<(u64, u64)>, validator: Option<&Validator>) -> Result<(Url, Response)> {
        let mut current = url.clone();
        for _ in 0..=10 {
            check_cancel()?;
            let mut req = self.agent.get(current.as_str()).header("accept-encoding", "identity");
            // Never forward caller-supplied credentials/headers to a different origin.
            if current.origin() == url.origin() {
                for (name, value) in &self.opts.headers {
                    req = req.header(name, value);
                }
            }
            if let Some((first, end)) = range {
                req = req.header("range", format!("bytes={first}-{end}"));
            }
            if let Some(v) = validator {
                req = req.header("if-range", v.value());
            }
            let response = req.call().map_err(|e| {
                // Do not place signed URLs or credentials in progress/error output.
                if let ureq::Error::Io(error) = &e {
                    return Failure::Retry(format!("HTTP connection or I/O failed: {error}"), None);
                }
                let reason = match e {
                    ureq::Error::Timeout(_) => "HTTP request timed out",
                    ureq::Error::HostNotFound => "HTTP host not found",
                    _ => "HTTP transport failed (check the connection, proxy and TLS certificate)",
                };
                Failure::Retry(reason.into(), None)
            })?;
            let status = response.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location =
                    field(response.headers(), "location").ok_or_else(|| Failure::Invalid("redirect has no Location".into()))?;
                let target = current.join(location).map_err(|_| Failure::Invalid("invalid HTTP redirect".into()))?;
                let next = options::parse_url(target.as_str()).map_err(Failure::Invalid)?;
                if current.scheme() == "https" && next.scheme() != "https" {
                    return Err(Failure::Invalid("refusing an HTTPS-to-HTTP redirect".into()));
                }
                current = next;
                continue;
            }
            if matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504) {
                let delay = field(response.headers(), "retry-after")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|s| Duration::from_secs(s.min(3600)));
                return Err(Failure::Retry(format!("HTTP {status}"), delay));
            }
            if !matches!(status, 200 | 206 | 416) {
                return Err(Failure::Invalid(format!("HTTP {status}")));
            }
            if field(response.headers(), "content-encoding").is_some_and(|s| !s.eq_ignore_ascii_case("identity")) {
                return Err(Failure::Invalid("server ignored Accept-Encoding: identity".into()));
            }
            return Ok((current, response));
        }
        Err(Failure::Invalid("too many HTTP redirects".into()))
    }

    fn retry<T>(&self, mut run: impl FnMut() -> Result<T>) -> Result<T> {
        for attempt in 1.. {
            check_cancel()?;
            match run() {
                Err(Failure::Retry(_, delay)) if attempt < self.opts.tries => {
                    let until = Instant::now() + delay.unwrap_or(self.opts.retry_wait);
                    while let Some(left) = until.checked_duration_since(Instant::now()) {
                        check_cancel()?;
                        std::thread::sleep(left.min(Duration::from_millis(100)));
                    }
                }
                result => return result,
            }
        }
        unreachable!()
    }
}

fn field<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    headers.get(key)?.to_str().ok()
}

#[derive(Debug, PartialEq, Eq)]
enum Validator {
    Etag(String),
    Modified(String),
}

impl Validator {
    fn from(headers: &HeaderMap) -> Option<Self> {
        field(headers, "etag")
            .filter(|s| s.len() >= 2 && s.starts_with('"') && s.ends_with('"'))
            .map(|s| Self::Etag(s.into()))
            .or_else(|| field(headers, "last-modified").map(|s| Self::Modified(s.into())))
    }
    fn value(&self) -> &str {
        match self {
            Self::Etag(v) | Self::Modified(v) => v,
        }
    }
    fn matches(&self, headers: &HeaderMap) -> bool {
        let key = match self {
            Self::Etag(_) => "etag",
            Self::Modified(_) => "last-modified",
        };
        // On HTTP 206 the server has accepted If-Range; if it also returned a
        // validator it must agree. Some servers omit it on these responses.
        field(headers, key).is_none_or(|v| v == self.value())
    }
}

fn content_range(headers: &HeaderMap) -> Option<(u64, u64, u64)> {
    let (range, total) = field(headers, "content-range")?.strip_prefix("bytes ")?.split_once('/')?;
    let (first, end) = range.split_once('-')?;
    let (first, end, total) = (first.parse().ok()?, end.parse().ok()?, total.parse().ok()?);
    (first <= end && end < total && total <= i64::MAX as u64).then_some((first, end, total))
}

fn network_read(body: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    loop {
        check_cancel()?;
        match body.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Failure::Retry("HTTP body interrupted or timed out".into(), None)),
            Ok(n) => return Ok(n),
        }
    }
}

struct Stats {
    done: AtomicU64,
    total: AtomicU64,
}

impl Stats {
    fn new() -> Self {
        Self { done: AtomicU64::new(0), total: AtomicU64::new(UNKNOWN) }
    }
}

struct Representation<'a> {
    effective_url: &'a Url,
    total: u64,
    validator: Option<Validator>,
    checkpoint_safe: bool,
}

fn segment(
    client: &Client,
    job: &Job,
    state: (&Stage, &Stats),
    entity: &Representation,
    id: usize,
    first: u64,
    len: u64,
) -> Result<()> {
    let (stage, stats) = state;
    let (mut pos, mut sum) = resume_prefix(stage, id, first, len)?;
    stats.done.fetch_add(pos, Relaxed);
    let mut saved = pos;
    let mut buf = vec![0; BUFFER];
    client.retry(|| {
        if pos == len {
            return Ok(());
        }
        let end = first + len - 1;
        let (effective, res) = client.get(&job.url, Some((first + pos, end)), entity.validator.as_ref())?;
        if res.status().as_u16() != 206
            || effective != *entity.effective_url
            || content_range(res.headers()) != Some((first + pos, end, entity.total))
            || entity.validator.as_ref().is_some_and(|v| !v.matches(res.headers()))
        {
            return Err(Failure::SingleStream);
        }
        let mut reader = res.into_body().into_reader();
        let result = (|| {
            while pos < len {
                let want = (len - pos).min(buf.len() as u64) as usize;
                let n = network_read(&mut reader, &mut buf[..want])?;
                if n == 0 {
                    return Err(Failure::Retry("short HTTP range".into(), None));
                }
                stage.payload.write_all_at(&buf[..n], first + pos)?;
                sum.update(&buf[..n])?;
                pos += n as u64;
                stats.done.fetch_add(n as u64, Relaxed);
                if entity.checkpoint_safe && pos < len && pos - saved >= CHECKPOINT {
                    checkpoint(stage, id, pos, &sum)?;
                    saved = pos;
                }
            }
            if network_read(&mut reader, &mut buf[..1])? != 0 {
                return Err(Failure::SingleStream);
            }
            Ok(())
        })();
        if entity.checkpoint_safe
            && (result.is_ok() || matches!(result, Err(Failure::Retry(_, _) | Failure::Interrupted) if pos < len))
        {
            if pos > saved {
                checkpoint(stage, id, pos, &sum)?;
                saved = pos;
            }
        } else if matches!(result, Err(Failure::Retry(_, _))) {
            // Without a validator restart the whole range after a read failure.
            // With a late protocol failure do not treat an unvalidated end as complete.
            stats.done.fetch_sub(pos - saved, Relaxed);
            pos = saved;
            sum = resume_prefix(stage, id, first, len)?.1;
        }
        result
    })
}

fn single(client: &Client, job: &Job, stage: &Stage, stats: &Stats, first: Option<Response>) -> Result<u64> {
    check_cancel()?;
    stage.reset()?;
    let mut first = first;
    let mut buf = vec![0; BUFFER];
    client.retry(|| {
        stage.payload.set_len(0)?;
        stats.done.store(0, Relaxed);
        let res = match first.take() {
            Some(res) => res,
            None => client.get(&job.url, None, None)?.1,
        };
        if res.status().as_u16() != 200 || res.headers().contains_key("content-range") {
            return Err(Failure::Invalid("expected a complete HTTP 200 response".into()));
        }
        let size = field(res.headers(), "content-length").and_then(|s| s.parse::<u64>().ok());
        stats.total.store(size.unwrap_or(UNKNOWN), Relaxed);
        let mut reader = res.into_body().into_reader();
        let mut pos = 0;
        loop {
            let n = network_read(&mut reader, &mut buf)?;
            if n == 0 {
                break;
            }
            stage.payload.write_all_at(&buf[..n], pos)?;
            pos += n as u64;
            stats.done.store(pos, Relaxed);
        }
        if size.is_some_and(|n| n != pos) {
            return Err(Failure::Retry("incomplete HTTP response".into(), None));
        }
        Ok(pos)
    })
}

fn ranges(client: &Client, job: &Job, stage: &Stage, stats: &Stats) -> Result<u64> {
    let (effective_url, probe) = client.retry(|| client.get(&job.url, Some((0, 0)), None))?;
    if probe.status().as_u16() == 200 {
        return single(client, job, stage, stats, Some(probe));
    }
    let Some((0, 0, total)) = content_range(probe.headers()) else {
        return single(client, job, stage, stats, None);
    };
    if probe.status().as_u16() != 206 {
        return single(client, job, stage, stats, None);
    }
    let validator = Validator::from(probe.headers());
    // Drain the one-byte probe so its connection can go back into the pool.
    let mut body = probe.into_body().into_reader();
    let mut probe_bytes = [0; 2];
    if network_read(&mut body, &mut probe_bytes[..1])? != 1 || network_read(&mut body, &mut probe_bytes[..1])? != 0 {
        return single(client, job, stage, stats, None);
    }
    drop(body);

    let opts = client.opts;
    let count = (opts.connections.min(opts.host_connections.unwrap_or(usize::MAX)) as u64).min((total / opts.min_split).max(1));
    let mut key = Sha256::new();
    key.update(format!(
        "xs-range-v1\n{}\n{effective_url}\n{total}\n{validator:?}\n{count}\n{:?}\n{}\n",
        job.url,
        opts.checksum.as_ref().map(|s| &s.hex),
        opts.user_agent
    ));
    for (name, value) in &opts.headers {
        key.update(name.as_str());
        key.update(b":");
        key.update(value.as_bytes());
        key.update(b"\n");
    }
    let key = format!("{:x}", key.finalize());
    let verifiable = matches!(&validator, Some(Validator::Etag(_))) || opts.checksum.is_some();
    stage.prepare(&key, total, opts.resume && verifiable)?;
    stats.total.store(total, Relaxed);
    let entity = Representation { effective_url: &effective_url, total, validator, checkpoint_safe: verifiable };
    let results = std::thread::scope(|s| {
        let entity = &entity;
        let mut workers = Vec::new();
        let mut first = 0;
        for id in 0..count {
            let len = total / count + u64::from(id < total % count);
            workers.push(
                std::thread::Builder::new()
                    .spawn_scoped(s, move || segment(client, job, (stage, stats), entity, id as usize, first, len)),
            );
            first += len;
        }
        workers
            .into_iter()
            .map(|handle| handle.map_err(Failure::Local)?.join().map_err(|_| Failure::Invalid("range worker panicked".into()))?)
            .collect::<Vec<_>>()
    });
    if results.iter().any(|r| matches!(r, Err(Failure::SingleStream))) {
        // Never mix different representations. Restart from one fresh HTTP response.
        if results.iter().all(|r| !matches!(r, Err(Failure::Local(_)))) {
            return single(client, job, stage, stats, None);
        }
    }
    for result in results {
        result?;
    }
    Ok(total)
}

fn fetch(client: &Client, job: &Job, stats: &Stats) -> Result<u64> {
    check_cancel()?;
    let opts = client.opts;
    check_destination(&job.path, opts.overwrite)?;
    std::fs::create_dir_all(parent(&job.path))?;
    let stage = Stage::open(&job.path)?;
    let result = (|| {
        let size = ranges(client, job, &stage, stats)?;
        if let Some(checksum) = &opts.checksum {
            if let Err(e) = checksum.verify(&stage.payload) {
                if matches!(e, Failure::Invalid(_)) {
                    stage.reset()?;
                }
                return Err(e);
            }
        }
        check_cancel()?;
        stage.publish(&job.path, opts.overwrite)?;
        stats.done.store(size, Relaxed);
        stats.total.store(size, Relaxed);
        Ok(size)
    })();
    if result.is_err() && !opts.resume {
        stage.clean();
    }
    result
}

pub(super) fn run(args: Vec<OsString>) -> i32 {
    crate::signals::cooperative_io();
    let (opts, jobs) = match options::parse(args) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("xs-rs download: {}", job_display::printable(&e));
            return 2;
        }
    };
    if opts.dry_run {
        for job in &jobs {
            println!("{}", job_display::printable(&job.path.to_string_lossy()));
        }
        return 0;
    }
    let client = Client::new(&opts);
    let stats: Vec<_> = (0..jobs.len()).map(|_| Stats::new()).collect();
    let next = AtomicUsize::new(0);
    let mut display = Display::new(opts.progress, opts.quiet, "download", jobs.len());
    let mut failures = 0;
    let mut saved = 0;
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|s| {
        let (client, jobs, stats, next) = (&client, &jobs, &stats, &next);
        for _ in 0..opts.concurrent.min(jobs.len()) {
            let tx = tx.clone();
            s.spawn(move || loop {
                if IO_CANCELLED.load(Relaxed) {
                    break;
                }
                let id = next.fetch_add(1, Relaxed);
                let Some(job) = jobs.get(id) else { break };
                let _ = tx.send((id, fetch(client, job, &stats[id])));
            });
        }
        drop(tx);
        loop {
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok((id, result)) => {
                    let name = jobs[id].path.to_string_lossy();
                    match result {
                        Ok(n) => {
                            saved += n;
                            display.item(&name, n);
                        }
                        Err(e) => {
                            failures += 1;
                            display.error(&name, &e.to_string());
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            let done = stats.iter().fold(0u64, |n, s| n.saturating_add(s.done.load(Relaxed)));
            let total = stats.iter().try_fold(0u64, |n, s| n.checked_add(s.total.load(Relaxed)).filter(|&n| n != UNKNOWN));
            display.progress("Downloading", done, total);
        }
    });
    let code = if IO_CANCELLED.load(Relaxed) { crate::signals::EXIT_SIGNAL } else { i32::from(failures != 0) };
    display.done(code, saved);
    code
}
