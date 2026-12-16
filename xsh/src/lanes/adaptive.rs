//! Grow one authenticated TCP data lane at a time. A separate QUIC stream
//! carries readiness and receiver byte counts without touching xs-wire.

use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering::Relaxed};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::unix::pipe;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};
use x_link::{
    Connection, LaneClient, LaneListener, LaneMode, LaneOffer, LaneReceive, LaneSend, LaneStream,
    PendingLanes, Request, Stream,
};

use crate::client_peer::ClientPeer;

use super::recovery;
use super::{
    Bridges, ClientPipes, DataLane, EnginePipe, PendingQuic, QuicOffers, accept_quic, copy,
    engine_pipe, engine_pipes, open_quic, tcp_address,
};

const PUSH: &str = "xs.adaptive.push";
const PULL: &str = "xs.adaptive.pull";
const REPLAY_PUSH: &str = "xs.replay.adaptive.push";
const REPLAY_PULL: &str = "xs.replay.adaptive.pull";
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(250);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn request(count: u8, push: bool) -> Request {
    let mut request = Request::xs_with_lanes(count, xs_wire::hardware::has_aes());
    request.service = if push { REPLAY_PUSH } else { REPLAY_PULL }.into();
    request
}

pub(crate) fn direction(service: &str) -> Option<(bool, bool)> {
    match service {
        PUSH => Some((true, false)),
        PULL => Some((false, false)),
        REPLAY_PUSH => Some((true, true)),
        REPLAY_PULL => Some((false, true)),
        _ => None,
    }
}

pub(crate) struct StartedClient {
    pub bridges: Bridges,
    pub mode: LaneMode,
    pub active: watch::Receiver<u8>,
}

pub(crate) struct StartedServer {
    pub bridges: Bridges,
    pub pipes: Vec<EnginePipe>,
    pub limit: Option<xs_engine::DataLaneLimit>,
}

pub(crate) async fn start_client(
    stream: &mut Stream,
    mut pipes: ClientPipes,
    connection: &Connection,
    target: &ClientPeer<'_>,
    preferred: &[SocketAddr],
    pushing: bool,
    show_diagnostics: bool,
) -> Result<StartedClient> {
    let count = pipes.count();
    let mut local_limit = pipes.take_limit();
    let offer = stream
        .lane_offer()
        .context("missing adaptive TCP lane offer")?;
    let credentials = Arc::new(connection.lane_credentials(stream)?);
    let first = async {
        let address = tcp_address(connection, preferred, &target.peer.addresses, offer)
            .context("peer has no direct TCP address")?;
        let client = Arc::new(LaneClient::new(
            &target.key,
            connection.peer(),
            offer.cipher,
        )?);
        let lane = client.open(address, &credentials, 0).await?;
        Ok::<_, anyhow::Error>((
            lane,
            Arc::new(recovery::Dial {
                client,
                address,
                credentials,
                port: offer.port,
            }),
        ))
    }
    .await;
    let mut bridges = JoinSet::new();
    let (lane, dial) = match first {
        Ok(tcp) => tcp,
        Err(error) => {
            if show_diagnostics {
                eprintln!("xsh: TCP lanes unavailable ({error:#}), opening QUIC data streams");
            }
            stream.choose_lanes(LaneMode::Quic).await?;
            stream.wait_ready().await?;
            let lanes = open_quic(connection, stream.id(), count).await?;
            if let Some(limit) = &mut local_limit {
                limit.write_u8(count).await?;
            }
            for ((send, receive), lane) in pipes.0.into_iter().zip(lanes) {
                bridges.spawn(copy(lane, send, receive));
            }
            let (_, active) = watch::channel(count);
            return Ok(StartedClient {
                bridges,
                mode: LaneMode::Quic,
                active,
            });
        }
    };

    stream.choose_lanes(LaneMode::Tcp).await?;
    stream.wait_ready().await?;
    let management = connection
        .open(&Request::xs_quic_lane(stream.id(), 0))
        .await?;
    let (report, active) = watch::channel(1);
    let ends = pipes.0.into_iter().map(|(input, output)| {
        if pushing {
            EngineEnd::Send(Box::new(input))
        } else {
            EngineEnd::Receive(Box::new(output))
        }
    });
    let mut team = LaneTeam::new(ends);
    let path = ClientPath {
        connection: connection.clone(),
        dial,
        transfer: stream.id(),
    };
    let first = path.recovery(0).await?;
    team.start(0, lane, Some(first))?;
    bridges.spawn(run_client(
        management,
        team,
        path,
        pushing,
        local_limit,
        report,
    ));
    Ok(StartedClient {
        bridges,
        mode: LaneMode::Tcp,
        active,
    })
}

