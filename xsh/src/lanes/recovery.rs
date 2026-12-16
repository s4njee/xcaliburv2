//! Resume a lane over fresh, transfer-bound TLS while its QUIC stream stays open.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures_lite::StreamExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use tokio::time::{MissedTickBehavior, interval, sleep, timeout};
use x_link::{
    Connection, LaneClient, LaneCredentials, LaneListener, LaneMode, LaneOffer, LaneReceive,
    LaneReplayError, LaneSend, LaneSlot, LaneStream, Request, Stream,
};

use crate::client_peer::ClientPeer;

use super::{
    Bridges, ClientPipes, DataLane, EnginePipe, QuicOffers, accept_quic, copy, engine_pipe,
    engine_pipes, open_quic, open_tcp, tcp_address,
};

const PUSH: &str = "xs.replay.push";
const PULL: &str = "xs.replay.pull";
const REPLACE: u8 = 1;
const READY: u8 = 2;
const LOST: u8 = 3;
const DONE: u8 = 4;
const REDIAL: Duration = Duration::from_secs(2);

pub(crate) fn request(count: u8, push: bool) -> Request {
    let mut request = Request::xs_with_lanes(count, xs_wire::hardware::has_aes());
    request.service = if push { PUSH } else { PULL }.into();
    request
}

pub(crate) fn direction(service: &str) -> Option<bool> {
    match service {
        PUSH => Some(true),
        PULL => Some(false),
        _ => None,
    }
}

pub(crate) async fn start_client(
    stream: &mut Stream,
    pipes: ClientPipes,
    connection: &Connection,
    target: &ClientPeer<'_>,
    preferred: &[SocketAddr],
    pushing: bool,
    show_diagnostics: bool,
) -> Result<(Bridges, LaneMode)> {
    let count = pipes.count();
    let offer = stream.lane_offer().context("missing TCP lane offer")?;
    let initial = async {
        let address = tcp_address(connection, preferred, &target.peer.addresses, offer)
            .context("peer has no direct TCP address")?;
        let dial = Arc::new(Dial {
            client: Arc::new(LaneClient::new(
                &target.key,
                connection.peer(),
                offer.cipher,
            )?),
            credentials: Arc::new(connection.lane_credentials(stream)?),
            address,
            port: offer.port,
        });
        let lanes = open_tcp(
            dial.client.clone(),
            dial.credentials.clone(),
            address,
            count,
        )
        .await?;
        Ok::<_, anyhow::Error>((dial, lanes))
    }
    .await;
    let mut bridges = JoinSet::new();
    let (dial, lanes) = match initial {
        Ok(tcp) => tcp,
        Err(error) => {
            if show_diagnostics {
                eprintln!("xsh: TCP lanes unavailable ({error:#}), opening QUIC data streams");
            }
            stream.choose_lanes(LaneMode::Quic).await?;
            stream.wait_ready().await?;
            let lanes = open_quic(connection, stream.id(), count).await?;
            for ((send, receive), lane) in pipes.0.into_iter().zip(lanes) {
                bridges.spawn(copy(lane, send, receive));
            }
            return Ok((bridges, LaneMode::Quic));
        }
    };
    stream.choose_lanes(LaneMode::Tcp).await?;
    stream.wait_ready().await?;
    let controls = open_quic(connection, stream.id(), count).await?;
    for (slot, (((send, receive), lane), control)) in
        pipes.0.into_iter().zip(lanes).zip(controls).enumerate()
    {
        let end = EngineEnd::new(pushing, send, receive);
        bridges.spawn(run(
            connection.clone(),
            end,
            lane,
            control,
            Side::Client(dial.clone(), slot as u8),
        ));
    }
    Ok((bridges, LaneMode::Tcp))
}

pub(crate) async fn accept_server(
    stream: &mut Stream,
    connection: &Connection,
    listener: &LaneListener,
    quic: &QuicOffers,
    args: &x_link::Arguments,
    pulling: bool,
    traffic: &Arc<crate::status::Traffic>,
) -> Result<(Bridges, Vec<EnginePipe>)> {
    let count = args.lanes;
    let credentials = connection.lane_credentials(stream)?;
    let mut pending = listener.register(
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
        return engine_pipes(accept_quic(stream, quic, count).await?, traffic);
    }

    let mut lanes = Vec::with_capacity(usize::from(count));
    for number in 0..count {
        let mut slot = pending.take_slot(number)?;
        let lane = slot.receive().await?;
        lanes.push((slot, lane));
    }
    let controls = accept_quic(stream, quic, count).await?;
    let mut pipes = Vec::with_capacity(lanes.len());
    let mut bridges = JoinSet::new();
    for ((slot, lane), control) in lanes.into_iter().zip(controls) {
        let (input, out) = engine_pipe()?;
        let (output, incoming) = engine_pipe()?;
        pipes.push((out, incoming));
        let end = EngineEnd::new(pulling, traffic.engine(input), traffic.engine(output));
        bridges.spawn(run(
            connection.clone(),
            end,
            lane,
            control,
            Side::Server(slot),
        ));
    }
    Ok((bridges, pipes))
}

pub(super) enum EngineEnd {
    Send(LaneSend, Box<dyn AsyncRead + Unpin + Send>),
    Receive(LaneReceive, Box<dyn AsyncWrite + Unpin + Send>),
}

