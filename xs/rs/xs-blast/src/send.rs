//! The sending end: chunks sealed in parallel, and one thread that sends them at the rate.
use std::collections::{BTreeMap, VecDeque};
use std::io::{Error, ErrorKind, Result, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use raptorq::SourceBlockEncoder;

use crate::wire::*;
use crate::Key;

/// No total yet: the stream is still being written.
pub(crate) const OPEN_END: u64 = u64::MAX;

#[derive(Clone, Debug)]
pub struct SendOptions {
    /// The rate to start at, in megabits a second.
    pub rate_mbps: f64,
    /// The rate never goes over this. The same as `rate_mbps`: a fixed rate, unless the path is
    /// too slow for it.
    pub max_rate_mbps: f64,
    /// Bytes of data in a datagram: a multiple of 8. The datagram is 40 bytes longer, and IP and UDP
    /// add 28 or 48.
    pub symbol: u16,
    /// How many chunks of 64 KiB may be on their way, and so be held in memory.
    pub window: u64,
    /// Threads that encrypt.
    pub workers: usize,
    /// Give up when nothing has been heard from the receiver for this long. Also how long
    /// [`Sender::connect`] waits for it.
    pub timeout: Duration,
}

impl Default for SendOptions {
    fn default() -> Self {
        SendOptions {
            rate_mbps: 200.0,
            max_rate_mbps: 10_000.0,
            symbol: 1208,
            window: 1024,
            workers: 4,
            timeout: Duration::from_secs(30),
        }
    }
}

impl SendOptions {
    fn check(&self) -> Result<()> {
        let bad = |what| Err(Error::new(ErrorKind::InvalidInput, what));
        let rate = |r: f64| r.is_finite() && r > 0.0;
        if !rate(self.rate_mbps) || !rate(self.max_rate_mbps) {
            return bad("a rate must be more than 0");
        }
        if !self.symbol.is_multiple_of(8) || !(64..=65_000).contains(&self.symbol) {
            return bad("the symbol size must be a multiple of 8 from 64 to 65000");
        }
        if self.window == 0 || self.workers == 0 {
            return bad("the window and the workers must be at least 1");
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SendStats {
    pub bytes: u64,
    pub elapsed: Duration,
    pub source_datagrams: u64,
    pub repair_datagrams: u64,
    /// The rate at the end, in megabits a second.
    pub rate_mbps: f64,
    /// The share of datagrams lost lately, from 0 to 1.
    pub loss: f64,
    pub rtt: Duration,
    pub min_rtt: Duration,
}

struct Chunk {
    sealed: Vec<u8>,
    encoder: Option<SourceBlockEncoder>,
    next_repair: u32,
    last_nack: Option<Instant>,
}

struct Sending {
    chunks: BTreeMap<u64, Chunk>,
    /// The receiver's next needed chunk: everything before it is delivered.
    delivered: u64,
    /// The stream's length in chunks, once the input ended.
    total: Option<u64>,
    repair: VecDeque<(u64, u32)>,
    rate: f64,
    loss: f64,
    min_rtt: Option<Duration>,
    rtt: Duration,
    last_counts: (u64, u64),
    /// When the receiver last reported. None: not yet, so it may not know the stream has begun.
    heard: Option<Instant>,
    source_sent: u64,
    repair_sent: u64,
    /// The threads are to stop: all is delivered, the sender was dropped, or `error` says why.
    stopped: bool,
    error: Option<(ErrorKind, String)>,
}

/// What the writer, the encrypting threads, the listener and the pacer share.
struct Link {
    state: Mutex<Sending>,
    changed: Condvar,
    keys: StreamKeys,
    stream: u64,
    epoch: Instant,
}

impl Link {
    fn fail(&self, error: &Error) {
        let mut s = self.state.lock().unwrap();
        s.error.get_or_insert_with(|| (error.kind(), error.to_string()));
        s.stopped = true;
        self.changed.notify_all();
    }
}

/// The sending end of a stream. Write to it, then call [`finish`](Sender::finish): a sender that is
/// dropped without it leaves the receiver with an error.
///
/// Writes are gathered into chunks of 64 KiB. [`flush`](Write::flush) sends what has been gathered,
/// without waiting for it to arrive.
pub struct Sender {
    link: Arc<Link>,
    to_seal: Option<mpsc::SyncSender<(u64, Vec<u8>)>>,
    listener: Option<JoinHandle<()>>,
    pacer: Option<JoinHandle<()>>,
    filling: Vec<u8>,
    next: u64,
    window: u64,
    bytes: u64,
    started: Instant,
}

impl Sender {
    /// Find the receiver at `to` and begin a stream. Waits for its answer, for `options.timeout` at
    /// most; the receiver may be started later than the sender.
    pub fn connect(to: SocketAddr, key: &Key, options: SendOptions) -> Result<Sender> {
        options.check()?;
        let any = if to.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
        let sock = socket(SocketAddr::new(any, 0))?;
        let stream = random()?;
        let receiver = open(&sock, to, key, stream, options.timeout)?;
        sock.set_read_timeout(Some(Duration::from_millis(2)))?;

        let max_rate = options.max_rate_mbps * 1e6 / 8.0;
        let link = Arc::new(Link {
            state: Mutex::new(Sending {
                chunks: BTreeMap::new(),
                delivered: 0,
                total: None,
                repair: VecDeque::new(),
                rate: (options.rate_mbps * 1e6 / 8.0).min(max_rate),
                loss: 0.0,
                min_rtt: None,
                rtt: Duration::from_millis(1),
                last_counts: (0, 0),
                heard: None,
                source_sent: 0,
                repair_sent: 0,
                stopped: false,
                error: None,
            }),
            changed: Condvar::new(),
            keys: StreamKeys::new(key, stream, receiver),
            stream,
            epoch: Instant::now(),
        });

        // The stream begins now, even if the sender is dropped before it writes anything.
        send_batch(&sock, to, &[state_datagram(&link, 0, None)])?;

        let (to_seal, sealing) = mpsc::sync_channel::<(u64, Vec<u8>)>(options.workers * 2);
        let sealing = Arc::new(Mutex::new(sealing));
        for _ in 0..options.workers {
            let (sealing, link) = (sealing.clone(), link.clone());
            std::thread::spawn(move || loop {
                let next = sealing.lock().unwrap().recv();
                let Ok((seq, mut data)) = next else { return };
                link.keys.seal(seq, &mut data);
                let chunk = Chunk { sealed: data, encoder: None, next_repair: 0, last_nack: None };
                link.state.lock().unwrap().chunks.insert(seq, chunk);
                link.changed.notify_all();
            });
        }
        let (from, heard_by, timeout) = (sock.try_clone()?, link.clone(), options.timeout);
        let listener = std::thread::spawn(move || listen(&from, &heard_by, max_rate, timeout));
        let (paced, window) = (link.clone(), options.window);
        let pacer = std::thread::spawn(move || {
            if let Err(e) = pace(&sock, to, &paced, options.symbol, window) {
                paced.fail(&e);
            }
        });
        Ok(Sender {
            link,
            to_seal: Some(to_seal),
            listener: Some(listener),
            pacer: Some(pacer),
            filling: Vec::new(),
            next: 0,
            window,
            bytes: 0,
            started: Instant::now(),
        })
    }

    /// End the stream and wait until the receiver holds all of it.
    pub fn finish(mut self) -> Result<SendStats> {
        self.flush()?;
        self.to_seal = None;
        self.link.state.lock().unwrap().total = Some(self.next);
        self.link.changed.notify_all();
        for thread in [self.pacer.take(), self.listener.take()].into_iter().flatten() {
            thread.join().map_err(|_| Error::other("a sending thread panicked"))?;
        }
        let s = self.link.state.lock().unwrap();
        if let Some((kind, what)) = &s.error {
            return Err(Error::new(*kind, what.clone()));
        }
        Ok(SendStats {
            bytes: self.bytes,
            elapsed: self.started.elapsed(),
            source_datagrams: s.source_sent,
            repair_datagrams: s.repair_sent,
            rate_mbps: s.rate * 8.0 / 1e6,
            loss: s.loss,
            rtt: s.rtt,
            min_rtt: s.min_rtt.unwrap_or_default(),
        })
    }
}

impl Write for Sender {
    fn write(&mut self, data: &[u8]) -> Result<usize> {
        if self.filling.len() == CHUNK {
            self.flush()?;
        }
        if self.filling.capacity() == 0 {
            self.filling.reserve_exact(CHUNK + TAG);
        }
        let n = data.len().min(CHUNK - self.filling.len());
        self.filling.extend_from_slice(&data[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> Result<()> {
        let mut s = self.link.state.lock().unwrap();
        while !s.stopped && !self.filling.is_empty() && self.next >= s.delivered + self.window {
            s = self.link.changed.wait(s).unwrap();
        }
        if s.stopped {
            let (kind, what) = s.error.clone().unwrap_or((ErrorKind::BrokenPipe, "the stream has ended".into()));
            return Err(Error::new(kind, what));
        }
        drop(s);
        if !self.filling.is_empty() {
            let chunk = std::mem::take(&mut self.filling);
            let to_seal = self.to_seal.as_ref().expect("only finish takes it");
            to_seal.send((self.next, chunk)).map_err(|_| Error::other("the encrypting threads stopped"))?;
            self.next += 1;
        }
        Ok(())
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        // After finish the threads are gone already.
        if let Ok(mut s) = self.link.state.lock() {
            s.stopped = true;
        }
        self.link.changed.notify_all();
    }
}

/// Ask the receiver for the number it puts into the stream's keys.
fn open(sock: &UdpSocket, to: SocketAddr, key: &Key, stream: u64, timeout: Duration) -> Result<u64> {
    let control = opening(key);
    let hello = control.seal(head(T_OPEN, stream));
    sock.set_read_timeout(Some(Duration::from_millis(20)))?;
    let started = Instant::now();
    let mut buffer = [0u8; 2048];
    let mut asked: Option<Instant> = None;
    while started.elapsed() < timeout {
        if asked.is_none_or(|t| t.elapsed() >= Duration::from_millis(20)) {
            send_batch(sock, to, std::slice::from_ref(&hello))?;
            asked = Some(Instant::now());
        }
        let Ok((n, _)) = sock.recv_from(&mut buffer) else { continue };
        if !matches!(parse_head(&buffer[..n]), Some((T_ACCEPT, s, _)) if s == stream) {
            continue;
        }
        if let Some(number) = control.open(&buffer[..n]).and_then(|body| Reader(body).u64()) {
            return Ok(number);
        }
    }
    Err(Error::new(ErrorKind::TimedOut, "no answer from the receiver: is it running, with the same key?"))
}

/// The receiver's reports set the delivered mark, the loss, the round trip and the rate.
fn listen(sock: &UdpSocket, link: &Link, max_rate: f64, timeout: Duration) {
    let begun = Instant::now();
    let mut buffer = [0u8; 2048];
    loop {
        {
            let s = link.state.lock().unwrap();
            if s.stopped {
                return;
            }
            if s.heard.unwrap_or(begun).elapsed() > timeout {
                drop(s);
                return link.fail(&Error::new(ErrorKind::TimedOut, "the receiver stopped answering"));
            }
        }
        let Ok((n, _)) = sock.recv_from(&mut buffer) else { continue };
        if !matches!(parse_head(&buffer[..n]), Some((T_FEEDBACK, s, _)) if s == link.stream) {
            continue;
        }
        let Some(body) = link.keys.control.open(&buffer[..n]) else { continue };
        let mut d = Reader(body);
        let (Some(next), Some(expected), Some(received), Some(echo), Some(hold), Some(count)) =
            (d.u64(), d.u64(), d.u64(), d.u32(), d.u32(), d.u16())
        else {
            continue;
        };
        let mut s = link.state.lock().unwrap();
        let now = Instant::now();
        s.heard = Some(now);
        if next > s.delivered {
            s.delivered = next;
            let keep = s.chunks.split_off(&next);
            s.chunks = keep;
        }
        let rtt = s.rtt;
        for _ in 0..count {
            let (Some(seq), Some(need)) = (d.u64(), d.u16()) else { break };
            if let Some(chunk) = s.chunks.get_mut(&seq) {
                // At most once a round trip: what is already on its way would fill most gaps.
                if chunk.last_nack.is_none_or(|t| now.duration_since(t) > rtt + Duration::from_millis(2)) {
                    chunk.last_nack = Some(now);
                    s.repair.push_back((seq, need as u32 + 2));
                }
            }
        }
        // Loss over this report's interval, from the receiver's packet counts.
        let (last_expected, last_received) = s.last_counts;
        if expected > last_expected {
            let lost = (expected - last_expected).saturating_sub(received.saturating_sub(last_received));
            let interval = lost as f64 / (expected - last_expected) as f64;
            s.loss = s.loss * 0.8 + interval * 0.2;
            s.last_counts = (expected, received);
        }
        let sample = Duration::from_micros(micros(link.epoch).wrapping_sub(echo).wrapping_sub(hold) as u64);
        if sample < Duration::from_secs(5) {
            s.rtt = sample;
            s.min_rtt = Some(s.min_rtt.map_or(sample, |m| m.min(sample)));
        }
        let queueing = s.rtt.saturating_sub(s.min_rtt.unwrap_or(s.rtt));
        // Up 5% a report while loss and queueing stay low; down 10% when either is high.
        let congested = s.loss > 0.02 || queueing > Duration::from_millis(10) + s.min_rtt.unwrap_or_default() / 4;
        s.rate = if congested { s.rate * 0.9 } else { s.rate * 1.05 };
        s.rate = s.rate.max(125_000.0).min(max_rate);
        // Not when everything written is delivered: the receiver must have heard that this was all.
        if buffer[3] & COMPLETE != 0 {
            s.stopped = true;
        }
        link.changed.notify_all();
    }
}

/// Where a DATA datagram has its send time.
const SEND_TIME: std::ops::Range<usize> = 20..24;

fn data_header(link: &Link, packet: u64, seq: u64, len: u32, esi: u32, symbol: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(DATA_HEADER + symbol as usize);
    h.extend_from_slice(&MAGIC);
    h.push(T_DATA);
    h.push(0);
    h.extend_from_slice(&link.stream.to_le_bytes());
    h.extend_from_slice(&packet.to_le_bytes());
    h.extend_from_slice(&[0; 4]); // SEND_TIME, set when it goes out
    h.extend_from_slice(&seq.to_le_bytes());
    h.extend_from_slice(&len.to_le_bytes());
    h.extend_from_slice(&esi.to_le_bytes());
    h
}

/// Where the stream stands: how many chunks have been sent once, and how many there are, if known.
/// It tells the receiver of chunks of which not one datagram came through, and that the sender lives.
fn state_datagram(link: &Link, sent: u64, total: Option<u64>) -> Vec<u8> {
    let mut d = head(T_STATE, link.stream);
    d.extend_from_slice(&micros(link.epoch).to_le_bytes());
    d.extend_from_slice(&sent.to_le_bytes());
    d.extend_from_slice(&total.unwrap_or(OPEN_END).to_le_bytes());
    link.keys.control.seal(d)
}

/// The pacer: repairs first, then each chunk's source symbols and its share of up-front repair, at
/// the rate, in batches.
fn pace(sock: &UdpSocket, to: SocketAddr, link: &Link, symbol: u16, window: u64) -> Result<()> {
    let (mut packet, mut cursor, mut tokens) = (0u64, 0u64, 0f64);
    let mut last = Instant::now();
    let mut told: Option<Instant> = None;
    let mut batch: Vec<Vec<u8>> = Vec::with_capacity(BATCH * 2);
    loop {
        let (heard, total);
        {
            let mut guard = link.state.lock().unwrap();
            if guard.stopped {
                return Ok(());
            }
            let ready = !guard.repair.is_empty()
                || (guard.chunks.contains_key(&cursor) && cursor < guard.delivered + window)
                || guard.total.is_some_and(|t| cursor >= t);
            if !ready {
                guard = link.changed.wait_timeout(guard, Duration::from_millis(5)).unwrap().0;
            }
            let s = &mut *guard;
            let overhead = (s.loss * 1.5).clamp(0.0, 0.5);
            while batch.len() < BATCH {
                if let Some((seq, count)) = s.repair.pop_front() {
                    let Some(chunk) = s.chunks.get_mut(&seq) else { continue };
                    let len = chunk.sealed.len() as u32;
                    let sealed = &chunk.sealed;
                    let encoder = chunk.encoder.get_or_insert_with(|| {
                        let mut block = sealed.clone();
                        block.resize(padded(len, symbol) as usize, 0);
                        SourceBlockEncoder::new(0, &oti(len, symbol), &block)
                    });
                    let start = symbols_for(len, symbol) + chunk.next_repair;
                    chunk.next_repair += count;
                    for p in encoder.repair_packets(start, count) {
                        let mut d = data_header(link, packet, seq, len, p.payload_id().encoding_symbol_id(), symbol);
                        d.extend_from_slice(p.data());
                        batch.push(d);
                        packet += 1;
                        s.repair_sent += 1;
                    }
                    continue;
                }
                if cursor >= s.delivered + window {
                    break;
                }
                let Some(chunk) = s.chunks.get(&cursor) else { break };
                let len = chunk.sealed.len() as u32;
                let k = symbols_for(len, symbol);
                for (esi, part) in chunk.sealed.chunks(symbol as usize).enumerate() {
                    let mut d = data_header(link, packet, cursor, len, esi as u32, symbol);
                    d.extend_from_slice(part);
                    d.resize(DATA_HEADER + symbol as usize, 0);
                    batch.push(d);
                    packet += 1;
                    s.source_sent += 1;
                }
                let extra = (k as f64 * overhead).ceil() as u32;
                if extra > 0 {
                    s.repair.push_back((cursor, extra));
                }
                cursor += 1;
            }
            (heard, total) = (s.heard.is_some(), s.total);
        }
        if !batch.is_empty() {
            // Pace: the batch goes when the rate has earned its bytes.
            let bytes: usize = batch.iter().map(Vec::len).sum();
            loop {
                let now = Instant::now();
                let rate = {
                    let s = link.state.lock().unwrap();
                    if s.stopped {
                        return Ok(());
                    }
                    s.rate
                };
                tokens = (tokens + rate * now.duration_since(last).as_secs_f64()).min(rate * 0.002 + bytes as f64);
                last = now;
                if tokens >= bytes as f64 {
                    tokens -= bytes as f64;
                    break;
                }
                let wait = (bytes as f64 - tokens) / rate;
                if wait > 0.0002 {
                    std::thread::sleep(Duration::from_secs_f64(wait.min(0.002)));
                } else {
                    std::hint::spin_loop();
                }
            }
            // Stamped only now. The wait for the rate would look like a queue on the path, and a slow
            // stream would slow itself down further.
            let sent = micros(link.epoch).to_le_bytes();
            for datagram in &mut batch {
                datagram[SEND_TIME].copy_from_slice(&sent);
            }
            send_batch(sock, to, &batch)?;
            batch.clear();
        }
        // Often until the receiver knows the stream, and once everything has been sent.
        let ended = total.is_some_and(|t| cursor >= t);
        let every = Duration::from_millis(if ended {
            2
        } else if heard {
            50
        } else {
            10
        });
        if told.is_none_or(|t| t.elapsed() >= every) {
            send_batch(sock, to, &[state_datagram(link, cursor, total)])?;
            told = Some(Instant::now());
        } else if ended && link.state.lock().unwrap().repair.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