pub(crate) async fn accept_server(
    stream: &mut Stream,
    connection: &Connection,
    listener: &LaneListener,
    quic: &QuicOffers,
    args: &x_link::Arguments,
    direction: (bool, bool),
    traffic: &Arc<crate::status::Traffic>,
) -> Result<StartedServer> {
    let (pushing, replay) = direction;
    let pulling = !pushing;
    let count = args.lanes;
    ensure!(count > 1, "adaptive transfer needs at least two lane slots");
    let credentials = connection.lane_credentials(stream)?;
    let pending = listener.register(
        connection.peer(),
        credentials,
        usize::from(count),
        args.fast_aes,
    )?;
    stream
        .offer_lanes(LaneOffer {
            port: listener.local_addr()?.port(),
            cipher: pending.cipher(),
        })
        .await?;
    if stream.lane_choice().await? == LaneMode::Quic {
        drop(pending);
        let lanes = accept_quic(stream, quic, count).await?;
        let (bridges, pipes) = engine_pipes(lanes, traffic)?;
        return Ok(StartedServer {
            bridges,
            pipes,
            limit: None,
        });
    }

    let (management, controls) = if replay {
        let mut controls = quic.register(stream.id(), count + 1)?;
        stream.ready().await?;
        (controls.receive(0).await?, Some(controls))
    } else {
        let management = accept_quic(stream, quic, 1)
            .await?
            .pop()
            .context("missing lane control stream")?;
        (management, None)
    };
    let mut pipes = Vec::with_capacity(usize::from(count));
    let mut ends = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let (input, out) = engine_pipe()?;
        let (output, incoming) = engine_pipe()?;
        pipes.push((out, incoming));
        ends.push(if pulling {
            EngineEnd::Send(Box::new(traffic.engine(input)))
        } else {
            EngineEnd::Receive(Box::new(traffic.engine(output)))
        });
    }
    let mut team = LaneTeam::new(ends);
    let mut path = ServerPath {
        connection: connection.clone(),
        pending,
        controls,
    };
    let (first, recovery) = path.open(0).await?;
    team.start(0, first, recovery)?;
    let limit = pulling.then(xs_engine::DataLaneLimit::default);
    let mut bridges = JoinSet::new();
    bridges.spawn(run_server(management, team, path, limit.clone()));
    Ok(StartedServer {
        bridges,
        pipes,
        limit,
    })
}

enum EngineEnd {
    Send(Box<dyn AsyncRead + Unpin + Send>),
    Receive(Box<dyn AsyncWrite + Unpin + Send>),
}

struct LaneTeam {
    ends: Vec<Option<EngineEnd>>,
    workers: JoinSet<Result<u8>>,
    received: Arc<ReceiveMeter>,
    opened: u8,
}

struct LaneRecovery {
    connection: Connection,
    control: DataLane,
    side: recovery::Side,
}

struct ClientPath {
    connection: Connection,
    dial: Arc<recovery::Dial>,
    transfer: u64,
}

impl ClientPath {
    async fn recovery(&self, slot: u8) -> Result<LaneRecovery> {
        let control = self
            .connection
            .open(&Request::xs_quic_lane(self.transfer, slot + 1))
            .await?;
        Ok(LaneRecovery {
            connection: self.connection.clone(),
            control: Box::new(control),
            side: recovery::Side::Client(self.dial.clone(), slot),
        })
    }
}

