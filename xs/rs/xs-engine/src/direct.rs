//! `--direct` (F9): file data on TCP connections of its own, beside the ssh session that
//! started the transfer, sealed with AES-256-GCM.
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
//! Nonces are the direction, the stream's index and a counter, never repeated under one key.

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use xs_wire::{Decoder, Encoder};

/// The most a record carries: what one write of the stream's 256 KiB buffer hands over.
pub const RECORD: usize = 256 << 10;
const TAG: usize = 16;
/// At most this many streams, whatever is asked.
pub const MAX_STREAMS: u32 = 16;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the server waits for all the connections.
const ACCEPT_DEADLINE: Duration = Duration::from_secs(10);
/// A data stream's reader wakes this often to see if the transfer stopped.
pub const POLL: Duration = Duration::from_millis(100);
const HELLO: &[u8] = b"xs-direct 1 hello";
const ACK: &[u8] = b"xs-direct 1 ack";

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

fn nonce(way: Way, index: u8, counter: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[0] = way as u8;
    bytes[1] = index;
    bytes[4..].copy_from_slice(&counter.to_be_bytes());
    Nonce::assume_unique_for_key(bytes)
}

fn key_from(bytes: &[u8; 32]) -> Arc<LessSafeKey> {
    Arc::new(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, bytes).expect("a 32-byte key")))
}

fn sealed(key: &LessSafeKey, way: Way, index: u8, counter: u64, kind: u8, body: &[u8]) -> io::Result<Vec<u8>> {
    let mut record = Vec::with_capacity(4 + 1 + body.len() + TAG);
    record.extend_from_slice(&[0; 4]);
    record.push(kind);
    record.extend_from_slice(body);
    let mut inner = record.split_off(4);
    key.seal_in_place_append_tag(nonce(way, index, counter), Aad::empty(), &mut inner)
        .map_err(|_| io::Error::other("cannot seal a direct record"))?;
    record[..4].copy_from_slice(&(inner.len() as u32).to_le_bytes());
    record.extend_from_slice(&inner);
    Ok(record)
}

fn forged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a direct data stream sent a record that does not open with the transfer's key")
}

/// One record from `stream`, opened: its kind and body. `partial` keeps what has arrived
/// across a read timeout, so a caller polling for a stop may call again.
fn read_record(
    stream: &mut TcpStream,
    partial: &mut Vec<u8>,
    key: &LessSafeKey,
    way: Way,
    index: u8,
    counter: u64,
) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut fill = |partial: &mut Vec<u8>, want: usize| -> io::Result<bool> {
        let mut buffer = [0u8; 64 << 10];
        while partial.len() < want {
            let room = (want - partial.len()).min(buffer.len());
            let read = stream.read(&mut buffer[..room])?;
            if read == 0 {
                return Ok(false);
            }
            partial.extend_from_slice(&buffer[..read]);
        }
        Ok(true)
    };
    if !fill(partial, 4)? {
        return if partial.is_empty() { Ok(None) } else { Err(cut()) };
    }
    let len = u32::from_le_bytes(partial[..4].try_into().unwrap()) as usize;
    if !(1 + TAG..=1 + RECORD + TAG).contains(&len) {
        return Err(forged());
    }
    if !fill(partial, 4 + len)? {
        return Err(cut());
    }
    let mut inner = partial.split_off(4);
    partial.clear();
    let plain = key.open_in_place(nonce(way, index, counter), Aad::empty(), &mut inner).map_err(|_| forged())?;
    let kind = plain[0];
    Ok(Some((kind, plain[1..].to_vec())))
}

fn cut() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "a direct data stream was cut short")
}

/// The sending end of one data stream: each write is one sealed record.
pub struct SealedWriter {
    stream: TcpStream,
    key: Arc<LessSafeKey>,
    way: Way,
    index: u8,
    counter: u64,
    failed: bool,
}

impl SealedWriter {
    fn seal_and_send(&mut self, kind: u8, body: &[u8]) -> io::Result<()> {
        let record = sealed(&self.key, self.way, self.index, self.counter, kind, body)?;
        self.counter += 1;
        let result = self.stream.write_all(&record);
        self.failed |= result.is_err();
        result
    }
}

