//! xs-helper: carries an xs transfer over iroh in place of ssh.
//!
//! iroh dials peers by public key: it finds a path through NATs by UDP hole punching, falls back to a
//! relay when it cannot, and runs QUIC (TLS 1.3) over whichever it gets. To xs this is just another
//! remote shell, so xs and the C++ xs work with it unchanged:
//!
//!     xs-helper id                                 print this machine's ID (its public key)
//!     xs-helper listen --allow ID [--allow ID ...] [--program PATH]
//!                                                  accept transfers from those IDs, running
//!                                                  `PROGRAM --server` (default `xs`) for each
//!     xs -a -e 'xs-helper connect' SRC/ ID:DST/    push to the machine whose ID that is
//!     xs -a -e 'xs-helper connect' ID:SRC/ DST/    pull from it
//!
//!     xs-helper serve [--config FILE] [--port N]   offer folders read-only to media players, as
//!                                                  ~/.config/xs/serve.toml says (xs/mc.md, xs-access)
//!     xs-helper pair ROOT... [--config FILE]       show a code that lets one device in
//!     xs-helper find                               list the servers of folders on this network
//!
//! xs runs the remote shell as `RSH HOST PROGRAM --server`, so `connect` gets the peer's ID as HOST.
//! The listener never runs what the client names: it runs its own `--program`, and only with the
//! arguments in ALLOWED_ARGUMENTS. The key lives in $XS_HELPER_KEY or ~/.config/xs-helper/secret.key.
//!
//! Data streams: an xs client run with XS_DATA_STREAMS=N hands the helper N pipes it writes DATA
//! to (XS_HELPER_SEND_FDS) and N it reads DATA from (XS_HELPER_RECV_FDS). The helper carries each on a
//! QUIC stream of its own, and gives the server on the far side the same through XS_DATA_OUT_FDS and
//! XS_DATA_IN_FDS. xs then sends each worker's file data on its own stream (`DATA_STREAMS`), so the
//! streams' reading, encryption and writing run in parallel over one connection.
//!
//! On the wire: the client opens one bidirectional stream and writes a u32 count of
//! data streams, then the command (a u32 count, then each word as a u32 length and its bytes, all
//! little-endian), then the protocol bytes of its stdin; the other half carries the server's stdout.
//! Every unidirectional stream starts with a tag byte: SIDE (the listener's stream of stderr messages
//! and, last, the exit status) or DATA followed by a stream index. The client closes the connection
//! once it has the server's stdout to its end and the exit status, so nothing in flight is lost.
//!
//! Key exchange: TLS runs on aws-lc-rs, with the post-quantum hybrid X25519MLKEM768 offered first, so two
//! current helpers agree on it (and fall back to X25519 with an older one). `listen --require-pq` and
//! XS_HELPER_REQUIRE_PQ=1 for `connect` limit TLS to X25519MLKEM768. Identities and signatures use Ed25519.
use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{anyhow, bail, Context, Result};
use iroh::endpoint::{AfterHandshakeOutcome, ConnectOptions, Connection, EndpointHooks, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use rustls::NamedGroup;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use tokio::process::Command;
use xs_helper::{endpoint_builder, hybrid_only_provider, post_quantum};

const ALPN_AES: &[u8] = b"xs-helper/5/aes";
const ALPN_CHACHA: &[u8] = b"xs-helper/5";
const ALPN_LEGACY: &[u8] = b"xs-helper/4";

fn helper_alpns(has_aes: bool) -> Vec<Vec<u8>> {
    let mut alpns = Vec::new();
    if has_aes {
        alpns.push(ALPN_AES.to_vec());
    }
    alpns.push(ALPN_CHACHA.to_vec());
    alpns.push(ALPN_LEGACY.to_vec());
    alpns
}

async fn dial(endpoint: &Endpoint, addr: EndpointAddr, alpns: &[Vec<u8>]) -> Result<Connection> {
    let (first, rest) = alpns.split_first().expect("a helper always offers at least one ALPN");
    let connecting = endpoint.connect_with_opts(addr, first, ConnectOptions::new().with_additional_alpns(rest.to_vec())).await?;
    Ok(connecting.await?)
}

/// Copy buffers: large, so a gigabit stream is a few thousand reads a second, not a hundred thousand.
const BUFFER: usize = 1 << 20;
/// What `xs --server` may be given besides the program: xs passes `--server` and, with --chown, that.
const ALLOWED_ARGUMENTS: &[&str] = &["--server", "--chown="];
const MAX_STREAMS: u32 = 64;
// Unidirectional stream tags, and the side stream's messages.
const SIDE: u8 = 0;
const DATA: u8 = 1;
// What a connection's first bidirectional stream opens with: the transfer's control connection, or one
// of its extra data connections (XS_HELPER_CONNECTIONS), each with the transfer's token.
const CONTROL_CONN: u8 = 0;
const DATA_CONN: u8 = 1;
const MAX_CONNECTIONS: u32 = 16;

/// A transfer's extra data connections, by token, as they arrive at the listener before or after its
/// control connection.
type Sessions = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<[u8; 16], Vec<Connection>>>>;
/// The local pipes that receive data streams, by index, shared by every connection's stream acceptor.
type Sinks = std::sync::Arc<std::sync::Mutex<Vec<Option<OwnedFd>>>>;
/// A transfer's TCP data sockets (XS_HELPER_TCP), by token and stream index, as they connect.
type TcpSessions = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<[u8; 16], Vec<Option<tokio::net::TcpStream>>>>>;
/// How the data streams travel: QUIC streams, or one TCP connection each, plain or sealed
/// in records of RECORD bytes (each stream on a thread of its own, so sealing runs on as
/// many cores as there are streams, where ssh seals on one).
const VIA_QUIC: u8 = 0;
const VIA_TCP_PLAIN_INSECURE: u8 = 1;
const VIA_TCP_AES: u8 = 2;
const VIA_TCP_CHACHA: u8 = 3;
const PLAIN_TCP_WARNING: &str = "xs-helper: warning: TCP data streams are unencrypted (XS_HELPER_TCP=plain-insecure)";
const RECORD: usize = 256 << 10;
const STDERR: u8 = 1;
const EXIT: u8 = 2;

fn key_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("XS_HELPER_KEY") {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".config/xs-helper/secret.key"))
}