struct ServerPath {
    connection: Connection,
    pending: PendingLanes,
    controls: Option<PendingQuic>,
}

impl ServerPath {
    async fn open(&mut self, slot: u8) -> Result<(LaneStream, Option<LaneRecovery>)> {
        let Some(controls) = &mut self.controls else {
            return Ok((self.pending.receive(slot).await?, None));
        };
        let mut grant = self.pending.take_slot(slot)?;
        let socket = grant.receive().await?;
        let control = controls.receive(slot + 1).await?;
        Ok((
            socket,
            Some(LaneRecovery {
                connection: self.connection.clone(),
                control,
                side: recovery::Side::Server(grant),
            }),
        ))
    }
}

#[derive(Default)]
struct ReceiveMeter {
    bytes: AtomicU64,
    lanes: AtomicU16,
}

impl ReceiveMeter {
    fn sample(&self, start: Instant) -> RateSample {
        RateSample {
            bytes: self.bytes.load(Relaxed),
            nanos: start.elapsed().as_nanos() as u64,
            lanes: self.lanes.load(Relaxed),
        }
    }
}

struct MeasuredOutput {
    output: Box<dyn AsyncWrite + Unpin + Send>,
    received: Arc<ReceiveMeter>,
    first: Option<u8>,
}

impl AsyncWrite for MeasuredOutput {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = std::task::ready!(Pin::new(&mut self.output).poll_write(cx, data))?;
        if n != 0 {
            self.received.bytes.fetch_add(n as u64, Relaxed);
            if let Some(slot) = self.first.take() {
                self.received.lanes.fetch_or(1 << slot, Relaxed);
            }
        }
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}

impl LaneTeam {
    fn new(ends: impl IntoIterator<Item = EngineEnd>) -> Self {
        Self {
            ends: ends.into_iter().map(Some).collect(),
            workers: JoinSet::new(),
            received: Arc::default(),
            opened: 0,
        }
    }

    fn start(
        &mut self,
        slot: u8,
        mut lane: LaneStream,
        recovery: Option<LaneRecovery>,
    ) -> Result<()> {
        ensure!(slot == self.opened, "unexpected adaptive TCP lane slot");
        let end = self
            .ends
            .get_mut(usize::from(slot))
            .and_then(Option::take)
            .context("unavailable adaptive TCP lane slot")?;
        self.opened += 1;
        let received = self.received.clone();
        self.workers.spawn(async move {
            let end = match end {
                EngineEnd::Send(input) => recovery::EngineEnd::Send(LaneSend::default(), input),
                EngineEnd::Receive(output) => {
                    let output = MeasuredOutput {
                        output,
                        received,
                        first: Some(slot),
                    };
                    recovery::EngineEnd::Receive(LaneReceive::default(), Box::new(output))
                }
            };
            match (end, recovery) {
                (end, Some(recovery)) => {
                    recovery::run(
                        recovery.connection,
                        end,
                        lane,
                        recovery.control,
                        recovery.side,
                    )
                    .await?;
                }
                (recovery::EngineEnd::Send(_, mut input), None) => {
                    tokio::io::copy(&mut input, &mut lane).await?;
                    lane.shutdown().await?;
                }
                (recovery::EngineEnd::Receive(_, mut output), None) => {
                    tokio::io::copy(&mut lane, &mut output).await?;
                    output.shutdown().await?;
                }
            }
            Ok(slot)
        });
        Ok(())
    }

    async fn drain(mut self) -> Result<()> {
        // Give the receiver EOF even on slots the sender never used.
        self.ends.clear();
        while let Some(lane) = self.workers.join_next().await {
            lane??;
        }
        Ok(())
    }
}

enum LaneMessage {
    Open(u8),
    Ready(u8),
    Use(u8),
    Received(RateSample),
}

