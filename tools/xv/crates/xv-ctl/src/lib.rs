//! The local control channel of a running `xv server` (XV-302).
//!
//! One JSON-line request per connection. Server events keep the connection open for multiple
//! status replies. On Unix the server listens on
//! `control.sock` in its own data directory, which is mode 0700, and the socket is 0600, so only
//! the same user can connect. On Windows it listens on a loopback TCP port and writes the port and a
//! random token to `control.json` in the same per-user directory; a client must send the token
//! first. Either way, reaching the channel requires reading this user's private files.

pub mod shortcuts;
pub mod viewer;

use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Status,
    Events,
    Pause {
        seconds: u64,
    },
    Resume,
    /// Answer the waiting pairing request with the PIN the viewer shows.
    Pair {
        pin: String,
        guest: bool,
    },
    /// Answer the pairing request that the user has seen.
    PairPending {
        pin: viewer::Pin,
        fingerprint: String,
        guest: bool,
    },
    /// Refuse the waiting pairing request.
    Refuse,
    RefusePending {
        fingerprint: String,
    },
    /// Make a PIN that lets one guest watch for this long.
    Invite {
        seconds: u64,
    },
    /// Withdraw the invitation and end its guest's session.
    CancelInvite,
    Devices,
    /// Allow (or deny) permissions for a paired device, by id prefix or name.
    Grant {
        device: String,
        permissions: Vec<String>,
        allow: bool,
    },
    /// Forget a device and end its session.
    Revoke {
        device: String,
    },
    FilesStatus,
    FilesStatusJson,
    FilesCancel {
        id: u64,
        incoming: bool,
    },
    FilesOffer {
        path: PathBuf,
    },
    FilesApprove {
        id: u64,
        directory: PathBuf,
        rename: Option<String>,
    },
    /// End the current session without revoking anything.
    Kick,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // One reply lives at a time.
pub enum Reply {
    Ok { message: String },
    Status(ServerStatus),
    KeepAlive,
    Devices { devices: Vec<Device> },
    Files { transfers: Vec<LocalFileTransfer> },
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalFileTransfer {
    pub id: String,
    pub name: String,
    pub incoming: bool,
    pub phase: viewer::FilePhase,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub name: String,
    pub pid: u32,
    pub version: String,
    pub port: u16,
    pub media_port: u16,
    pub fingerprint: String,
    pub pending: Option<PendingPairing>,
    /// The viewer streaming now, if any.
    pub viewer: Option<String>,
    /// For example "1920×1080@60 H.264, with control".
    pub stream: Option<String>,
    /// The selected platform encoder, if the backend reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hardware_encode_profiles: Vec<String>,
    /// The Windows server's token integrity level for local input diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_integrity: Option<u32>,
    /// The last window where Windows blocked remote input because of integrity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_blocked_input_window: Option<String>,
    pub devices: usize,
    /// Milliseconds since a viewer's input was last injected here; a viewer on this machine holds
    /// its own input back while this is recent, so two machines controlling each other cannot
    /// loop (BL-108).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_ms_ago: Option<u64>,
    /// The streaming viewer is this machine's own, and its input is ignored.
    #[serde(default)]
    pub own_viewer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<u64>,
    #[serde(default)]
    pub curtain_available: bool,
    #[serde(default)]
    pub viewers_control: bool,
    #[serde(default)]
    pub watchers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_on_leave: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingPairing {
    pub client_name: String,
    pub fingerprint: String,
    pub waiting_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// The first 8 hex digits of the fingerprint.
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    /// The paired certificate's public key as hex-encoded DER SubjectPublicKeyInfo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Unix seconds.
    pub paired_at: u64,
    /// Granted permission names, such as "view" and "control".
    pub permissions: Vec<String>,
}

/// Why a client could not talk to a server.
#[derive(Debug)]
pub enum CallError {
    /// No server is running for this data directory.
    NotRunning,
    Io(io::Error),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => f.write_str("no xv server is running for this user"),
            Self::Io(e) => write!(f, "cannot talk to the running xv server: {e}"),
        }
    }
}