/// This machine's key: made once and kept, so its ID stays the same from run to run.
fn secret_key() -> Result<SecretKey> {
    let path = key_path()?;
    if let Ok(bytes) = std::fs::read(&path) {
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| anyhow!("{} is not a 32-byte key", path.display()))?;
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let key = SecretKey::generate();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("creating {}", path.display()))?;
    file.write_all(&key.to_bytes())?;
    Ok(key)
}

/// Whether a connection must agree on a post-quantum key exchange: `listen --require-pq`, or
/// XS_HELPER_REQUIRE_PQ=1 for `connect` (which xs sets for its --require-pq).
static REQUIRE_PQ: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The close code for a connection refused for its key exchange.
const CLASSICAL_REFUSED: u32 = 3;

fn validate_data_transport(via: u8, require_pq: bool) -> Result<()> {
    match via {
        VIA_TCP_PLAIN_INSECURE if require_pq => bail!("plain-insecure TCP data streams are incompatible with --require-pq"),
        VIA_QUIC | VIA_TCP_AES | VIA_TCP_CHACHA | VIA_TCP_PLAIN_INSECURE => Ok(()),
        _ => bail!("unknown data stream transport {via}"),
    }
}

fn encrypted_tcp_via(alpn: &[u8]) -> u8 {
    if alpn == ALPN_CHACHA { VIA_TCP_CHACHA } else { VIA_TCP_AES }
}

fn data_transport(mode: Option<&str>, streams: u32) -> Result<u8> {
    Ok(match mode {
        Some("plain") => bail!("XS_HELPER_TCP=plain was renamed to plain-insecure; use aes for encrypted TCP"),
        _ if streams == 0 => VIA_QUIC,
        Some("plain-insecure") => VIA_TCP_PLAIN_INSECURE,
        Some("aes") => VIA_TCP_AES,
        _ => VIA_QUIC,
    })
}

fn check_plain_tcp_peer(addr: SocketAddr) -> Result<()> {
    let private = match addr.ip().to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback(),
    };
    if !private {
        bail!("plain-insecure TCP data streams require a private or loopback peer address (got {addr})");
    }
    Ok(())
}

/// The key exchange a connection's TLS handshake agreed on.
fn key_exchange(conn: &Connection) -> Option<NamedGroup> {
    conn.handshake_data()?.downcast::<noq::crypto::rustls::HandshakeData>().ok()?.negotiated_key_exchange_group
}

/// Record the local QUIC handshake for xs before the remote process can send its HELLO.
fn report_key_exchange(conn: &Connection) {
    let Some(fd) = std::env::var("XS_HELPER_TRANSPORT_FD").ok().and_then(|fd| fd.parse::<RawFd>().ok()).filter(|&fd| fd > 2)
    else {
        return;
    };
    // SAFETY: xs passes the write socket to this helper alone.
    let socket = unsafe { UnixDatagram::from_raw_fd(fd) };
    if let Some(group) = key_exchange(conn) {
        let report = format!("{group:?} {}", post_quantum(group));
        let _ = socket.send(report.as_bytes());
    }
}

/// Reports the agreed group with XS_HELPER_VERBOSE and confirms the requirement before any
/// transfer stream is used. The TLS provider enforces the same requirement during negotiation.
#[derive(Debug)]
struct KeyExchange {
    require: bool,
}

impl EndpointHooks for KeyExchange {
    fn after_handshake<'a>(
        &'a self,
        conn: &'a Connection,
    ) -> impl std::future::Future<Output = AfterHandshakeOutcome> + Send + 'a {
        let group = key_exchange(conn);
        let name = group.map_or_else(|| "unknown".to_string(), |group| format!("{group:?}"));
        if std::env::var_os("XS_HELPER_VERBOSE").is_some() {
            eprintln!("xs-helper: key exchange with {}: {name}", conn.remote_id().fmt_short());
        }
        let outcome = if self.require && group != Some(NamedGroup::X25519MLKEM768) {
            eprintln!(
                "xs-helper: refused the connection with {}: X25519MLKEM768 is required (negotiated {name})",
                conn.remote_id().fmt_short()
            );
            AfterHandshakeOutcome::Reject {
                error_code: CLASSICAL_REFUSED.into(),
                reason: b"X25519MLKEM768 is required".to_vec(),
            }
        } else {
            AfterHandshakeOutcome::accept()
        };
        async move { outcome }
    }
}

/// The endpoint; with `port`, its IPv4 socket on that port, so a peer can be told where to find it
/// (XS_HELPER_PEER_ADDR) and reach it directly from the first packet, not after hole punching.
async fn make_endpoint(alpns: Vec<Vec<u8>>, port: Option<u16>) -> Result<Endpoint> {
    let require = REQUIRE_PQ.load(std::sync::atomic::Ordering::Relaxed);
    let mut builder = endpoint_builder(secret_key()?, alpns, false).hooks(KeyExchange { require });
    if require {
        builder = builder.crypto_provider(hybrid_only_provider());
    }
    if let Some(port) = port {
        builder = builder.bind_addr(format!("0.0.0.0:{port}").as_str()).map_err(|e| anyhow!("binding port {port}: {e}"))?;
    }
    builder.bind().await.map_err(|e| anyhow!("binding the endpoint: {e}"))
}

async fn write_command(
    send: &mut SendStream,
    token: &[u8; 16],
    streams: u32,
    connections: u32,
    via: u8,
    key: &[u8; 32],
    words: &[String],
) -> Result<()> {
    let mut header = vec![CONTROL_CONN];
    header.extend_from_slice(token);
    header.extend_from_slice(&streams.to_le_bytes());
    header.extend_from_slice(&connections.to_le_bytes());
    // The data streams' transport and, for sealed TCP, the transfer's key: it travels inside QUIC's TLS.
    header.push(via);
    header.extend_from_slice(key);
    header.extend_from_slice(&(words.len() as u32).to_le_bytes());
    for word in words {
        header.extend_from_slice(&(word.len() as u32).to_le_bytes());
        header.extend_from_slice(word.as_bytes());
    }
    send.write_all(&header).await?;
    Ok(())
}