#[derive(Clone, Copy)]
struct RateSample {
    bytes: u64,
    nanos: u64,
    lanes: u16,
}

impl RateSample {
    fn rate_since(self, previous: Self) -> Option<f64> {
        let nanos = self.nanos.checked_sub(previous.nanos)?;
        let bytes = self.bytes.checked_sub(previous.bytes)?;
        (nanos != 0).then(|| bytes as f64 / Duration::from_nanos(nanos).as_secs_f64())
    }
}

impl LaneMessage {
    async fn send(self, stream: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        let (kind, value, nanos, lanes) = match self {
            Self::Open(slot) => (1, u64::from(slot), 0, 0),
            Self::Ready(slot) => (2, u64::from(slot), 0, 0),
            Self::Use(count) => (3, u64::from(count), 0, 0),
            Self::Received(sample) => (4, sample.bytes, sample.nanos, sample.lanes),
        };
        let mut bytes = [kind; 19];
        bytes[1..9].copy_from_slice(&value.to_be_bytes());
        bytes[9..17].copy_from_slice(&nanos.to_be_bytes());
        bytes[17..].copy_from_slice(&lanes.to_be_bytes());
        timeout(CONTROL_TIMEOUT, stream.write_all(&bytes)).await??;
        Ok(())
    }
}

#[derive(Default)]
struct LaneMessages {
    bytes: [u8; 19],
    used: usize,
}

impl LaneMessages {
    async fn read(&mut self, stream: &mut (impl AsyncRead + Unpin)) -> Result<Option<LaneMessage>> {
        // Persist the partial frame when a bridge completes or the sampler ticks.
        while self.used < self.bytes.len() {
            let n = stream.read(&mut self.bytes[self.used..]).await?;
            if n == 0 {
                ensure!(self.used == 0, "truncated lane control message");
                return Ok(None);
            }
            self.used += n;
        }
        self.used = 0;
        let value = u64::from_be_bytes(self.bytes[1..9].try_into().unwrap());
        let slot = || u8::try_from(value).context("invalid lane slot");
        Ok(Some(match self.bytes[0] {
            1 => LaneMessage::Open(slot()?),
            2 => LaneMessage::Ready(slot()?),
            3 => LaneMessage::Use(slot()?),
            4 => LaneMessage::Received(RateSample {
                bytes: value,
                nanos: u64::from_be_bytes(self.bytes[9..17].try_into().unwrap()),
                lanes: u16::from_be_bytes(self.bytes[17..].try_into().unwrap()),
            }),
            _ => anyhow::bail!("invalid lane control message"),
        }))
    }
}

