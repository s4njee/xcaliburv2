//! `xxbackup serve` on another computer that is reached by its ID, through routers and without ssh (XS-3).
//!
//! xs has the endpoint, the key of this computer and the list of who may connect. What goes through is
//! the protocol of [`crate::serve`]. An address with a host uses no service of others: no lookup and no relay.

use crate::serve::{Connection, ServeOptions, serve};
use crate::ssh::Target;
use iroh::endpoint::{Connection as Link, ConnectionError, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::runtime::{Handle, Runtime};
use xs_helper::session::{Allow, Listener, NOT_ALLOWED, dial, secret_key};

const ALPN: &[u8] = b"xxbackup-serve/1";
const SCHEME: &str = "iroh://";
/// Names the file with the key of this computer.
pub const KEY_VARIABLE: &str = "XXB_COMPUTER_KEY";
/// Looking up the ID and finding a way through can take a while, but not forever.
const PATIENCE: Duration = Duration::from_secs(60);
const BUFFER: usize = 256 << 10;

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{error:#}"))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

/// The key that makes this computer's ID: `XXB_COMPUTER_KEY`, or a file with the other settings.
fn key_file() -> io::Result<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(file) = set(KEY_VARIABLE) {
        return Ok(file.into());
    }
    let folder = if rustix::process::geteuid().is_root() {
        PathBuf::from("/etc")
    } else if let Some(folder) = set("XDG_CONFIG_HOME") {
        folder.into()
    } else {
        let home = set("HOME").ok_or_else(|| invalid(format!("set HOME or {KEY_VARIABLE}")))?;
        Path::new(&home).join(".config")
    };
    Ok(folder.join("xxbackup/computer.key"))
}

/// By which other computers know this one. The first call makes its key.
pub fn computer_id() -> io::Result<String> {
    let key = secret_key(&key_file()?).map_err(other)?;
    Ok(key.public().to_string())
}

fn id(text: &str) -> io::Result<EndpointId> {
    text.parse().map_err(|_| {
        invalid(format!(
            "`{text}` is no ID of a computer. `xxbackup serve --id` prints it there"
        ))
    })
}

fn runtime() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let made = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("xb-iroh")
        .enable_all()
        .build()?;
    Ok(RUNTIME.get_or_init(|| made))
}

async fn endpoint(alone: bool, port: u16) -> io::Result<Endpoint> {
    let key = secret_key(&key_file()?).map_err(other)?;
    let builder = xs_helper::endpoint_builder(key, vec![ALPN.to_vec()], alone);
    let builder = match port {
        0 => builder,
        port => builder
            .bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
            .map_err(other)?,
    };
    builder.bind().await.map_err(other)
}

/// One direction of a stream, for threads that wait.
struct Waiting<T> {
    runtime: Handle,
    stream: T,
    /// Closes when both directions are gone.
    connection: Link,
}

impl<T> Waiting<T> {
    fn failed(&self, error: impl std::fmt::Display) -> io::Error {
        closed(self.connection.close_reason().as_ref(), error)
    }
}

/// Why nothing more comes or goes. The refusal of a server can arrive at any moment.
fn closed(reason: Option<&ConnectionError>, error: impl std::fmt::Display) -> io::Error {
    match reason {
        Some(ConnectionError::ApplicationClosed(close))
            if close.error_code == NOT_ALLOWED.into() =>
        {
            let me = computer_id().unwrap_or_default();
            io::Error::new(
                ErrorKind::ConnectionRefused,
                format!("the server does not know this computer. Add `--allow {me}` there"),
            )
        }
        _ => io::Error::new(ErrorKind::ConnectionAborted, error.to_string()),
    }
}

impl Read for Waiting<RecvStream> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.runtime.block_on(self.stream.read(buffer));
        read.map(|read| read.unwrap_or(0))
            .map_err(|error| self.failed(error))
    }
}

impl Write for Waiting<SendStream> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.runtime.block_on(self.stream.write(data));
        written.map_err(|error| self.failed(error))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How to reach the server of `iroh://ID/PATH`, or `iroh://ID@HOST:PORT/PATH`, and the path there.
