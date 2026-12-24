//! HTTP(S) downloads for xs and xxplorer. Every saved extent is tied to a representation and its
//! own XXH3-128 prefix hash. Only a complete, checked file gets its final name.
//!
//! A [`Download`] runs on the caller's thread and opens its own streams. Its [`Control`] pauses,
//! resumes and cancels it from any thread, and its [`Progress`] reports per stream. One [`Client`]
//! holds the settings and the connection pool, and serves any number of downloads at once.
mod control;
mod hosts;
mod name;
mod pieces;
mod progress;
mod save;
mod sites;
mod speed;
mod stage;
mod waiting;

use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use ureq::http::{HeaderMap, HeaderName, HeaderValue};
use ureq::Body;
use url::Url;

pub use control::Control;
use hosts::{Hosts, Permit};
pub use name::{disposition_name, remote_name, safe_name, url_name};
use pieces::{even, Next, Piece, Pieces};
use progress::Stream;
pub use progress::{Progress, ServerAnswer, Snapshot, StreamSnapshot, StreamState, ValidatorKind};
use save::Saver;
pub use sites::{private, site, site_header, SiteHeaders};
pub use speed::SpeedLimit;
pub use stage::{can_stage, discard, saved};
use stage::{check_destination, looks_complete, parent, resume_prefix, Stage};

const BUFFER: usize = 128 << 10;
const CHECKPOINT: u64 = 4 << 20;

/// The streams a download opens unless told otherwise.
pub const DEFAULT_CONNECTIONS: usize = 4;

/// How downloads are made. One set serves every download of a [`Client`].
pub struct Settings {
    /// Streams per download.
    pub connections: usize,
    /// At most this many streams to one server, when set.
    pub host_connections: Option<usize>,
    /// At most this many connections open to one server over all of the client's downloads, when
    /// set. A stream over the limit waits for its turn.
    pub server_connections: Option<usize>,
    /// The most bytes per second, shared by everything that has the same one.
    pub speed: Option<std::sync::Arc<SpeedLimit>>,
    /// Headers for single sites, such as a sign-in.
    pub sites: Option<std::sync::Arc<SiteHeaders>>,
    /// No file is split into pieces smaller than this, in bytes. A stream that takes over part of
    /// another's piece leaves and takes at least this much, and never less than 1 MiB.
    pub min_split: u64,
    /// Attempts per request, the first included.
    pub tries: usize,
    /// The wait between attempts, unless the server sends Retry-After.
    pub retry_wait: Duration,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub user_agent: String,
    /// Sent to the URL's own origin only, never after a redirect elsewhere.
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub checksum: Option<Checksum>,
    /// Keep what was received for the next run, when the server's ETag (or the checksum) can
    /// prove it is the same file.
    pub resume: bool,
    /// Replace an existing regular file.
    pub overwrite: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            connections: DEFAULT_CONNECTIONS,
            host_connections: None,
            server_connections: None,
            speed: None,
            sites: None,
            min_split: 1,
            tries: 3,
            retry_wait: Duration::from_secs(1),
            timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(15),
            // The name before MONO-7. The user agent is part of a stage's key, so a new name
            // would stop partial downloads from before it resuming.
            user_agent: format!("xs-rs/{}", env!("CARGO_PKG_VERSION")),
            headers: Vec::new(),
            checksum: None,
            resume: true,
            overwrite: false,
        }
    }
}

/// Why a download did not finish.
#[derive(Debug)]
pub enum Error {
    /// Reading or writing a local file failed.
    Local(io::Error),
    /// The connection or the server failed on every attempt.
    Network(String),
    /// The server refused with this HTTP status, on every attempt if it was one worth retrying.
    Status(u16),
    /// The server's HTTPS certificate is not one to trust.
    Certificate,
    /// The server's answer can't be used.
    Invalid(String),
    /// The file isn't the one its checksum is of. Nothing of it was kept.
    Mismatch(String),
    /// [`Control::cancel`] ended it. What was received stays staged for the next run.
    Cancelled,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(e) => e.fmt(f),
            Self::Network(message) | Self::Invalid(message) | Self::Mismatch(message) => f.write_str(message),
            Self::Status(status) => write!(f, "HTTP {status}"),
            Self::Certificate => f.write_str("the server's HTTPS certificate is not trusted"),
            Self::Cancelled => f.write_str("download interrupted"),
        }
    }
}

impl std::error::Error for Error {}