impl std::error::Error for CallError {}

const TIMEOUT: Duration = Duration::from_secs(5);

/// Sends one request to the server whose data directory is `server_dir`.
pub fn call(server_dir: &Path, request: &Request) -> Result<Reply, CallError> {
    let stream = imp::connect(server_dir)?;
    exchange(stream, request).map_err(CallError::Io)
}

fn exchange<S: io::Read + Write>(mut stream: S, request: &Request) -> io::Result<Reply> {
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    serde_json::from_str(&reply).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Read local status updates until the server or the consumer closes the channel.
pub fn events(
    server_dir: &Path,
    mut update: impl FnMut(ServerStatus) -> io::Result<()>,
) -> Result<(), CallError> {
    let stream = imp::connect(server_dir)?;
    stream.set_read_timeout(None).map_err(CallError::Io)?;
    let mut input = BufReader::new(stream);
    write_reply(input.get_mut(), &Request::Events).map_err(CallError::Io)?;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line).map_err(CallError::Io)? == 0 {
            return Ok(());
        }
        match serde_json::from_str::<Reply>(&line)
            .map_err(io::Error::from)
            .map_err(CallError::Io)?
        {
            Reply::Status(status) => update(status).map_err(CallError::Io)?,
            Reply::KeepAlive => {}
            Reply::Error { message } => return Err(CallError::Io(io::Error::other(message))),
            _ => return Err(CallError::Io(io::Error::other("unexpected server event"))),
        }
    }
}

/// Serves requests until the process exits. `bind` fails with `AddrInUse` when another server
/// already answers on this directory.
pub struct Listener {
    inner: imp::Listener,
}

impl Listener {
    pub fn bind(server_dir: &Path) -> io::Result<Self> {
        Ok(Self {
            inner: imp::Listener::bind(server_dir)?,
        })
    }

    /// Handles each connection on its own thread with `handler`.
    pub fn spawn(
        self,
        handler: impl Fn(Request) -> Reply + Send + Sync + 'static,
    ) -> io::Result<()> {
        self.spawn_with_events(handler, |_| {
            Err(io::Error::other("server events unavailable"))
        })
    }

    pub fn spawn_with_events(
        self,
        handler: impl Fn(Request) -> Reply + Send + Sync + 'static,
        events: impl Fn(&mut dyn Write) -> io::Result<()> + Send + Sync + 'static,
    ) -> io::Result<()> {
        let handler = std::sync::Arc::new(handler);
        let events = std::sync::Arc::new(events);
        std::thread::Builder::new()
            .name("xv-ctl".into())
            .spawn(move || {
                let inner = self.inner;
                loop {
                    let stream = match inner.accept() {
                        Ok(s) => s,
                        Err(e) => {
                            tracing_error(&e);
                            std::thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    };
                    let handler = handler.clone();
                    let events = events.clone();
                    std::thread::spawn(move || {
                        let _ = serve_with_events(stream, |r| handler(r), |out| events(out));
                    });
                }
            })?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        self.inner.path()
    }
}

fn tracing_error(e: &io::Error) {
    eprintln!("xv: control channel: {e}");
}

#[cfg(test)]
fn serve_one<S: io::Read + Write>(stream: S, handler: impl Fn(Request) -> Reply) -> io::Result<()> {
    serve_with_events(stream, handler, |_| {
        Err(io::Error::other("server events unavailable"))
    })
}

fn serve_with_events<S: io::Read + Write>(
    stream: S,
    handler: impl Fn(Request) -> Reply,
    events: impl Fn(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let reply = match serde_json::from_str::<Request>(&line) {
        Ok(Request::Events) => return events(reader.get_mut()),
        Ok(request) => handler(request),
        Err(e) => Reply::Error {
            message: format!("bad request: {e}"),
        },
    };
    write_reply(reader.get_mut(), &reply)
}

/// Write a complete local control record over the authenticated connection.
pub fn write_reply(output: &mut dyn Write, reply: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, reply)?;
    output.write_all(b"\n")?;
    output.flush()
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    /// Longest socket path every Unix takes (macOS allows 104 bytes with the terminating NUL).
    const MAX_SOCKET_PATH: usize = 100;

    /// `control.sock` in the server directory; when that path is too long for a socket, a socket
    /// named by a hash of the directory in `/tmp/xv-UID`, a directory only this user can enter.
    pub fn socket_path(server_dir: &Path) -> PathBuf {
        let path = server_dir.join("control.sock");
        if path.as_os_str().len() < MAX_SOCKET_PATH {
            return path;
        }
        short_dir(server_dir).join(format!(
            "{:016x}.sock",
            fnv1a(path.as_os_str().as_encoded_bytes())
        ))
    }

    fn owner(server_dir: &Path) -> u32 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(server_dir).map_or(0, |m| m.uid())
    }

