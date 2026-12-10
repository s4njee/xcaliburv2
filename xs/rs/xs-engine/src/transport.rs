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
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

/// One run's ssh log (`context::Context::ssh`).
pub(crate) struct State {
    seen: Mutex<Option<Seen>>,
    relay: Mutex<Option<JoinHandle<()>>>,
    /// The user has not turned ssh's weak-crypto warning off (`WarnWeakCrypto no`).
    warn_weak: AtomicBool,
    /// The private directory holding the FIFO, until ssh has opened it.
    fifo_dir: Mutex<Option<PathBuf>>,
}

impl State {
    pub(crate) fn new() -> State {
        State { seen: Mutex::new(None), relay: Mutex::new(None), warn_weak: AtomicBool::new(true), fifo_dir: Mutex::new(None) }
    }
}

fn state<R>(f: impl FnOnce(&State) -> R) -> R {
    crate::context::with(|context| f(&context.ssh))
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
}

fn remove_fifo() {
    if let Some(dir) = state(|state| state.fifo_dir.lock().unwrap().take()) {
        let _ = std::fs::remove_file(dir.join("log"));
        let _ = std::fs::remove_dir(&dir);
    }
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
    Some(Watch { reader: Some(reader), keeper: Some(keeper), level })
}

impl Watch {
    /// After ssh has started: read its log.
    pub fn start(mut self) {
        let (Some(reader), keeper, level) = (self.reader.take(), self.keeper.take(), self.level) else { return };
        state(|state| *state.seen.lock().unwrap() = Some(Seen::default()));
        let thread = std::thread::Builder::new().name("ssh-log".into()).spawn(crate::context::wrap(move || relay(reader, keeper, level)));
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

fn relay(reader: File, mut keeper: Option<File>, level: Level) {
    for line in BufReader::new(reader).split(b'\n') {
        // ssh has the FIFO open: the end of file is now ssh's.
        if keeper.take().is_some() {
            remove_fifo();
        }
        let Ok(line) = line else { break };
        let pass = state(|state| take(&line, level, state.seen.lock().unwrap().get_or_insert_with(Seen::default)));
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
    state(|state| state.seen.lock().unwrap().clone())
}

/// One line for `-v` and `--stats`: `ssh mlkem768x25519-sha256 (post-quantum), cipher aes128-gcm`.
pub fn describe() -> Option<String> {
    describe_seen(&seen()?)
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

/// The `transport` member of `--progress=json`'s `done` event: an object, or `null`
/// when the transport was not ssh or ssh's log was not watched.
pub fn json() -> String {
    let Some(seen) = seen() else { return "null".to_string() };
    let quote = |value: &Option<String>| match value {
        Some(value) => format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")),
        None => "null".to_string(),
    };
    let pq = match &seen.kex {
        Some(kex) => post_quantum(kex).to_string(),
        None => "null".to_string(),
    };
    format!(
        "{{\"kind\":\"ssh\",\"kex\":{},\"cipher\":{},\"post_quantum\":{pq},\"shared\":{}}}",
        quote(&seen.kex),
        quote(&seen.cipher),
        seen.shared
    )
}

// --require-pq (backlog-crypto K4).

/// `--require-pq`, else `$XSYNC_REQUIRE_PQ` (1, yes or true).
pub fn require_pq(cli: &crate::cli::Cli) -> bool {
    cli.require_pq.unwrap_or_else(|| {
        std::env::var("XSYNC_REQUIRE_PQ").is_ok_and(|value| matches!(value.to_ascii_lowercase().as_str(), "1" | "yes" | "true"))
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

/// With `--require-pq` and ssh's log not watched (`-q`, a quiet `LogLevel`, `-E`): a fresh
/// connection is held to the exchanges by `KexAlgorithms`, but a ControlMaster connection
/// it reuses is not, and nothing would show which one ran.
pub fn unwatched_pq_check(config: Option<&[u8]>) -> std::io::Result<()> {
    let shared = config.and_then(|config| config_value(config, b"controlpath")).is_some_and(|path| path != b"none");
    if shared {
        return Err(refuse(
            "--require-pq cannot confirm the key exchange: ssh's log is quiet and a ControlMaster connection could be reused (add -o ControlPath=none to -e, or raise ssh's LogLevel)".to_string(),
        ));
    }
    Ok(())
}

/// What ssh's log showed, waiting a moment for the key exchange lines if the log is
/// watched and they have not been read yet.
fn settled() -> Option<Seen> {
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        let seen = seen()?;
        if seen.kex.is_some() || seen.shared || Instant::now() >= deadline {
            return Some(seen);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// After HELLO with `--require-pq`: the reason to stop, if the exchange was not post-quantum.
pub fn confirm_pq(host: &str) -> Option<String> {
    // Not watched: `unwatched_pq_check` and KexAlgorithms already decided.
    let seen = settled()?;
    match &seen.kex {
        Some(kex) if post_quantum(kex) => None,
        Some(kex) => Some(format!("{host} negotiated a classical key exchange ({kex}); --require-pq refuses it")),
        None if seen.shared => Some(format!(
            "this transfer to {host} reused an existing ControlMaster connection, whose key exchange xs-rs cannot see; --require-pq refuses it (add -o ControlPath=none to -e, or close the master with ssh -O exit)"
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
        assert!(unwatched_pq_check(Some(b"controlpath /tmp/cm\n")).is_err());
        assert!(unwatched_pq_check(Some(b"controlpath none\n")).is_ok());
        assert!(unwatched_pq_check(Some(b"user me\n")).is_ok());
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