/// Why an attempt failed that is worth making again.
#[derive(Debug)]
pub(crate) enum Cause {
    Status(u16),
    Connection(String),
}

impl<T: Into<String>> From<T> for Cause {
    fn from(message: T) -> Self {
        Self::Connection(message.into())
    }
}

#[derive(Debug)]
pub(crate) enum Failure {
    Local(io::Error),
    Retry(Cause, Option<Duration>),
    Invalid(String),
    Mismatch(String),
    /// What the caller's [`Place`] said, or a refusal that another attempt won't change.
    Final(Error),
    SingleStream,
    /// The download was paused: the stream drops its request and makes it again on resume.
    Paused,
    Interrupted,
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Local(e)
    }
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Local(e) => Self::Local(e),
            Failure::Retry(Cause::Status(status), _) => Self::Status(status),
            Failure::Retry(Cause::Connection(message), _) => Self::Network(message),
            Failure::Final(error) => error,
            Failure::Invalid(message) => Self::Invalid(message),
            Failure::Mismatch(message) => Self::Mismatch(message),
            Failure::SingleStream => Self::Invalid("server did not honor the byte range".into()),
            // A pause is waited out wherever it is raised; this is only a fallback.
            Failure::Paused | Failure::Interrupted => Self::Cancelled,
        }
    }
}

type Result<T> = std::result::Result<T, Failure>;
type Response = ureq::http::Response<Body>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Algorithm {
    Sha256,
    Sha512,
    Blake3,
}

/// A digest the finished file must match before it gets its name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checksum {
    algorithm: Algorithm,
    hex: String,
}

impl std::fmt::Display for Checksum {
    /// As [`Checksum::parse`] reads it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let algorithm = match self.algorithm {
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha512 => "sha512",
            Algorithm::Blake3 => "blake3",
        };
        write!(f, "{algorithm}:{}", self.hex)
    }
}

impl Checksum {
    /// `ALGORITHM:HEX` or `ALGORITHM=HEX`, with sha256, sha512 or blake3.
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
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

    fn verify(&self, mut file: &std::fs::File, control: &Control) -> Result<()> {
        fn read_hash(mut file: impl Read, control: &Control, mut update: impl FnMut(&[u8])) -> Result<()> {
            let mut buf = vec![0; BUFFER];
            loop {
                control.wait()?;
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
                read_hash(&mut file, control, |bytes| hash.update(bytes))?;
                format!("{:x}", hash.finalize())
            }
            Algorithm::Sha512 => {
                let mut hash = Sha512::new();
                read_hash(&mut file, control, |bytes| hash.update(bytes))?;
                format!("{:x}", hash.finalize())
            }
            Algorithm::Blake3 => {
                let mut hash = blake3::Hasher::new();
                read_hash(&mut file, control, |bytes| {
                    hash.update(bytes);
                })?;
                hash.finalize().to_hex().to_string()
            }
        };
        if actual != self.hex {
            return Err(Failure::Mismatch(format!("checksum mismatch (expected {}, got {actual})", self.hex)));
        }
        Ok(())
    }
}

