//! `--direct` (F9): file data on TCP connections of its own, beside the ssh session that
//! started the transfer, sealed with AES-256-GCM or ChaCha20-Poly1305.
//!
//! ssh stays the authentication and the control channel: it starts the server, carries the
//! listings, requests and every other frame, and is where the two ends agree on the data
//! connections. After the configuration frames:
//!
//! 1. The client asks (`DIRECT_REQUEST`: how many streams, and a port or 0).
//! 2. The server listens on the address the ssh connection reached it at (`SSH_CONNECTION`)
//!    and answers inside ssh (`DIRECT_OFFER`): that address, the port, and a fresh random
//!    256-bit key for this transfer alone. Port 0 means it declined.
//! 3. The client opens one connection per stream. On each it says the stream's index in
//!    clear, then sends a hello sealed with the key; the server answers with a sealed ack.
//!    Each side proves it holds the key before anything else is trusted, so a connection
//!    from or to anyone else (a scanner, another server on that port, an ssh tunnel's far end)
//!    fails its handshake and is dropped.
//! 4. The client says on the control stream whether every stream is up (`DIRECT_DONE`). If
//!    not, both ends drop them and the data stays on ssh, as without `--direct`.
//!
//! From then on DATA frames go as with `DATA_STREAMS`: one stream per sending worker (see
//! `data_tx` in transfer/sender.rs). On each connection, records go one way: a u32
//! little-endian length, then the sealed record. Inside, the first byte says what it is:
//! data, the hello, the ack, or the end of the stream. A stream that stops without its
//! sealed end is an error, so a connection cut by anyone else cannot pass for a finished one.
//! Current peers derive keys per stream and direction and rotate them as counters advance.
//! The nonce includes the direction, stream index and full record counter.

use std::io::{self, BufWriter, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_lc_rs::digest;
use xs_wire::algorithms::{Aead, DirectKeySchedule};
use xs_wire::{frame_type, Decoder, Encoder};

use crate::direct_secret::{self, RecordKey, SecretMemory, KEY_LEN, TAG_LEN};

pub use xs_wire::algorithms::DirectSuite as Suite;

/// The most a record carries: what one write of the stream's 256 KiB buffer hands over.
pub const RECORD: usize = 256 << 10;
/// At most this many streams, whatever is asked.
pub const MAX_STREAMS: u32 = 16;
/// How many when `-j` was not given. On a 10 Gb/s link two or three carry as much as eight, and
/// each one costs both ends another thread, its wakeups and its smaller batches.
const DEFAULT_STREAMS: u32 = 3;

/// The streams to ask for with `-j` at `jobs` (0: not given).
pub fn streams(jobs: i64) -> u32 {
    if jobs > 0 {
        (crate::parallel::sender_jobs(jobs) as u32).min(MAX_STREAMS)
    } else {
        DEFAULT_STREAMS
    }
}
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server waits for all the connections.
const ACCEPT_DEADLINE: Duration = Duration::from_secs(10);
/// A data stream's reader wakes this often to see if the transfer stopped.
pub const POLL: Duration = Duration::from_millis(100);
/// What precedes a record's body: its length, and the kind, which is sealed with it.
const RECORD_HEAD: usize = 5;
const HELLO: &[u8] = b"xs-direct 1 hello";
const ACK: &[u8] = b"xs-direct 1 ack";
/// Including the handshake and end records. Each epoch carries at most 4 GiB of user data.
const RECORDS_PER_KEY: u64 = 1 << 14;

/// What a sealed record holds, its first byte.
const KIND_DATA: u8 = 0;
const KIND_END: u8 = 1;
const KIND_HELLO: u8 = 2;
const KIND_ACK: u8 = 3;

/// Which way a record goes, in its nonce.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    ToServer = 0,
    ToClient = 1,
}

fn nonce(way: Way, index: u8, counter: u64) -> [u8; 12] {
    let mut bytes = [0u8; 12];
    bytes[0] = way as u8;
    bytes[1] = index;
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    bytes
}

#[derive(Clone)]
enum SessionKeys {
    Legacy(Arc<RecordKey>),
    Derived { secret: Arc<SecretMemory>, algorithm: Aead },
}

