//! Connect authenticated network lanes to the engine's data pipes.

pub(crate) mod adaptive;
pub(crate) mod recovery;

use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::fs::File;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{UnixStream, unix::pipe};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use x_link::{
    Connection, LaneCipher, LaneClient, LaneListener, LaneMode, LaneOffer, LaneStream, MAX_LANES,
    QuicLane, Request, SecretKey, Stream,
};

use crate::status::Traffic;

pub(crate) type Bridges = JoinSet<Result<()>>;
pub(crate) type DataLane = Box<dyn LaneIo>;
pub(crate) trait LaneIo: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> LaneIo for T {}

pub(crate) type EnginePipe = (File, File);
type ClientPipe = (pipe::Receiver, pipe::Sender);

pub(crate) struct ClientPipes(Vec<ClientPipe>, Option<pipe::Sender>);

impl ClientPipes {
    pub fn inherited() -> Result<Self> {
        let list = |name| -> Result<Vec<i32>> {
            match std::env::var_os(name) {
                None => Ok(Vec::new()),
                Some(s) if s.is_empty() => Ok(Vec::new()),
                Some(s) => s
                    .to_str()
                    .context("invalid xs lane descriptors")?
                    .split(',')
                    .map(|fd| fd.parse().context("invalid xs lane descriptor"))
                    .collect(),
            }
        };
        let send = list("XS_HELPER_SEND_FDS")?;
        let recv = list("XS_HELPER_RECV_FDS")?;
        let mut limits = list("XS_XSH_LANE_LIMIT_FD")?;
        ensure!(limits.len() <= 1, "invalid xs lane limit descriptor");
        let mut distinct = HashSet::new();
        ensure!(
            send.len() == recv.len()
                && send.len() <= MAX_LANES
                && send
                    .iter()
                    .chain(&recv)
                    .chain(&limits)
                    .all(|&fd| fd > 2 && distinct.insert(fd)),
            "invalid xs lane descriptors"
        );
        for &fd in &distinct {
            // SAFETY: fcntl with F_GETFD reads flags for the descriptor and does not dereference pointers.
            ensure!(
                unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0,
                "xs lane descriptor is not open"
            );
        }
        // SAFETY: the connector owns these distinct descriptors inherited from xs-rs.
        let owned = |fd| unsafe { OwnedFd::from_raw_fd(fd) };
        let send: Vec<_> = send.into_iter().map(owned).collect();
        let recv: Vec<_> = recv.into_iter().map(owned).collect();
        let lanes = send
            .into_iter()
            .zip(recv)
            .map(|(send, recv)| {
                Ok((
                    pipe::Receiver::from_owned_fd(send)?,
                    pipe::Sender::from_owned_fd(recv)?,
                ))
            })
            .collect::<std::io::Result<_>>()?;
        let limit = limits
            .pop()
            .map(|fd| pipe::Sender::from_owned_fd(owned(fd)))
            .transpose()?;
        Ok(Self(lanes, limit))
    }

    pub fn count(&self) -> u8 {
        self.0.len() as u8
    }

    pub fn limit_to(&mut self, count: usize) {
        self.0.truncate(count);
    }

    pub fn take_limit(&mut self) -> Option<pipe::Sender> {
        self.1.take()
    }

    pub async fn start(
        self,
        stream: &mut Stream,
        connection: &Connection,
        key: &SecretKey,
        preferred: &[SocketAddr],
        addresses: &[SocketAddr],
        show_diagnostics: bool,
    ) -> Result<(Bridges, Option<LaneMode>)> {
        let mut bridges = JoinSet::new();
        let Some(offer) = stream.lane_offer() else {
            if show_diagnostics && !self.0.is_empty() {
                eprintln!("xsh: peer did not offer TCP lanes, using the QUIC control stream");
            }
            return Ok((bridges, None));
        };
        let address = tcp_address(connection, preferred, addresses, offer);
        let result = match address {
            Some(address) => {
                dial(connection, stream, key, address, self.count(), offer.cipher).await
            }
            None => Err(anyhow::anyhow!("peer has no direct TCP address")),
        };
        let (lanes, mode) = match result {
            Ok(lanes) => {
                stream.choose_lanes(LaneMode::Tcp).await?;
                (
                    lanes
                        .into_iter()
                        .map(|lane| Box::new(lane) as DataLane)
                        .collect(),
                    LaneMode::Tcp,
                )
            }
            Err(error) => {
                if show_diagnostics {
                    eprintln!("xsh: TCP lanes unavailable ({error:#}), opening QUIC data streams");
                }
                stream.choose_lanes(LaneMode::Quic).await?;
                stream.wait_ready().await?;
                let lanes = open_quic(connection, stream.id(), self.count()).await?;
                (lanes, LaneMode::Quic)
            }
        };
        for ((send, receive), lane) in self.0.into_iter().zip(lanes) {
            bridges.spawn(copy(lane, send, receive));
        }
        Ok((bridges, Some(mode)))
    }
}