/// Whether an argument looks like a download: `http://` or `https://`, in any case.
pub fn is_url(arg: &std::ffi::OsStr) -> bool {
    let b = arg.as_bytes();
    b.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || b.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

/// An HTTP(S) URL with a host and no credentials, its fragment dropped.
pub fn parse_url(text: &str) -> std::result::Result<Url, String> {
    let mut url = Url::parse(text).map_err(|e| format!("invalid download URL ({e})"))?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err("expected an HTTP(S) URL".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("credentials in a URL are unsupported; use --header with Authorization".into());
    }
    url.set_fragment(None);
    Ok(url)
}

/// The HTTP agent and the settings every download it runs shares.
pub struct Client {
    agent: ureq::Agent,
    settings: Settings,
    /// With [`Settings::overwrite`], which URL each file being written or already written came
    /// from: two URLs that a server gives one name must not replace each other's file.
    claims: Mutex<HashMap<PathBuf, Url>>,
    hosts: Hosts,
}

impl Client {
    pub fn new(settings: Settings) -> Self {
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ureq::Agent::config_builder()
            .tls_config(ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(provider).build())
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_resolve(Some(settings.connect_timeout))
            .timeout_connect(Some(settings.connect_timeout))
            .timeout_recv_response(Some(settings.timeout))
            .timeout_per_read(Some(settings.timeout))
            .timeout_per_write(Some(settings.timeout))
            .user_agent(settings.user_agent.as_str())
            .build();
        let agent =
            ureq::Agent::with_parts(config, waiting::connector(), ureq::unversioned::resolver::DefaultResolver::default());
        Self { agent, settings, claims: Mutex::default(), hosts: Hosts::default() }
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    fn claim(&self, path: &Path, url: &Url) -> Result<()> {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if claims.get(path).is_some_and(|other| other != url) {
            return Err(Failure::Invalid("another URL already gave a file this name; specify an output filename".into()));
        }
        claims.insert(path.into(), url.clone());
        Ok(())
    }

    /// Reads some of a file, within the speed limit.
    fn file_read(&self, control: &Control, body: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
        let Some(speed) = &self.settings.speed else { return network_read(control, body, buf) };
        let most = speed.turn(control, buf.len())?;
        let n = network_read(control, body, &mut buf[..most])?;
        speed.charge(n);
        Ok(n)
    }

    /// Reads a small file into memory: at most `limit` bytes of it.
    pub fn read(&self, url: &Url, limit: usize, control: &Control) -> std::result::Result<Vec<u8>, Error> {
        let read = self.retry(control, None, || {
            let (_, _permit, response) = self.get(control, url, None, None)?;
            let mut body = response.into_body().into_reader();
            let (mut bytes, mut buf) = (Vec::new(), [0; 4096]);
            while bytes.len() < limit {
                let want = buf.len().min(limit - bytes.len());
                match network_read(control, &mut body, &mut buf[..want])? {
                    0 => break,
                    n => bytes.extend_from_slice(&buf[..n]),
                }
            }
            Ok(bytes)
        });
        read.map_err(Error::from)
    }

    fn release(&self, path: &Path) {
        self.claims.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
    }

    /// The permit comes before the response: a pattern's bindings drop last to first, so the
    /// connection closes before its place is given away.
    fn get(
        &self,
        control: &Control,
        url: &Url,
        range: Option<(u64, u64)>,
        validator: Option<&Validator>,
    ) -> Result<(Url, Permit<'_>, Response)> {
        let mut current = url.clone();
        for _ in 0..=10 {
            control.check()?;
            let host = &current[url::Position::BeforeHost..url::Position::AfterPort];
            let permit = self.hosts.enter(host, self.settings.server_connections, control)?;
            let mut req = self.agent.get(current.as_str()).header("accept-encoding", "identity");
            // Never forward caller-supplied credentials/headers to a different origin.
            if current.origin() == url.origin() {
                for (name, value) in &self.settings.headers {
                    req = req.header(name, value);
                }
                for (name, value) in self.settings.sites.iter().flat_map(|sites| sites.of(url)) {
                    req = req.header(name, value);
                }
            }
            if let Some((first, end)) = range {
                req = req.header("range", format!("bytes={first}-{end}"));
            }
            if let Some(v) = validator {
                req = req.header("if-range", v.value());
            }
            let answer = waiting::heeding(control, || req.call());
            if answer.is_err() {
                control.check()?;
            }
            let response = answer.map_err(|e| {
                // Do not place signed URLs or credentials in progress/error output.
                if untrusted(&e) {
                    return Failure::Final(Error::Certificate);
                }
                if let ureq::Error::Io(error) = &e {
                    return Failure::Retry(format!("HTTP connection or I/O failed: {error}").into(), None);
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
                let next = redirect(&current, location)?;
                current = next;
                continue;
            }
            if matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504) {
                let delay = field(response.headers(), "retry-after")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|s| Duration::from_secs(s.min(3600)));
                return Err(Failure::Retry(Cause::Status(status), delay));
            }
            if !matches!(status, 200 | 206 | 416) {
                return Err(Failure::Final(Error::Status(status)));
            }
            if field(response.headers(), "content-encoding").is_some_and(|s| !s.eq_ignore_ascii_case("identity")) {
                return Err(Failure::Invalid("server ignored Accept-Encoding: identity".into()));
            }
            return Ok((current, permit, response));
        }
        Err(Failure::Invalid("too many HTTP redirects".into()))
    }

    /// Runs a request until it works or runs out of tries. A pause is waited out and costs no
    /// try; `stream`, when given, shows what it is doing.
    fn retry<T>(&self, control: &Control, stream: Option<&Stream>, mut run: impl FnMut() -> Result<T>) -> Result<T> {
        let show = |state| {
            if let Some(stream) = stream {
                stream.set(state);
            }
        };
        let mut attempt = 1;
        loop {
            control.wait()?;
            match run() {
                Err(Failure::Paused) => {
                    show(StreamState::Paused);
                    control.wait()?;
                    show(StreamState::Connecting);
                }
                Err(Failure::Retry(_, delay)) if attempt < self.settings.tries => {
                    attempt += 1;
                    show(StreamState::Retrying);
                    control.sleep(delay.unwrap_or(self.settings.retry_wait))?;
                    show(StreamState::Connecting);
                }
                result => return result,
            }
        }
    }
}

/// Where a redirect leads, if it may be followed: never from HTTPS to HTTP.
fn redirect(from: &Url, location: &str) -> Result<Url> {
    let target = from.join(location).map_err(|_| Failure::Invalid("invalid HTTP redirect".into()))?;
    let next = parse_url(target.as_str()).map_err(Failure::Invalid)?;
    if from.scheme() == "https" && next.scheme() != "https" {
        return Err(Failure::Invalid("refusing an HTTPS-to-HTTP redirect".into()));
    }
    Ok(next)
}

/// Whether a request failed because the server's certificate is not to be trusted, which trying
/// again won't change.
fn untrusted(error: &ureq::Error) -> bool {
    let tls = match error {
        ureq::Error::Rustls(e) => Some(e),
        ureq::Error::Io(e) => e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()),
        _ => None,
    };
    matches!(tls, Some(rustls::Error::InvalidCertificate(_)))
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
    fn kind(&self) -> ValidatorKind {
        match self {
            Self::Etag(_) => ValidatorKind::Etag,
            Self::Modified(_) => ValidatorKind::LastModified,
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

fn network_read(control: &Control, body: &mut impl Read, buf: &mut [u8]) -> Result<usize> {
    loop {
        control.check()?;
        match waiting::heeding(control, || body.read(buf)) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // Loops to say which: paused or cancelled.
            Err(_) if control.check().is_err() => continue,
            Err(_) => return Err(Failure::Retry("HTTP body interrupted or timed out".into(), None)),
            Ok(n) => return Ok(n),
        }
    }
}

struct Representation<'a> {
    effective_url: &'a Url,
    total: u64,
    validator: Option<Validator>,
    checkpoint_safe: bool,
}

/// The first answer, to a request for byte 0 alone.
enum Probe<'a> {
    /// The server sent the whole file: it is read from this response.
    Whole(Response, Permit<'a>),
    /// The server serves ranges of a file of `total` bytes.
    Ranges { effective_url: Url, total: u64, validator: Option<Validator> },
    /// Something else: fetch the file again in one piece.
    Again,
}

impl Probe<'_> {
    /// The file's size, when the server said it.
    fn total(&self) -> Option<u64> {
        match self {
            Self::Whole(response, _) => field(response.headers(), "content-length")?.parse().ok(),
            Self::Ranges { total, .. } => Some(*total),
            Self::Again => None,
        }
    }
}

/// One file to fetch: a URL and where it goes.
#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    pub path: PathBuf,
    /// The server's name (`Content-Disposition`) replaces `path`'s file name, in the same
    /// folder. For a name taken from the URL; off for a name the user chose.
    pub rename: bool,
}