impl SessionKeys {
    fn new(offer: &Offer, streams: u32, suite: Suite) -> io::Result<Self> {
        let algorithm = suite.aead();
        match suite.key_schedule() {
            DirectKeySchedule::RawKey => Ok(Self::Legacy(Arc::new(RecordKey::new(algorithm, offer.key())?))),
            DirectKeySchedule::HkdfSha256 => {
                // Both ends normalize the same setup, including a relayed offer.
                let mut transcript = Encoder::new();
                transcript.raw(b"xs-direct v2").byte(suite as u8).var(u64::from(streams));
                offer.encode_endpoint(&mut transcript);
                let hash = digest::digest(&digest::SHA256, &transcript.bytes);
                let secret = Arc::new(direct_secret::extract(hash.as_ref(), offer.key())?);
                Ok(Self::Derived { secret, algorithm })
            }
        }
    }

    fn key(&self, way: Way, index: u8, epoch: u64) -> io::Result<Arc<RecordKey>> {
        match self {
            Self::Legacy(key) => Ok(key.clone()),
            Self::Derived { secret, algorithm } => {
                let mut info = Encoder::new();
                let lane = [way as u8, index];
                info.raw(b"xs-direct v2 record key").raw(&lane).raw(&epoch.to_be_bytes());
                let key = direct_secret::expand(secret.as_ref().as_ref(), &info.bytes)?;
                Ok(Arc::new(RecordKey::new(*algorithm, key.as_ref())?))
            }
        }
    }
}

struct TrafficKeys {
    session: SessionKeys,
    key: Arc<RecordKey>,
    way: Way,
    index: u8,
    epoch: u64,
}

impl TrafficKeys {
    fn new(session: &SessionKeys, way: Way, index: u8) -> io::Result<Self> {
        Ok(Self { session: session.clone(), key: session.key(way, index, 0)?, way, index, epoch: 0 })
    }

    fn at(&mut self, counter: u64) -> io::Result<&RecordKey> {
        let epoch = counter / RECORDS_PER_KEY;
        if epoch != self.epoch {
            self.key = self.session.key(self.way, self.index, epoch)?;
            self.epoch = epoch;
        }
        Ok(&self.key)
    }
}

/// A whole record on the wire: its length, then `kind` and `body` sealed.
fn sealed(keys: &mut TrafficKeys, counter: u64, kind: u8, body: &[u8]) -> io::Result<Vec<u8>> {
    let mut record = Vec::with_capacity(RECORD_HEAD + body.len() + TAG_LEN);
    record.resize(RECORD_HEAD, 0);
    record.extend_from_slice(body);
    seal_in_place(keys, counter, kind, &mut record)?;
    Ok(record)
}

/// Seal `record`, whose body starts at `RECORD_HEAD`, where it stands: fill in its length and
/// kind, and append the tag.
fn seal_in_place(keys: &mut TrafficKeys, counter: u64, kind: u8, record: &mut Vec<u8>) -> io::Result<()> {
    record.resize(record.len() + TAG_LEN, 0);
    let len = (record.len() - 4) as u32;
    record[..4].copy_from_slice(&len.to_le_bytes());
    record[4] = kind;
    let nonce = nonce(keys.way, keys.index, counter);
    keys.at(counter)?.seal(&nonce, &mut record[4..])
}

fn forged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a direct data stream sent a record that does not open with the transfer's key")
}

/// Bytes taken from a stream: the record being read or handed out, and perhaps the start of
/// the next. One buffer serves the whole stream; records are opened where they arrived.
#[derive(Default)]
struct Incoming {
    bytes: Vec<u8>,
    have: usize,
    /// The finished record's length, dropped when the next is read.
    done: usize,
}

impl Incoming {
    /// Read until `want` bytes are held, taking up to `ahead` more if they are there. What has
    /// arrived is kept when a read times out, so the caller can try again.
    fn fill(&mut self, stream: &mut TcpStream, want: usize, ahead: usize) -> io::Result<bool> {
        if self.bytes.len() < want + ahead {
            self.bytes.resize(want + ahead, 0);
        }
        while self.have < want {
            let read = stream.read(&mut self.bytes[self.have..want + ahead])?;
            if read == 0 {
                return Ok(false);
            }
            self.have += read;
        }
        Ok(true)
    }
}

