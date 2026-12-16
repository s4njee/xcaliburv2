//! Which key exchange and cipher ssh negotiated (backlog-crypto K3).
//!
//! ssh says so only in its debug log: `debug1: kex: algorithm: mlkem768x25519-sha256` and
//! `debug1: kex: client->server cipher: chacha20-poly1305@openssh.com …`. When the user's
//! settings leave ssh at its default log level, the client asks for `LogLevel=DEBUG1` and
//! sends ssh's log (`-E`) to a FIFO of its own. A thread reads it, keeps those lines, and
//! passes everything ssh would have printed at the default level on to stderr: host-key
//! warnings, connection errors. The lines DEBUG1 adds are dropped. When the user already
//! asked ssh for debug output (`-v` in `-e`, `LogLevel DEBUG` in the config), every line
//! is passed on. A user who quietened ssh (`-q`, `LogLevel QUIET`), or who sends its log
//! somewhere with `-E`, is left alone, and the transport is unknown.
//!
//! Only ssh's own log goes through the FIFO. The remote program's stderr, and ssh's
//! prompts (which use the terminal), reach the user as before. A FIFO, not an inherited
//! pipe, because ssh closes every descriptor above stderr when it starts.

use std::ffi::{OsStr, OsString, c_int};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Set the provider on the HTTP agent so embedded users can choose their own process default.
pub fn http_tls_config() -> ureq::tls::TlsConfig {
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    ureq::tls::TlsConfig::builder().unversioned_rustls_crypto_provider(provider).build()
}

/// What ssh's log showed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub kex: Option<String>,
    pub cipher: Option<String>,
    /// The session rode an existing ControlMaster connection, so no key exchange was logged.
    pub shared: bool,
    /// ssh found no key exchange the server offers: the server's list.
    pub refused_offer: Option<String>,
    /// ssh itself warned that the exchange is not post-quantum (OpenSSH 10.1 and later).
    pub ssh_warned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XshInfo {
    pub peer: String,
    pub fingerprint: String,
    /// Full authenticated peer key when the connector supports the v2 report.
    pub key: Option<String>,
    pub path: &'static str,
    pub rtt_micros: Option<u64>,
    pub data_transport: &'static str,
    pub lanes: u8,
    pub requested_lanes: u8,
    pub adaptive: bool,
    pub ktls: bool,
}

/// The transport that reported a handshake for a transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportKind {
    Ssh,
    Iroh,
    Xsh,
}

impl TransportKind {
    fn name(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Iroh => "iroh",
            Self::Xsh => "xsh",
        }
    }
}

/// Negotiation details observed by the local transport. Absent fields were unavailable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransportInfo {
    pub kind: TransportKind,
    pub kex: Option<String>,
    pub cipher: Option<String>,
    pub post_quantum: Option<bool>,
    pub shared: bool,
    pub xsh: Option<XshInfo>,
}

/// One run's ssh log (`context::Context::ssh`).
pub(crate) struct State {
    seen: Mutex<Option<Arc<Mutex<Seen>>>>,
    endpoint: Mutex<EndpointReports>,
    relay_hops: Mutex<Option<RelayHops>>,
    ssh_selected: AtomicBool,
    relay: Mutex<Option<JoinHandle<()>>>,
    /// The user has not turned ssh's weak-crypto warning off (`WarnWeakCrypto no`).
    warn_weak: AtomicBool,
    /// The private directory holding the FIFO, until ssh has opened it.
    fifo_dir: Mutex<Option<PathBuf>>,
}

#[derive(Default)]
struct EndpointReports {
    info: Option<TransportInfo>,
    socket: Option<UnixDatagram>,
}

impl State {
    pub(crate) fn new() -> State {
        State {
            seen: Mutex::new(None),
            endpoint: Mutex::new(EndpointReports::default()),
            relay_hops: Mutex::new(None),
            ssh_selected: AtomicBool::new(false),
            relay: Mutex::new(None),
            warn_weak: AtomicBool::new(true),
            fifo_dir: Mutex::new(None),
        }
    }
}

fn state<R>(f: impl FnOnce(&State) -> R) -> R {
    crate::context::with(|context| f(&context.ssh))
}