/// The rest of a control connection's header, after its kind byte: token, data streams, extra
/// connections, and the command.
#[allow(clippy::type_complexity)]
async fn read_command(recv: &mut RecvStream) -> Result<([u8; 16], u32, u32, u8, [u8; 32], Vec<String>)> {
    let mut token = [0u8; 16];
    recv.read_exact(&mut token).await?;
    let streams = recv.read_u32_le().await?;
    if streams > MAX_STREAMS {
        bail!("{streams} data streams");
    }
    let connections = recv.read_u32_le().await?;
    if connections > MAX_CONNECTIONS {
        bail!("{connections} data connections");
    }
    let via = recv.read_u8().await?;
    let mut key = [0u8; 32];
    recv.read_exact(&mut key).await?;
    let count = recv.read_u32_le().await? as usize;
    if count > 64 {
        bail!("command of {count} words");
    }
    let mut words = Vec::with_capacity(count);
    for _ in 0..count {
        let length = recv.read_u32_le().await? as usize;
        if length > 4096 {
            bail!("command word of {length} bytes");
        }
        let mut word = vec![0; length];
        recv.read_exact(&mut word).await?;
        words.push(String::from_utf8(word).context("command word is not UTF-8")?);
    }
    Ok((token, streams, connections, via, key, words))
}

async fn message(send: &mut SendStream, kind: u8, data: &[u8]) -> Result<()> {
    let mut frame = vec![kind];
    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
    frame.extend_from_slice(data);
    send.write_all(&frame).await?;
    Ok(())
}

fn tcp_key(via: u8, key: &[u8; 32]) -> Option<std::sync::Arc<aws_lc_rs::aead::LessSafeKey>> {
    use aws_lc_rs::aead::{LessSafeKey, UnboundKey, AES_256_GCM, CHACHA20_POLY1305};
    let (algorithm, name) = match via {
        VIA_TCP_AES => (&AES_256_GCM, "AES-256-GCM"),
        VIA_TCP_CHACHA => (&CHACHA20_POLY1305, "ChaCha20-Poly1305"),
        _ => return None,
    };
    if std::env::var_os("XS_HELPER_VERBOSE").is_some() {
        eprintln!("xs-helper: TCP data streams use {name}");
    }
    Some(std::sync::Arc::new(LessSafeKey::new(UnboundKey::new(algorithm, key).expect("a 32-byte key"))))
}