/// Read one record and open it in place: its kind, and where in `incoming` its body is.
/// `None` is the stream's end between records. `ahead` is how much of what follows may be
/// taken too: nothing during the handshake, whose buffer is not the stream's.
fn read_record(
    stream: &mut TcpStream,
    incoming: &mut Incoming,
    keys: &mut TrafficKeys,
    counter: u64,
    ahead: usize,
) -> io::Result<Option<(u8, Range<usize>)>> {
    if incoming.done > 0 {
        incoming.bytes.copy_within(incoming.done..incoming.have, 0);
        incoming.have -= incoming.done;
        incoming.done = 0;
    }
    if !incoming.fill(stream, 4, 0)? {
        return if incoming.have == 0 { Ok(None) } else { Err(cut()) };
    }
    let len = u32::from_le_bytes(incoming.bytes[..4].try_into().unwrap()) as usize;
    if !(1 + TAG_LEN..=1 + RECORD + TAG_LEN).contains(&len) {
        return Err(forged());
    }
    if !incoming.fill(stream, 4 + len, ahead)? {
        return Err(cut());
    }
    let nonce = nonce(keys.way, keys.index, counter);
    let plain_len = keys.at(counter)?.open(&nonce, &mut incoming.bytes[4..4 + len]).ok_or_else(forged)?;
    incoming.done = 4 + len;
    Ok(Some((incoming.bytes[4], RECORD_HEAD..4 + plain_len)))
}

fn cut() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "a direct data stream was cut short")
}

/// The sending end of one data stream: each write is one sealed record.
pub struct SealedWriter {
    stream: TcpStream,
    keys: TrafficKeys,
    counter: u64,
    failed: bool,
    /// The record being filled, sealed and sent from here: room for its head, then its body.
    record: Vec<u8>,
}

impl SealedWriter {
    /// Seal what `record` holds and send it.
    fn send_record(&mut self, kind: u8) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the direct data stream already failed"));
        }
        let result = (|| {
            let counter = self.counter;
            self.counter = next_counter(counter)?;
            self.record.resize(self.record.len().max(RECORD_HEAD), 0);
            seal_in_place(&mut self.keys, counter, kind, &mut self.record)?;
            self.stream.write_all(&self.record)
        })();
        self.record.truncate(RECORD_HEAD);
        self.failed |= result.is_err();
        result
    }

    fn send_pending(&mut self) -> io::Result<()> {
        if self.record.len() > RECORD_HEAD {
            self.send_record(KIND_DATA)?;
        }
        Ok(())
    }
}

/// Bytes wait in the record until it is full or the caller flushes, so a frame's header
/// shares a record with its payload.
impl Write for SealedWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "the direct data stream already failed"));
        }
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.record.is_empty() {
            self.record.reserve_exact(RECORD_HEAD + RECORD + TAG_LEN);
            self.record.resize(RECORD_HEAD, 0);
        }
        let take = buffer.len().min(RECORD_HEAD + RECORD - self.record.len());
        self.record.extend_from_slice(&buffer[..take]);
        if self.record.len() == RECORD_HEAD + RECORD {
            self.send_record(KIND_DATA)?;
        }
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_pending()?;
        self.stream.flush()
    }
}

impl Drop for SealedWriter {
    fn drop(&mut self) {
        if !self.failed && self.send_pending().and_then(|()| self.send_record(KIND_END)).is_ok() {
            let _ = self.stream.shutdown(std::net::Shutdown::Write);
        }
    }
}

/// The receiving end of one data stream. Reads time out every `POLL` (as
/// `ErrorKind::WouldBlock` or `TimedOut`) so its reader can see if the transfer stopped; a
/// call after that carries on where it was.
pub struct SealedReader {
    stream: TcpStream,
    keys: TrafficKeys,
    counter: u64,
    incoming: Incoming,
    /// What is left to hand out of the opened record in `incoming`.
    plain: Range<usize>,
    ended: bool,
}

impl Read for SealedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.plain.is_empty() {
            if self.ended {
                return Ok(0);
            }
            let next = next_counter(self.counter)?;
            // With a record's body comes the next one's length, when it is there.
            let record = read_record(&mut self.stream, &mut self.incoming, &mut self.keys, self.counter, 4)?;
            let Some((kind, body)) = record else {
                return Err(cut());
            };
            self.counter = next;
            match kind {
                KIND_DATA => self.plain = body,
                KIND_END if body.is_empty() => self.ended = true,
                _ => return Err(forged()),
            }
        }
        let take = buffer.len().min(self.plain.len());
        buffer[..take].copy_from_slice(&self.incoming.bytes[self.plain.start..self.plain.start + take]);
        self.plain.start += take;
        Ok(take)
    }
}