pub(crate) type RelayHops = [(&'static str, Option<TransportInfo>); 2];

pub(crate) fn record_relay(source: Option<TransportInfo>, destination: Option<TransportInfo>) {
    state(|state| *state.relay_hops.lock().unwrap() = Some([("source", source), ("destination", destination)]));
}

pub(crate) fn relay_hops() -> Option<RelayHops> {
    state(|state| state.relay_hops.lock().unwrap().clone())
}

pub(crate) fn begin_peer() {
    state(|state| {
        *state.seen.lock().unwrap() = None;
        *state.endpoint.lock().unwrap() = EndpointReports::default();
        state.ssh_selected.store(false, Relaxed);
    });
}

pub(crate) fn select_ssh() {
    state(|state| state.ssh_selected.store(true, Relaxed));
}

/// The lines DEBUG1 adds that carry no `debug1:` prefix (ssh's VERBOSE level).
const VERBOSE_LINES: [&[u8]; 3] = [b"Authenticated to ", b"Transferred: sent ", b"Bytes per second: "];

/// `ssh -G HOST` with `-e`'s options: the configuration ssh would use for this host, as
/// `keyword value` lines. No connection is made.
pub fn ssh_config(words: &[OsString], host: &[u8]) -> Option<Vec<u8>> {
    let output = Command::new(&words[0])
        .args(&words[1..])
        .arg("-G")
        .arg(OsStr::from_bytes(host))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// The value of `keyword` in `ssh -G`'s output.
pub fn config_value<'a>(config: &'a [u8], keyword: &[u8]) -> Option<&'a [u8]> {
    config.split(|&byte| byte == b'\n').find_map(|line| line.strip_prefix(keyword)?.strip_prefix(b" "))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// ssh's default: ask for DEBUG1 and drop what that adds.
    Default,
    /// The user asked for debug output: pass every line on.
    Debug,
}

fn level(words: &[OsString], config: &[u8]) -> Option<Level> {
    if words.iter().skip(1).any(|word| word.as_bytes().starts_with(b"-E")) {
        return None;
    }
    match config_value(config, b"loglevel")? {
        b"INFO" => Some(Level::Default),
        b"DEBUG" | b"DEBUG1" | b"DEBUG2" | b"DEBUG3" => Some(Level::Debug),
        _ => None,
    }
}

/// ssh's log FIFO, between building the command and spawning it.
pub struct Watch {
    reader: Option<File>,
    /// A write end of our own, so that ssh's open never waits and the reader sees no end
    /// of file before ssh has opened the FIFO. Dropped at ssh's first line.
    keeper: Option<File>,
    level: Level,
    path: PathBuf,
}

fn remove_fifo() {
    if let Some(dir) = state(|state| state.fifo_dir.lock().unwrap().take()) {
        remove_fifo_dir(&dir);
    }
}

fn remove_fifo_dir(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("log"));
    let _ = std::fs::remove_dir(dir);
}

unsafe extern "C" {
    fn mkfifo(path: *const std::ffi::c_char, mode: u32) -> c_int;
    fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
}
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
#[cfg(target_os = "linux")]
const O_NONBLOCK: c_int = 0o4000;
#[cfg(not(target_os = "linux"))]
const O_NONBLOCK: c_int = 0x0004;

/// A FIFO in a new directory only this user can enter, opened for reading (without
/// waiting) and with a keeper write end.
fn fifo() -> Option<(PathBuf, File, File)> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.subsec_nanos();
    // A count too: a library caller runs several transfers at once in one process.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = NEXT.fetch_add(1, Relaxed);
    let dir = std::env::temp_dir().join(format!("xs-rs-ssh-log.{}.{count}.{nanos}", std::process::id()));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    state(|state| *state.fifo_dir.lock().unwrap() = Some(dir.clone()));
    let path = dir.join("log");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `name` is a NUL-terminated path that outlives the call.
    if unsafe { mkfifo(name.as_ptr(), 0o600) } != 0 {
        remove_fifo();
        return None;
    }
    let opened = (|| {
        let reader = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&path).ok()?;
        let keeper = std::fs::OpenOptions::new().write(true).open(&path).ok()?;
        let fd = reader.as_raw_fd();
        // SAFETY: F_GETFL and F_SETFL on a descriptor this function owns.
        let blocking = unsafe {
            let flags = fcntl(fd, F_GETFL);
            flags != -1 && fcntl(fd, F_SETFL, flags & !O_NONBLOCK) != -1
        };
        blocking.then_some((reader, keeper))
    })();
    match opened {
        Some((reader, keeper)) => Some((path, reader, keeper)),
        None => {
            remove_fifo();
            None
        }
    }
}

