//! TCP over xsh: `-L`, `-R`, `-D` and `-W`. Every forwarded connection has its own QUIC stream.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional_with_sizes,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::timeout;
use x_link::{Arguments, Connection, Request, Stream};

use crate::status::Activity;

pub(crate) const SERVICE: &str = "forward";
pub(crate) const VERSION: u16 = 1;
/// The daemon opens these to the client, for `-R`.
const BACK: &str = "forward.back";
const CONNECT: Duration = Duration::from_secs(15);
const BUFFER: usize = 128 << 10;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Listen {
    Local { address: Option<String>, port: u16 },
    Remote { port: u16 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Spec {
    pub listen: Listen,
    /// Absent for `-D`, where each connection names its own.
    pub target: Option<Target>,
}

/// Split at colons, with IPv6 addresses in brackets.
fn fields(text: &str) -> Result<Vec<&str>> {
    let mut fields = Vec::new();
    let mut rest = text;
    loop {
        if let Some(inner) = rest.strip_prefix('[') {
            let (address, after) = inner.split_once(']').context("missing ]")?;
            fields.push(address);
            match after.strip_prefix(':') {
                Some(after) => rest = after,
                None if after.is_empty() => return Ok(fields),
                None => bail!("expected : after ]"),
            }
        } else if let Some((field, after)) = rest.split_once(':') {
            fields.push(field);
            rest = after;
        } else {
            fields.push(rest);
            return Ok(fields);
        }
    }
}

fn port(text: &str) -> Result<u16> {
    text.parse()
        .with_context(|| format!("{text:?} is not a port"))
}

impl Target {
    fn new(host: &str, number: &str) -> Result<Self> {
        ensure!(!host.is_empty(), "a forward needs a target host");
        let port = port(number)?;
        ensure!(port != 0, "a forward needs a target port");
        Ok(Self {
            host: host.to_owned(),
            port,
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        match fields(text)?.as_slice() {
            [host, port] => Self::new(host, port),
            _ => bail!("{text:?} is not HOST:PORT"),
        }
    }

    fn request(&self) -> Request {
        request(&["connect", &self.host, &self.port.to_string()])
    }
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.host.contains(':') {
            write!(f, "[{}]:{}", self.host, self.port)
        } else {
            write!(f, "{}:{}", self.host, self.port)
        }
    }
}

impl Spec {
    pub fn local(text: &str) -> Result<Self> {
        let (address, number, target) = match fields(text)?.as_slice() {
            [number, host, to] => (None, *number, Target::new(host, to)?),
            [address, number, host, to] => (Some(*address), *number, Target::new(host, to)?),
            _ => bail!("-L {text}: expected [ADDRESS:]PORT:HOST:PORT"),
        };
        Ok(Self {
            listen: Listen::Local {
                address: address.map(str::to_owned),
                port: port(number)?,
            },
            target: Some(target),
        })
    }

    pub fn dynamic(text: &str) -> Result<Self> {
        let (address, number) = match fields(text)?.as_slice() {
            [number] => (None, *number),
            [address, number] => (Some(*address), *number),
            _ => bail!("-D {text}: expected [ADDRESS:]PORT"),
        };
        Ok(Self {
            listen: Listen::Local {
                address: address.map(str::to_owned),
                port: port(number)?,
            },
            target: None,
        })
    }

    pub fn remote(text: &str) -> Result<Self> {
        let (number, target) = match fields(text)?.as_slice() {
            [number, host, to] => (*number, Target::new(host, to)?),
            [address, number, host, to] => {
                ensure!(
                    matches!(*address, "" | "localhost" | "127.0.0.1" | "::1"),
                    "-R {text}: the far side listens on loopback only"
                );
                (*number, Target::new(host, to)?)
            }
            _ => bail!("-R {text}: expected PORT:HOST:PORT"),
        };
        Ok(Self {
            listen: Listen::Remote {
                port: port(number)?,
            },
            target: Some(target),
        })
    }
}

fn request(words: &[&str]) -> Request {
    Request {
        service: SERVICE.into(),
        version: VERSION,
        args: Arguments {
            argv: words.iter().map(|word| word.as_bytes().to_vec()).collect(),
            ..Default::default()
        },
    }
}

async fn join(
    mut one: impl AsyncRead + AsyncWrite + Unpin,
    mut other: impl AsyncRead + AsyncWrite + Unpin,
) -> Result<()> {
    match copy_bidirectional_with_sizes(&mut one, &mut other, BUFFER, BUFFER).await {
        Err(error)
            if !matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Err(error.into())
        }
        // One side hung up on the other, which is how many protocols end.
        _ => Ok(()),
    }
}

async fn connect(target: &Target) -> Result<TcpStream> {
    let stream = timeout(
        CONNECT,
        TcpStream::connect((target.host.as_str(), target.port)),
    )
    .await
    .context("timed out")
    .and_then(|result| Ok(result?))
    .with_context(|| format!("connect to {target}"))?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Serve one authorized forwarding stream. `note` names what it does for the audit log.
pub(crate) async fn serve(
    mut stream: Stream,
    arguments: &Arguments,
    connection: &Connection,
    activity: &Activity,
    note: impl Fn(String),
) -> Result<()> {
    let words: Vec<_> = arguments
        .argv
        .iter()
        .map(|word| std::str::from_utf8(word).unwrap_or_default())
        .collect();
    note(words.join(" "));
    match words.as_slice() {
        // Keeps the connection, and tells the client at once whether it may forward.
        ["hold"] => {
            stream.ready().await?;
            let _ = stream.read_u8().await;
            Ok(())
        }
        ["connect", host, number] => {
            let target = match Target::new(host, number) {
                Ok(target) => target,
                Err(error) => return stream.refuse(error.to_string()).await,
            };
            match connect(&target).await {
                Ok(tcp) => {
                    stream.ready().await?;
                    join(activity.traffic.network(stream), tcp).await
                }
                Err(error) => stream.refuse(format!("{error:#}")).await,
            }
        }
        ["listen", number] => {
            let Ok(number) = port(number) else {
                return stream.refuse("invalid port".into()).await;
            };
            let listeners = match loopback(number).await {
                Ok(listeners) => listeners,
                Err(error) => {
                    return stream
                        .refuse(format!("listen on port {number}: {error}"))
                        .await;
                }
            };
            let actual = listeners[0].local_addr()?.port();
            stream.ready().await?;
            stream.write_u16(actual).await?;
            let mut open = JoinSet::new();
            loop {
                let tcp = tokio::select! {
                    // The client holds this stream for as long as it wants the forward.
                    _ = stream.read_u8() => return Ok(()),
                    tcp = accept(&listeners) => tcp,
                    Some(_) = open.join_next(), if !open.is_empty() => continue,
                };
                let connection = connection.clone();
                let traffic = activity.traffic.clone();
                open.spawn(async move {
                    let mut back = request(&[&actual.to_string()]);
                    back.service = BACK.into();
                    let stream = connection.open(&back).await?;
                    join(traffic.network(stream), tcp).await
                });
            }
        }
        _ => stream.refuse("unknown forwarding request".into()).await,
    }
}

/// Both loopback addresses on one port, as programs differ in what they take `localhost` to be.
async fn loopback(port: u16) -> io::Result<Vec<TcpListener>> {
    let first = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = first.local_addr()?.port();
    let mut listeners = vec![first];
    if let Ok(second) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).await {
        listeners.push(second);
    }
    Ok(listeners)
}

async fn accept(listeners: &[TcpListener]) -> TcpStream {
    loop {
        let accepted = match listeners {
            [one] => one.accept().await,
            [one, other, ..] => tokio::select! {
                accepted = one.accept() => accepted,
                accepted = other.accept() => accepted,
            },
            [] => std::future::pending().await,
        };
        match accepted {
            Ok((stream, _)) => {
                let _ = stream.set_nodelay(true);
                return stream;
            }
            // Out of descriptors, or the caller hung up first.
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// The connection in use now, which changes when the client reconnects.
pub(crate) type Current = watch::Receiver<Option<Connection>>;

/// Local listeners. They outlive any one connection.
pub(crate) async fn listen(
    specs: &[Spec],
    current: &Current,
    report: &Arc<dyn Fn(String) + Send + Sync>,
) -> Result<JoinSet<()>> {
    let mut tasks = JoinSet::new();
    for spec in specs {
        let Listen::Local { address, port } = &spec.listen else {
            continue;
        };
        let listeners = match address.as_deref() {
            None | Some("localhost") => loopback(*port).await,
            Some("" | "*") => TcpListener::bind((Ipv4Addr::UNSPECIFIED, *port))
                .await
                .map(|one| vec![one]),
            Some(address) => TcpListener::bind((address, *port))
                .await
                .map(|one| vec![one]),
        }
        .with_context(|| format!("listen on port {port}"))?;
        let target = spec.target.clone();
        let current = current.clone();
        let report = report.clone();
        tasks.spawn(async move {
            let mut open = JoinSet::new();
            loop {
                let mut tcp = tokio::select! {
                    tcp = accept(&listeners) => tcp,
                    Some(_) = open.join_next(), if !open.is_empty() => continue,
                };
                let target = target.clone();
                let mut current = current.clone();
                let report = report.clone();
                open.spawn(async move {
                    let dynamic = target.is_none();
                    let opened = async {
                        let target = match target {
                            Some(target) => target,
                            None => timeout(CONNECT, socks(&mut tcp)).await??,
                        };
                        let connection =
                            timeout(CONNECT, current.wait_for(|connection| connection.is_some()))
                                .await
                                .context("not connected")??
                                .clone()
                                .expect("a connection was waited for");
                        connection
                            .open(&target.request())
                            .await
                            .with_context(|| format!("forward to {target}"))
                    };
                    match opened.await {
                        Ok(stream) => {
                            if dynamic && answer_socks(&mut tcp, 0).await.is_err() {
                                return;
                            }
                            let _ = join(stream, tcp).await;
                        }
                        Err(error) => {
                            if dynamic {
                                let _ = answer_socks(&mut tcp, 5).await;
                            }
                            report(format!("{error:#}"));
                        }
                    }
                });
            }
        });
    }
    Ok(tasks)
}

/// The server half of SOCKS5's handshake: no authentication, and CONNECT only.
async fn socks(tcp: &mut TcpStream) -> Result<Target> {
    ensure!(tcp.read_u8().await? == 5, "not a SOCKS5 client");
    let mut methods = vec![0; tcp.read_u8().await?.into()];
    tcp.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        tcp.write_all(&[5, 0xff]).await?;
        bail!("the SOCKS5 client insists on authentication");
    }
    tcp.write_all(&[5, 0]).await?;
    let [version, command, _, kind] = tcp.read_u32().await?.to_be_bytes();
    ensure!(version == 5, "invalid SOCKS5 request");
    let host = match kind {
        1 => Ipv4Addr::from(tcp.read_u32().await?).to_string(),
        4 => Ipv6Addr::from(tcp.read_u128().await?).to_string(),
        3 => {
            let mut name = vec![0; tcp.read_u8().await?.into()];
            tcp.read_exact(&mut name).await?;
            String::from_utf8(name).context("invalid SOCKS5 host name")?
        }
        _ => bail!("unknown SOCKS5 address type"),
    };
    let port = tcp.read_u16().await?;
    if command != 1 {
        answer_socks(tcp, 7).await?;
        bail!("SOCKS5 command {command} is not supported");
    }
    Target::new(&host, &port.to_string())
}

async fn answer_socks(tcp: &mut TcpStream, result: u8) -> io::Result<()> {
    tcp.write_all(&[5, result, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

/// What a client's forwards need of one connection, kept until it is dropped.
#[derive(Default)]
pub(crate) struct Held {
    streams: Vec<Stream>,
    _accept: Option<guard::AbortOnDrop>,
}

mod guard {
    pub(super) struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
}

/// Check the grant and set up the remote listeners. Returns the failures of single forwards.
pub(crate) async fn prepare(
    specs: &[Spec],
    connection: &Connection,
    report: &Arc<dyn Fn(String) + Send + Sync>,
    verbose: bool,
) -> Result<(Held, Vec<String>)> {
    let mut held = Held::default();
    let mut failures = Vec::new();
    if specs.is_empty() {
        return Ok((held, failures));
    }
    held.streams
        .push(connection.open(&request(&["hold"])).await?);
    let targets = Arc::new(Mutex::new(BTreeMap::new()));
    for spec in specs {
        let (Listen::Remote { port }, Some(target)) = (&spec.listen, &spec.target) else {
            continue;
        };
        match connection
            .open(&request(&["listen", &port.to_string()]))
            .await
        {
            Ok(mut stream) => {
                let actual = stream.read_u16().await?;
                if *port == 0 || verbose {
                    report(format!("port {actual} of the far side leads to {target}"));
                }
                targets.lock().unwrap().insert(actual, target.clone());
                held.streams.push(stream);
            }
            Err(error) => failures.push(format!("-R {port}: {error:#}")),
        }
    }
    if held.streams.len() > 1 {
        let connection = connection.clone();
        let report = report.clone();
        let accepting = tokio::spawn(async move {
            let mut open = JoinSet::new();
            while let Ok(stream) = connection.accept().await {
                while open.try_join_next().is_some() {}
                let targets = targets.clone();
                let report = report.clone();
                open.spawn(async move {
                    if let Err(error) = back(stream, &targets).await {
                        report(format!("{error:#}"));
                    }
                });
            }
        });
        held._accept = Some(guard::AbortOnDrop(accepting));
    }
    Ok((held, failures))
}

/// A connection to a port this client asked the daemon to listen on.
async fn back(mut stream: Stream, targets: &Mutex<BTreeMap<u16, Target>>) -> Result<()> {
    let request = stream.request().await?;
    let target = match request.args.argv.as_slice() {
        [number] if request.service == BACK && request.version == VERSION => {
            let number = std::str::from_utf8(number)
                .ok()
                .and_then(|number| number.parse().ok());
            number.and_then(|number: u16| targets.lock().unwrap().get(&number).cloned())
        }
        _ => None,
    };
    let Some(target) = target else {
        return stream.refuse("not forwarded".into()).await;
    };
    match connect(&target).await {
        Ok(tcp) => {
            stream.ready().await?;
            join(stream, tcp).await
        }
        Err(error) => {
            stream.refuse(format!("{error:#}")).await?;
            Err(error)
        }
    }
}

/// `-W`: standard input and output as one forwarded connection.
pub(crate) async fn pipe(connection: &Connection, target: &Target) -> Result<()> {
    let stream = connection.open(&target.request()).await?;
    let (mut receive, mut send) = tokio::io::split(stream);
    let up = async {
        tokio::io::copy(&mut tokio::io::stdin(), &mut send).await?;
        send.shutdown().await?;
        std::future::pending::<io::Result<()>>().await
    };
    let down = async {
        let mut output = tokio::io::stdout();
        tokio::io::copy(&mut receive, &mut output).await?;
        output.flush().await
    };
    tokio::select! {
        result = up => result?,
        result = down => result?,
    }
    Ok(())
}

/// Whether two addresses name the same host, for matching ssh's configuration to a peer.
pub(crate) fn same_host(address: &str, peer: &SocketAddr) -> bool {
    address
        .parse::<IpAddr>()
        .is_ok_and(|address| address == peer.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_parse_as_ssh_writes_them() {
        let target = |host: &str, port| {
            Some(Target {
                host: host.into(),
                port,
            })
        };
        assert_eq!(
            Spec::local("8080:localhost:80").unwrap(),
            Spec {
                listen: Listen::Local {
                    address: None,
                    port: 8080
                },
                target: target("localhost", 80),
            }
        );
        assert_eq!(
            Spec::local("[::1]:8080:[fe80::1]:80").unwrap(),
            Spec {
                listen: Listen::Local {
                    address: Some("::1".into()),
                    port: 8080
                },
                target: target("fe80::1", 80),
            }
        );
        assert_eq!(Spec::dynamic("1080").unwrap().target, None);
        assert_eq!(
            Spec::remote("localhost:0:db:5432").unwrap(),
            Spec {
                listen: Listen::Remote { port: 0 },
                target: target("db", 5432),
            }
        );
        for bad in [
            "80",
            "a:b:c",
            "80:host:0",
            "80::80",
            "70000:h:1",
            "[::1:80:h:1",
        ] {
            assert!(Spec::local(bad).is_err(), "{bad}");
        }
        assert!(Spec::remote("0.0.0.0:80:host:80").is_err());
        assert_eq!(Target::parse("[::1]:22").unwrap().to_string(), "[::1]:22");
    }
}