/// One data stream on a TCP connection, both ways: `outgoing` (a pipe this side's xs writes DATA to) to
/// the socket, and the socket to `incoming` (a pipe it reads DATA from). Sealed, each direction is
/// records of a u32 length and authenticated ciphertext, the nonce the sending side, the stream and a
/// counter, so no two records anywhere in the transfer share one.
fn tcp_streams(
    socket: tokio::net::TcpStream,
    outgoing: OwnedFd,
    incoming: OwnedFd,
    key: Option<std::sync::Arc<aws_lc_rs::aead::LessSafeKey>>,
    side: u8,
    index: u8,
) {
    let (mut from_socket, mut to_socket) = socket.into_split();
    let nonce = move |side: u8, counter: u64| {
        let mut n = [0u8; 12];
        n[0] = side;
        n[1] = index;
        n[4..].copy_from_slice(&counter.to_le_bytes());
        aws_lc_rs::aead::Nonce::assume_unique_for_key(n)
    };
    let send_key = key.clone();
    tokio::spawn(async move {
        let Ok(mut from) = pipe::Receiver::from_owned_fd(outgoing) else { return };
        match send_key {
            None => {
                let _ = pump(&mut from, &mut to_socket).await;
            }
            Some(key) => {
                let mut counter = 0u64;
                let mut buffer = vec![0u8; RECORD];
                loop {
                    let n = match from.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let mut record = buffer[..n].to_vec();
                    if key.seal_in_place_append_tag(nonce(side, counter), aws_lc_rs::aead::Aad::empty(), &mut record).is_err() {
                        break;
                    }
                    counter += 1;
                    if to_socket.write_all(&(record.len() as u32).to_le_bytes()).await.is_err()
                        || to_socket.write_all(&record).await.is_err()
                    {
                        break;
                    }
                }
            }
        }
        let _ = to_socket.shutdown().await;
    });
    tokio::spawn(async move {
        let Ok(mut to) = pipe::Sender::from_owned_fd(incoming) else { return };
        match key {
            None => {
                let _ = pump(&mut from_socket, &mut to).await;
            }
            Some(key) => {
                let mut counter = 0u64;
                while let Ok(length) = from_socket.read_u32_le().await {
                    if length as usize > RECORD + 16 {
                        break;
                    }
                    let mut record = vec![0u8; length as usize];
                    if from_socket.read_exact(&mut record).await.is_err() {
                        break;
                    }
                    let Ok(plain) = key.open_in_place(nonce(1 - side, counter), aws_lc_rs::aead::Aad::empty(), &mut record)
                    else {
                        break;
                    };
                    counter += 1;
                    if to.write_all(plain).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
}

fn allowed(argument: &str) -> bool {
    ALLOWED_ARGUMENTS.iter().any(|ok| argument == *ok || (ok.ends_with('=') && argument.starts_with(ok)))
}

/// Copy until the end of `from`, then finish `to`. Large buffers: one read per megabyte.
async fn pump(from: impl AsyncRead + Unpin, to: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<u64> {
    let mut reader = BufReader::with_capacity(BUFFER, from);
    let copied = tokio::io::copy_buf(&mut reader, to).await?;
    to.flush().await?;
    Ok(copied)
}

/// Send one local pipe's bytes on a new unidirectional stream tagged DATA and `index`.
async fn send_data(conn: Connection, index: u32, fd: OwnedFd) -> Result<()> {
    let from = pipe::Receiver::from_owned_fd(fd)?;
    let mut send = conn.open_uni().await?;
    send.write_all(&[DATA, index as u8]).await?;
    let copied = pump(from, &mut send).await?;
    send.finish()?;
    if std::env::var_os("XS_HELPER_VERBOSE").is_some() {
        eprintln!("xs-helper: data stream {index} sent {copied} bytes");
    }
    Ok(())
}

/// Route the peer's unidirectional streams: DATA to the local pipe of its index, the SIDE stream to
/// `side` (the client only). A data stream's pipe closes at the stream's end, which xs reads as
/// that stream ending.
async fn accept_streams(conn: Connection, sinks: Sinks, side: Option<tokio::sync::oneshot::Sender<RecvStream>>) {
    let mut side = side;
    while let Ok(mut recv) = conn.accept_uni().await {
        let Ok(tag) = recv.read_u8().await else { continue };
        match tag {
            SIDE => {
                if let Some(side) = side.take() {
                    let _ = side.send(recv);
                }
            }
            DATA => {
                let Ok(index) = recv.read_u8().await else { continue };
                let Some(fd) = sinks.lock().unwrap().get_mut(index as usize).and_then(Option::take) else { continue };
                tokio::spawn(async move {
                    // A peer that never reads its inputs (the receiving end's own data outputs) is no error.
                    if let Ok(mut to) = pipe::Sender::from_owned_fd(fd) {
                        let _ = pump(recv, &mut to).await;
                    }
                });
            }
            _ => {}
        }
    }
}

/// Descriptors from a comma-separated list in the environment, owned by this process from now on.
fn inherited_fds(name: &str) -> Vec<OwnedFd> {
    std::env::var(name)
        .ok()
        .map(|value| {
            value
                .split(',')
                .filter_map(|fd| fd.trim().parse::<RawFd>().ok())
                // SAFETY: the xs that started this helper opened these for it alone.
                .map(|fd| unsafe { OwnedFd::from_raw_fd(fd) })
                .collect()
        })
        .unwrap_or_default()
}

/// One accepted connection: check the command, run our own program with it and its data streams,
/// pump its stdio.
async fn serve(
    conn: Connection,
    program: PathBuf,
    mut send: SendStream,
    mut recv: RecvStream,
    sessions: Sessions,
    tcp: TcpSessions,
) -> Result<()> {
    let (token, streams, connections, via, key, words) = read_command(&mut recv).await?;
    validate_data_transport(via, REQUIRE_PQ.load(std::sync::atomic::Ordering::Relaxed))?;
    if matches!(via, VIA_TCP_AES | VIA_TCP_CHACHA) && via != encrypted_tcp_via(conn.alpn()) {
        bail!("the TCP cipher does not match the negotiated helper protocol");
    }
    // words[0] is the program the client named; we run ours.
    let arguments = words.get(1..).unwrap_or_default();
    if !arguments.iter().any(|a| a == "--server") || !arguments.iter().all(|a| allowed(a)) {
        bail!("refused command {words:?}");
    }
    // The server's data streams: it writes to `out` and reads from `input`; we hold the other ends.
    let (mut out_child, mut out_ours, mut in_child, mut in_ours): (Vec<OwnedFd>, Vec<OwnedFd>, Vec<OwnedFd>, Vec<OwnedFd>) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..streams {
        let (read, write) = std::io::pipe()?;
        out_child.push(OwnedFd::from(write));
        out_ours.push(OwnedFd::from(read));
        let (read, write) = std::io::pipe()?;
        in_child.push(OwnedFd::from(read));
        in_ours.push(OwnedFd::from(write));
    }
    let list = |fds: &[OwnedFd]| fds.iter().map(|fd| fd.as_raw_fd().to_string()).collect::<Vec<_>>().join(",");
    let mut command = Command::new(&program);
    command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if streams > 0 {
        command.env("XS_DATA_OUT_FDS", list(&out_child)).env("XS_DATA_IN_FDS", list(&in_child));
        let keep: Vec<RawFd> = out_child.iter().chain(&in_child).map(AsRawFd::as_raw_fd).collect();
        // SAFETY: between fork and exec only fcntl runs, on descriptors this process owns.
        unsafe {
            command.pre_exec(move || {
                for &fd in &keep {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn().with_context(|| format!("starting {}", program.display()))?;
    drop(out_child);
    drop(in_child);
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut side = conn.open_uni().await?;
    side.write_all(&[SIDE]).await?;
    // The data connections the client opened for this transfer, once they have all arrived; without
    // any, the data streams share this connection.
    if via != VIA_QUIC && streams > 0 {
        // One TCP connection per data stream: the client connects them with the transfer's token.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        let sockets = loop {
            let ready = tcp.lock().unwrap().get(&token).is_some_and(|v| v.len() >= streams as usize && v.iter().all(Option::is_some));
            if ready {
                break tcp.lock().unwrap().remove(&token).unwrap();
            }
            if tokio::time::Instant::now() > deadline {
                bail!("only some of the {streams} TCP data connections arrived");
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        if via == VIA_TCP_PLAIN_INSECURE {
            for socket in sockets.iter().take(streams as usize).flatten() {
                check_plain_tcp_peer(socket.peer_addr()?)?;
            }
            eprintln!("{PLAIN_TCP_WARNING}");
        }
        let key = tcp_key(via, &key);
        for (index, ((socket, out), input)) in sockets.into_iter().zip(out_ours.drain(..)).zip(in_ours.drain(..)).enumerate() {
            tcp_streams(socket.unwrap(), out, input, key.clone(), 1, index as u8);
        }
    }
    let mut data_conns = vec![conn.clone()];
    if connections > 0 {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if sessions.lock().unwrap().get(&token).is_some_and(|c| c.len() >= connections as usize) {
                data_conns = sessions.lock().unwrap().remove(&token).unwrap();
                break;
            }
            if tokio::time::Instant::now() > deadline {
                bail!("only some of the {connections} data connections arrived");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    let sinks: Sinks = std::sync::Arc::new(std::sync::Mutex::new(in_ours.into_iter().map(Some).collect()));
    for data_conn in &data_conns {
        tokio::spawn(accept_streams(data_conn.clone(), sinks.clone(), None));
    }
    for (index, fd) in out_ours.into_iter().enumerate() {
        tokio::spawn(send_data(data_conns[index % data_conns.len()].clone(), index as u32, fd));
    }

    let input = tokio::spawn(async move {
        let _ = pump(recv, &mut stdin).await;
        let _ = stdin.shutdown().await;
    });
    let output = tokio::spawn(async move {
        let copied = pump(stdout, &mut send).await;
        let _ = send.finish();
        copied
    });
    let mut buffer = vec![0; 64 << 10];
    loop {
        let n = stderr.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        message(&mut side, STDERR, &buffer[..n]).await?;
    }
    let status = child.wait().await?;
    output.await??;
    input.abort();
    let code = status.code().unwrap_or(1) as u32;
    message(&mut side, EXIT, &code.to_le_bytes()).await?;
    side.finish()?;
    // The client closes once it has read everything; wait for that rather than cutting it off.
    conn.closed().await;
    Ok(())
}

async fn listen(allowed: HashSet<EndpointId>, any: bool, program: PathBuf, port: Option<u16>, tcp_port: Option<u16>) -> Result<()> {
    let endpoint = make_endpoint(helper_alpns(xs_wire::hardware::has_aes()), port).await?;
    let sessions: Sessions = Default::default();
    let tcp: TcpSessions = Default::default();
    if let Some(tcp_port) = tcp_port {
        // TCP data connections: each opens with a transfer's token and its stream index. A token is
        // 128 random bits the client sent only inside the QUIC connection, so nobody else holds one.
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", tcp_port)).await.context("binding the TCP data port")?;
        let tcp = tcp.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let tcp = tcp.clone();
                tokio::spawn(async move {
                    let mut hello = [0u8; 17];
                    let read = tokio::time::timeout(std::time::Duration::from_secs(10), socket.read_exact(&mut hello)).await;
                    if !matches!(read, Ok(Ok(_))) {
                        return;
                    }
                    let token: [u8; 16] = hello[..16].try_into().unwrap();
                    let index = hello[16] as usize;
                    if index >= MAX_STREAMS as usize {
                        return;
                    }
                    let mut map = tcp.lock().unwrap();
                    let slots = map.entry(token).or_default();
                    if slots.len() <= index {
                        slots.resize_with(index + 1, || None);
                    }
                    slots[index] = Some(socket);
                });
            }
        });
    }
    endpoint.online().await;
    eprintln!("xs-helper listening as {}", endpoint.id());
    while let Some(incoming) = endpoint.accept().await {
        let allowed = allowed.clone();
        let program = program.clone();
        let sessions = sessions.clone();
        let tcp = tcp.clone();
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(conn) => conn,
                Err(error) => return eprintln!("incoming connection failed: {error:#}"),
            };
            let peer = conn.remote_id();
            if !any && !allowed.contains(&peer) {
                eprintln!("refused {peer}: not in --allow");
                conn.close(1u32.into(), b"not allowed");
                return;
            }
            let opened = async {
                let (send, mut recv) = conn.accept_bi().await?;
                let kind = recv.read_u8().await?;
                anyhow::Ok((send, recv, kind))
            };
            let (send, mut recv, kind) = match opened.await {
                Ok(opened) => opened,
                Err(error) => return eprintln!("connection from {} failed: {error:#}", peer.fmt_short()),
            };
            if kind == DATA_CONN {
                let mut token = [0u8; 16];
                if recv.read_exact(&mut token).await.is_ok() {
                    sessions.lock().unwrap().entry(token).or_default().push(conn);
                }
                return;
            }
            eprintln!("transfer from {}", peer.fmt_short());
            if let Err(error) = serve(conn, program, send, recv, sessions, tcp).await {
                eprintln!("transfer from {} failed: {error:#}", peer.fmt_short());
            }
        });
    }
    Ok(())
}

fn library(config: Option<PathBuf>) -> Result<xs_access::server::Config> {
    let path = match config {
        Some(path) => path,
        None => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".config/xs/serve.toml"),
    };
    xs_access::server::Config::read(&path).map_err(|why| anyhow!(why))
}

/// Show a code for `roots`, and wait until a device used it.
async fn pair(config: Option<PathBuf>, roots: &[String]) -> Result<()> {
    use qrcode::render::unicode::Dense1x2;
    let config = library(config)?;
    let invitation = config.invite(secret_key()?.public(), roots).map_err(|why| anyhow!(why))?;
    let text = invitation.to_string();
    let picture = qrcode::QrCode::new(&text)?.render::<Dense1x2>().build();
    // Black on white whatever the terminal's colours, or a camera may not read it.
    let color = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let (on, off) = if color { ("\x1b[38;5;16;48;5;231m", "\x1b[0m") } else { ("", "") };
    for line in picture.lines() {
        println!("{on}{line}{off}");
    }
    println!("\n{text}\n\nScan or enter this on the device within 10 minutes. It lets one device read {}.", roots.join(", "));
    println!("xs-helper serve must be running here. Ctrl-C takes the code back.");
    let end = tokio::time::Instant::now() + xs_access::pairing::VALID;
    let used = async {
        while config.is_waiting(&invitation) {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    };
    tokio::select! {
        () = used => {}
        _ = tokio::signal::ctrl_c() => {
            config.withdraw(&invitation);
            bail!("the code was taken back");
        }
    }
    if tokio::time::Instant::now() >= end {
        config.withdraw(&invitation);
        bail!("no device used the code in time");
    }
    println!("The code was used. paired.toml beside serve.toml lists the devices.");
    Ok(())
}

/// Offer the folders in `config` to media players until stopped.
async fn serve_library(config: Option<PathBuf>, port: Option<u16>, announce: bool) -> Result<()> {
    let config = library(config)?;
    let endpoint = make_endpoint(vec![xs_access::ALPN.to_vec()], port).await?;
    let (roots, clients) = config.offers();
    eprintln!("xs-helper offers {} to {} known devices as {}", roots.join(", "), clients.len(), endpoint.id());
    let say = |text| eprintln!("xs-helper: {text}");
    let port = endpoint.bound_sockets().iter().find(|socket| socket.is_ipv4()).map(|socket| socket.port());
    let _announced = port.filter(|_| announce).and_then(|port| {
        let announced = xs_helper::lan::announce(&xs_helper::lan::computer_name(), endpoint.id(), port, false);
        announced.map_err(|why| say(format!("devices on this network will not find the server by themselves: {why}"))).ok()
    });
    tokio::select! {
        () = xs_access::server::serve(&endpoint, config.into(), say) => {}
        _ = tokio::signal::ctrl_c() => endpoint.close().await,
    }
    Ok(())
}

/// With XS_HELPER_VERBOSE: the path the connection uses (direct, or through a relay) whenever it changes,
/// so a slow transfer can be told apart from one that never got past the relay.
async fn report_paths(conn: Connection) {
    let mut last = String::new();
    while conn.close_reason().is_none() {
        let now = conn
            .paths()
            .iter()
            .find(|p| p.is_selected())
            .map(|p| format!("{} {:?} rtt {:?}", if p.is_relay() { "relay" } else { "direct" }, p.remote_addr(), p.rtt()))
            .unwrap_or_default();
        if !now.is_empty() && now.split(" rtt").next() != last.split(" rtt").next() {
            eprintln!("xs-helper: path {now}");
            last = now;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// With XS_HELPER_VERBOSE, at the end: each connection's selected path as QUIC saw it, to tell a CPU
/// limit (few packets per system call, full-sized packets, no losses) from a congestion one.
fn report_stats(label: &str, conn: &Connection) {
    for path in conn.paths().iter().filter(|p| p.is_selected()) {
        let s = path.stats();
        let per_packet = if s.sent_packets > 0 { s.sent_bytes / s.sent_packets } else { 0 };
        let tx_batch = if s.udp_tx.ios > 0 { s.udp_tx.datagrams as f64 / s.udp_tx.ios as f64 } else { 0.0 };
        let rx_batch = if s.udp_rx.ios > 0 { s.udp_rx.datagrams as f64 / s.udp_rx.ios as f64 } else { 0.0 };
        eprintln!(
            "xs-helper: {label}: rtt {:?} cwnd {} congestion events {} lost {}/{} packets, {} B a packet, \
             tx {} datagrams in {} calls ({tx_batch:.1} each), rx {} in {} ({rx_batch:.1} each)",
            s.rtt, s.cwnd, s.congestion_events, s.lost_packets, s.sent_packets, per_packet,
            s.udp_tx.datagrams, s.udp_tx.ios, s.udp_rx.datagrams, s.udp_rx.ios
        );
    }
}

/// The remote-shell side: dial the peer, send xs's command, be its stdin and stdout, and carry its
/// data streams if it handed us any.
async fn connect(peer: EndpointId, command: Vec<String>) -> Result<i32> {
    let send_fds = inherited_fds("XS_HELPER_SEND_FDS");
    let recv_fds = inherited_fds("XS_HELPER_RECV_FDS");
    let streams = if !send_fds.is_empty() && send_fds.len() == recv_fds.len() { send_fds.len() as u32 } else { 0 };
    // For plain TCP, require an explicit IP:PORT and check it before any network activity.
    let via = data_transport(std::env::var("XS_HELPER_TCP").ok().as_deref(), streams)?;
    let require_pq = REQUIRE_PQ.load(std::sync::atomic::Ordering::Relaxed);
    validate_data_transport(via, require_pq)?;
    let tcp_addr = if via == VIA_QUIC {
        None
    } else {
        let addr = std::env::var("XS_HELPER_TCP_ADDR").context("XS_HELPER_TCP needs XS_HELPER_TCP_ADDR=IP:PORT")?;
        if via == VIA_TCP_PLAIN_INSECURE {
            check_plain_tcp_peer(addr.parse().context("plain-insecure needs XS_HELPER_TCP_ADDR=IP:PORT")?)?;
            eprintln!("{PLAIN_TCP_WARNING}");
        }
        Some(addr)
    };
    let endpoint = make_endpoint(vec![], None).await?;
    // XS_HELPER_PEER_ADDR: addresses the peer is known to listen on (its `listen --port`), tried at once.
    let mut addr = EndpointAddr::from(peer);
    for known in std::env::var("XS_HELPER_PEER_ADDR").unwrap_or_default().split(',').filter(|a| !a.is_empty()) {
        addr = addr.with_ip_addr(known.trim().parse().context("XS_HELPER_PEER_ADDR takes IP:PORT")?);
    }
    let connect_error = |error| {
        let requirement = if require_pq { " (X25519MLKEM768 required)" } else { "" };
        anyhow!("connecting to {peer}{requirement}: {error}")
    };
    let alpns = helper_alpns(xs_wire::hardware::has_aes());
    let conn = dial(&endpoint, addr.clone(), &alpns).await.map_err(connect_error)?;
    let via = if via == VIA_TCP_AES { encrypted_tcp_via(conn.alpn()) } else { via };
    report_key_exchange(&conn);
    if std::env::var_os("XS_HELPER_VERBOSE").is_some() {
        tokio::spawn(report_paths(conn.clone()));
    }
    // XS_HELPER_CONNECTIONS=K: the data streams spread over K more connections, each from an endpoint
    // (a UDP socket) of its own, so their packets are handled on several threads, not one.
    let connections = if streams > 0 {
        std::env::var("XS_HELPER_CONNECTIONS").ok().and_then(|k| k.parse::<u32>().ok()).unwrap_or(0).min(MAX_CONNECTIONS)
    } else {
        0
    };
    let mut token = [0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut token)?;
    let mut key = [0u8; 32];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut key)?;
    let mut extra = Vec::new();
    for _ in 0..connections {
        let data_endpoint = make_endpoint(vec![], None).await?;
        let data_conn = dial(&data_endpoint, addr.clone(), &alpns).await.map_err(connect_error)?;
        let (mut hello, _) = data_conn.open_bi().await?;
        hello.write_all(&[DATA_CONN]).await?;
        hello.write_all(&token).await?;
        extra.push((data_endpoint, data_conn));
    }
    let data_conns: Vec<Connection> =
        if extra.is_empty() { vec![conn.clone()] } else { extra.iter().map(|(_, c)| c.clone()).collect() };
    let (mut send, recv) = conn.open_bi().await?;
    write_command(&mut send, &token, streams, connections, via, &key, &command).await?;
    let mut send_fds = send_fds;
    let mut recv_fds = recv_fds;
    if let Some(tcp_addr) = tcp_addr {
        let sealing = tcp_key(via, &key);
        for (index, (out, input)) in send_fds.drain(..).zip(recv_fds.drain(..)).enumerate() {
            let mut socket =
                tokio::net::TcpStream::connect(&tcp_addr).await.with_context(|| format!("connecting to {tcp_addr}"))?;
            if via == VIA_TCP_PLAIN_INSECURE {
                check_plain_tcp_peer(socket.peer_addr()?)?;
            }
            socket.write_all(&token).await?;
            socket.write_all(&[index as u8]).await?;
            tcp_streams(socket, out, input, sealing.clone(), 0, index as u8);
        }
    }
    let (side_tx, side_rx) = tokio::sync::oneshot::channel();
    let sinks: Sinks =
        std::sync::Arc::new(std::sync::Mutex::new(if streams > 0 { recv_fds.into_iter().map(Some).collect() } else { Vec::new() }));
    tokio::spawn(accept_streams(conn.clone(), sinks.clone(), Some(side_tx)));
    for (_, data_conn) in &extra {
        tokio::spawn(accept_streams(data_conn.clone(), sinks.clone(), None));
    }
    if streams > 0 {
        for (index, fd) in send_fds.into_iter().enumerate() {
            tokio::spawn(send_data(data_conns[index % data_conns.len()].clone(), index as u32, fd));
        }
    }
    let input = tokio::spawn(async move {
        let _ = pump(tokio::io::stdin(), &mut send).await;
        let _ = send.finish();
    });
    let output = tokio::spawn(async move { pump(recv, &mut tokio::io::stdout()).await });
    let mut side = side_rx.await.map_err(|_| anyhow!("the connection ended before the server's status"))?;
    let mut code = 255;
    let mut stderr = tokio::io::stderr();
    while let Ok(kind) = side.read_u8().await {
        let length = side.read_u32_le().await? as usize;
        let mut data = vec![0; length];
        side.read_exact(&mut data).await?;
        match kind {
            STDERR => stderr.write_all(&data).await?,
            EXIT if data.len() == 4 => code = u32::from_le_bytes(data.try_into().unwrap()) as i32,
            _ => bail!("unknown message {kind}"),
        }
    }
    output.await??;
    input.abort();
    if std::env::var_os("XS_HELPER_VERBOSE").is_some() {
        report_stats("control", &conn);
        for (index, (_, data_conn)) in extra.iter().enumerate() {
            report_stats(&format!("data connection {index}"), data_conn);
        }
    }
    conn.close(0u32.into(), b"done");
    for (data_endpoint, data_conn) in extra {
        data_conn.close(0u32.into(), b"done");
        data_endpoint.close().await;
    }
    endpoint.close().await;
    Ok(code)
}

fn usage() -> ! {
    eprintln!(
        "usage: xs-helper id\n       xs-helper listen (--allow ID ... | --allow-any) [--program PATH] [--port N] [--tcp-port N] [--require-pq]\n       \
         xs-helper connect ID PROGRAM --server   (as xs's -e 'xs-helper connect')\n       \
         xs-helper serve [--config FILE] [--port N] [--no-announce] [--require-pq]   (folders for media players, from ~/.config/xs/serve.toml)\n       \
         xs-helper pair ROOT... [--config FILE]   (a code that lets one device in)\n       \
         xs-helper find   (servers of folders on this network)"
    );
    std::process::exit(2);
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("supports-require-pq") if args.len() == 1 => println!("X25519MLKEM768"),
        Some("id") => println!("{}", secret_key()?.public()),
        Some("listen") => {
            let (mut allowed, mut any, mut program, mut port, mut tcp_port) =
                (HashSet::new(), false, PathBuf::from("xs"), None, None);
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--allow" => {
                        let id = rest.next().unwrap_or_else(|| usage());
                        allowed.insert(id.parse::<EndpointId>().context("--allow takes an ID")?);
                    }
                    "--allow-any" => any = true,
                    "--require-pq" => REQUIRE_PQ.store(true, std::sync::atomic::Ordering::Relaxed),
                    "--program" => program = PathBuf::from(rest.next().unwrap_or_else(|| usage())),
                    "--port" => port = Some(rest.next().unwrap_or_else(|| usage()).parse().context("--port takes a number")?),
                    "--tcp-port" => {
                        tcp_port = Some(rest.next().unwrap_or_else(|| usage()).parse().context("--tcp-port takes a number")?)
                    }
                    _ => usage(),
                }
            }
            if allowed.is_empty() && !any {
                usage();
            }
            listen(allowed, any, program, port, tcp_port).await?;
        }
        Some("serve") => {
            let (mut config, mut port, mut announce) = (None, None, true);
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--no-announce" => announce = false,
                    "--config" => config = Some(PathBuf::from(rest.next().unwrap_or_else(|| usage()))),
                    "--port" => port = Some(rest.next().unwrap_or_else(|| usage()).parse().context("--port takes a number")?),
                    "--require-pq" => REQUIRE_PQ.store(true, std::sync::atomic::Ordering::Relaxed),
                    _ => usage(),
                }
            }
            serve_library(config, port, announce).await?;
        }
        Some("pair") => {
            let (mut config, mut roots) = (None, Vec::new());
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--config" => config = Some(PathBuf::from(rest.next().unwrap_or_else(|| usage()))),
                    root if !root.starts_with('-') => roots.push(root.to_string()),
                    _ => usage(),
                }
            }
            if roots.is_empty() {
                usage();
            }
            pair(config, &roots).await?;
        }
        Some("find") if args.len() == 1 => {
            let found = tokio::task::spawn_blocking(|| xs_helper::lan::find(std::time::Duration::from_secs(2), false)).await??;
            if found.is_empty() {
                bail!("no server answered on this network");
            }
            for (name, server) in found {
                println!("{name}\t{}", server.id);
            }
        }
        Some("connect") if args.len() >= 3 => {
            if std::env::var("XS_HELPER_REQUIRE_PQ").is_ok_and(|value| !value.is_empty() && value != "0") {
                REQUIRE_PQ.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            let peer: EndpointId = args[1].parse().context("the host must be the peer's xs-helper ID")?;
            let code = connect(peer, args[2..].to_vec()).await?;
            std::process::exit(code);
        }
        _ => usage(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Two endpoints on loopback, no relay: the key exchange their handshake agrees on.
    use std::sync::Arc;

    use iroh::endpoint::presets;
    use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
    use rustls::NamedGroup;

    use super::{
        check_plain_tcp_peer, data_transport, dial, encrypted_tcp_via, helper_alpns, key_exchange,
        validate_data_transport, KeyExchange, ALPN_LEGACY, VIA_QUIC, VIA_TCP_AES, VIA_TCP_CHACHA, VIA_TCP_PLAIN_INSECURE,
    };
    use xs_helper::{crypto_provider, hybrid_only_provider};

    const TEST_ALPN: &[u8] = b"xs-helper-test";

    #[test]
    fn cleartext_tcp_requires_an_explicit_mode_and_a_private_peer() {
        assert!(data_transport(Some("plain"), 1).unwrap_err().to_string().contains("plain-insecure"));
        assert_eq!(data_transport(None, 1).unwrap(), VIA_QUIC);
        assert_eq!(data_transport(Some("plain-insecure"), 0).unwrap(), VIA_QUIC);
        assert_eq!(data_transport(Some("plain-insecure"), 1).unwrap(), VIA_TCP_PLAIN_INSECURE);
        assert!(validate_data_transport(VIA_TCP_PLAIN_INSECURE, false).is_ok());
        assert!(validate_data_transport(VIA_TCP_PLAIN_INSECURE, true).is_err());
        assert!(validate_data_transport(VIA_TCP_AES, true).is_ok());
        assert!(validate_data_transport(255, false).is_err());

        for addr in [
            "10.0.0.2:9",
            "172.31.255.255:9",
            "192.168.0.2:9",
            "127.0.0.1:9",
            "[::1]:9",
            "[fd00::2]:9",
            "[::ffff:192.168.0.2]:9",
        ] {
            assert!(check_plain_tcp_peer(addr.parse().unwrap()).is_ok(), "{addr}");
        }
        for addr in [
            "172.32.0.1:9",
            "100.64.0.1:9",
            "198.51.100.2:9",
            "0.0.0.0:9",
            "[2001:db8::2]:9",
            "[::ffff:198.51.100.2]:9",
        ] {
            assert!(check_plain_tcp_peer(addr.parse().unwrap()).is_err(), "{addr}");
        }
    }

    /// What an older helper (or another iroh program) on ring offers: X25519 alone.
    fn classical() -> Arc<rustls::crypto::CryptoProvider> {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519];
        Arc::new(provider)
    }

    async fn endpoint(provider: Arc<rustls::crypto::CryptoProvider>, require: bool) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .crypto_provider(provider)
            .hooks(KeyExchange { require })
            .relay_mode(RelayMode::Disabled)
            .secret_key(SecretKey::generate())
            .alpns(vec![TEST_ALPN.to_vec()])
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap()
    }

    /// Connect `client` to `server`: the client's connection or error, and the server's.
    async fn pair(
        client: &Endpoint,
        server: &Endpoint,
    ) -> (anyhow::Result<iroh::endpoint::Connection>, anyhow::Result<iroh::endpoint::Connection>) {
        let accepting = async {
            let incoming = server.accept().await.ok_or_else(|| anyhow::anyhow!("endpoint closed"))?;
            anyhow::Ok(incoming.await?)
        };
        let connecting = async { anyhow::Ok(client.connect(peer_address(server), TEST_ALPN).await?) };
        let (client_side, server_side) =
            tokio::time::timeout(std::time::Duration::from_secs(20), async { tokio::join!(connecting, accepting) })
                .await
                .expect("the handshake neither finished nor failed");
        (client_side, server_side)
    }

    fn peer_address(server: &Endpoint) -> EndpointAddr {
        server.bound_sockets().into_iter().fold(EndpointAddr::from(server.id()), EndpointAddr::with_ip_addr)
    }

    async fn handshake_rejected(client: &Endpoint, server: &Endpoint) {
        // QUIC can reject a TLS offer before iroh can yield it from accept().
        let accepting = async {
            let incoming = server.accept().await.expect("server must stay open");
            assert!(incoming.await.is_err(), "the listener accepted the incompatible handshake");
        };
        let connecting = async {
            let error = match client.connect(peer_address(server), TEST_ALPN).await {
                Ok(_) => panic!("the client completed the incompatible handshake"),
                Err(error) => error,
            };
            assert!(error.to_string().contains("crypto"), "unexpected connection failure: {error}");
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::select! {
                () = accepting => {}
                () = connecting => {}
            }
        })
        .await
        .expect("the handshake was not rejected");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn encrypted_tcp_negotiates_the_cipher_from_both_helpers() {
        let client = endpoint(crypto_provider(), false).await;
        let server = endpoint(crypto_provider(), false).await;
        for (client_aes, server_alpns, expected) in [
            (true, helper_alpns(true), VIA_TCP_AES),
            (true, helper_alpns(false), VIA_TCP_CHACHA),
            (false, helper_alpns(true), VIA_TCP_CHACHA),
            (false, vec![ALPN_LEGACY.to_vec()], VIA_TCP_AES),
        ] {
            server.set_alpns(server_alpns);
            let client_alpns = helper_alpns(client_aes);
            let connecting = dial(&client, peer_address(&server), &client_alpns);
            let accepting = async { server.accept().await.unwrap().await.unwrap() };
            let (client_conn, server_conn) = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                async { tokio::join!(connecting, accepting) },
            )
            .await
            .expect("the helper negotiation completed");
            let client_conn = client_conn.unwrap();
            assert_eq!(client_conn.alpn(), server_conn.alpn());
            assert_eq!(encrypted_tcp_via(client_conn.alpn()), expected);
        }
    }

    #[test]
    fn post_quantum_groups_come_first() {
        let provider = crypto_provider();
        assert_eq!(provider.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
        assert!(provider.kx_groups.iter().any(|group| group.name() == NamedGroup::X25519), "X25519 stays, for older peers");
        let strict = hybrid_only_provider();
        assert_eq!(strict.kx_groups.iter().map(|group| group.name()).collect::<Vec<_>>(), [NamedGroup::X25519MLKEM768]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_helpers_agree_on_x25519mlkem768() {
        let strict = endpoint(hybrid_only_provider(), true).await;
        let compatible = endpoint(crypto_provider(), false).await;
        for (client, server) in [(&strict, &compatible), (&compatible, &strict)] {
            let (client_side, server_side) = pair(client, server).await;
            assert_eq!(key_exchange(&client_side.unwrap()), Some(NamedGroup::X25519MLKEM768));
            assert_eq!(key_exchange(&server_side.unwrap()), Some(NamedGroup::X25519MLKEM768));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_older_peer_gets_x25519_unless_post_quantum_is_required() {
        let (client, server) = (endpoint(crypto_provider(), false).await, endpoint(classical(), false).await);
        let (client_side, _server_side) = pair(&client, &server).await;
        assert_eq!(key_exchange(&client_side.unwrap()), Some(NamedGroup::X25519));

        let strict = endpoint(hybrid_only_provider(), true).await;
        handshake_rejected(&strict, &server).await;
        handshake_rejected(&server, &strict).await;
    }
}