/// Add ssh's log arguments to `command` (before the host) when the user's settings allow.
pub fn watch(command: &mut Command, words: &[OsString], config: Option<&[u8]>) -> Option<Watch> {
    let config = config?;
    let level = level(words, config)?;
    state(|state| state.warn_weak.store(config_value(config, b"warnweakcrypto") != Some(b"no"), Relaxed));
    let (path, reader, keeper) = fifo()?;
    if level == Level::Default {
        command.arg("-o").arg("LogLevel=DEBUG1");
    }
    command.arg("-E").arg(&path);
    Some(Watch { reader: Some(reader), keeper: Some(keeper), level, path })
}

impl Watch {
    /// After ssh has started: read its log.
    pub fn start(mut self) {
        let (Some(reader), keeper, level) = (self.reader.take(), self.keeper.take(), self.level) else { return };
        let seen = Arc::new(Mutex::new(Seen::default()));
        state(|state| *state.seen.lock().unwrap() = Some(seen.clone()));
        let path = self.path.clone();
        let thread = std::thread::Builder::new().name("ssh-log".into())
            .spawn(crate::context::wrap(move || relay(reader, keeper, level, seen, path)));
        if let Ok(thread) = thread {
            state(|state| *state.relay.lock().unwrap() = Some(thread));
        }
    }
}

impl Drop for Watch {
    /// ssh did not start: nothing will open the FIFO.
    fn drop(&mut self) {
        if self.reader.is_some() {
            remove_fifo();
        }
    }
}

fn relay(reader: File, mut keeper: Option<File>, level: Level, seen: Arc<Mutex<Seen>>, path: PathBuf) {
    for line in BufReader::new(reader).split(b'\n') {
        // ssh has the FIFO open: the end of file is now ssh's.
        if keeper.take().is_some() {
            if let Some(dir) = path.parent() {
                remove_fifo_dir(dir);
            }
        }
        let Ok(line) = line else { break };
        let pass = take(&line, level, &mut seen.lock().unwrap());
        if pass {
            let mut text = line;
            text.push(b'\n');
            crate::progress::ui_write(true, &text);
        }
    }
}

/// Note what `line` says about the transport; whether to pass it on to the user.
fn take(line: &[u8], level: Level, seen: &mut Seen) -> bool {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    if let Some(rest) = line.strip_prefix(b"debug1: ") {
        if let Some(kex) = rest.strip_prefix(b"kex: algorithm: ") {
            seen.kex = Some(text(kex.trim_ascii()));
        } else if let Some(cipher) = rest.strip_prefix(b"kex: client->server cipher: ") {
            seen.cipher = cipher.split(|&byte| byte == b' ').next().map(text);
        } else if rest.starts_with(b"mux_client_request_session: master session id") {
            seen.shared = true;
        }
        return level == Level::Debug;
    }
    if let Some(at) = find(line, b"no matching key exchange method found. Their offer: ") {
        seen.refused_offer = Some(text(line[at..].trim_ascii()));
    }
    if find(line, b"WARNING: connection is not using a post-quantum key exchange").is_some() {
        seen.ssh_warned = true;
    }
    level == Level::Debug || !VERBOSE_LINES.iter().any(|prefix| line.starts_with(prefix))
}

/// Where `needle` ends in `line`.
fn find(line: &[u8], needle: &[u8]) -> Option<usize> {
    line.windows(needle.len()).position(|window| window == needle).map(|at| at + needle.len())
}

/// Wait a little for ssh's last log lines (an error it exited with) to reach the user. A
/// ControlPersist master can keep the pipe open, so the wait is bounded.
pub fn finish() {
    let thread = state(|state| state.relay.lock().unwrap().take());
    let Some(thread) = thread else {
        remove_fifo();
        return;
    };
    let deadline = Instant::now() + Duration::from_millis(300);
    while !thread.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    if thread.is_finished() {
        let _ = thread.join();
    }
    // An ssh that exited before opening its log leaves the FIFO behind.
    remove_fifo();
}

/// Whether a key exchange resists a quantum computer: the ML-KEM and sntrup hybrids.
pub fn post_quantum(kex: &str) -> bool {
    kex.starts_with("mlkem") || kex.starts_with("sntrup")
}

/// What this run's ssh negotiated, if it was watched.
pub fn seen() -> Option<Seen> {
    let seen = state(|state| state.seen.lock().unwrap().clone())?;
    let value = seen.lock().unwrap().clone();
    Some(value)
}

/// A separate local socket keeps remote stderr out of the handshake report. An older helper
/// may ignore it, so the engine reads it without blocking after the wire HELLO arrives.
pub fn helper_report_socket(command: &mut Command) -> std::io::Result<(UnixDatagram, UnixDatagram)> {
    let (reader, writer) = UnixDatagram::pair()?;
    reader.set_nonblocking(true)?;
    let fd = writer.as_raw_fd();
    command.env("XS_HELPER_TRANSPORT_FD", fd.to_string());
    // SAFETY: the child calls fcntl on the socket kept open by its parent through spawn.
    unsafe { command.pre_exec(move || crate::ffi::inheritable(fd, true)) };
    Ok((reader, writer))
}

