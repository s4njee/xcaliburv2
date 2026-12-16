use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use x_link::{Connection, EndpointId, fingerprint};

use crate::control::{self, Command};
use crate::peers::{Observation, Observations, now};
use crate::rest;
use crate::settings::Paths;

pub(crate) struct State {
    fingerprint: String,
    port: u16,
    started: Instant,
    inner: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    peers: BTreeMap<u64, Peer>,
    live: BTreeMap<u64, Arc<Counts>>,
    received: u64,
    sent: u64,
}

struct Peer {
    connection: Arc<Connection>,
    services: Arc<Services>,
    last_seen: u64,
    /// This daemon made the connection, for the clients on its machine.
    outgoing: bool,
}

pub(crate) type Services = Mutex<BTreeMap<String, usize>>;

pub(crate) struct Connected {
    state: Arc<State>,
    id: u64,
    services: Arc<Services>,
}

pub(crate) struct Activity {
    pub services: Arc<Services>,
    pub traffic: Arc<Traffic>,
}

pub(crate) struct Service {
    services: Arc<Services>,
    name: String,
}

#[derive(Default)]
struct Counts {
    received: AtomicU64,
    sent: AtomicU64,
}

pub(crate) struct Traffic {
    state: Arc<State>,
    id: u64,
    counts: Arc<Counts>,
}

#[derive(Serialize, Deserialize)]
struct PeerStatus {
    name: Option<String>,
    fingerprint: String,
    path: String,
    rtt_us: Option<u64>,
    streams: usize,
    services: BTreeMap<String, usize>,
    #[serde(default)]
    outgoing: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Snapshot {
    fingerprint: String,
    port: u16,
    pub uptime_secs: u64,
    pub version: String,
    #[serde(default)]
    pub protocol_version: Option<u16>,
    bytes_in: u64,
    bytes_out: u64,
    peers: Vec<PeerStatus>,
    services: BTreeMap<String, usize>,
}

impl State {
    pub fn new(fingerprint: String, port: u16, started: Instant) -> Self {
        Self {
            fingerprint,
            port,
            started,
            inner: Mutex::default(),
        }
    }

    pub fn connect(self: &Arc<Self>, connection: Arc<Connection>) -> Connected {
        self.add(connection, false)
    }

    pub fn reach(self: &Arc<Self>, connection: Arc<Connection>) -> Connected {
        self.add(connection, true)
    }

    fn add(self: &Arc<Self>, connection: Arc<Connection>, outgoing: bool) -> Connected {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next;
        inner.next += 1;
        let services = Arc::<Services>::default();
        inner.peers.insert(
            id,
            Peer {
                connection,
                services: services.clone(),
                last_seen: now(),
                outgoing,
            },
        );
        Connected {
            state: self.clone(),
            id,
            services,
        }
    }

    fn traffic(self: &Arc<Self>) -> Arc<Traffic> {
        let mut inner = self.inner.lock().unwrap();
        let id = inner.next;
        inner.next += 1;
        let counts = Arc::<Counts>::default();
        inner.live.insert(id, counts.clone());
        Arc::new(Traffic {
            state: self.clone(),
            id,
            counts,
        })
    }

    pub fn live_peers(&self) -> Observations {
        self.inner
            .lock()
            .unwrap()
            .peers
            .values()
            .map(|peer| {
                let info = peer.connection.info();
                (info.peer, Observation::at(info.path, None, peer.last_seen))
            })
            .collect()
    }

    pub fn snapshot(&self, name: impl Fn(EndpointId) -> Option<String>) -> Snapshot {
        let inner = self.inner.lock().unwrap();
        let (mut bytes_in, mut bytes_out) = (inner.received, inner.sent);
        for counts in inner.live.values() {
            bytes_in += counts.received.load(Relaxed);
            bytes_out += counts.sent.load(Relaxed);
        }
        let mut services = BTreeMap::new();
        let peers = inner
            .peers
            .values()
            .map(|peer| {
                let info = peer.connection.info();
                let active = peer.services.lock().unwrap();
                for (service, &streams) in active.iter() {
                    *services.entry(service.clone()).or_insert(0) += streams;
                }
                PeerStatus {
                    name: name(info.peer),
                    fingerprint: fingerprint(info.peer),
                    path: info.path.to_owned(),
                    rtt_us: info.rtt.map(|rtt| rtt.as_micros() as u64),
                    streams: active.values().sum(),
                    services: active.clone(),
                    outgoing: peer.outgoing,
                }
            })
            .collect();
        Snapshot {
            fingerprint: self.fingerprint.clone(),
            port: self.port,
            uptime_secs: self.started.elapsed().as_secs(),
            protocol_version: Some(crate::peers::INFO_VERSION),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            bytes_in,
            bytes_out,
            peers,
            services,
        }
    }
}

impl Connected {
    /// Counters for one stream.
    pub fn activity(&self) -> Activity {
        Activity {
            services: self.services.clone(),
            traffic: self.state.traffic(),
        }
    }