    fn short_dir(server_dir: &Path) -> PathBuf {
        PathBuf::from(format!("/tmp/xv-{}", owner(server_dir)))
    }

    /// Creates the short socket directory, or checks that an existing one is private and ours.
    fn ensure_short_dir(server_dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let dir = short_dir(server_dir);
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {
                return std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != owner(server_dir) || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not a private directory of this user", dir.display()),
            ));
        }
        Ok(())
    }

    /// FNV-1a: stable across builds, so a newer `xv` finds an older server's socket.
    fn fnv1a(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }

    pub fn connect(server_dir: &Path) -> Result<UnixStream, CallError> {
        let stream = UnixStream::connect(socket_path(server_dir)).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => CallError::NotRunning,
            _ => CallError::Io(e),
        })?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(CallError::Io)?;
        stream
            .set_write_timeout(Some(TIMEOUT))
            .map_err(CallError::Io)?;
        Ok(stream)
    }

    pub struct Listener {
        listener: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        pub fn bind(server_dir: &Path) -> io::Result<Self> {
            let path = socket_path(server_dir);
            if !path.starts_with(server_dir) {
                ensure_short_dir(server_dir)?;
            }
            if path.exists() {
                if UnixStream::connect(&path).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another xv server is listening",
                    ));
                }
                std::fs::remove_file(&path)?;
            }
            let listener = UnixListener::bind(&path)?;
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self { listener, path })
        }

        pub fn accept(&self) -> io::Result<UnixStream> {
            let (stream, _) = self.listener.accept()?;
            // macOS refuses socket options once the peer has closed (EINVAL), as a liveness check
            // from a second `xv server` does; the read that follows sees the close.
            let _ = stream.set_read_timeout(Some(TIMEOUT));
            let _ = stream.set_write_timeout(Some(TIMEOUT));
            Ok(stream)
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(not(unix))]
use tcp as imp;

#[cfg(any(not(unix), test))]
mod tcp {
    use super::*;
    use std::io::Read;
    use std::net::{Ipv4Addr, TcpListener, TcpStream};

    const TOKEN_BYTES: usize = 16;
    const TOKEN_LINE_LEN: usize = TOKEN_BYTES * 2 + 1;

    #[derive(Serialize, Deserialize)]
    struct Endpoint {
        port: u16,
        token: String,
    }

    pub fn endpoint_path(server_dir: &Path) -> PathBuf {
        server_dir.join("control.json")
    }

    fn read_endpoint(server_dir: &Path) -> Option<Endpoint> {
        serde_json::from_slice(&std::fs::read(endpoint_path(server_dir)).ok()?).ok()
    }