pub fn read_endpoint_report(socket: UnixDatagram, kind: TransportKind) {
    let info = receive_endpoint_report(&socket, kind);
    state(|state| {
        *state.endpoint.lock().unwrap() = EndpointReports {
            info, socket: (kind == TransportKind::Xsh).then_some(socket),
        };
    });
}

fn receive_endpoint_report(socket: &UnixDatagram, kind: TransportKind) -> Option<TransportInfo> {
    let mut bytes = [0; 512];
    let length = socket.recv(&mut bytes).ok()?;
    (kind == TransportKind::Xsh).then(|| parse_xsh_report(&bytes[..length])).flatten()
        .or_else(|| parse_helper_report(&bytes[..length]).map(|(group, pq)| TransportInfo {
            kind, kex: Some(group), cipher: None, post_quantum: Some(pq), shared: false, xsh: None,
        }))
}

fn endpoint_info() -> Option<TransportInfo> {
    state(|state| {
        let mut endpoint = state.endpoint.lock().unwrap();
        while let Some(info) = endpoint.socket.as_ref().and_then(|socket| receive_endpoint_report(socket, TransportKind::Xsh)) {
            endpoint.info = Some(info);
        }
        endpoint.info.clone()
    })
}

fn parse_xsh_report(bytes: &[u8]) -> Option<TransportInfo> {
    let mut fields = std::str::from_utf8(bytes).ok()?.split_ascii_whitespace();
    let version = fields.next()?;
    let group = fields.next()?;
    let peer = fields.next()?;
    let fingerprint = fields.next()?;
    let path = fields.next()?;
    let rtt = fields.next()?;
    let mode = fields.next()?;
    let lanes = fields.next()?;
    let requested = fields.next()?;
    let cipher = fields.next()?;
    let key = match (version, fields.next()) {
        ("v1", None) => None,
        ("v2", Some(key)) if key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let mut bytes = [0; 32];
            for (offset, byte) in bytes.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&key[2 * offset..2 * offset + 2], 16).ok()?;
            }
            let digest = blake3::hash(&bytes).to_hex();
            if x_term::fmt::peer_fingerprint(digest.as_str())?.as_str() != fingerprint {
                return None;
            }
            Some(key.to_ascii_lowercase())
        }
        _ => return None,
    };
    let adaptive = match fields.next() {
        None => false,
        Some("adaptive") if key.is_some() => true,
        _ => return None,
    };
    if fields.next().is_some() || group != "X25519MLKEM768" { return None; }
    let path = match path {
        "direct" => "direct",
        "punched" => "punched",
        "relayed" => "relayed",
        "unknown" => "unknown",
        _ => return None,
    };
    let lanes: u8 = lanes.parse().ok()?;
    let requested_lanes: u8 = requested.parse().ok()?;
    let (data_transport, cipher) = match (mode, lanes, cipher) {
        ("control", 0, "-") => ("quic_control", None),
        ("quic", 1..=16, "-") => ("quic", None),
        ("tcp", 1..=16, "AES-256-GCM" | "ChaCha20-Poly1305") => ("tcp", Some(cipher.to_string())),
        _ => return None,
    };
    if requested_lanes > 16 || lanes > requested_lanes {
        return None;
    }
    let rtt_micros = if rtt == "-" { None } else { Some(rtt.parse().ok()?) };
    Some(TransportInfo {
        kind: TransportKind::Xsh, kex: Some(group.into()), cipher, post_quantum: Some(true), shared: false,
        xsh: Some(XshInfo {
            peer: peer.into(), fingerprint: fingerprint.into(), key, path, rtt_micros,
            data_transport, lanes, requested_lanes, adaptive, ktls: false,
        }),
    })
}

fn parse_helper_report(bytes: &[u8]) -> Option<(String, bool)> {
    let (group, pq) = std::str::from_utf8(bytes).ok()?.split_once(' ')?;
    if group.is_empty() || !group.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        return None;
    }
    Some((group.into(), pq.parse().ok()?))
}