    pub fn seen(&self) {
        if let Some(peer) = self.state.inner.lock().unwrap().peers.get_mut(&self.id) {
            peer.last_seen = now();
        }
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.state.inner.lock().unwrap().peers.remove(&self.id);
        rest::soon();
    }
}

impl Service {
    pub fn start(services: &Arc<Services>, name: &str) -> Self {
        *services.lock().unwrap().entry(name.to_owned()).or_insert(0) += 1;
        Self {
            services: services.clone(),
            name: name.to_owned(),
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let mut active = self.services.lock().unwrap();
        let streams = active.get_mut(&self.name).unwrap();
        *streams -= 1;
        if *streams == 0 {
            active.remove(&self.name);
        }
    }
}

impl Traffic {
    /// Bytes received from the peer, and sent to it.
    pub fn bytes(&self) -> (u64, u64) {
        (
            self.counts.received.load(Relaxed),
            self.counts.sent.load(Relaxed),
        )
    }

    pub fn uptime_secs(&self) -> u64 {
        self.state.started.elapsed().as_secs()
    }

    /// Count what another process carried for this peer.
    pub fn add(&self, received: u64, sent: u64) {
        self.counts.received.fetch_add(received, Relaxed);
        self.counts.sent.fetch_add(sent, Relaxed);
    }

    pub fn engine<T>(self: &Arc<Self>, io: T) -> Meter<T> {
        Meter {
            io,
            traffic: self.clone(),
            engine_side: true,
        }
    }

    pub fn network<T>(self: &Arc<Self>, io: T) -> Meter<T> {
        Meter {
            io,
            traffic: self.clone(),
            engine_side: false,
        }
    }
}

impl Drop for Traffic {
    fn drop(&mut self) {
        // A lane can still be winding down when its connection is removed.
        // Retire these counters only once every meter has stopped using them.
        let mut inner = self.state.inner.lock().unwrap();
        inner.live.remove(&self.id);
        inner.received += self.counts.received.load(Relaxed);
        inner.sent += self.counts.sent.load(Relaxed);
    }
}

pub(crate) struct Meter<T> {
    io: T,
    traffic: Arc<Traffic>,
    engine_side: bool,
}

impl<T: AsyncRead + Unpin> AsyncRead for Meter<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let initial = output.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, output))?;
        self.count(self.engine_side, output.filled().len() - initial);
        Poll::Ready(Ok(()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Meter<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = ready!(Pin::new(&mut self.io).poll_write(cx, bytes))?;
        self.count(!self.engine_side, written);
        Poll::Ready(Ok(written))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

impl<T> Meter<T> {
    pub fn get_ref(&self) -> &T {
        &self.io
    }

    pub fn into_inner(self) -> T {
        self.io
    }

    fn count(&self, outgoing: bool, bytes: usize) {
        if bytes != 0 {
            rest::moved(bytes);
            let counts = &self.traffic.counts;
            let counter = if outgoing {
                &counts.sent
            } else {
                &counts.received
            };
            counter.fetch_add(bytes as u64, Relaxed);
        }
    }
}

pub(crate) async fn show(paths: &Paths, json: bool, watch: bool) -> Result<()> {
    let interactive = watch && !json && io::stdout().is_terminal();
    loop {
        let bytes = control::query(&paths.control, &paths.config, Command::Status).await?;
        let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
        let mut out = io::stdout().lock();
        if json {
            serde_json::to_writer(&mut out, &snapshot)?;
            writeln!(out)?;
        } else {
            if interactive {
                write!(out, "\x1b[H\x1b[2J")?;
            }
            snapshot.write(&mut out)?;
            if watch && !interactive {
                writeln!(out)?;
            }
        }
        out.flush()?;
        drop(out);
        if !watch {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

impl Snapshot {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(
            out,
            "xshd {}  {}  port {}  up {}s",
            self.version, self.fingerprint, self.port, self.uptime_secs
        )?;
        writeln!(out, "Bytes in {}  out {}", self.bytes_in, self.bytes_out)?;
        writeln!(out, "Peer connections ({})", self.peers.len())?;
        for peer in &self.peers {
            let name = peer.name.as_deref().unwrap_or("unlisted");
            let rtt = peer
                .rtt_us
                .map_or_else(|| "-".into(), |us| format!("{:.2} ms", us as f64 / 1000.0));
            writeln!(
                out,
                "  {name}  {}  {}  RTT {rtt}  {} streams{}",
                peer.fingerprint,
                peer.path,
                peer.streams,
                if peer.outgoing { "  from here" } else { "" }
            )?;
            for (name, streams) in &peer.services {
                writeln!(out, "    {name}  {streams} streams")?;
            }
        }
        writeln!(out, "Services ({})", self.services.len())?;
        for (name, streams) in &self.services {
            writeln!(out, "  {name}  {streams} streams")?;
        }
        Ok(())
    }
}