/// What the server said about a file, before any of it is written.
#[derive(Clone, Copy, Debug)]
pub struct Offer<'a> {
    /// Where the file would go: the request's path, with the server's name when it may rename.
    pub path: &'a Path,
    /// Its size, when the server says.
    pub total: Option<u64>,
}

/// Decides where a download goes, for a caller with its own rules for names and free space.
/// Called on the download's thread, and never while it holds a lock.
pub trait Place: Sync {
    /// The path to stage and publish the file at. An error ends the download with it. The path
    /// may be one whose partial download is there already, even if a file has since taken the name.
    fn place(&self, offer: Offer) -> std::result::Result<PathBuf, Error>;

    /// `path` was taken while the file came in: another free path in the same folder.
    fn taken(&self, path: &Path) -> std::result::Result<PathBuf, Error>;

    /// Where the partial file of `path` is kept: beside this path, which is `path` itself unless
    /// its folder can't hold one (see [`can_stage`]). Called once, after [`place`](Self::place).
    fn stage(&self, path: &Path) -> PathBuf {
        path.to_path_buf()
    }

    /// Gives the finished file at `staged` the name `path` and returns the name it has. It must
    /// not replace anything: [`io::ErrorKind::AlreadyExists`] has [`taken`](Self::taken) choose
    /// another. After any other error the partial file is still there to continue from.
    fn publish(&self, staged: &Path, path: &Path) -> std::result::Result<PathBuf, Error> {
        stage::name_file(staged, path).map_err(Error::Local)?;
        Ok(path.to_path_buf())
    }