/// One line for `-v` and `--stats`: `ssh mlkem768x25519-sha256 (post-quantum), cipher aes128-gcm`.
pub fn describe() -> Option<String> {
    if let Some(info) = endpoint_info() {
        let class = if info.post_quantum == Some(true) { "post-quantum" } else { "classical" };
        return Some(format!("{} {} ({class})", info.kind.name(), info.kex.as_deref()?));
    }
    seen().as_ref().and_then(describe_seen)
        .or_else(|| state(|state| state.ssh_selected.load(Relaxed)).then(|| "ssh".into()))
}

pub(crate) fn describe_relay_hop(info: &TransportInfo) -> String {
    if info.kind == TransportKind::Ssh {
        let seen = Seen { kex: info.kex.clone(), cipher: info.cipher.clone(), shared: info.shared, ..Seen::default() };
        return describe_seen(&seen).unwrap_or_else(|| "ssh".into());
    }
    let class = if info.post_quantum == Some(true) { "post-quantum" } else { "classical" };
    info.kex.as_deref().map_or_else(|| info.kind.name().into(), |kex| format!("{} {kex} ({class})", info.kind.name()))
}

fn describe_seen(seen: &Seen) -> Option<String> {
    match (&seen.kex, &seen.cipher) {
        (Some(kex), Some(cipher)) => Some(format!(
            "ssh {kex}{}, cipher {}",
            if post_quantum(kex) { " (post-quantum)" } else { " (classical)" },
            cipher.strip_suffix("@openssh.com").unwrap_or(cipher)
        )),
        _ if seen.shared => Some("ssh, over an existing ControlMaster connection".to_string()),
        _ => None,
    }
}

/// The `transport` member of progress events. Unknown negotiation fields are `null`.
pub fn json() -> String {
    json_info(info().as_ref())
}

pub(crate) fn json_info(info: Option<&TransportInfo>) -> String {
    use x_term::event::quote;
    let Some(info) = info else { return "null".to_string() };
    let kind = info.kind.name();
    let value = |text: &Option<String>| text.as_deref().map_or_else(|| "null".to_string(), quote);
    let pq = info.post_quantum.map_or("null", |pq| if pq { "true" } else { "false" });
    let xsh = info.xsh.as_ref().map_or_else(String::new, |info| {
        let rtt = info.rtt_micros.map_or_else(|| "null".into(), |rtt| rtt.to_string());
        let reason = match (info.data_transport, info.requested_lanes) {
            ("tcp", _) if info.adaptive => "adaptive_tcp_lanes",
            ("tcp", _) => "tcp_lanes_requested",
            ("quic", _) => "tcp_unavailable",
            (_, 0) => "single_stream_requested",
            _ => "peer_declined_lanes",
        };
        format!(
            ",\"peer\":{},\"fingerprint\":{},\"key\":{},\"path\":\"{}\",\"rtt_micros\":{rtt},\"data_transport\":\"{}\",\"lanes\":{},\"requested_lanes\":{},\"adaptive\":{},\"ktls\":{},\"reason\":\"{reason}\"",
            quote(&info.peer), quote(&info.fingerprint), value(&info.key), info.path, info.data_transport,
            info.lanes, info.requested_lanes, info.adaptive, info.ktls,
        )
    });
    format!(
        "{{\"kind\":\"{kind}\",\"kex\":{},\"cipher\":{},\"post_quantum\":{pq},\"shared\":{}{xsh}}}",
        value(&info.kex),
        value(&info.cipher),
        info.shared
    )
}

/// Capture negotiation before opening the next peer clears its temporary handshake state.
pub(crate) fn snapshot() -> Option<TransportInfo> {
    if state(|state| state.ssh_selected.load(Relaxed)) {
        settled();
    }
    info()
}

pub fn info() -> Option<TransportInfo> {
    if let Some(info) = endpoint_info() {
        return Some(info);
    }
    let seen = seen().or_else(|| state(|state| state.ssh_selected.load(Relaxed)).then(Seen::default))?;
    Some(TransportInfo {
        kind: TransportKind::Ssh,
        post_quantum: seen.kex.as_deref().map(post_quantum),
        kex: seen.kex,
        cipher: seen.cipher,
        shared: seen.shared,
        xsh: None,
    })
}

// --require-pq (backlog-crypto K4).

#[derive(Clone, Debug)]
pub(crate) struct PqRule {
    hosts: Vec<OsString>,
    required: bool,
}