impl EngineEnd {
    fn new(
        sending: bool,
        input: impl AsyncRead + Unpin + Send + 'static,
        output: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        if sending {
            Self::Send(LaneSend::default(), Box::new(input))
        } else {
            Self::Receive(LaneReceive::default(), Box::new(output))
        }
    }

    async fn drive(&mut self, lane: &mut LaneStream) -> std::result::Result<(), LaneReplayError> {
        match self {
            Self::Send(state, input) => state.send(lane, input).await,
            Self::Receive(state, output) => state.receive(lane, output).await,
        }
    }

    fn received_eof(&self) -> bool {
        matches!(self, Self::Receive(state, _) if state.is_finished())
    }
}

pub(super) enum Side {
    Client(Arc<Dial>, u8),
    Server(LaneSlot),
}

pub(super) struct Dial {
    pub(super) client: Arc<LaneClient>,
    pub(super) credentials: Arc<LaneCredentials>,
    pub(super) address: SocketAddr,
    pub(super) port: u16,
}

impl Dial {
    pub(super) async fn open(&self, connection: &Connection, slot: u8) -> Result<LaneStream> {
        self.client
            .open(self.address(connection), &self.credentials, slot)
            .await
    }

    fn address(&self, connection: &Connection) -> SocketAddr {
        if let Some(mut candidate) = connection.direct_addr()
            && candidate.ip() != self.address.ip()
        {
            candidate.set_port(self.port);
            return candidate;
        }
        self.address
    }
}

async fn read_control(control: &mut DataLane) -> Result<u8> {
    // Holding at most one byte makes reads cancellation safe when TCP fails
    // or the QUIC path changes during the wait.
    let mut byte = [0];
    ensure!(
        control.read(&mut byte).await? == 1,
        "lane recovery stream closed"
    );
    Ok(byte[0])
}

enum Event {
    Data(std::result::Result<(), LaneReplayError>),
    Control(u8),
    Path,
}

pub(super) async fn run(
    connection: Connection,
    mut end: EngineEnd,
    initial: LaneStream,
    mut control: DataLane,
    mut side: Side,
) -> Result<()> {
    let mut local_addr = initial.get_ref().0.tcp().local_addr()?;
    local_addr.set_port(0);
    let mut lane = Some(initial);
    let mut received = false;
    let mut events = connection.path_events();
    let mut path = connection.direct_path();
    let mut local = interval(Duration::from_millis(200));
    local.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        let changed_path = async {
            loop {
                events
                    .next()
                    .await
                    .context("lane control connection closed")?;
                let current = connection.direct_path();
                if current.is_some() && current != path {
                    return Ok::<_, anyhow::Error>(());
                }
            }
        };
        let missing_source = async {
            loop {
                local.tick().await;
                // TCP can keep waiting on a removed source address even after
                // QUIC has started using a different interface.
                if UdpSocket::bind(local_addr)
                    .await
                    .is_err_and(|error| error.kind() == io::ErrorKind::AddrNotAvailable)
                {
                    connection.network_change().await;
                    return;
                }
            }
        };
        let event = tokio::select! {
            biased;
            result = async { end.drive(lane.as_mut().unwrap()).await }, if lane.is_some() && !received => Event::Data(result),
            message = read_control(&mut control) => Event::Control(message?),
            changed = changed_path, if lane.is_some() && !received => { changed?; Event::Path },
            () = missing_source, if lane.is_some() && !received => Event::Path,
        };

        match event {
            Event::Data(Ok(())) if matches!(end, EngineEnd::Send(_, _)) => {
                control.write_u8(DONE).await?;
                control.shutdown().await?;
                return Ok(());
            }
            Event::Data(Ok(())) => {
                received = true;
                continue;
            }
            Event::Control(DONE) => {
                ensure!(end.received_eof(), "peer confirmed an incomplete lane");
                return Ok(());
            }
            Event::Data(Err(LaneReplayError::Socket(_))) | Event::Path => {
                drop(lane.take());
                if matches!(side, Side::Server(_)) {
                    control.write_u8(LOST).await?;
                    continue;
                }
            }
            Event::Control(REPLACE) if matches!(side, Side::Server(_)) => {}
            Event::Control(LOST) if matches!(side, Side::Client(_, _)) => {}
            Event::Data(Err(error)) => return Err(error.into()),
            Event::Control(_) => anyhow::bail!("invalid lane recovery message"),
        }

        drop(lane.take());
        let replacement = timeout(REDIAL, async {
            match &mut side {
                Side::Client(dial, slot) => {
                    control.write_u8(REPLACE).await?;
                    loop {
                        match read_control(&mut control).await? {
                            READY => break,
                            LOST => {}
                            _ => anyhow::bail!("unexpected reply to lane replacement"),
                        }
                    }
                    loop {
                        match dial.open(&connection, *slot).await {
                            Ok(socket) => break Ok(socket),
                            Err(_) => sleep(Duration::from_millis(50)).await,
                        }
                    }
                }
                Side::Server(slot) => {
                    slot.allow_replacement()?;
                    control.write_u8(READY).await?;
                    slot.receive().await
                }
            }
        })
        .await
        .context("TCP lane replacement exceeded two seconds")??;
        local_addr = replacement.get_ref().0.tcp().local_addr()?;
        local_addr.set_port(0);
        lane = Some(replacement);
        received = false;
        path = connection.direct_path();
    }
}