impl Write for SealedWriter {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let take = buffer.len().min(RECORD);
        if take == 0 {
            return Ok(0);
        }
        self.seal_and_send(KIND_DATA, &buffer[..take])?;
        Ok(take)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Drop for SealedWriter {
    /// The stream's sealed end, after everything written: the writer is dropped once its
    /// queue is done. A stream that failed gets none, and its reader reports the cut.
    fn drop(&mut self) {
        if !self.failed && self.seal_and_send(KIND_END, &[]).is_ok() {
            let _ = self.stream.shutdown(std::net::Shutdown::Write);
        }
    }
}

/// The receiving end of one data stream. Reads time out every `POLL` (as
/// `ErrorKind::WouldBlock` or `TimedOut`) so its reader can see if the transfer stopped; a
/// call after that carries on where it was.
pub struct SealedReader {
    stream: TcpStream,
    key: Arc<LessSafeKey>,
    way: Way,
    index: u8,
    counter: u64,
    partial: Vec<u8>,
    plain: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Read for SealedReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.at == self.plain.len() {
            if self.ended {
                return Ok(0);
            }
            let Some((kind, body)) =
                read_record(&mut self.stream, &mut self.partial, &self.key, self.way, self.index, self.counter)?
            else {
                return Err(cut());
            };
            self.counter += 1;
            match kind {
                KIND_DATA => {
                    self.plain = body;
                    self.at = 0;
                }
                KIND_END if body.is_empty() => self.ended = true,
                _ => return Err(forged()),
            }
        }
        let take = buffer.len().min(self.plain.len() - self.at);
        buffer[..take].copy_from_slice(&self.plain[self.at..self.at + take]);
        self.at += take;
        Ok(take)
    }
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

/// `DIRECT_OFFER`: where to connect, and the key; port 0 declines.
pub struct Offer {
    pub address: Option<IpAddr>,
    pub port: u16,
    pub key: [u8; 32],
}

impl Offer {
    pub fn declined() -> Offer {
        Offer { address: None, port: 0, key: [0; 32] }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.str(self.address.map(|address| address.to_string()).unwrap_or_default().as_bytes())
            .var(u64::from(self.port))
            .raw(&self.key);
        e.bytes
    }

    pub fn decode(payload: &[u8]) -> io::Result<Offer> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "protocol error: malformed direct offer");
        let mut d = Decoder::new(payload);
        let address = d.str().map_err(|_| bad())?;
        let port = d.var().map_err(|_| bad())?;
        let key: [u8; 32] = d.raw(32).map_err(|_| bad())?.try_into().map_err(|_| bad())?;
        if !d.is_empty() || port > u64::from(u16::MAX) {
            return Err(bad());
        }
        let address = if address.is_empty() {
            None
        } else {
            Some(std::str::from_utf8(address).ok().and_then(|text| text.parse().ok()).ok_or_else(bad)?)
        };
        Ok(Offer { address, port: port as u16, key })
    }
}

/// The address the ssh connection reached this server at: where the client can find it.
pub fn server_address() -> Option<IpAddr> {
    let connection = std::env::var("SSH_CONNECTION").ok()?;
    connection.split_whitespace().nth(2)?.parse().ok()
}

fn random_key() -> io::Result<[u8; 32]> {
    use ring::rand::SecureRandom;
    let mut key = [0u8; 32];
    ring::rand::SystemRandom::new().fill(&mut key).map_err(|_| io::Error::other("no system randomness for the direct key"))?;
    Ok(key)
}

/// The server's side while the client connects: a listener, and the streams that have
/// proved the key so far, by index.
pub struct Listening {
    pub offer: Offer,
    stop: Arc<AtomicBool>,
    accepted: Arc<Mutex<Vec<Option<TcpStream>>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    key: Arc<LessSafeKey>,
}

