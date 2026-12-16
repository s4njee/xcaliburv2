//! One TCP connection for a stream that carries a lot. The kernel then does the work that QUIC does
//! in this process, which costs less and waits less for a busy processor.
//!
//! The client asks for the service again on a stream of its QUIC connection, and the daemon offers
//! a lane that belongs to that stream. The stream stays open beside the lane: it ends with the
//! connection, and the lane with it.

use std::io;
use std::net::SocketAddr;
use std::os::fd::AsFd;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf,
};
use tokio::net::UnixStream;
use tokio::time::{sleep, timeout};
use x_link::{
    Connection, DetachedLane, LaneClient, LaneListener, LaneMode, LaneOffer, LaneReader,
    LaneStream, LaneTicket, LaneWriter, Request, SecretKey, Stream,
};

use crate::client_peer::{ClientPeer, Dialed, Way};
use crate::settings::Paths;
use crate::shared::{self, Ask};

/// A stream that carried this much is worth the lane's handshake.
pub(crate) const BULK: u64 = 4 << 20;
/// How long to look for an address that takes the lane. The daemon waits a little longer.
const DIAL: Duration = Duration::from_secs(7);
/// How long a lane may be silent before it counts as broken. QUIC finds another network by itself,
/// but a TCP connection waits for the one it began on.
const SILENCE: Duration = Duration::from_secs(5);
/// How long a lane may go on after its stream ended, to deliver what was sent last.
const LAST_WORDS: Duration = Duration::from_secs(2);

pub(crate) trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

/// The same request, with a lane.
fn on_a_lane(mut request: Request) -> Request {
    request.args.lanes = 1;
    request.args.fast_aes = xs_wire::hardware::has_aes();
    request
}

/// Where a lane can go, as the process that holds the connection sees it.
#[derive(Serialize, Deserialize)]
pub(crate) struct Offer {
    ticket: LaneTicket,
    direct: Option<SocketAddr>,
    preferred: Vec<SocketAddr>,
}

impl Offer {
    pub fn new(dialed: &Dialed, stream: &Stream) -> Result<Option<Self>> {
        Self::of(&dialed.connection, &dialed.preferred, stream)
    }

    pub fn of(
        connection: &Connection,
        preferred: &[SocketAddr],
        stream: &Stream,
    ) -> Result<Option<Self>> {
        Ok(connection.lane_ticket(stream)?.map(|ticket| Self {
            ticket,
            direct: connection.direct_addr(),
            preferred: preferred.to_vec(),
        }))
    }

    /// The fastest network first. QUIC may still be on its way there.
    fn addresses(&self, known: &[SocketAddr]) -> Vec<SocketAddr> {
        let port = self.ticket.port;
        let here = |address: &SocketAddr| {
            let mut address = *address;
            address.set_port(port);
            address
        };
        let direct = self.direct.as_ref().map(here);
        let mut addresses = x_link::by_link(
            self.preferred
                .iter()
                .copied()
                .chain(direct)
                .chain(known.iter().map(here)),
        );
        // It answers, though it is on no network of this machine.
        addresses.extend(direct.filter(|direct| !addresses.contains(direct)));
        addresses
    }
}

/// How a client asks a peer for one more stream of a connection that it uses already.
#[derive(Clone)]
pub(crate) struct Line {
    key: SecretKey,
    peer: x_link::EndpointId,
    known: Vec<SocketAddr>,
    over: Over,
}

#[derive(Clone)]
enum Over {
    Own(Connection, Vec<SocketAddr>),
    /// The one that the local daemon keeps.
    Shared(Paths, String, Way),
}

impl Line {
    /// Without a connection of the client's own, the local daemon's is meant.
    pub fn new(peer: &ClientPeer<'_>, own: Option<&Dialed>) -> Self {
        Self {
            key: peer.key.clone(),
            peer: peer.peer.key,
            known: peer.peer.addresses.clone(),
            over: match own {
                Some(dialed) => Over::Own(dialed.connection.clone(), dialed.preferred.clone()),
                None => Over::Shared(peer.paths.clone(), peer.name.clone(), peer.way()),
            },
        }
    }

    async fn ask(&self, request: Request) -> Result<(Box<dyn Duplex>, Option<Offer>)> {
        Ok(match &self.over {
            Over::Own(connection, preferred) => {
                let stream = connection.open(&request).await?;
                let offer = Offer::of(connection, preferred, &stream)?;
                (Box::new(stream), offer)
            }
            Over::Shared(paths, host, way) => {
                let ask = Ask {
                    host: host.clone(),
                    way: way.clone(),
                    request,
                    priority: 0,
                    first: 0,
                };
                let opened = shared::open(paths, ask, &[]).await?;
                let (stream, about) = opened.map_err(anyhow::Error::msg)?;
                (Box::new(stream), about.lane)
            }
        })
    }

    pub async fn open(&self, request: Request) -> Result<Box<dyn Duplex>> {
        Ok(self.ask(request).await?.0)
    }

    pub async fn lane(&self, request: Request) -> Result<Lane> {
        let (control, offer) = self.ask(on_a_lane(request)).await?;
        let offer = offer.context("the peer offered none")?;
        Lane::open(control, offer, &self.key, self.peer, &self.known).await
    }
}

/// The client's end of a lane, with the stream that it belongs to. rustls only opens it: our own
/// records cost less.
pub(crate) struct Lane {
    reader: LaneReader,
    writer: LaneWriter,
    /// Dropped with the lane, which tells the daemon.
    _control: Box<dyn Duplex>,
    pub address: SocketAddr,
    pub cipher: &'static str,
}