fn next_counter(counter: u64) -> io::Result<u64> {
    counter.checked_add(1).ok_or_else(|| io::Error::other("the direct data stream exhausted its record counter"))
}

/// The data streams of one transfer, as this end uses them.
#[derive(Default)]
pub struct Streams {
    pub writers: Vec<SealedWriter>,
    pub readers: Vec<SealedReader>,
}

/// `DIRECT_REQUEST`: how many streams the client wants, and the port it asks the server to
/// listen on (0: any).
pub fn encode_request(streams: u32, port: u16) -> Vec<u8> {
    let mut e = Encoder::new();
    e.var(u64::from(streams)).var(u64::from(port));
    e.bytes
}

pub fn decode_request(payload: &[u8]) -> io::Result<(u32, u16)> {
    let mut d = Decoder::new(payload);
    let bad = |_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed direct request");
    let streams = d.var().map_err(bad)?;
    let port = d.var().map_err(bad)?;
    if !d.is_empty() || streams == 0 || streams > u64::from(MAX_STREAMS) || port > u64::from(u16::MAX) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed direct request"));
    }
    Ok((streams as u32, port as u16))
}

pub(crate) enum HandshakePayload {
    Control(Vec<u8>),
    Offer(SecretMemory),
}

impl AsRef<[u8]> for HandshakePayload {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Control(bytes) => bytes,
            Self::Offer(bytes) => bytes.as_ref(),
        }
    }
}

impl AsMut<[u8]> for HandshakePayload {
    fn as_mut(&mut self) -> &mut [u8] {
        match self {
            Self::Control(bytes) => bytes,
            Self::Offer(bytes) => bytes.as_mut(),
        }
    }
}

pub(crate) fn read_handshake(
    input: &mut impl Read,
    keepalive: bool,
    features: u64,
) -> io::Result<Option<(u8, HandshakePayload)>> {
    crate::protocol::read_checked_with(input, keepalive, features, |kind, len| match kind {
        frame_type::DIRECT_OFFER | frame_type::DIRECT_CONNECT => Ok(HandshakePayload::Offer(SecretMemory::new(len)?)),
        _ => Ok(HandshakePayload::Control(xs_wire::frame::allocate_payload(len)?)),
    })
}

fn write_secret_frame<W: Write>(writer: &mut BufWriter<W>, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
    writer.flush()?;
    xs_wire::frame::write_frame_parts(writer.get_mut(), kind, parts)?;
    writer.get_mut().flush()
}

pub(crate) fn relay_offer<W: Write>(writer: &mut BufWriter<W>, streams: u32, offer: &[u8]) -> io::Result<()> {
    write_secret_frame(writer, frame_type::DIRECT_CONNECT, &[&streams.to_be_bytes(), offer])
}

/// `DIRECT_OFFER`: where to connect, and the key; port 0 declines.
pub struct Offer {
    pub address: Option<IpAddr>,
    pub port: u16,
    key: Option<SecretMemory>,
}

impl Offer {
    pub fn declined() -> Offer {
        Offer { address: None, port: 0, key: None }
    }

    fn key(&self) -> &[u8] {
        self.key.as_ref().map_or(&[0; KEY_LEN], AsRef::as_ref)
    }

    pub fn write<W: Write>(&self, writer: &mut BufWriter<W>, relay_streams: Option<u32>) -> io::Result<()> {
        let mut e = Encoder::new();
        self.encode_endpoint(&mut e);
        if let Some(streams) = relay_streams {
            write_secret_frame(writer, frame_type::DIRECT_CONNECT, &[&streams.to_be_bytes(), &e.bytes, self.key()])
        } else {
            write_secret_frame(writer, frame_type::DIRECT_OFFER, &[&e.bytes, self.key()])
        }
    }

    fn encode_endpoint(&self, encoder: &mut Encoder) {
        encoder.str(self.address.map(|address| address.to_string()).unwrap_or_default().as_bytes()).var(u64::from(self.port));
    }