async fn open_quic(connection: &Connection, transfer: u64, count: u8) -> Result<Vec<DataLane>> {
    let mut lanes = Vec::with_capacity(usize::from(count));
    for slot in 0..count {
        let lane = connection
            .open(&Request::xs_quic_lane(transfer, slot))
            .await?;
        lanes.push(Box::new(lane) as DataLane);
    }
    Ok(lanes)
}

pub(crate) fn tcp_address(
    connection: &Connection,
    preferred: &[SocketAddr],
    addresses: &[SocketAddr],
    offer: LaneOffer,
) -> Option<SocketAddr> {
    let direct = connection.direct_addr();
    if let Some(addr) = preferred
        .iter()
        .find(|addr| direct.is_none_or(|direct| direct.ip() == addr.ip()))
    {
        return Some(*addr);
    }
    let mut address = direct.or_else(|| addresses.first().copied())?;
    address.set_port(offer.port);
    Some(address)
}

async fn dial(
    connection: &Connection,
    stream: &Stream,
    key: &SecretKey,
    address: SocketAddr,
    count: u8,
    cipher: LaneCipher,
) -> Result<Vec<LaneStream>> {
    let client = Arc::new(LaneClient::new(key, connection.peer(), cipher)?);
    let credentials = Arc::new(connection.lane_credentials(stream)?);
    open_tcp(client, credentials, address, count).await
}

async fn open_tcp(
    client: Arc<LaneClient>,
    credentials: Arc<x_link::LaneCredentials>,
    address: SocketAddr,
    count: u8,
) -> Result<Vec<LaneStream>> {
    // The first connection receives TLS session tickets before the parallel dial starts.
    let first = client.open(address, &credentials, 0).await?;
    let mut pending = JoinSet::new();
    for slot in 1..count {
        let client = client.clone();
        let credentials = credentials.clone();
        pending.spawn(async move {
            client
                .open(address, &credentials, slot)
                .await
                .map(|lane| (usize::from(slot), lane))
        });
    }
    let mut ordered: Vec<Option<LaneStream>> = (0..count).map(|_| None).collect();
    ordered[0] = Some(first);
    while let Some(result) = pending.join_next().await {
        let (slot, lane) = result??;
        ordered[slot] = Some(lane);
    }
    Ok(ordered.into_iter().map(Option::unwrap).collect())
}

pub(crate) async fn accept(
    stream: &mut Stream,
    connection: &Connection,
    listener: &LaneListener,
    quic: &QuicOffers,
    count: u8,
    peer_fast_aes: bool,
) -> Result<Vec<DataLane>> {
    if count == 0 {
        stream.ready().await?;
        return Ok(Vec::new());
    }
    let credentials = connection.lane_credentials(stream)?;
    let pending = listener.register(
        connection.peer(),
        credentials,
        usize::from(count),
        peer_fast_aes,
    )?;
    stream
        .offer_lanes(LaneOffer {
            port: listener.local_addr()?.port(),
            cipher: pending.cipher(),
        })
        .await?;
    match stream.lane_choice().await? {
        LaneMode::Tcp => Ok(pending
            .collect()
            .await?
            .into_iter()
            .map(|lane| Box::new(lane) as DataLane)
            .collect()),
        LaneMode::Quic => {
            drop(pending);
            accept_quic(stream, quic, count).await
        }
    }
}

