//! TCP over xsh: `-L`, `-R`, `-D` and `-W`. Every forwarded connection has its own QUIC stream, and
//! one that carries a lot goes on over a TCP lane. The client starts that, also for `-R`.

use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use socket2::SockRef;
use tokio::io::{
    AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional_with_sizes,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::timeout;
use x_link::{Arguments, Connection, LaneListener, Request, ServiceRefusal, Stream};

use crate::bulk::{self, BULK, Duplex, Line};
use crate::flow::{End, Flow, Flows, new_id, valid_id};
use crate::status::{Activity, Traffic};

pub(crate) type Report = Arc<dyn Fn(String) + Send + Sync>;

pub(crate) const SERVICE: &str = "forward";
pub(crate) const VERSION: u16 = 2;
/// It copies the bytes as they are, so a connection stays where it began.
pub(crate) const PLAIN: u16 = 1;
/// The daemon opens these to the client, for `-R`.
const BACK: &str = "forward.back";
const CONNECT: Duration = Duration::from_secs(15);
const BUFFER: usize = 128 << 10;
/// How long to try for a new stream after a lane broke. The daemon waits for longer.
const RETURN: Duration = Duration::from_secs(10);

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

    /// Without a number for the connection, for a daemon that only knows the plain form.
    pub fn request(&self, id: Option<&str>) -> Request {
        let port = self.port.to_string();
        match id {
            Some(id) => request(VERSION, &["connect", &self.host, &port, id]),
            None => request(PLAIN, &["connect", &self.host, &port]),
        }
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

fn request(version: u16, words: &[&str]) -> Request {
    Request {
        service: SERVICE.into(),
        version,
        args: Arguments {
            argv: words.iter().map(|word| word.as_bytes().to_vec()).collect(),
            ..Default::default()
        },
    }
}

/// Go on with a connection on another stream, or on the lane of that stream.
fn move_request(id: &str) -> Request {
    request(VERSION, &["move", id])
}

/// Whether a daemon refused because it only knows the plain form.
pub(crate) fn too_old(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ServiceRefusal>()
        .is_some_and(|refusal| refusal.0 == format!("{SERVICE} supports version {PLAIN}"))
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

/// Let the program at this end know how its connection ended. One that broke must not look complete.
fn hang_up(tcp: &TcpStream, result: &Result<End>) {
    if !matches!(result, Ok(End::Complete)) {
        let _ = SockRef::from(tcp).set_linger(Some(Duration::ZERO));
    }
}

/// The client's side of forwarded connections over one connection to the daemon.
#[derive(Clone)]
pub(crate) struct Far {
    pub line: Line,
    /// Whether the daemon only knows the plain form.
    pub plain: bool,
    /// For those who want to know on what their connections go.
    pub note: Option<Report>,
}

impl Far {
    fn note(&self, text: String) {
        if let Some(note) = &self.note {
            note(text);
        }
    }

    /// Carry a connection until it ends, on a lane once it has carried a lot.
    async fn carry(&self, id: &str, flow: &Flow, first: Box<dyn Duplex>) -> Result<End> {
        let mut carrier = first;
        let mut on_lane = false;
        let mut worth = BULK;
        loop {
            let asked = AtomicBool::new(false);
            let find = async {
                flow.carries(worth).await;
                asked.store(true, SeqCst);
                let found = self.line.lane(move_request(id)).await;
                if let Err(error) = &found {
                    self.note(format!("no TCP lane for a forward: {error:#}"));
                }
                found.ok()
            };
            let next = {
                let carry = flow.carry(&mut carrier);
                tokio::pin!(find, carry);
                let mut looking = !on_lane;
                loop {
                    tokio::select! {
                        biased;
                        result = &mut carry => match result {
                            Ok(end) => return Ok(end),
                            // The daemon leaves the stream once it has the lane, perhaps a moment
                            // before this end knows that.
                            Err(error) if looking && asked.load(SeqCst) => {
                                let lane = timeout(RETURN, &mut find).await.ok().flatten();
                                break lane.ok_or(error);
                            }
                            Err(error) => break Err(error),
                        },
                        lane = &mut find, if looking => match lane {
                            Some(lane) => break Ok(lane),
                            None => looking = false,
                        },
                    }
                }
            };
            let error = match next {
                Ok(lane) => {
                    self.note(format!(
                        "a forward goes on to TCP {}, {}",
                        lane.address, lane.cipher
                    ));
                    carrier = Box::new(lane);
                    on_lane = true;
                    continue;
                }
                Err(error) => error,
            };
            if !on_lane {
                return Err(error);
            }
            // A lane can also come just as everything has arrived.
            if !flow.delivered() {
                self.note(format!("a forward lost its lane ({error:#}), going back"));
            }
            // Another one has to be worth more.
            worth = flow.carried().saturating_mul(2);
            on_lane = false;
            carrier = match timeout(RETURN, self.line.open(move_request(id))).await {
                Ok(Ok(stream)) => stream,
                // The daemon had everything confirmed before it left.
                _ if flow.delivered() => return Ok(End::Complete),
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(error),
            };
        }
    }

    async fn run(&self, id: &str, mut tcp: TcpStream, first: Box<dyn Duplex>) -> Result<()> {
        let flow = Flow::new(false);
        let (reader, writer) = tcp.split();
        let result = tokio::select! {
            result = self.carry(id, &flow, first) => result,
            () = flow.local(reader, writer) => unreachable!("it never completes"),
        };
        hang_up(&tcp, &result);
        result.map(|_| ())
    }
}

/// The daemon's side of one numbered connection.
async fn run(
    flows: &Flows,
    id: &str,
    mut tcp: TcpStream,
    first: Stream,
    traffic: &Arc<Traffic>,
) -> Result<()> {
    let result = flows.serve(id, tcp.split(), first, traffic).await;
    hang_up(&tcp, &result);
    result.map(|_| ())
}

/// Serve one authorized forwarding stream. `note` names what it does for the audit log.
pub(crate) async fn serve(
    mut stream: Stream,
    request: &Request,
    connection: &Connection,
    listener: &LaneListener,
    flows: &Flows,
    activity: &Activity,
    note: impl Fn(String),
) -> Result<()> {
    let plain = request.version == PLAIN;
    let words: Vec<_> = request
        .args
        .argv
        .iter()
        .map(|word| std::str::from_utf8(word).unwrap_or_default())
        .collect();
    let (words, id) = match words.as_slice() {
        ["connect", _, _, id] if !plain && valid_id(id) => (&words[..3], Some(*id)),
        words => (words, None),
    };
    note(words.join(" "));
    match words {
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
                    match id {
                        Some(id) => run(flows, id, tcp, stream, &activity.traffic).await,
                        None => join(activity.traffic.network(stream), tcp).await,
                    }
                }
                Err(error) => stream.refuse(format!("{error:#}")).await,
            }
        }
        ["move", id] if !plain => {
            let Some(moving) = flows.moving(id) else {
                return stream.refuse("the forward ended".into()).await;
            };
            if request.args.lanes == 0 {
                stream.ready().await?;
                return moving.go_on(Box::new(stream), None).await;
            }
            let fast_aes = request.args.fast_aes;
            match bulk::accept(&mut stream, fast_aes, connection, listener).await? {
                Some(lane) => moving.go_on(Box::new(lane), Some(stream)).await,
                None => Ok(()),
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
                let flows = flows.clone();
                open.spawn(async move {
                    let number = actual.to_string();
                    let id = new_id()?;
                    let mut back = if plain {
                        self::request(PLAIN, &[&number])
                    } else {
                        self::request(VERSION, &[&number, &id])
                    };
                    back.service = BACK.into();
                    let stream = connection.open(&back).await?;
                    if plain {
                        join(traffic.network(stream), tcp).await
                    } else {
                        run(&flows, &id, tcp, stream, &traffic).await
                    }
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
pub(crate) type Current = watch::Receiver<Option<Far>>;

/// Local listeners. They outlive any one connection.
pub(crate) async fn listen(
    specs: &[Spec],
    current: &Current,
    report: &Report,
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
                        let far = timeout(CONNECT, current.wait_for(|far| far.is_some()))
                            .await
                            .context("not connected")??
                            .clone()
                            .expect("a connection was waited for");
                        let id = if far.plain { None } else { Some(new_id()?) };
                        let stream = far
                            .line
                            .open(target.request(id.as_deref()))
                            .await
                            .with_context(|| format!("forward to {target}"))?;
                        Ok::<_, anyhow::Error>((far, id, stream))
                    };
                    match opened.await {
                        Ok((far, id, stream)) => {
                            if dynamic && answer_socks(&mut tcp, 0).await.is_err() {
                                return;
                            }
                            let result = match id {
                                Some(id) => far.run(&id, tcp, stream).await,
                                None => join(stream, tcp).await,
                            };
                            if let Err(error) = result {
                                far.note(format!("a forward broke: {error:#}"));
                            }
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
    far: &mut Far,
    report: &Report,
) -> Result<(Held, Vec<String>)> {
    let mut held = Held::default();
    let mut failures = Vec::new();
    if specs.is_empty() {
        return Ok((held, failures));
    }
    let hold = match connection.open(&request(VERSION, &["hold"])).await {
        Err(error) if too_old(&error) => {
            far.plain = true;
            connection.open(&request(PLAIN, &["hold"])).await?
        }
        result => result?,
    };
    held.streams.push(hold);
    let version = if far.plain { PLAIN } else { VERSION };
    let targets = Arc::new(Mutex::new(BTreeMap::new()));
    for spec in specs {
        let (Listen::Remote { port }, Some(target)) = (&spec.listen, &spec.target) else {
            continue;
        };
        match connection
            .open(&request(version, &["listen", &port.to_string()]))
            .await
        {
            Ok(mut stream) => {
                let actual = stream.read_u16().await?;
                if *port == 0 || far.note.is_some() {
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
        let far = far.clone();
        let accepting = tokio::spawn(async move {
            let mut open = JoinSet::new();
            while let Ok(stream) = connection.accept().await {
                while open.try_join_next().is_some() {}
                let targets = targets.clone();
                let report = report.clone();
                let far = far.clone();
                open.spawn(async move {
                    if let Err(error) = back(stream, &targets, &far).await {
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
async fn back(mut stream: Stream, targets: &Mutex<BTreeMap<u16, Target>>, far: &Far) -> Result<()> {
    let request = stream.request().await?;
    let words: Vec<_> = request
        .args
        .argv
        .iter()
        .map(|word| std::str::from_utf8(word).unwrap_or_default())
        .collect();
    let (number, id) = match (request.service.as_str(), request.version, words.as_slice()) {
        (BACK, PLAIN, [number]) => (*number, None),
        (BACK, VERSION, [number, id]) => (*number, Some(*id)),
        _ => ("", None),
    };
    let target = number
        .parse()
        .ok()
        .and_then(|number: u16| targets.lock().unwrap().get(&number).cloned());
    let Some(target) = target else {
        return stream.refuse("not forwarded".into()).await;
    };
    match connect(&target).await {
        Ok(tcp) => {
            stream.ready().await?;
            match id {
                Some(id) => far.run(id, tcp, Box::new(stream)).await,
                None => join(stream, tcp).await,
            }
        }
        Err(error) => {
            stream.refuse(format!("{error:#}")).await?;
            Err(error)
        }
    }
}

/// `-W`: standard input and output as one forwarded connection.
pub(crate) async fn pipe(far: &Far, id: &str, stream: Box<dyn Duplex>) -> Result<()> {
    let flow = Flow::new(true);
    tokio::select! {
        result = far.carry(id, &flow, stream) => result.map(|_| ()),
        () = flow.local(tokio::io::stdin(), tokio::io::stdout()) => unreachable!("it never completes"),
    }
}

/// The same with a daemon that only knows the plain form.
pub(crate) async fn plain_pipe(stream: impl AsyncRead + AsyncWrite) -> Result<()> {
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