/// Read the personal policy shared by transfers and `--install`.
pub(crate) fn load_pq_defaults(cli: &mut crate::cli::Cli) -> std::io::Result<()> {
    if cli.require_pq.is_some() {
        return Ok(());
    }
    if let Some(value) = std::env::var_os("XSYNC_REQUIRE_PQ") {
        cli.require_pq = Some(matches!(value.as_bytes().to_ascii_lowercase().as_slice(), b"1" | b"yes" | b"true"));
        return Ok(());
    }
    let explicit = std::env::var_os("XSYNC_CONFIG");
    let path = match &explicit {
        Some(path) if path.is_empty() => return Ok(()),
        Some(path) => PathBuf::from(path),
        None => {
            let dir = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").filter(|path| !path.is_empty()).map(|home| PathBuf::from(home).join(".config")));
            let Some(dir) = dir else { return Ok(()) };
            dir.join("xsync/config")
        }
    };
    let content = match std::fs::read(&path) {
        Ok(content) => content,
        Err(error) if explicit.is_none() && error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(std::io::Error::new(error.kind(), format!("reading {}: {error}", path.display()))),
    };
    for (index, line) in content.split(|&byte| byte == b'\n').enumerate() {
        let mut words = line.split(|byte| byte.is_ascii_whitespace()).filter(|word| !word.is_empty());
        let (required, for_hosts) = match words.next() {
            Some(b"--require-pq") => (true, false),
            Some(b"--no-require-pq") => (false, false),
            Some(b"--require-pq-for") => (true, true),
            Some(b"--no-require-pq-for") => (false, true),
            _ => continue,
        };
        let hosts: Vec<_> = words.map(|host| OsStr::from_bytes(host).to_os_string()).collect();
        if hosts.is_empty() == for_hosts {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{} line {}: use --require-pq without arguments or --require-pq-for followed by host names (or their --no- forms)", path.display(), index + 1),
            ));
        }
        cli.pq_defaults.push(PqRule { hosts, required });
    }
    Ok(())
}

/// The explicit flag or environment default wins over the last matching personal rule.
pub fn require_pq(cli: &crate::cli::Cli, host: &[u8]) -> bool {
    cli.require_pq.unwrap_or_else(|| {
        let bare = host.rsplit(|&byte| byte == b'@').next().unwrap_or(host);
        cli.pq_defaults.iter().rev().find(|rule| {
            rule.hosts.is_empty() || rule.hosts.iter().any(|name| {
                let name = name.as_bytes();
                name.eq_ignore_ascii_case(host) || name.eq_ignore_ascii_case(bare)
            })
        }).is_some_and(|rule| rule.required)
    })
}

/// Refusals carry `Unsupported`, which the client turns into exit code 4.
fn refuse(text: String) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, text)
}

/// With `--require-pq` over ssh: `-e` must not choose the key exchange itself, since its
/// `-o KexAlgorithms` would win over the one `--require-pq` adds. ssh's list itself comes
/// from `remote::require_pq`.
pub fn refuse_kex_in_e(words: &[OsString]) -> std::io::Result<()> {
    let named = words.iter().skip(1).any(|word| word.as_bytes().to_ascii_lowercase().windows(13).any(|w| w == b"kexalgorithms"));
    if crate::ciphers::is_ssh(words) && named {
        return Err(refuse("--require-pq cannot be combined with KexAlgorithms in -e".to_string()));
    }
    Ok(())
}

/// Old helpers ignore XS_HELPER_REQUIRE_PQ, so check the local executable before sending anything.
pub fn require_pq_of_helper(command: &mut Command) -> std::io::Result<()> {
    let capability = Command::new(command.get_program())
        .arg("supports-require-pq")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    if !capability.is_ok_and(|output| output.status.success() && output.stdout == b"X25519MLKEM768\n") {
        return Err(refuse("--require-pq needs xs-helper with X25519MLKEM768 enforcement; update the local helper".into()));
    }
    command.env("XS_HELPER_REQUIRE_PQ", "1");
    Ok(())
}