    /// A stream that has already sent the token.
    pub fn connect(server_dir: &Path) -> Result<TcpStream, CallError> {
        let endpoint = read_endpoint(server_dir).ok_or(CallError::NotRunning)?;
        let mut stream =
            TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, endpoint.port).into(), TIMEOUT)
                .map_err(|e| match e.kind() {
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut => {
                        CallError::NotRunning
                    }
                    _ => CallError::Io(e),
                })?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(CallError::Io)?;
        stream
            .set_write_timeout(Some(TIMEOUT))
            .map_err(CallError::Io)?;
        stream
            .write_all(format!("{}\n", endpoint.token).as_bytes())
            .map_err(CallError::Io)?;
        Ok(stream)
    }

    pub struct Listener {
        listener: TcpListener,
        token: String,
        path: PathBuf,
    }

    impl Listener {
        pub fn bind(server_dir: &Path) -> io::Result<Self> {
            if connect(server_dir).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another xv server is listening",
                ));
            }
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let mut bytes = [0u8; TOKEN_BYTES];
            getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
            let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let path = endpoint_path(server_dir);
            let tmp = server_dir.join(format!(".control.{}.tmp", std::process::id()));
            std::fs::write(
                &tmp,
                serde_json::to_vec(&Endpoint {
                    port: listener.local_addr()?.port(),
                    token: token.clone(),
                })?,
            )?;
            std::fs::rename(&tmp, &path)?;
            Ok(Self {
                listener,
                token,
                path,
            })
        }

        pub fn accept(&self) -> io::Result<TcpStream> {
            let (mut stream, _) = self.listener.accept()?;
            stream.set_read_timeout(Some(TIMEOUT))?;
            stream.set_write_timeout(Some(TIMEOUT))?;
            // Read only the token line. The request can already be waiting in the same TCP packet.
            let mut line = [0; TOKEN_LINE_LEN];
            stream.read_exact(&mut line)?;
            if line[TOKEN_LINE_LEN - 1] != b'\n'
                || &line[..TOKEN_LINE_LEN - 1] != self.token.as_bytes()
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "control client sent the wrong token",
                ));
            }
            Ok(stream)
        }

        pub fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[cfg(test)]
    #[test]
    fn tcp_authentication_preserves_the_following_request() {
        let directory = tempfile::tempdir().unwrap();
        let listener = Listener::bind(directory.path()).unwrap();
        let endpoint = read_endpoint(directory.path()).unwrap();
        assert!(listener.path().is_file());
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port)).unwrap();
        let message = format!("{}\n{{\"op\":\"status\"}}\n", endpoint.token);
        client.write_all(message.as_bytes()).unwrap();
        let accepted = listener.accept().unwrap();
        serve_one(accepted, |request| {
            assert_eq!(request, Request::Status);
            Reply::Ok {
                message: "ready".into(),
            }
        })
        .unwrap();
        let reply: Reply = serde_json::from_reader(client).unwrap();
        assert_eq!(
            reply,
            Reply::Ok {
                message: "ready".into()
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_and_a_second_listener_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            call(dir.path(), &Request::Status),
            Err(CallError::NotRunning)
        ));
        let listener = Listener::bind(dir.path()).unwrap();
        listener
            .spawn(|r| match r {
                Request::Pair { pin, .. } => Reply::Ok {
                    message: format!("pin {pin}"),
                },
                _ => Reply::Error {
                    message: "no".into(),
                },
            })
            .unwrap();
        let reply = call(
            dir.path(),
            &Request::Pair {
                pin: "1234".into(),
                guest: false,
            },
        )
        .unwrap();
        assert_eq!(
            reply,
            Reply::Ok {
                message: "pin 1234".into()
            }
        );
        let err = Listener::bind(dir.path())
            .err()
            .expect("second listener refused");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_socket_is_replaced_and_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        drop(std::os::unix::net::UnixListener::bind(dir.path().join("control.sock")).unwrap());
        let listener = Listener::bind(dir.path()).unwrap();
        let mode = std::fs::metadata(listener.path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn wire_format_is_tagged_json() {
        let text = serde_json::to_string(&Request::Grant {
            device: "ab12".into(),
            permissions: vec!["control".into()],
            allow: true,
        })
        .unwrap();
        assert_eq!(
            text,
            r#"{"op":"grant","device":"ab12","permissions":["control"],"allow":true}"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn long_server_dirs_get_a_short_private_socket() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("a".repeat(120));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = Listener::bind(&dir).unwrap();
        let path = listener.path().to_path_buf();
        assert!(path.as_os_str().len() < 100, "{}", path.display());
        listener
            .spawn(|_| Reply::Ok {
                message: "stopping".into(),
            })
            .unwrap();
        assert!(matches!(call(&dir, &Request::Stop), Ok(Reply::Ok { .. })));
    }
}
