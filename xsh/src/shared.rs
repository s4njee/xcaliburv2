//! Connections to peers that the daemon keeps, so that the next command of this user has one
//! already. A client asks for one stream over the private control socket, which then carries that
//! stream's bytes.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{
    AsyncBufRead, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf, split,
};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};
use x_link::{EndpointId, Request, ServiceRefusal, Stream};

use crate::bulk;
use crate::client_peer::{ClientPeer, Dialed, Way};
use crate::daemon::{Policy, idle_timeout};
use crate::settings::Paths;
use crate::status;

const MAX_MESSAGE: usize = 64 << 10;
const CHUNK: usize = 128 << 10;
/// Follows the last chunk of a stream that ended well.
const END: u32 = 0;
/// Follows the last chunk of any other, and is followed by the reason.
const LOST: u32 = u32::MAX;
/// How long a kept connection may be silent after a request, before another one is made.
const SILENCE: Duration = Duration::from_secs(1);
/// A peer accepts 256 streams on one connection.
const MOST_STREAMS: usize = 200;

/// A client's request, for a service that does nothing until it is told more: the request may be
/// sent twice. Its form may grow, as the daemon may be older or newer than the client.
#[derive(Serialize, Deserialize)]
pub(crate) struct Ask {
    pub host: String,
    pub way: Way,
    pub request: Request,
    pub priority: i32,
    /// The length of the stream's first bytes, which follow this message. They go with the request
    /// and may be sent twice as well. A daemon that knows nothing of them carries them after it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub first: u32,
}