pub(crate) fn connector(
    address: &str,
) -> io::Result<(
    String,
    impl Fn() -> io::Result<Connection> + Send + Sync + 'static,
)> {
    let target = Target::parse(SCHEME, address)?;
    let (peer, host) = match (target.user, target.port) {
        (Some(user), Some(port)) => (id(&user)?, Some((target.host, port))),
        (Some(_), None) => return Err(invalid("an address with a host needs its port")),
        (None, Some(_)) => {
            return Err(invalid("a port needs a host: iroh://ID@HOST:PORT/PATH"));
        }
        (None, None) => (id(&target.host)?, None),
    };
    // It stays for the next connection.
    let own: OnceLock<Endpoint> = OnceLock::new();
    let connect = move || {
        let runtime = runtime()?;
        let own = match own.get() {
            Some(own) => own.clone(),
            None => {
                let made = runtime.block_on(endpoint(host.is_some(), 0))?;
                own.get_or_init(|| made).clone()
            }
        };
        let mut to = EndpointAddr::from(peer);
        if let Some((name, port)) = &host {
            for address in (name.as_str(), *port).to_socket_addrs()? {
                to = to.with_ip_addr(address);
            }
        }
        let (connection, output, input) = runtime.block_on(async {
            let connecting = async {
                let alpns = [ALPN.to_vec()];
                let connection = dial(&own, to, &alpns).await.map_err(|error| {
                    let reason = error.chain().find_map(|cause| cause.downcast_ref());
                    closed(reason, format!("{error:#}"))
                })?;
                let (output, input) = connection
                    .open_bi()
                    .await
                    .map_err(|error| closed(Some(&error), &error))?;
                io::Result::Ok((connection, output, input))
            };
            tokio::time::timeout(PATIENCE, connecting)
                .await
                .map_err(|_| io::Error::new(ErrorKind::TimedOut, "the server cannot be reached"))?
        })?;
        Ok(Connection {
            input: Box::new(BufReader::with_capacity(
                BUFFER,
                Waiting {
                    runtime: runtime.handle().clone(),
                    stream: input,
                    connection: connection.clone(),
                },
            )),
            output: Box::new(BufWriter::with_capacity(
                BUFFER,
                Waiting {
                    runtime: runtime.handle().clone(),
                    stream: output,
                    connection,
                },
            )),
            process: None,
        })
    };
    Ok((target.root, connect))
}

/// Who may connect to a server, and where it listens.
#[derive(Clone, Debug, Default)]
pub struct ListenOptions {
    /// The IDs of the computers that may connect.
    pub allow: Vec<String>,
    /// The UDP port, or any.
    pub port: u16,
    /// Use no lookup and no relay of others. Clients need the host and port then.
    pub alone: bool,
}

/// Serve the computers in the list until the process ends. `say` gets the ID of this computer first
/// and then what happens, a line at a time.
pub fn listen(
    listening: &ListenOptions,
    options: &ServeOptions,
    say: impl Fn(&str) + Send + Sync + 'static,
) -> io::Result<()> {
    let known = listening.allow.iter().map(|text| id(text));
    let known: std::collections::HashSet<_> = known.collect::<io::Result<_>>()?;
    if known.is_empty() {
        return Err(invalid("name at least one computer that may connect"));
    }
    let say = Arc::new(say);
    let options = Arc::new(options.clone());
    let runtime = runtime()?;
    runtime.block_on(async {
        let endpoint = endpoint(listening.alone, listening.port).await?;
        say(&format!("This computer is {}", endpoint.id()));
        for socket in endpoint.bound_sockets() {
            say(&format!("Listening on UDP {socket}"));
        }
        let listener = Listener::new(endpoint, Allow::Only(known));
        while let Some(arrival) = listener.next().await {
            let (say, options) = (Arc::clone(&say), Arc::clone(&options));
            tokio::spawn(async move {
                let connection = match arrival.admit().await {
                    Ok(connection) => connection,
                    Err(refused) => return say(&refused.to_string()),
                };
                let peer = connection.remote_id();
                let Ok((output, input)) = connection.accept_bi().await else {
                    return;
                };
                say(&format!("{peer} is connected"));
                let handle = Handle::current();
                let stream = connection.clone();
                let served = tokio::task::spawn_blocking(move || {
                    let input = Waiting {
                        runtime: handle.clone(),
                        stream: input,
                        connection: stream.clone(),
                    };
                    let mut output = Waiting {
                        runtime: handle,
                        stream: output,
                        connection: stream,
                    };
                    let served = serve(
                        BufReader::with_capacity(BUFFER, input),
                        BufWriter::with_capacity(BUFFER, &mut output),
                        &options,
                    );
                    let _ = output.stream.finish();
                    served
                });
                let served = served.await;
                // The client closes it once it has read the end.
                let _ = tokio::time::timeout(Duration::from_secs(10), connection.closed()).await;
                match served {
                    Ok(Ok(())) => say(&format!("{peer} is done")),
                    Ok(Err(error)) => say(&format!("{peer} is gone: {error}")),
                    Err(_) => say(&format!("{peer} is gone: the server made a mistake")),
                }
            });
        }
        Ok(())
    })
}