    pub fn decode(payload: &[u8]) -> io::Result<Offer> {
        let (address, port, encoded_key) = Self::parse(payload)?;
        let key = if address.is_some() && port != 0 {
            let mut key = SecretMemory::new(KEY_LEN)?;
            key.as_mut().copy_from_slice(encoded_key);
            Some(key)
        } else {
            None
        };
        Ok(Offer { address, port, key })
    }

    pub fn parse(payload: &[u8]) -> io::Result<(Option<IpAddr>, u16, &[u8])> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed direct offer");
        let mut d = Decoder::new(payload);
        let address = d.str().map_err(|_| bad())?;
        let port = d.var().map_err(|_| bad())?;
        let key = d.raw(KEY_LEN).map_err(|_| bad())?;
        if !d.is_empty() || port > u64::from(u16::MAX) {
            return Err(bad());
        }
        let address = if address.is_empty() {
            None
        } else {
            Some(std::str::from_utf8(address).ok().and_then(|text| text.parse().ok()).ok_or_else(bad)?)
        };
        Ok((address, port as u16, key))
    }
}

/// The address the ssh connection reached this server at: where the client can find it.
pub fn server_address() -> Option<IpAddr> {
    let connection = std::env::var("SSH_CONNECTION").ok()?;
    connection.split_whitespace().nth(2)?.parse().ok()
}

fn random_key() -> io::Result<SecretMemory> {
    let mut key = SecretMemory::new(KEY_LEN)?;
    aws_lc_rs::rand::fill(key.as_mut()).map_err(|_| io::Error::other("no system randomness for the direct key"))?;
    Ok(key)
}

/// The server's side while the client connects: a listener, and the streams that have
/// proved the key so far, by index.
pub struct Listening {
    stop: Arc<AtomicBool>,
    accepted: Arc<Mutex<Vec<Option<TcpStream>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    keys: SessionKeys,
}