fn is_zero(length: &u32) -> bool {
    *length == 0
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Ready(About),
    /// The peer refused the service.
    Refused(String),
    /// The peer cannot be reached.
    Failed(String),
    /// The client has to connect by itself.
    Unsuitable(String),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct About {
    pub path: String,
    pub rtt_us: Option<u64>,
    pub key_exchange: String,
    /// Empty from an older daemon.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cipher: String,
    /// Whether the connection was there already.
    pub kept: bool,
    /// For a request that asks for a lane.
    #[serde(default)]
    pub lane: Option<bulk::Offer>,
}

/// Add a message with its length.
pub(crate) fn append(buffer: &mut Vec<u8>, message: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(message)?;
    ensure!(data.len() <= MAX_MESSAGE, "the request is too long");
    buffer.extend_from_slice(&(data.len() as u32).to_be_bytes());
    buffer.extend_from_slice(&data);
    Ok(())
}

pub(crate) async fn receive<T: DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> Result<T> {
    let length = stream.read_u32().await? as usize;
    ensure!(length <= MAX_MESSAGE, "the message is too long");
    let mut data = vec![0; length];
    stream.read_exact(&mut data).await?;
    Ok(serde_json::from_slice(&data)?)
}

/// A connection that outlives the streams on it.
struct Shared {
    way: Way,
    dialed: Dialed,
    streams: watch::Sender<usize>,
    /// Another connection took its place, so it is only kept for the streams that it has.
    retired: AtomicBool,
    tracked: status::Connected,
}

/// One stream's share of a connection, which keeps it from being idle.
struct Use(Arc<Shared>);

impl Use {
    fn new(shared: &Arc<Shared>) -> Self {
        shared.streams.send_modify(|count| *count += 1);
        shared.tracked.seen();
        Self(shared.clone())
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        self.0.streams.send_modify(|count| *count -= 1);
    }
}

impl Shared {
    fn retire(&self) {
        self.retired.store(true, SeqCst);
        self.streams.send_modify(|_| ());
    }

    /// Completes once no stream was open for a while.
    async fn idle(&self, policy: &Policy) {
        let mut streams = self.streams.subscribe();
        loop {
            let _ = streams.wait_for(|count| *count == 0).await;
            if self.retired.load(SeqCst) {
                return;
            }
            tokio::select! {
                _ = streams.changed() => {}
                () = sleep(idle_timeout(policy)) => return,
            }
        }
    }
}

/// The connection to one peer, locked while it is dialed, so that many clients wait for one.
#[derive(Default)]
struct Slot {
    current: tokio::sync::Mutex<Option<Arc<Shared>>>,
    /// When the last dial failed, and why, for the clients that waited for it.
    failure: Mutex<Option<(Instant, String)>>,
}

pub(crate) struct Pool {
    paths: Paths,
    policy: Arc<Policy>,
    status: Arc<status::State>,
    /// One for each peer, and one more for clients that insist on the LAN.
    slots: Mutex<HashMap<(EndpointId, bool), Arc<Slot>>>,
}

enum Opened {
    Stream(Use, Stream, bool),
    Unsuitable(String),
}

impl Pool {
    pub fn new(paths: &Paths, policy: Arc<Policy>, status: Arc<status::State>) -> Self {
        Self {
            paths: paths.clone(),
            policy,
            status,
            slots: Mutex::default(),
        }
    }

    /// Carry one stream between a local client and a peer.
    pub async fn serve(self: &Arc<Self>, mut client: UnixStream, ask: Ask) -> Result<()> {
        let length = ask.first as usize;
        ensure!(length <= MAX_MESSAGE, "the first bytes are too long");
        let mut first = vec![0; length];
        client.read_exact(&mut first).await?;
        let opened = self.open(&ask, &first).await;
        let (answer, carried) = match opened {
            Ok(Opened::Stream(shared, stream, kept)) => {
                let info = shared.0.dialed.connection.info();
                let about = About {
                    path: info.path.to_owned(),
                    rtt_us: info.rtt.map(|rtt| rtt.as_micros() as u64),
                    key_exchange: info.key_exchange.to_owned(),
                    cipher: info.cipher.to_owned(),
                    kept,
                    lane: bulk::Offer::new(&shared.0.dialed, &stream)?,
                };
                (Answer::Ready(about), Some((shared, stream)))
            }
            Ok(Opened::Unsuitable(reason)) => (Answer::Unsuitable(reason), None),
            Err(error) => match error.downcast::<ServiceRefusal>() {
                Ok(refusal) => (Answer::Refused(refusal.0), None),
                Err(error) => (Answer::Failed(format!("{error:#}")), None),
            },
        };
        let mut message = Vec::new();
        append(&mut message, &answer)?;
        client.write_all(&message).await?;
        let Some((shared, stream)) = carried else {
            return Ok(());
        };
        carry(client, stream, &shared.0, &ask.request.service).await
    }

    async fn open(self: &Arc<Self>, ask: &Ask, first: &[u8]) -> Result<Opened> {
        loop {
            let (shared, kept) = match self.connection(ask).await? {
                Ok(found) => found,
                Err(reason) => return Ok(Opened::Unsuitable(reason)),
            };
            let connection = &shared.0.dialed.connection;
            let patience = SILENCE + 3 * connection.info().rtt.unwrap_or_default();
            let opened = tokio::select! {
                opened = connection.open_with(&ask.request, first) => opened,
                // The peer may have restarted or moved since, so ask again on a new connection.
                () = connection.silent(patience), if kept => Err(anyhow::anyhow!("no answer")),
            };
            match opened {
                Ok(stream) => {
                    stream.prioritize(ask.priority);
                    return Ok(Opened::Stream(shared, stream, kept));
                }
                Err(error) if kept && !error.is::<ServiceRefusal>() => {
                    self.forget(&shared.0).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn slot(&self, way: &Way) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap();
        slots.entry((way.key, way.lan_only)).or_default().clone()
    }

    /// The connection to use and whether it was there already, or why this daemon has none.
    async fn connection(
        self: &Arc<Self>,
        ask: &Ask,
    ) -> Result<std::result::Result<(Use, bool), String>> {
        let trusted = |policy: &Policy| policy.settings.read().unwrap().peer(ask.way.key).is_some();
        if !trusted(&self.policy) {
            return Ok(Err("the local xshd does not know this peer".into()));
        }
        let slot = self.slot(&ask.way);
        let asked = Instant::now();
        let mut current = slot.current.lock().await;
        if let Some(shared) = &*current
            && shared.way == ask.way
            && !shared.dialed.connection.is_closed()
        {
            if *shared.streams.borrow() >= MOST_STREAMS {
                return Ok(Err("too many streams are open".into()));
            }
            return Ok(Ok((Use::new(shared), true)));
        }
        if let Some(other) = current.take() {
            other.retire();
        }
        let peer = ClientPeer::find(&self.paths, &ask.host, ask.way.lan_only)?;
        let Some(peer) = peer.filter(|peer| peer.way() == ask.way) else {
            return Ok(Err(
                "the local xshd has another address for this peer".into()
            ));
        };
        if let Some((at, reason)) = &*slot.failure.lock().unwrap()
            && *at >= asked
        {
            bail!("{reason}");
        }
        let dialed = match peer.dial(false, false).await {
            Ok(dialed) => dialed,
            Err(error) => {
                *slot.failure.lock().unwrap() = Some((Instant::now(), format!("{error:#}")));
                return Err(error);
            }
        };
        let shared = Arc::new(Shared {
            way: ask.way.clone(),
            tracked: self.status.reach(Arc::new(dialed.connection.clone())),
            dialed,
            streams: watch::Sender::new(0),
            retired: AtomicBool::new(false),
        });
        let first = Use::new(&shared);
        *current = Some(shared.clone());
        tokio::spawn(self.clone().keep(shared));
        Ok(Ok((first, false)))
    }

    /// Take this connection from the pool, if it is still there.
    async fn forget(&self, shared: &Arc<Shared>) {
        shared.retire();
        let slot = self.slot(&shared.way);
        let mut current = slot.current.lock().await;
        if current
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, shared))
        {
            *current = None;
        }
    }

    /// Close a connection once it is of no more use.
    async fn keep(self: Arc<Self>, shared: Arc<Shared>) {
        let connection = &shared.dialed.connection;
        let mut changes = self.policy.changes.subscribe();
        let trusted = || {
            let settings = self.policy.settings.read().unwrap();
            settings.peer(shared.way.key).is_some()
        };
        let revoked = async { while trusted() && changes.changed().await.is_ok() {} };
        tokio::pin!(revoked);
        loop {
            tokio::select! {
                _ = connection.closed() => break,
                () = &mut revoked => {
                    connection.close(1, b"peer authorization changed");
                    break;
                }
                () = shared.idle(&self.policy) => {
                    let slot = self.slot(&shared.way);
                    let mut current = slot.current.lock().await;
                    if *shared.streams.borrow() != 0 {
                        continue;
                    }
                    if current.as_ref().is_some_and(|known| Arc::ptr_eq(known, &shared)) {
                        *current = None;
                    }
                    connection.close(0, b"connection idle");
                    break;
                }
            }
        }
        self.forget(&shared).await;
        let _ = timeout(Duration::from_secs(1), shared.dialed.link.close()).await;
    }

    /// Let the peers know that this daemon ends.
    pub async fn close(&self) {
        let slots: Vec<_> = self.slots.lock().unwrap().drain().collect();
        let mut closing = tokio::task::JoinSet::new();
        for (_, slot) in slots {
            closing.spawn(async move {
                // One that is being dialed ends with the daemon.
                let shared = slot
                    .current
                    .try_lock()
                    .ok()
                    .and_then(|mut slot| slot.take());
                if let Some(shared) = shared {
                    let _ = timeout(Duration::from_secs(1), shared.dialed.link.close()).await;
                }
            });
        }
        while closing.join_next().await.is_some() {}
    }
}

/// Copy until the stream ends, the client leaves or the connection is lost.
async fn carry(client: UnixStream, stream: Stream, shared: &Shared, service: &str) -> Result<()> {
    let activity = shared.tracked.activity();
    let _service = status::Service::start(&activity.services, service);
    let (mut from_peer, mut to_peer) = split(activity.traffic.network(stream));
    let watched = client.as_fd().try_clone_to_owned()?;
    let (mut from_client, mut to_client) = client.into_split();
    let up = async {
        let mut buffer = vec![0; CHUNK];
        loop {
            match from_client.read(&mut buffer).await {
                Ok(0) => {
                    let _ = to_peer.shutdown().await;
                    break;
                }
                Ok(count) if to_peer.write_all(&buffer[..count]).await.is_ok() => {}
                // The peer wants no more, or the client is gone.
                _ => break,
            }
        }
        std::future::pending::<()>().await;
    };
    let connection = &shared.dialed.connection;
    let down = async {
        let active = connection.watch_active();
        tokio::pin!(active);
        let mut buffer = vec![0; 4 + CHUNK];
        loop {
            let result = tokio::select! {
                biased;
                result = from_peer.read(&mut buffer[4..]) => result,
                error = &mut active => Err(error),
            };
            let length = match result {
                Ok(0) => {
                    to_client.write_u32(END).await?;
                    return to_client.shutdown().await;
                }
                Ok(count) => {
                    buffer[..4].copy_from_slice(&(count as u32).to_be_bytes());
                    4 + count
                }
                Err(error) => {
                    let mut message = LOST.to_be_bytes().to_vec();
                    message.extend_from_slice(error.to_string().as_bytes());
                    to_client.write_all(&message).await?;
                    return to_client.shutdown().await;
                }
            };
            to_client.write_all(&buffer[..length]).await?;
        }
    };
    // Copying alone would not notice this while the peer neither reads nor writes. A client that
    // has its answer leaves at once, so give its last words a second to be copied.
    let left = async {
        loop {
            sleep(Duration::from_secs(1)).await;
            if gone(&watched) {
                sleep(Duration::from_secs(1)).await;
                return;
            }
        }
    };
    tokio::select! {
        () = up => {}
        () = left => {}
        // An error here is a client that left.
        _ = down => {}
    }
    Ok(())
}

/// Whether the client closed its socket, rather than only its own direction of it.
fn gone(client: &OwnedFd) -> bool {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    if !cfg!(target_os = "linux") {
        // Other systems report both alike. The stream then ends when the peer ends it.
        return false;
    }
    let mut sockets = [PollFd::new(client.as_fd(), PollFlags::empty())];
    matches!(poll(&mut sockets, PollTimeout::ZERO), Ok(1))
}

/// The client's end: a stream to a peer that the local daemon carries.
pub(crate) struct Carried {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    /// The chunk length that is being read.
    header: Vec<u8>,
    /// What is left of the current chunk.
    left: usize,
    ended: bool,
    reason: Option<Vec<u8>>,
}

/// A stream through the local daemon, or why the client has to dial by itself.
///
/// `first` goes to the peer with the request, unless it is too long for that: then it follows.
pub(crate) async fn open(
    paths: &Paths,
    mut ask: Ask,
    first: &[u8],
) -> Result<std::result::Result<(Carried, About), String>> {
    ask.first = if first.len() <= MAX_MESSAGE {
        first.len() as u32
    } else {
        0
    };
    let Some(mut stream) = crate::control::open(&paths.control, &paths.config, &ask, first).await
    else {
        return Ok(Err("no local xshd answers".into()));
    };
    let Ok(answer) = receive::<Answer>(&mut stream).await else {
        return Ok(Err("the local xshd stopped".into()));
    };
    let about = match answer {
        Answer::Ready(about) => about,
        Answer::Refused(reason) => return Err(ServiceRefusal(reason).into()),
        Answer::Failed(reason) => return Err(anyhow::Error::msg(reason).context("the local xshd")),
        Answer::Unsuitable(reason) => return Ok(Err(reason)),
    };
    let (reader, writer) = stream.into_split();
    let carried = Carried {
        reader: BufReader::with_capacity(CHUNK, reader),
        writer,
        header: Vec::with_capacity(4),
        left: 0,
        ended: false,
        reason: None,
    };
    Ok(Ok((carried, about)))
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "the local xshd stopped")
}

impl AsyncRead for Carried {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        while !this.ended && output.remaining() != 0 {
            // A daemon that stops with input it has not read resets the socket.
            let data = ready!(Pin::new(&mut this.reader).poll_fill_buf(cx)).unwrap_or_default();
            let available = data.len();
            if let Some(reason) = &mut this.reason {
                if available == 0 {
                    return Poll::Ready(Err(io::Error::other(
                        String::from_utf8_lossy(reason).into_owned(),
                    )));
                }
                reason.extend_from_slice(data);
                Pin::new(&mut this.reader).consume(available);
                continue;
            }
            if available == 0 {
                return Poll::Ready(Err(stopped()));
            }
            if this.left != 0 {
                let count = available.min(this.left).min(output.remaining());
                output.put_slice(&data[..count]);
                this.left -= count;
                Pin::new(&mut this.reader).consume(count);
                return Poll::Ready(Ok(()));
            }
            let count = available.min(4 - this.header.len());
            this.header.extend_from_slice(&data[..count]);
            Pin::new(&mut this.reader).consume(count);
            if let Ok(header) = <[u8; 4]>::try_from(this.header.as_slice()) {
                this.header.clear();
                match u32::from_be_bytes(header) {
                    END => this.ended = true,
                    LOST => this.reason = Some(Vec::new()),
                    length => this.left = length as usize,
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Carried {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.writer)
            .poll_write(cx, data)
            .map_err(|_| stopped())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.writer).poll_shutdown(cx)
    }
}