impl Lane {
    async fn open(
        mut control: Box<dyn Duplex>,
        offer: Offer,
        key: &SecretKey,
        peer: x_link::EndpointId,
        known: &[SocketAddr],
    ) -> Result<Self> {
        let cipher = offer.ticket.cipher;
        let client = LaneClient::new(key, peer, cipher)?.detachable();
        let credentials = offer.ticket.credentials();
        let search = async {
            let mut result = Err(anyhow::anyhow!("the peer has no direct address"));
            for address in offer.addresses(known) {
                result = client
                    .open(address, &credentials, 0)
                    .await
                    .map(|tcp| (tcp, address))
                    .with_context(|| address.to_string());
                if result.is_ok() {
                    break;
                }
            }
            result
        };
        let (tcp, address) = timeout(DIAL, search).await.context("timed out")??;
        notice_silence(&tcp)?;
        let (tcp, state) = DetachedLane::new(tcp).await?;
        let (reader, writer) = state.resume(tcp)?;
        x_link::choose_lanes(&mut control, LaneMode::Tcp).await?;
        Ok(Self {
            reader,
            writer,
            _control: control,
            address,
            cipher: cipher.name(),
        })
    }
}

/// What the daemon serves a stream on.
pub(crate) enum Carrier {
    Quic(Stream),
    Lane(Box<LaneStream>),
}

impl Carrier {
    pub fn is_lane(&self) -> bool {
        matches!(self, Self::Lane(_))
    }

    fn stream(&mut self) -> &mut dyn Duplex {
        match self {
            Self::Quic(stream) => stream,
            Self::Lane(tcp) => tcp,
        }
    }

    pub fn prioritize(&self, priority: i32) {
        if let Self::Quic(stream) = self {
            stream.prioritize(priority);
        }
    }
}

/// Offer the client a lane for this stream, and wait for it.
///
/// `None` if the client could not use it. It still has the stream that it wanted to replace.
pub(crate) async fn accept(
    stream: &mut Stream,
    fast_aes: bool,
    connection: &Connection,
    listener: &LaneListener,
) -> Result<Option<Carrier>> {
    let credentials = connection.lane_credentials(stream)?;
    let pending = listener.register(connection.peer(), credentials, 1, fast_aes)?;
    stream
        .offer_lanes(LaneOffer {
            port: listener.local_addr()?.port(),
            cipher: pending.cipher(),
        })
        .await?;
    let Ok(LaneMode::Tcp) = stream.lane_choice().await else {
        return Ok(None);
    };
    let tcp = pending.collect().await?.pop().context("no TCP lane")?;
    notice_silence(&tcp)?;
    Ok(Some(Carrier::Lane(Box::new(tcp))))
}

/// Completes soon after a lane's stream ended.
pub(crate) async fn ended(control: &mut Stream) {
    let _ = control.read_u8().await;
    sleep(LAST_WORDS).await;
}

/// Let the kernel give up on a network that went away. Neither end may stop reading for long, as
/// that looks the same.
fn notice_silence(lane: &LaneStream) -> io::Result<()> {
    let tcp = lane.get_ref().0.tcp();
    let socket = SockRef::from(tcp);
    let probe = Duration::from_secs(1);
    socket.set_tcp_keepalive(
        &TcpKeepalive::new()
            .with_time(SILENCE - 3 * probe)
            .with_interval(probe)
            .with_retries(3),
    )?;
    #[cfg(target_os = "linux")]
    socket.set_tcp_user_timeout(Some(SILENCE))?;
    Ok(())
}

/// Copy until the reader ends. A lane keeps what the kernel did not take at once, so what nothing
/// follows is flushed.
pub(crate) async fn copy(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut unflushed = false;
    loop {
        let data = tokio::select! {
            biased;
            data = reader.fill_buf() => data?,
            result = writer.flush(), if unflushed => {
                result?;
                unflushed = false;
                continue;
            }
        };
        let count = data.len();
        if count == 0 {
            return writer.flush().await;
        }
        writer.write_all(data).await?;
        reader.consume(count);
        unflushed = true;
    }
}

/// More room in the pipes and sockets between two processes: each wakes the other less often.
const ROOM: usize = 1 << 20;

/// Let more wait in a local socket.
pub(crate) fn widen(socket: &UnixStream) {
    let _ = SockRef::from(socket).set_send_buffer_size(ROOM);
}

/// Let more wait in a pipe, if this is one.
pub(crate) fn grow(pipe: &impl AsFd) {
    #[cfg(target_os = "linux")]
    let _ = nix::fcntl::fcntl(pipe, nix::fcntl::FcntlArg::F_SETPIPE_SZ(ROOM as i32));
    #[cfg(not(target_os = "linux"))]
    let _ = pipe;
}

/// Grows a pipe once it has carried a lot. Linux limits what one user's pipes may hold together,
/// and most carry little.
#[derive(Default)]
pub(crate) struct Growth(u64);

impl Growth {
    pub fn count(&mut self, bytes: usize, pipe: &impl AsFd) {
        let before = self.0;
        self.0 += bytes as u64;
        if before < BULK && self.0 >= BULK {
            grow(pipe);
        }
    }
}

impl AsyncRead for Lane {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.reader).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Lane {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer).poll_write(cx, data)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer).poll_write_vectored(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.writer.is_write_vectored()
    }
}

impl AsyncRead for Carrier {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(self.stream()).poll_read(cx, buffer)
    }
}

impl AsyncWrite for Carrier {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(self.stream()).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.stream()).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(self.stream()).poll_shutdown(cx)
    }
}
