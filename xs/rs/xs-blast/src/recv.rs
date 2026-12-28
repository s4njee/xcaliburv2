//! The receiving end: one thread collects datagrams, rebuilds the chunks and reports back.
use std::collections::{BTreeMap, HashMap};
use std::io::{Error, ErrorKind, Read, Result};
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{self, TrySendError};
use std::time::{Duration, Instant};

use raptorq::{EncodingPacket, PayloadId, SourceBlockDecoder};

use crate::send::OPEN_END;
use crate::wire::*;
use crate::Key;

const FEEDBACK_EVERY: Duration = Duration::from_millis(5);
/// How long the receiver goes on reporting that it has everything after the sender was last heard. The
/// sender repeats itself every 2 ms until it has such a report.
const LINGER: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub struct ReceiveOptions {
    /// Give up when a stream has begun and nothing has come from the sender for this long.
    pub timeout: Duration,
    /// How long to wait for a stream to begin. None: for ever.
    pub wait: Option<Duration>,
    /// How many chunks of 64 KiB beyond the last one in order to hold in memory. At least the
    /// sender's window, or what goes over it is sent again.
    pub window: u64,
}

impl Default for ReceiveOptions {
    fn default() -> Self {
        ReceiveOptions { timeout: Duration::from_secs(30), wait: None, window: 1024 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReceiveStats {
    pub bytes: u64,
    /// From the sender's first datagram to the last byte.
    pub elapsed: Duration,
    pub datagrams: u64,
    /// Chunks whose datagrams all came.
    pub whole_chunks: u64,
    /// Chunks rebuilt with repair datagrams.
    pub rebuilt_chunks: u64,
}

enum Event {
    Data(Vec<u8>),
    End(ReceiveStats),
    Failed(Error),
}

/// The receiving end of one stream. Read from it until it returns 0 bytes, which it does only when
/// the whole stream has arrived.
pub struct Receiver {
    events: mpsc::Receiver<Event>,
    local: SocketAddr,
    current: Vec<u8>,
    at: usize,
    stats: Option<ReceiveStats>,
    failed: Option<(ErrorKind, String)>,
}

impl Receiver {
    /// Listen on `bind`; port 0 lets the system choose one, which [`local_addr`](Self::local_addr) tells.
    pub fn bind(bind: SocketAddr, key: &Key, options: ReceiveOptions) -> Result<Receiver> {
        if options.window == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "the window must be at least 1"));
        }
        let sock = socket(bind)?;
        sock.set_read_timeout(Some(Duration::from_millis(1)))?;
        let local = sock.local_addr()?;
        // 16 MiB waiting for the reader; what is over it waits among the ready chunks.
        let (events_to, events) = mpsc::sync_channel(256);
        let (key, number) = (key.clone(), random()?);
        std::thread::spawn(move || {
            let last = match collect(&sock, &key, number, &options, &events_to) {
                Ok(Some(stats)) => Event::End(stats),
                Ok(None) => return,
                Err(e) => Event::Failed(e),
            };
            let _ = events_to.send(last);
        });
        Ok(Receiver { events, local, current: Vec::new(), at: 0, stats: None, failed: None })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// There once the stream has been read to its end.
    pub fn stats(&self) -> Option<&ReceiveStats> {
        self.stats.as_ref()
    }
}

impl Read for Receiver {
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        while !out.is_empty() && self.at == self.current.len() {
            if self.stats.is_some() {
                return Ok(0);
            }
            if let Some((kind, what)) = &self.failed {
                return Err(Error::new(*kind, what.clone()));
            }
            match self.events.recv() {
                Ok(Event::Data(data)) => (self.current, self.at) = (data, 0),
                Ok(Event::End(stats)) => self.stats = Some(stats),
                Ok(Event::Failed(e)) => self.failed = Some((e.kind(), e.to_string())),
                Err(_) => self.failed = Some((ErrorKind::Other, "the receiving thread stopped".into())),
            }
        }
        let n = out.len().min(self.current.len() - self.at);
        out[..n].copy_from_slice(&self.current[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

struct Incoming {
    len: u32,
    symbol: u16,
    source: Vec<Option<Vec<u8>>>,
    have: u32,
    repair: Vec<EncodingPacket>,
    last_seen: Instant,
}

impl Incoming {
    fn new(len: u32, symbol: u16) -> Self {
        Incoming {
            len,
            symbol,
            source: vec![None; symbols_for(len, symbol) as usize],
            have: 0,
            repair: Vec::new(),
            last_seen: Instant::now(),
        }
    }

    fn k(&self) -> u32 {
        self.source.len() as u32
    }

    /// Take one datagram's symbol. False: it does not fit the chunk, or is here already.
    fn add(&mut self, esi: u32, len: u32, payload: &[u8]) -> bool {
        if len != self.len || payload.len() != self.symbol as usize || esi >= 1 << 24 {
            return false;
        }
        if let Some(slot) = self.source.get_mut(esi as usize) {
            if slot.is_some() {
                return false;
            }
            *slot = Some(payload.to_vec());
        } else {
            if self.repair.iter().any(|p| p.payload_id().encoding_symbol_id() == esi) {
                return false;
            }
            self.repair.push(EncodingPacket::new(PayloadId::new(0, esi), payload.to_vec()));
        }
        self.have += 1;
        self.last_seen = Instant::now();
        true
    }

    /// The sealed chunk, once enough symbols are in: the source symbols joined when they all came,
    /// else RaptorQ's decoder over everything received. None: not yet decodable.
    fn rebuild(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.source.iter().all(Option::is_some) {
            let mut v: Vec<u8> = self.source.iter().flatten().flatten().copied().collect();
            v.truncate(self.len as usize);
            return Some((v, false));
        }
        let mut decoder = SourceBlockDecoder::new(0, &oti(self.len, self.symbol), padded(self.len, self.symbol) as u64);
        let packets = self
            .source
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.as_ref().map(|s| EncodingPacket::new(PayloadId::new(0, i as u32), s.clone())))
            .chain(self.repair.iter().cloned());
        decoder.decode(packets).map(|mut v| {
            v.truncate(self.len as usize);
            (v, true)
        })
    }
}

/// The stream being received, and what has come of it.
struct Stream {
    id: u64,
    from: SocketAddr,
    keys: StreamKeys,
    began: Instant,
    heard: Instant,
    /// The sender's newest timestamp, and when it came.
    echo: (u32, Instant),
    chunks: HashMap<u64, Incoming>,
    ready: BTreeMap<u64, Vec<u8>>,
    /// The next chunk the reader needs.
    next: u64,
    /// Every chunk before this one has been sent.
    sent: u64,
    total: Option<u64>,
    /// Data datagrams sent, by the highest number seen, and received.
    expected: u64,
    symbol: u16,
    stats: ReceiveStats,
}

impl Stream {
    fn new(id: u64, from: SocketAddr, keys: StreamKeys) -> Self {
        let now = Instant::now();
        Stream {
            id,
            from,
            keys,
            began: now,
            heard: now,
            echo: (0, now),
            chunks: HashMap::new(),
            ready: BTreeMap::new(),
            next: 0,
            sent: 0,
            total: None,
            expected: 0,
            symbol: 1208,
            stats: ReceiveStats::default(),
        }
    }

    fn done(&self) -> bool {
        self.total.is_some_and(|t| self.next >= t)
    }

    /// A tagged STATE datagram's body.
    fn state(&mut self, body: &[u8]) {
        let mut d = Reader(body);
        let (Some(ts), Some(sent), Some(total)) = (d.u32(), d.u64(), d.u64()) else { return };
        self.heard = Instant::now();
        self.echo = (ts, self.heard);
        self.sent = self.sent.max(sent);
        if total != OPEN_END {
            self.total = Some(total);
        }
    }

    /// A DATA datagram after its head. It has no tag of its own: the chunk's covers it.
    fn data(&mut self, rest: &[u8], window: u64) -> Result<()> {
        let mut d = Reader(rest);
        let (Some(packet), Some(ts), Some(seq), Some(len), Some(esi)) = (d.u64(), d.u32(), d.u64(), d.u32(), d.u32()) else {
            return Ok(());
        };
        let payload = d.0;
        if payload.is_empty() || !payload.len().is_multiple_of(8) || packet == u64::MAX || seq == u64::MAX {
            return Ok(());
        }
        if len as usize <= TAG || len as usize > CHUNK + TAG {
            return Ok(());
        }
        self.stats.datagrams += 1;
        self.expected = self.expected.max(packet + 1);
        self.heard = Instant::now();
        self.echo = (ts, self.heard);
        self.sent = self.sent.max(seq);
        self.symbol = payload.len() as u16;
        if seq < self.next || seq - self.next >= window || self.ready.contains_key(&seq) {
            return Ok(());
        }
        let chunk = self.chunks.entry(seq).or_insert_with(|| Incoming::new(len, payload.len() as u16));
        if !chunk.add(esi, len, payload) || chunk.have < chunk.k() {
            return Ok(());
        }
        let Some((mut data, coded)) = chunk.rebuild() else { return Ok(()) };
        self.chunks.remove(&seq);
        if !self.keys.open(seq, &mut data) {
            return Err(Error::new(ErrorKind::InvalidData, format!("chunk {seq} is not what was sent")));
        }
        if coded {
            self.stats.rebuilt_chunks += 1;
        } else {
            self.stats.whole_chunks += 1;
        }
        self.ready.insert(seq, data);
        Ok(())
    }

    /// Hand the reader what is next, as far as it has room. False: it has gone.
    fn hand_over(&mut self, events: &mpsc::SyncSender<Event>) -> bool {
        while let Some(data) = self.ready.remove(&self.next) {
            let bytes = data.len() as u64;
            match events.try_send(Event::Data(data)) {
                Ok(()) => {
                    self.next += 1;
                    self.stats.bytes += bytes;
                    self.stats.elapsed = self.began.elapsed();
                }
                Err(TrySendError::Full(Event::Data(data))) => {
                    self.ready.insert(self.next, data);
                    break;
                }
                Err(_) => return false,
            }
        }
        true
    }

    fn report(&self) -> Vec<u8> {
        let mut f = head(T_FEEDBACK, self.id);
        if self.done() {
            f[3] = COMPLETE;
        }
        f.extend_from_slice(&self.next.to_le_bytes());
        f.extend_from_slice(&self.expected.to_le_bytes());
        f.extend_from_slice(&self.stats.datagrams.to_le_bytes());
        f.extend_from_slice(&self.echo.0.to_le_bytes());
        f.extend_from_slice(&(self.echo.1.elapsed().as_micros() as u32).to_le_bytes());
        // Incomplete chunks that newer ones have overtaken, or that have gone quiet, and chunks sent
        // of which nothing has arrived.
        let mut nacks: Vec<(u64, u16)> = self
            .chunks
            .iter()
            .filter(|(&seq, c)| seq + 4 <= self.sent || c.last_seen.elapsed() > Duration::from_millis(20))
            .map(|(&seq, c)| (seq, c.k().saturating_sub(c.have) as u16))
            .collect();
        let whole = symbols_for((CHUNK + TAG) as u32, self.symbol) as u16;
        for seq in self.next..self.sent.min(self.next.saturating_add(256)) {
            if !self.chunks.contains_key(&seq) && !self.ready.contains_key(&seq) {
                nacks.push((seq, whole));
            }
        }
        nacks.sort();
        nacks.truncate(MAX_NACKS);
        f.extend_from_slice(&(nacks.len() as u16).to_le_bytes());
        for (seq, need) in nacks {
            f.extend_from_slice(&seq.to_le_bytes());
            f.extend_from_slice(&need.max(1).to_le_bytes());
        }
        self.keys.control.seal(f)
    }
}

/// Receive one stream. None: the reader has gone.
fn collect(
    sock: &UdpSocket,
    key: &Key,
    number: u64,
    options: &ReceiveOptions,
    events: &mpsc::SyncSender<Event>,
) -> Result<Option<ReceiveStats>> {
    let opening = opening(key);
    let bound = Instant::now();
    let mut buffer = vec![0u8; 65536];
    let mut stream: Option<Stream> = None;
    let mut reported: Option<Instant> = None;
    // Since when the reports say that everything is here.
    let mut complete: Option<Instant> = None;
    loop {
        let heard = sock.recv_from(&mut buffer);
        // Only then does silence count: on a busy computer datagrams may have been waiting here.
        let quiet = heard.is_err();
        if let Ok((n, from)) = heard {
            let datagram = &buffer[..n];
            match (parse_head(datagram), &mut stream) {
                (Some((T_OPEN, id, _)), None) if opening.open(datagram).is_some() => {
                    let mut answer = head(T_ACCEPT, id);
                    answer.extend_from_slice(&number.to_le_bytes());
                    let _ = sock.send_to(&opening.seal(answer), from);
                }
                // The first datagram tagged with our own number in the key: a sender that is there
                // now, not a recording. The stream is its from here on.
                (Some((T_STATE, id, _)), None) => {
                    let mut s = Stream::new(id, from, StreamKeys::new(key, id, number));
                    if let Some(body) = s.keys.control.open(datagram) {
                        s.state(body);
                        stream = Some(s);
                    }
                }
                (Some((T_STATE, id, _)), Some(s)) if id == s.id => {
                    if let Some(body) = s.keys.control.open(datagram) {
                        s.state(body);
                        // The sender's address may change under way, behind a home router.
                        s.from = from;
                    }
                }
                (Some((T_DATA, id, rest)), Some(s)) if id == s.id && from == s.from => s.data(rest, options.window)?,
                _ => {}
            }
        }
        let Some(s) = &mut stream else {
            if options.wait.is_some_and(|w| bound.elapsed() > w) {
                return Err(Error::new(ErrorKind::TimedOut, "no stream began"));
            }
            continue;
        };
        if !s.hand_over(events) {
            return Ok(None);
        }
        let done = s.done();
        if quiet && s.heard.elapsed() > LINGER && complete.is_some_and(|t| t.elapsed() > LINGER) {
            return Ok(Some(s.stats.clone()));
        }
        if quiet && !done && s.heard.elapsed() > options.timeout {
            return Err(Error::new(ErrorKind::TimedOut, "the sender stopped before the end of the stream"));
        }
        if reported.is_none_or(|t| t.elapsed() >= FEEDBACK_EVERY) {
            reported = Some(Instant::now());
            let _ = sock.send_to(&s.report(), s.from);
            if done {
                complete.get_or_insert_with(Instant::now);
            }
        }
    }
}