/// Listen for `streams` connections on `port` (0: any) at `address`. The offer to send, or
/// the reason there is none.
pub fn listen(address: IpAddr, port: u16, streams: u32, suite: Suite) -> io::Result<(Listening, Offer)> {
    let listener = TcpListener::bind(SocketAddr::new(address, port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let offer = Offer { address: Some(address), port, key: Some(random_key()?) };
    let keys = SessionKeys::new(&offer, streams, suite)?;
    let stop = Arc::new(AtomicBool::new(false));
    let accepted: Arc<Mutex<Vec<Option<TcpStream>>>> = Arc::new(Mutex::new((0..streams).map(|_| None).collect()));
    let thread = {
        let (stop, accepted, keys) = (stop.clone(), accepted.clone(), keys.clone());
        crate::context::spawn_named("direct-accept", move || accept_all(listener, &keys, &accepted, &stop))?
    };
    Ok((Listening { stop, accepted, thread: Some(thread), keys }, offer))
}

fn accept_all(listener: TcpListener, keys: &SessionKeys, accepted: &Mutex<Vec<Option<TcpStream>>>, stop: &AtomicBool) {
    let deadline = Instant::now() + ACCEPT_DEADLINE;
    std::thread::scope(|scope| {
        while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            if accepted.lock().unwrap().iter().all(Option::is_some) {
                return;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    // Each on its own thread: one slow or hostile connection holds up no other.
                    crate::context::spawn_scoped(scope, move || {
                        let _ = server_handshake(stream, keys, accepted);
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    });
}

/// A connection's index, its sealed hello, then the sealed ack once it is stored: a client
/// that gets the ack knows the server holds this stream.
fn server_handshake(mut stream: TcpStream, keys: &SessionKeys, accepted: &Mutex<Vec<Option<TcpStream>>>) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let mut index = [0u8; 1];
    stream.read_exact(&mut index)?;
    let index = index[0];
    if usize::from(index) >= accepted.lock().unwrap().len() {
        return Err(forged());
    }
    let mut inbound = TrafficKeys::new(keys, Way::ToServer, index)?;
    let mut incoming = Incoming::default();
    let Some((KIND_HELLO, body)) = read_record(&mut stream, &mut incoming, &mut inbound, 0, 0)? else {
        return Err(forged());
    };
    if &incoming.bytes[body] != HELLO {
        return Err(forged());
    }
    let mut outbound = TrafficKeys::new(keys, Way::ToClient, index)?;
    let ack = sealed(&mut outbound, 0, KIND_ACK, ACK)?;
    {
        let mut accepted = accepted.lock().unwrap();
        let Some(slot) = accepted.get_mut(usize::from(index)) else { return Err(forged()) };
        if slot.is_some() {
            // Already taken: a replay of another connection's hello.
            return Err(forged());
        }
        *slot = Some(stream.try_clone()?);
    }
    stream.write_all(&ack)
}

impl Listening {
    /// The client's verdict (`DIRECT_DONE`): with it, the streams this side uses, `sending`
    /// if this side sends the file data. Without, nothing, and the data stays on ssh.
    pub fn finish(mut self, client_ok: bool, sending: bool) -> io::Result<Streams> {
        if !client_ok {
            self.stop.store(true, Ordering::Relaxed);
            return Ok(Streams::default());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let accepted = std::mem::take(&mut *self.accepted.lock().unwrap());
        let mut streams = Streams::default();
        for (index, stream) in accepted.into_iter().enumerate() {
            // The client saw every ack, so every stream is here.
            let stream =
                stream.ok_or_else(|| io::Error::other("protocol error: the client accepted direct streams this side lacks"))?;
            add(&mut streams, stream, &self.keys, index as u8, sending, Way::ToClient, Way::ToServer)?;
        }
        Ok(streams)
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A stream after its handshake: a writer sealing toward the peer, or a reader opening what
/// comes from it. Counters start at 1, past the handshake's records.
fn add(
    streams: &mut Streams,
    stream: TcpStream,
    keys: &SessionKeys,
    index: u8,
    sending: bool,
    out: Way,
    inward: Way,
) -> io::Result<()> {
    if sending {
        stream.set_read_timeout(None)?;
        streams.writers.push(SealedWriter {
            stream,
            keys: TrafficKeys::new(keys, out, index)?,
            counter: 1,
            failed: false,
            record: Vec::new(),
        });
    } else {
        stream.set_read_timeout(Some(POLL))?;
        streams.readers.push(SealedReader {
            stream,
            keys: TrafficKeys::new(keys, inward, index)?,
            counter: 1,
            incoming: Incoming::default(),
            plain: 0..0,
            ended: false,
        });
    }
    Ok(())
}

/// The client's side: connect every stream and check each ack. All of them, or an error
/// that says which failed; the caller then tells the server and goes on without.
pub fn connect(offer: Offer, streams: u32, sending: bool, suite: Suite) -> io::Result<Streams> {
    let address = offer.address.ok_or_else(|| io::Error::other("the server declined"))?;
    let target = SocketAddr::new(address, offer.port);
    let keys = SessionKeys::new(&offer, streams, suite)?;
    drop(offer);
    let handshakes: Vec<io::Result<TcpStream>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..streams)
            .map(|index| {
                let keys = &keys;
                crate::context::spawn_scoped(scope, move || -> io::Result<TcpStream> {
                    let index = index as u8;
                    let mut stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)?;
                    stream.set_nodelay(true)?;
                    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
                    let mut outbound = TrafficKeys::new(keys, Way::ToServer, index)?;
                    let mut hello = vec![index];
                    hello.extend(sealed(&mut outbound, 0, KIND_HELLO, HELLO)?);
                    stream.write_all(&hello)?;
                    let mut inbound = TrafficKeys::new(keys, Way::ToClient, index)?;
                    let mut incoming = Incoming::default();
                    match read_record(&mut stream, &mut incoming, &mut inbound, 0, 0)? {
                        Some((KIND_ACK, body)) if &incoming.bytes[body.clone()] == ACK => Ok(stream),
                        Some(_) => Err(forged()),
                        None => Err(io::Error::other("the server closed the connection without an ack")),
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_else(|_| Err(io::Error::other("a connecting thread panicked"))))
            .collect()
    });
    let mut result = Streams::default();
    for (index, stream) in handshakes.into_iter().enumerate() {
        let stream = stream.map_err(|error| io::Error::new(error.kind(), format!("{target}: {error}")))?;
        add(&mut result, stream, &keys, index as u8, sending, Way::ToServer, Way::ToClient)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded_offer(offer: &Offer) -> Vec<u8> {
        let mut wire = BufWriter::new(Vec::new());
        offer.write(&mut wire, None).unwrap();
        xs_wire::frame::read_frame(&mut wire.into_inner().unwrap().as_slice()).unwrap().unwrap().payload
    }

    fn test_offer(address: &str, port: u16, byte: u8) -> Offer {
        let mut key = SecretMemory::new(KEY_LEN).unwrap();
        key.as_mut().fill(byte);
        Offer { address: Some(address.parse().unwrap()), port, key: Some(key) }
    }

    fn pair(sending_client: bool, suite: Suite) -> (Streams, Streams) {
        let (listening, offer) = listen("127.0.0.1".parse().unwrap(), 0, 2, suite).unwrap();
        let offer = Offer::decode(&encoded_offer(&offer)).unwrap();
        let client = connect(offer, 2, sending_client, suite).unwrap();
        let server = listening.finish(true, !sending_client).unwrap();
        (client, server)
    }

    #[test]
    fn data_crosses_sealed_and_ends_cleanly() {
        let suites = [Suite::LegacyAes, Suite::Aes, Suite::ChaCha];
        for (suite, sending_client) in suites.into_iter().flat_map(|suite| [(suite, true), (suite, false)]) {
            let (client, server) = pair(sending_client, suite);
            let (writers, readers) =
                if sending_client { (client.writers, server.readers) } else { (server.writers, client.readers) };
            assert_eq!((writers.len(), readers.len()), (2, 2));
            let payload: Vec<u8> = (0..(RECORD * 2 + 1234)).map(|i| (i * 7) as u8).collect();
            for mut writer in writers {
                writer.write_all(&payload).unwrap();
            }
            for mut reader in readers {
                let mut got = Vec::new();
                loop {
                    let mut buffer = [0u8; 4096];
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => got.extend_from_slice(&buffer[..read]),
                        Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                        Err(error) => panic!("{error}"),
                    }
                }
                assert_eq!(got, payload);
            }
        }
    }

    #[test]
    fn a_stream_cut_before_its_end_is_an_error() {
        let (client, server) = pair(true, Suite::ChaCha);
        let mut writer = client.writers.into_iter().next().unwrap();
        writer.write_all(b"some data").unwrap();
        writer.flush().unwrap();
        // Cut, as a failure (or anyone on the path) would: no sealed end.
        writer.failed = true;
        writer.stream.shutdown(std::net::Shutdown::Both).unwrap();
        drop(writer);
        let mut reader = server.readers.into_iter().next().unwrap();
        let mut got = Vec::new();
        let error = loop {
            let mut buffer = [0u8; 64];
            match reader.read(&mut buffer) {
                Ok(0) => panic!("a cut stream read as finished"),
                Ok(read) => got.extend_from_slice(&buffer[..read]),
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(got, b"some data");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn a_connection_without_the_key_is_refused() {
        let suite = Suite::ChaCha;
        let (listening, right) = listen("127.0.0.1".parse().unwrap(), 0, 1, suite).unwrap();
        let mut wrong = Offer::decode(&encoded_offer(&right)).unwrap();
        wrong.key.as_mut().unwrap().as_mut()[0] ^= 1;
        assert!(connect(wrong, 1, true, suite).is_err(), "a client with another key gets no ack");
        // The real client still gets its stream: the stranger took no slot.
        let client = connect(right, 1, true, suite).unwrap();
        assert_eq!(client.writers.len(), 1);
        assert_eq!(listening.finish(true, false).unwrap().readers.len(), 1);
    }

    #[test]
    fn a_stream_rotates_independently_of_the_other_streams() {
        let (client, server) = pair(true, Suite::Aes);
        let (mut writers, mut readers) = (client.writers, server.readers);
        // Advance directly to the last record of the first key's epoch.
        writers[0].counter = RECORDS_PER_KEY - 1;
        readers[0].counter = RECORDS_PER_KEY - 1;
        writers[0].write_all(b"before").unwrap();
        writers[0].flush().unwrap();
        writers[1].write_all(b"separate stream").unwrap();
        writers[0].write_all(b"after").unwrap();
        writers[0].flush().unwrap();
        assert_eq!((writers[0].keys.epoch, writers[1].keys.epoch), (1, 0));
        drop(writers);
        let mut separate = Vec::new();
        readers[1].read_to_end(&mut separate).unwrap();
        assert_eq!(separate, b"separate stream");
        let mut rotated = Vec::new();
        readers[0].read_to_end(&mut rotated).unwrap();
        assert_eq!(rotated, b"beforeafter");
        assert_eq!((readers[0].keys.epoch, readers[1].keys.epoch), (1, 0));
    }

    #[test]
    fn v2_record_keys_bind_the_transcript_stream_direction_and_epoch() {
        let mut offer = test_offer("127.0.0.1", 101, 7);
        let suite = Suite::ChaCha;
        let keys = SessionKeys::new(&offer, 2, suite).unwrap();
        let other_count = SessionKeys::new(&offer, 3, suite).unwrap();
        offer.port += 1;
        let other_endpoint = SessionKeys::new(&offer, 2, suite).unwrap();
        let key = keys.key(Way::ToServer, 0, 0).unwrap();
        // Hold the nonce fixed to test key separation independently of nonce separation.
        let nonce = [0; 12];
        let mut record = b"test record".to_vec();
        record.resize(record.len() + TAG_LEN, 0);
        key.seal(&nonce, &mut record).unwrap();
        let mut plain = record.clone();
        let len = key.open(&nonce, &mut plain).unwrap();
        assert_eq!(&plain[..len], b"test record");
        assert!(key.open(&super::nonce(Way::ToServer, 0, 1), &mut record.clone()).is_none());
        for wrong_key in [
            keys.key(Way::ToClient, 0, 0),
            keys.key(Way::ToServer, 1, 0),
            keys.key(Way::ToServer, 0, 1),
            other_count.key(Way::ToServer, 0, 0),
            other_endpoint.key(Way::ToServer, 0, 0),
        ] {
            assert!(wrong_key.unwrap().open(&nonce, &mut record.clone()).is_none());
        }
    }

    #[test]
    fn requests_and_offers_round_trip_and_reject_nonsense() {
        assert_eq!(decode_request(&encode_request(4, 0)).unwrap(), (4, 0));
        assert!(decode_request(&encode_request(0, 0)).is_err());
        assert!(decode_request(&encode_request(MAX_STREAMS + 1, 0)).is_err());
        let offer = test_offer("10.0.0.2", 4000, 9);
        let back = Offer::decode(&encoded_offer(&offer)).unwrap();
        assert_eq!((back.address, back.port, back.key()), (offer.address, offer.port, offer.key()));
        let declined = Offer::decode(&encoded_offer(&Offer::declined())).unwrap();
        assert_eq!((declined.address, declined.port), (None, 0));
    }

    #[test]
    fn protected_keys_produce_the_same_records_as_the_previous_provider_api() {
        use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, CHACHA20_POLY1305};
        use aws_lc_rs::hkdf;

        let offer = test_offer("::1", 105, 7);
        let nonce = super::nonce(Way::ToClient, 1, RECORDS_PER_KEY);
        for suite in [Suite::LegacyAes, Suite::Aes, Suite::ChaCha] {
            let algorithm = match suite.aead() {
                Aead::Aes256Gcm => &AES_256_GCM,
                Aead::ChaCha20Poly1305 => &CHACHA20_POLY1305,
            };
            let old_key = match suite {
                Suite::LegacyAes => UnboundKey::new(algorithm, offer.key()).unwrap(),
                _ => {
                    let mut transcript = Encoder::new();
                    transcript.raw(b"xs-direct v2").byte(suite as u8).var(2);
                    offer.encode_endpoint(&mut transcript);
                    let hash = digest::digest(&digest::SHA256, &transcript.bytes);
                    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, hash.as_ref()).extract(offer.key());
                    let lane = [Way::ToClient as u8, 1];
                    let epoch = 1u64.to_be_bytes();
                    prk.expand(&[b"xs-direct v2 record key", &lane, &epoch], algorithm).unwrap().into()
                }
            };
            let mut expected = vec![KIND_DATA, 12, 34];
            LessSafeKey::new(old_key)
                .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut expected)
                .unwrap();
            let keys = SessionKeys::new(&offer, 2, suite).unwrap();
            let mut traffic = TrafficKeys::new(&keys, Way::ToClient, 1).unwrap();
            let actual = sealed(&mut traffic, RECORDS_PER_KEY, KIND_DATA, &[12, 34]).unwrap();
            assert_eq!(&actual[4..], &expected);
        }
    }
}