/// What ssh's log showed, waiting a moment for the key exchange lines if the log is
/// watched and they have not been read yet.
fn settled() -> Option<Seen> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let seen = seen()?;
        if (seen.kex.is_some() && seen.cipher.is_some()) || seen.shared || Instant::now() >= deadline {
            return Some(seen);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// After HELLO with `--require-pq`: the reason to stop, if the exchange was not post-quantum.
pub fn confirm_pq(host: &str) -> Option<String> {
    // SSH must make a fresh connection using KexAlgorithms even when we cannot watch it.
    let seen = settled()?;
    match &seen.kex {
        Some(kex) if post_quantum(kex) => None,
        Some(kex) => Some(format!("{host} negotiated a classical key exchange ({kex}); --require-pq refuses it")),
        None if seen.shared => Some(format!(
            "this transfer to {host} reused an existing ControlMaster connection; --require-pq requires a fresh key exchange"
        )),
        None => Some(format!("ssh did not report the key exchange with {host}; --require-pq refuses the transfer")),
    }
}

/// Without `--require-pq`: a warning when the exchange was classical, unless ssh already
/// gave one or the user turned ssh's off.
pub fn classical_warning(host: &str) -> Option<String> {
    classical_warning_for(&settled()?, state(|state| state.warn_weak.load(Relaxed)), host)
}

fn classical_warning_for(seen: &Seen, warn_weak: bool, host: &str) -> Option<String> {
    let kex = seen.kex.as_ref()?;
    if post_quantum(kex) || seen.ssh_warned || !warn_weak {
        return None;
    }
    Some(format!(
        "warning: {host} negotiated a classical key exchange ({kex}), which a future quantum computer could break from a recording; OpenSSH 9.0 or later on {host} fixes it, and --require-pq refuses such hosts"
    ))
}

/// A server's offer without the protocol markers that ride in it (`ext-info-s`,
/// `kex-strict-s-v00@openssh.com`), which are not key exchanges.
fn key_exchanges(offer: &str) -> String {
    offer
        .split(',')
        .filter(|name| !name.starts_with("ext-info-") && !name.starts_with("kex-strict-"))
        .collect::<Vec<_>>()
        .join(",")
}

/// After ssh failed to connect with `--require-pq`: why, when its log showed it.
pub fn refusal(host: &str) -> Option<String> {
    let offer = key_exchanges(&seen()?.refused_offer?);
    Some(format!("{host} does not offer a post-quantum key exchange (OpenSSH 9.0 or later is needed there; it offers {offer})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xsh_reports_accept_old_connectors_and_validate_the_complete_key() {
        let key = "00".repeat(32);
        let fingerprint = x_term::fmt::peer_fingerprint(blake3::hash(&[0; 32]).to_hex().as_str()).unwrap();
        let fields = format!("X25519MLKEM768 peer {fingerprint} direct - control 0 0 -");
        let v1 = parse_xsh_report(format!("v1 {fields}").as_bytes()).unwrap();
        assert_eq!(v1.xsh.unwrap().key, None);
        let v2 = parse_xsh_report(format!("v2 {fields} {key}").as_bytes()).unwrap();
        assert_eq!(v2.xsh.unwrap().key.as_deref(), Some(key.as_str()));
        assert!(parse_xsh_report(format!("v2 {fields} {}", "ff".repeat(32)).as_bytes()).is_none());
        assert!(parse_xsh_report(format!("v2 {fields} {key} extra").as_bytes()).is_none());
    }

    fn words(text: &str) -> Vec<OsString> {
        text.split(' ').map(OsString::from).collect()
    }

    #[test]
    fn the_log_level_decides_what_is_watched() {
        let config = |level: &str| format!("user me\nloglevel {level}\nciphers x\n").into_bytes();
        assert_eq!(level(&words("ssh"), &config("INFO")), Some(Level::Default));
        assert_eq!(level(&words("ssh -v"), &config("DEBUG1")), Some(Level::Debug));
        assert_eq!(level(&words("ssh"), &config("DEBUG3")), Some(Level::Debug));
        assert_eq!(level(&words("ssh -q"), &config("QUIET")), None);
        assert_eq!(level(&words("ssh"), &config("ERROR")), None);
        assert_eq!(level(&words("ssh -E /tmp/log"), &config("INFO")), None);
        assert_eq!(level(&words("ssh"), b"user me\n"), None);
    }

    #[test]
    fn the_kex_lines_are_kept_and_hidden() {
        let mut seen = Seen::default();
        let lines: [&[u8]; 8] = [
            b"debug1: Reading configuration data /etc/ssh/ssh_config",
            b"debug1: kex: algorithm: mlkem768x25519-sha256",
            b"debug1: kex: host key algorithm: ssh-ed25519",
            b"debug1: kex: server->client cipher: chacha20-poly1305@openssh.com MAC: <implicit> compression: none",
            b"debug1: kex: client->server cipher: aes128-gcm@openssh.com MAC: <implicit> compression: none",
            b"Authenticated to neo.local ([192.168.1.22]:22) using \"publickey\".",
            b"Transferred: sent 3704, received 3692 bytes, in 0.0 seconds",
            b"Bytes per second: sent 658660.7, received 656526.8",
        ];
        assert!(lines.iter().all(|line| !take(line, Level::Default, &mut seen)));
        assert_eq!(seen.kex.as_deref(), Some("mlkem768x25519-sha256"));
        assert_eq!(seen.cipher.as_deref(), Some("aes128-gcm@openssh.com"));
        assert_eq!(describe_seen(&seen).as_deref(), Some("ssh mlkem768x25519-sha256 (post-quantum), cipher aes128-gcm"));
        assert!(lines.iter().all(|line| take(line, Level::Debug, &mut seen)));
    }

    #[test]
    fn what_ssh_prints_by_default_still_reaches_the_user() {
        let mut seen = Seen::default();
        for line in [
            &b"Warning: Permanently added 'neo.local' (ED25519) to the list of known hosts."[..],
            b"ssh: connect to host neo.local port 22: Connection refused",
            b"ssh: Could not resolve hostname neo.local: Temporary failure in name resolution",
            b"sanjee@neo.local: Permission denied (publickey,password).",
            b"** WARNING: connection is not using a post-quantum key exchange algorithm.",
        ] {
            assert!(take(line, Level::Default, &mut seen), "{}", String::from_utf8_lossy(line));
        }
        assert_eq!((seen.kex, seen.cipher, seen.shared), (None, None, false));
    }

    #[test]
    fn a_shared_connection_and_a_classical_exchange_are_named() {
        let mut seen = Seen::default();
        take(b"debug1: mux_client_request_session: master session id: 2", Level::Default, &mut seen);
        assert_eq!(describe_seen(&seen).as_deref(), Some("ssh, over an existing ControlMaster connection"));
        let seen = Seen {
            kex: Some("curve25519-sha256".into()),
            cipher: Some("chacha20-poly1305@openssh.com".into()),
            ..Seen::default()
        };
        assert_eq!(describe_seen(&seen).as_deref(), Some("ssh curve25519-sha256 (classical), cipher chacha20-poly1305"));
        assert!(post_quantum("sntrup761x25519-sha512@openssh.com"));
        assert!(post_quantum("mlkem768nistp256-sha256"));
        assert!(!post_quantum("ecdh-sha2-nistp256"));
        assert_eq!(describe_seen(&Seen::default()), None);
    }

    #[test]
    fn require_pq_refuses_what_it_cannot_enforce() {
        assert!(refuse_kex_in_e(&words("ssh -o KexAlgorithms=curve25519-sha256")).is_err());
        assert!(refuse_kex_in_e(&words("ssh -oKEXALGORITHMS=+diffie-hellman-group1-sha1")).is_err());
        assert!(refuse_kex_in_e(&words("ssh -p 22")).is_ok());
    }

    #[test]
    fn a_refused_exchange_and_ssh_s_own_warning_are_noted() {
        let mut seen = Seen::default();
        let refused = b"Unable to negotiate with 127.0.0.1 port 2299: no matching key exchange method found. Their offer: curve25519-sha256,ecdh-sha2-nistp256";
        assert!(take(refused, Level::Default, &mut seen), "the user still sees ssh's line");
        assert_eq!(seen.refused_offer.as_deref(), Some("curve25519-sha256,ecdh-sha2-nistp256"));
        take(b"** WARNING: connection is not using a post-quantum key exchange algorithm.", Level::Default, &mut seen);
        assert!(seen.ssh_warned);
    }

    #[test]
    fn a_classical_exchange_is_warned_about_once() {
        let classical = Seen { kex: Some("curve25519-sha256".into()), ..Seen::default() };
        let warning = classical_warning_for(&classical, true, "nas").unwrap();
        assert!(warning.contains("nas negotiated a classical key exchange (curve25519-sha256)"), "{warning}");
        assert_eq!(classical_warning_for(&classical, false, "nas"), None, "WarnWeakCrypto no");
        let warned = Seen { ssh_warned: true, ..classical.clone() };
        assert_eq!(classical_warning_for(&warned, true, "nas"), None, "ssh already said so");
        let pq = Seen { kex: Some("mlkem768x25519-sha256".into()), ..Seen::default() };
        assert_eq!(classical_warning_for(&pq, true, "nas"), None);
        assert_eq!(classical_warning_for(&Seen::default(), true, "nas"), None);
        assert_eq!(key_exchanges("curve25519-sha256,ext-info-s,kex-strict-s-v00@openssh.com"), "curve25519-sha256");
    }

    #[test]
    fn config_values_are_read_by_keyword() {
        let config = b"ciphers a,b\nciphersuite no\nloglevel INFO\n";
        assert_eq!(config_value(config, b"ciphers"), Some(&b"a,b"[..]));
        assert_eq!(config_value(config, b"loglevel"), Some(&b"INFO"[..]));
        assert_eq!(config_value(config, b"user"), None);
    }
}