async fn run_server(
    stream: DataLane,
    mut team: LaneTeam,
    mut path: ServerPath,
    limit: Option<xs_engine::DataLaneLimit>,
) -> Result<()> {
    let (mut input, mut output) = tokio::io::split(stream);
    let mut messages = LaneMessages::default();
    let mut feedback = interval(FEEDBACK_INTERVAL);
    feedback.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let started = Instant::now();
    let negotiation = async {
        loop {
            tokio::select! {
                biased;
                finished = team.workers.join_next() => {
                    if finished.transpose()?.transpose()?.is_none_or(|slot| slot == 0) {
                        break;
                    }
                }
                msg = messages.read(&mut input) => match msg? {
                    Some(LaneMessage::Open(slot)) => {
                        ensure!(slot == team.opened, "unexpected adaptive TCP lane slot");
                        let (lane, recovery) = path.open(slot).await?;
                        team.start(slot, lane, recovery)?;
                        LaneMessage::Ready(slot).send(&mut output).await?;
                    }
                    Some(LaneMessage::Use(count)) if limit.is_some() => {
                        ensure!(count <= team.opened, "TCP lane is not open");
                        let count = NonZeroUsize::new(usize::from(count)).context("invalid active lane count")?;
                        limit.as_ref().unwrap().set(count);
                    }
                    None => break,
                    _ => anyhow::bail!("unexpected lane control message"),
                },
                _ = feedback.tick(), if limit.is_none() => {
                    let observed = team.received.sample(started);
                    if observed.bytes != 0 {
                        LaneMessage::Received(observed).send(&mut output).await?;
                    }
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    }.await;
    // Closing a failed negotiation must not discard DATA queued on active lanes.
    drop(path);
    drop(input);
    let _ = timeout(CONTROL_TIMEOUT, output.shutdown()).await;
    drop(output);
    team.drain().await?;
    negotiation
}

async fn run_client(
    stream: Stream,
    mut team: LaneTeam,
    path: ClientPath,
    pushing: bool,
    mut limit: Option<pipe::Sender>,
    active: watch::Sender<u8>,
) -> Result<()> {
    let (mut input, mut output) = tokio::io::split(stream);
    let mut messages = LaneMessages::default();
    let mut sampling = interval(SAMPLE_INTERVAL);
    sampling.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let started = Instant::now();
    let mut latest = None;
    let mut sample = None;
    let mut reference = None;
    let mut count = 1;
    let cap = team.ends.len() as u8;
    let negotiation = async {
        loop {
            tokio::select! {
                biased;
                finished = team.workers.join_next() => {
                    if finished.transpose()?.transpose()?.is_none_or(|slot| slot == 0) {
                        break;
                    }
                }
                message = messages.read(&mut input) => match message? {
                    Some(LaneMessage::Received(sample)) if pushing => latest = Some(sample),
                    None => break,
                    _ => anyhow::bail!("unexpected lane control reply"),
                },
                _ = sampling.tick() => {
                    let observed = if pushing { latest } else { Some(team.received.sample(started)) };
                    // A handshake can finish while the sender is still draining its
                    // preceding queue. Time the trial once this lane carries DATA.
                    let Some(observed) = observed.filter(|sample| sample.lanes & (1 << (count - 1)) != 0) else {
                        continue;
                    };
                    let Some(rate) = sample.replace(observed).and_then(|previous| observed.rate_since(previous)) else {
                        continue;
                    };
                    if reference.is_some_and(|baseline| rate <= 1.1 * baseline) {
                        set_count(count - 1, pushing, &mut output, &mut limit, &active).await?;
                        break;
                    }
                    if count == cap {
                        break;
                    }
                    if rate == 0.0 {
                        continue;
                    }
                    let lane = path.dial.open(&path.connection, count).await?;
                    let recovery = path.recovery(count).await?;
                    team.start(count, lane, Some(recovery))?;
                    LaneMessage::Open(count).send(&mut output).await?;
                    timeout(CONTROL_TIMEOUT, async {
                        loop {
                            match messages.read(&mut input).await? {
                                Some(LaneMessage::Ready(slot)) if slot == count => return Ok(()),
                                Some(LaneMessage::Received(sample)) if pushing => latest = Some(sample),
                                _ => anyhow::bail!("lane control stream closed before the TCP lane was ready"),
                            }
                        }
                    }).await??;
                    count += 1;
                    set_count(count, pushing, &mut output, &mut limit, &active).await?;
                    reference = Some(rate);
                    // Start with the first measurement taken after this lane carried data.
                    sample = None;
                }
            }
        }
        Ok::<_, anyhow::Error>(())
    }.await;
    drop(input);
    let _ = timeout(CONTROL_TIMEOUT, output.shutdown()).await;
    drop(output);
    team.drain().await?;
    negotiation
}

async fn set_count(
    count: u8,
    pushing: bool,
    output: &mut (impl AsyncWrite + Unpin),
    limit: &mut Option<pipe::Sender>,
    active: &watch::Sender<u8>,
) -> Result<()> {
    if pushing {
        limit
            .as_mut()
            .context("missing local sender lane limit")?
            .write_u8(count)
            .await?;
    } else {
        LaneMessage::Use(count).send(output).await?;
    }
    active.send_replace(count);
    Ok(())
}