    /// The file is whole and checked, and about to get its name.
    fn complete(&self, _file: &std::fs::File) {}
}

/// One download, run with [`run`](Self::run) on a thread of the caller's choosing.
pub struct Download {
    request: Request,
    path: Mutex<PathBuf>,
    control: Control,
    progress: Progress,
    connections: Option<usize>,
    checksum: OnceLock<Checksum>,
}

impl Download {
    pub fn new(request: Request) -> Self {
        let path = Mutex::new(request.path.clone());
        Self {
            request,
            path,
            control: Control::new(),
            progress: Progress::default(),
            connections: None,
            checksum: OnceLock::new(),
        }
    }

    /// Opens this many streams instead of [`Settings::connections`]. A partial file resumes only
    /// with the number it was begun with.
    pub fn with_connections(mut self, connections: usize) -> Self {
        self.connections = Some(connections.max(1));
        self
    }

    /// The digest this file must have, instead of [`Settings::checksum`]. Said before the run,
    /// once.
    pub fn expect(&self, checksum: Checksum) {
        let _ = self.checksum.set(checksum);
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    /// Where the file goes: the request's path until the server has answered, then the name it
    /// gave, when the request lets it rename.
    pub fn path(&self) -> PathBuf {
        self.path.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Pauses, resumes and cancels this download, from any thread.
    pub fn control(&self) -> Control {
        self.control.clone()
    }

    /// Reads this download's progress, from any thread.
    pub fn progress(&self) -> Progress {
        self.progress.clone()
    }

    /// Fetches the file, checks it and gives it its name. Returns its size.
    pub fn run(&self, client: &Client) -> std::result::Result<u64, Error> {
        self.run_in(client, None)
    }

    /// As [`run`](Self::run), but `place` decides where the file goes. Its folder must exist:
    /// unlike `run`, this makes no folders, so a drive that was pulled out isn't written under.
    pub fn run_placed(&self, client: &Client, place: &dyn Place) -> std::result::Result<u64, Error> {
        self.run_in(client, Some(place))
    }

    fn run_in(&self, client: &Client, place: Option<&dyn Place>) -> std::result::Result<u64, Error> {
        let job = Job {
            client,
            request: &self.request,
            path: &self.path,
            control: &self.control,
            progress: &self.progress,
            place,
            connections: self.connections.unwrap_or(client.settings.connections),
            checksum: self.checksum.get().or(client.settings.checksum.as_ref()),
        };
        let result = job.fetch();
        if result.is_err() {
            self.progress.stop();
        }
        result.map_err(Error::from)
    }
}

/// What every stream of one download shares.
struct Job<'a> {
    client: &'a Client,
    request: &'a Request,
    path: &'a Mutex<PathBuf>,
    control: &'a Control,
    progress: &'a Progress,
    place: Option<&'a dyn Place>,
    connections: usize,
    checksum: Option<&'a Checksum>,
}

impl Job<'_> {
    /// One stream: fetches pieces until none are left for it.
    fn stream<'a>(&self, stage: &Stage, saver: &Saver, entity: &Representation, pieces: &'a Pieces<'a>) -> Result<()> {
        let mut speed = None;
        loop {
            self.control.wait()?;
            match pieces.next(speed)? {
                Next::Take(piece) => {
                    self.segment(stage, saver, entity, &piece)?;
                    speed = piece.finish().or(speed);
                }
                Next::Wait => {}
                Next::End => return Ok(()),
            }
        }
    }

    fn segment(&self, stage: &Stage, saver: &Saver, entity: &Representation, piece: &Piece) -> Result<()> {
        let (client, control, progress) = (self.client, self.control, self.progress);
        let (id, first, stream) = (piece.id, piece.first, &*piece.stream);
        let (mut pos, mut sum) = resume_prefix(stage, id, first, piece.len())?;
        piece.hold(pos);
        progress.add(stream, pos);
        let mut saved = pos;
        let mut buf = vec![0; BUFFER];
        let result = client.retry(control, Some(stream), || {
            // Another stream can take the end of the piece at any time, but nothing before `pos`.
            let asked = piece.len();
            if pos == asked {
                return Ok(());
            }
            stream.set(StreamState::Connecting);
            let end = first + asked - 1;
            let (effective, _permit, res) =
                client.get(control, &self.request.url, Some((first + pos, end)), entity.validator.as_ref())?;
            if res.status().as_u16() != 206
                || effective != *entity.effective_url
                || content_range(res.headers()) != Some((first + pos, end, entity.total))
                || entity.validator.as_ref().is_some_and(|v| !v.matches(res.headers()))
            {
                return Err(Failure::SingleStream);
            }
            stream.set(StreamState::Receiving);
            piece.receiving();
            let mut reader = res.into_body().into_reader();
            // Where the last read before the end began, and the hash up to there.
            let mut before_end = None;
            let result = (|| {
                while pos < asked {
                    let want = (asked - pos).min(buf.len() as u64) as usize;
                    let n = self.client.file_read(control, &mut reader, &mut buf[..want])?;
                    if n == 0 {
                        return Err(Failure::Retry("short HTTP range".into(), None));
                    }
                    let n = piece.claim(pos, n);
                    if n == 0 {
                        break;
                    }
                    stage.payload.write_all_at(&buf[..n], first + pos)?;
                    if pos + n as u64 == asked {
                        before_end = Some((pos, sum.clone()));
                    }
                    sum.update(&buf[..n]);
                    pos += n as u64;
                    progress.add(stream, n as u64);
                    if entity.checkpoint_safe && pos < asked && pos - saved >= CHECKPOINT {
                        saver.range(id, first, pos, &sum)?;
                        saved = pos;
                    }
                }
                // A shortened piece ends inside its response, whose connection closes with it.
                if pos == asked && network_read(control, &mut reader, &mut buf[..1])? != 0 {
                    return Err(Failure::SingleStream);
                }
                Ok(())
            })();
            let len = piece.stopped();
            let result = match result {
                // The rest was taken while this stream waited for it: nothing is missing here.
                Err(Failure::Retry(..) | Failure::Paused) if pos == len && len < asked => Ok(()),
                result => result,
            };
            // The end isn't trusted until the server has sent nothing after it. Stopped before
            // that, only the last read is fetched again, not all since the last checkpoint.
            if entity.checkpoint_safe && matches!(result, Err(Failure::Retry(..) | Failure::Paused | Failure::Interrupted)) {
                if let Some((at, before)) = before_end {
                    progress.take_back(stream, pos - at);
                    (pos, sum) = (at, before);
                    piece.hold(pos);
                }
            }
            if entity.checkpoint_safe
                && (result.is_ok()
                    || matches!(result, Err(Failure::Retry(_, _) | Failure::Paused | Failure::Interrupted) if pos < asked))
            {
                if pos > saved {
                    saver.range(id, first, pos, &sum)?;
                    saved = pos;
                }
            } else if matches!(result, Err(Failure::Retry(_, _) | Failure::Paused)) {
                // Without a validator restart the whole range after a read failure or a pause.
                // With a late protocol failure do not treat an unvalidated end as complete.
                progress.take_back(stream, pos - saved);
                pos = saved;
                sum = resume_prefix(stage, id, first, len)?.1;
                piece.hold(pos);
            }
            result
        });
        if result.is_ok() {
            stream.set(StreamState::Done);
        }
        result
    }

    fn single(&self, stage: &Stage, first: Option<(Response, Permit<'_>)>) -> Result<u64> {
        let (client, control, progress) = (self.client, self.control, self.progress);
        control.wait()?;
        stage.reset()?;
        progress.set_server(ServerAnswer { ranges: Some(false), validator: None });
        let streams = progress.lay_out([(0, progress::UNKNOWN)]);
        let stream = &*streams[0];
        let mut first = first;
        let mut buf = vec![0; BUFFER];
        let size = client.retry(control, Some(stream), || {
            stage.payload.set_len(0)?;
            progress.restart(stream);
            stream.set(StreamState::Connecting);
            let (_permit, res) = match first.take() {
                Some((res, permit)) => (permit, res),
                None => {
                    let (_, permit, res) = client.get(control, &self.request.url, None, None)?;
                    (permit, res)
                }
            };
            if res.status().as_u16() == 416 {
                return Err(Failure::Final(Error::Status(416)));
            }
            if res.status().as_u16() != 200 || res.headers().contains_key("content-range") {
                return Err(Failure::Invalid("expected a complete HTTP 200 response".into()));
            }
            let size = field(res.headers(), "content-length").and_then(|s| s.parse::<u64>().ok());
            progress.set_total(size);
            stream.set(StreamState::Receiving);
            let mut reader = res.into_body().into_reader();
            let mut pos = 0;
            loop {
                let n = self.client.file_read(control, &mut reader, &mut buf)?;
                if n == 0 {
                    break;
                }
                stage.payload.write_all_at(&buf[..n], pos)?;
                pos += n as u64;
                progress.add(stream, n as u64);
            }
            if size.is_some_and(|n| n != pos) {
                return Err(Failure::Retry("incomplete HTTP response".into(), None));
            }
            Ok(pos)
        })?;
        stream.set(StreamState::Done);
        Ok(size)
    }

    /// Asks for byte 0, and reads the file's name from the answer.
    fn probe(&self) -> Result<(Probe<'_>, Option<Vec<u8>>)> {
        let (client, control) = (self.client, self.control);
        let url = &self.request.url;
        let (effective_url, permit, probe) = client.retry(control, None, || client.get(control, url, Some((0, 0)), None))?;
        let name = probe.headers().get("content-disposition").and_then(|value| disposition_name(value.as_bytes()));
        if probe.status().as_u16() == 200 {
            return Ok((Probe::Whole(probe, permit), name));
        }
        let Some((0, 0, total)) = content_range(probe.headers()) else {
            return Ok((Probe::Again, name));
        };
        if probe.status().as_u16() != 206 {
            return Ok((Probe::Again, name));
        }
        let validator = Validator::from(probe.headers());
        // Drain the one-byte probe so its connection can go back into the pool.
        let mut body = probe.into_body().into_reader();
        let mut probe_bytes = [0; 2];
        if network_read(control, &mut body, &mut probe_bytes[..1])? != 1
            || network_read(control, &mut body, &mut probe_bytes[..1])? != 0
        {
            return Ok((Probe::Again, name));
        }
        Ok((Probe::Ranges { effective_url, total, validator }, name))
    }

    fn transfer(&self, stage: &Stage, probe: Probe<'_>) -> Result<u64> {
        match probe {
            Probe::Whole(response, permit) => self.single(stage, Some((response, permit))),
            Probe::Again => self.single(stage, None),
            Probe::Ranges { effective_url, total, validator } => self.ranges(stage, effective_url, total, validator),
        }
    }

    fn ranges(&self, stage: &Stage, effective_url: Url, total: u64, validator: Option<Validator>) -> Result<u64> {
        let (client, progress) = (self.client, self.progress);
        let url = &self.request.url;
        progress.set_server(ServerAnswer { ranges: Some(true), validator: validator.as_ref().map(Validator::kind) });

        let opts = &client.settings;
        let count =
            (self.connections.min(opts.host_connections.unwrap_or(usize::MAX)) as u64).min((total / opts.min_split).max(1));
        let mut key = Sha256::new();
        // The same key as xs-rs used, so its staged files resume.
        key.update(format!(
            "xs-range-v1\n{url}\n{effective_url}\n{total}\n{validator:?}\n{count}\n{:?}\n{}\n",
            self.checksum.map(|s| &s.hex),
            opts.user_agent
        ));
        for (name, value) in &opts.headers {
            key.update(name.as_str());
            key.update(b":");
            key.update(value.as_bytes());
            key.update(b"\n");
        }
        let key = format!("{:x}", key.finalize());
        let verifiable = matches!(&validator, Some(Validator::Etag(_))) || self.checksum.is_some();
        stage.prepare(&key, total, opts.resume && verifiable)?;
        progress.set_total(Some(total));
        let layout = stage.layout(total).unwrap_or_else(|| even(total, count));
        let saver = Saver::new(stage);
        let save = |layout: &[(u64, u64)]| if verifiable { saver.layout(layout) } else { Ok(()) };
        let complete = |id, first, len| looks_complete(stage, id, first, len);
        let pieces = Pieces::new(progress, &layout, opts.min_split, complete, &save);
        let entity = Representation { effective_url: &effective_url, total, validator, checkpoint_safe: verifiable };
        let results = std::thread::scope(|s| {
            let (entity, pieces, saver) = (&entity, &pieces, &saver);
            let saving = std::thread::Builder::new().name("download-save".into()).spawn_scoped(s, || saver.run());
            if let Err(e) = saving {
                return vec![Err(Failure::Local(e))];
            }
            let workers: Vec<_> = (0..count)
                .map(|id| {
                    std::thread::Builder::new()
                        .name(format!("download-{id}"))
                        .spawn_scoped(s, move || self.stream(stage, saver, entity, pieces))
                })
                .collect();
            let results = workers
                .into_iter()
                .map(|handle| {
                    handle.map_err(Failure::Local)?.join().map_err(|_| Failure::Invalid("range worker panicked".into()))?
                })
                .collect::<Vec<_>>();
            saver.finish();
            results
        });
        if results.iter().any(|r| matches!(r, Err(Failure::SingleStream))) {
            // Never mix different representations. Restart from one fresh HTTP response.
            if results.iter().all(|r| !matches!(r, Err(Failure::Local(_)))) {
                return self.single(stage, None);
            }
        }
        for result in results {
            result?;
        }
        saver.result()?;
        Ok(total)
    }

    fn fetch(&self) -> Result<u64> {
        let (opts, control) = (&self.client.settings, self.control);
        control.wait()?;
        let (probe, name) = self.probe()?;
        let path = match name.filter(|_| self.request.rename) {
            Some(name) => self.request.path.with_file_name(std::ffi::OsStr::from_bytes(&name)),
            None => self.request.path.clone(),
        };
        let path = match self.place {
            Some(place) => place.place(Offer { path: &path, total: probe.total() }).map_err(Failure::Final)?,
            None => path,
        };
        self.path.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&path);
        if !opts.overwrite {
            // An existing file is refused, so no download can replace another's.
            return self.save(&path, probe);
        }
        self.client.claim(&path, &self.request.url)?;
        let result = self.save(&path, probe);
        if result.is_err() {
            self.client.release(&path);
        }
        result
    }

    /// Gives the staged file its name, or the next one its [`Place`] offers if that is taken.
    fn publish(&self, stage: &Stage, path: &Path) -> Result<()> {
        let Some(place) = self.place else { return Ok(stage.publish(path, self.client.settings.overwrite)?) };
        place.complete(&stage.payload);
        stage.payload.sync_all()?;
        let mut path = path.to_path_buf();
        loop {
            match place.publish(&stage.path(), &path) {
                Err(Error::Local(e)) if e.kind() == io::ErrorKind::AlreadyExists => {
                    path = place.taken(&path).map_err(Failure::Final)?;
                    self.path.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&path);
                }
                Ok(named) => {
                    *self.path.lock().unwrap_or_else(|e| e.into_inner()) = named;
                    stage.clean();
                    return Ok(());
                }
                Err(e) => return Err(Failure::Final(e)),
            }
        }
    }

    /// Stages, checks and publishes the file at `path`.
    fn save(&self, path: &Path, probe: Probe<'_>) -> Result<u64> {
        let (opts, control) = (&self.client.settings, self.control);
        if self.place.is_none() {
            check_destination(path, opts.overwrite)?;
            std::fs::create_dir_all(parent(path))?;
        }
        let stage = Stage::open(&self.place.map_or_else(|| path.to_path_buf(), |place| place.stage(path)))?;
        let result = (|| {
            let size = self.transfer(&stage, probe)?;
            if let Some(checksum) = self.checksum {
                self.progress.verifying();
                if let Err(e) = checksum.verify(&stage.payload, control) {
                    if matches!(e, Failure::Mismatch(_)) {
                        stage.reset()?;
                    }
                    return Err(e);
                }
            }
            control.wait()?;
            self.publish(&stage, path)?;
            self.progress.finish(size);
            Ok(size)
        })();
        // A refusal before the first byte leaves nothing to continue from.
        let empty = || stage.payload.metadata().is_ok_and(|payload| payload.len() == 0);
        if result.is_err() && (!opts.resume || empty()) {
            stage.clean();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects_never_leave_https() {
        let from = |url: &str, to| redirect(&parse_url(url).unwrap(), to).map(String::from);
        assert_eq!(from("https://a/x/y", "z").unwrap(), "https://a/x/z");
        assert_eq!(from("http://a/x", "https://b/").unwrap(), "https://b/");
        assert!(matches!(from("https://a/x", "http://a/x"), Err(Failure::Invalid(_))));
        assert!(matches!(from("https://a/x", "ftp://a/x"), Err(Failure::Invalid(_))));
    }
}