/// Listen for `streams` connections on `port` (0: any) at `address`. The offer to send, or
/// the reason there is none.
pub fn listen(address: IpAddr, port: u16, streams: u32) -> io::Result<Listening> {
    let listener = TcpListener::bind(SocketAddr::new(address, port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let key_bytes = random_key()?;
    let key = key_from(&key_bytes);
    let stop = Arc::new(AtomicBool::new(false));
    let accepted: Arc<Mutex<Vec<Option<TcpStream>>>> = Arc::new(Mutex::new((0..streams).map(|_| None).collect()));
    let thread = {
        let (stop, accepted, key) = (stop.clone(), accepted.clone(), key.clone());
        crate::context::spawn_named("direct-accept", move || accept_all(listener, &key, &accepted, &stop))?
    };
    Ok(Listening { offer: Offer { address: Some(address), port, key: key_bytes }, stop, accepted, thread: Some(thread), key })
}

fn accept_all(listener: TcpListener, key: &Arc<LessSafeKey>, accepted: &Arc<Mutex<Vec<Option<TcpStream>>>>, stop: &AtomicBool) {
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
                        let _ = server_handshake(stream, key, accepted);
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
fn server_handshake(mut stream: TcpStream, key: &LessSafeKey, accepted: &Mutex<Vec<Option<TcpStream>>>) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let mut index = [0u8; 1];
    stream.read_exact(&mut index)?;
    let index = index[0];
    let Some((KIND_HELLO, body)) = read_record(&mut stream, &mut Vec::new(), key, Way::ToServer, index, 0)? else {
        return Err(forged());
    };
    if body != HELLO {
        return Err(forged());
    }
    let ack = sealed(key, Way::ToClient, index, 0, KIND_ACK, ACK)?;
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
            add(&mut streams, stream, &self.key, index as u8, sending, Way::ToClient, Way::ToServer)?;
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
    key: &Arc<LessSafeKey>,
    index: u8,
    sending: bool,
    out: Way,
    inward: Way,
) -> io::Result<()> {
    if sending {
        stream.set_read_timeout(None)?;
        streams.writers.push(SealedWriter { stream, key: key.clone(), way: out, index, counter: 1, failed: false });
    } else {
        stream.set_read_timeout(Some(POLL))?;
        streams.readers.push(SealedReader {
            stream,
            key: key.clone(),
            way: inward,
            index,
            counter: 1,
            partial: Vec::new(),
            plain: Vec::new(),
            at: 0,
            ended: false,
        });
    }
    Ok(())
}

/// The client's side: connect every stream and check each ack. All of them, or an error
/// that says which failed; the caller then tells the server and goes on without.
pub fn connect(offer: &Offer, streams: u32, sending: bool) -> io::Result<Streams> {
    let address = offer.address.ok_or_else(|| io::Error::other("the server declined"))?;
    let target = SocketAddr::new(address, offer.port);
    let key = key_from(&offer.key);
    let handshakes: Vec<io::Result<TcpStream>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..streams)
            .map(|index| {
                let key = &key;
                crate::context::spawn_scoped(scope, move || -> io::Result<TcpStream> {
                    let index = index as u8;
                    let mut stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)?;
                    stream.set_nodelay(true)?;
                    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
                    let mut hello = vec![index];
                    hello.extend(sealed(key, Way::ToServer, index, 0, KIND_HELLO, HELLO)?);
                    stream.write_all(&hello)?;
                    match read_record(&mut stream, &mut Vec::new(), key, Way::ToClient, index, 0)? {
                        Some((KIND_ACK, body)) if body == ACK => Ok(stream),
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
        add(&mut result, stream, &key, index as u8, sending, Way::ToServer, Way::ToClient)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(sending_client: bool) -> (Streams, Streams) {
        let listening = listen("127.0.0.1".parse().unwrap(), 0, 2).unwrap();
        let offer = Offer::decode(&listening.offer.encode()).unwrap();
        let client = connect(&offer, 2, sending_client).unwrap();
        let server = listening.finish(true, !sending_client).unwrap();
        (client, server)
    }

    #[test]
    fn data_crosses_sealed_and_ends_cleanly() {
        for sending_client in [true, false] {
            let (client, server) = pair(sending_client);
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
        let (client, server) = pair(true);
        let mut writer = client.writers.into_iter().next().unwrap();
        writer.write_all(b"some data").unwrap();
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
        let listening = listen("127.0.0.1".parse().unwrap(), 0, 1).unwrap();
        let mut wrong = Offer::decode(&listening.offer.encode()).unwrap();
        wrong.key[0] ^= 1;
        assert!(connect(&wrong, 1, true).is_err(), "a client with another key gets no ack");
        // The real client still gets its stream: the stranger took no slot.
        let right = Offer::decode(&listening.offer.encode()).unwrap();
        let client = connect(&right, 1, true).unwrap();
        assert_eq!(client.writers.len(), 1);
        assert_eq!(listening.finish(true, false).unwrap().readers.len(), 1);
    }

    #[test]
    fn requests_and_offers_round_trip_and_reject_nonsense() {
        assert_eq!(decode_request(&encode_request(4, 0)).unwrap(), (4, 0));
        assert!(decode_request(&encode_request(0, 0)).is_err());
        assert!(decode_request(&encode_request(MAX_STREAMS + 1, 0)).is_err());
        let offer = Offer { address: Some("10.0.0.2".parse().unwrap()), port: 4000, key: [9; 32] };
        let back = Offer::decode(&offer.encode()).unwrap();
        assert_eq!((back.address, back.port, back.key), (offer.address, offer.port, offer.key));
        let declined = Offer::decode(&Offer::declined().encode()).unwrap();
        assert_eq!((declined.address, declined.port), (None, 0));
    }
}