async fn accept_quic(stream: &mut Stream, quic: &QuicOffers, count: u8) -> Result<Vec<DataLane>> {
    let offer = quic.register(stream.id(), count)?;
    stream.ready().await?;
    offer.collect().await
}

type QuicSlots = Vec<Option<oneshot::Sender<Stream>>>;

/// Scoped to one authenticated QUIC connection. A lane cannot use another connection's offers.
#[derive(Clone, Default)]
pub(crate) struct QuicOffers(Arc<Mutex<HashMap<u64, QuicSlots>>>);

impl QuicOffers {
    fn register(&self, transfer: u64, count: u8) -> Result<PendingQuic> {
        let (slots, incoming) = (0..count)
            .map(|_| {
                let (send, receive) = oneshot::channel();
                (Some(send), Some(receive))
            })
            .unzip();
        let mut offers = self.0.lock().unwrap();
        let Entry::Vacant(offer) = offers.entry(transfer) else {
            anyhow::bail!("QUIC lanes are already registered")
        };
        offer.insert(slots);
        Ok(PendingQuic {
            offers: self.clone(),
            transfer,
            incoming,
        })
    }

    pub async fn admit(&self, mut stream: Stream, lane: QuicLane) -> Result<()> {
        let sender = self
            .0
            .lock()
            .unwrap()
            .get_mut(&lane.transfer)
            .and_then(|slots| slots.get_mut(usize::from(lane.slot)))
            .and_then(Option::take);
        let Some(sender) = sender else {
            return stream.refuse("QUIC lane is unavailable".into()).await;
        };
        stream.ready().await?;
        sender
            .send(stream)
            .map_err(|_| anyhow::anyhow!("QUIC lane offer was cancelled"))
    }
}

struct PendingQuic {
    offers: QuicOffers,
    transfer: u64,
    incoming: Vec<Option<oneshot::Receiver<Stream>>>,
}

impl PendingQuic {
    async fn receive(&mut self, slot: u8) -> Result<DataLane> {
        let entry = self
            .incoming
            .get_mut(usize::from(slot))
            .context("invalid QUIC lane slot")?;
        let receive = entry.as_mut().context("QUIC lane slot was already taken")?;
        let lane = tokio::time::timeout(Duration::from_secs(10), receive)
            .await
            .context("QUIC lane did not arrive")??;
        *entry = None;
        Ok(Box::new(lane))
    }

    async fn collect(mut self) -> Result<Vec<DataLane>> {
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut streams = Vec::with_capacity(self.incoming.len());
            for receive in self.incoming.drain(..).flatten() {
                streams.push(Box::new(receive.await?) as DataLane);
            }
            Ok(streams)
        })
        .await
        .context("QUIC lanes did not arrive")?
    }
}

impl Drop for PendingQuic {
    fn drop(&mut self) {
        self.offers.0.lock().unwrap().remove(&self.transfer);
    }
}

pub(crate) fn engine_pipes(
    lanes: Vec<DataLane>,
    traffic: &Arc<Traffic>,
) -> Result<(Bridges, Vec<EnginePipe>)> {
    let mut bridges = JoinSet::new();
    let mut files = Vec::with_capacity(lanes.len());
    for lane in lanes {
        let (send, out) = engine_pipe()?;
        let (receive, input) = engine_pipe()?;
        bridges.spawn(copy(lane, traffic.engine(send), traffic.engine(receive)));
        files.push((out, input));
    }
    Ok((bridges, files))
}

fn engine_pipe() -> Result<(UnixStream, File)> {
    let (bridge, engine) = UnixStream::pair()?;
    let engine = engine.into_std()?;
    engine.set_nonblocking(false)?;
    Ok((bridge, File::from(OwnedFd::from(engine))))
}

async fn copy(
    lane: DataLane,
    mut send: impl AsyncRead + Unpin,
    mut receive: impl AsyncWrite + Unpin,
) -> Result<()> {
    let (mut read, mut write) = tokio::io::split(lane);
    tokio::try_join!(
        async move {
            tokio::io::copy(&mut read, &mut receive).await?;
            match receive.shutdown().await {
                Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
                result => result,
            }
        },
        async move {
            tokio::io::copy(&mut send, &mut write).await?;
            write.shutdown().await
        }
    )?;
    Ok(())
}
