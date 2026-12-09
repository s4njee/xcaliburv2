//! xs-blast: a rate-based UDP transport. See README.md for the design and the wire format.
//!
//!     XS_BLAST_KEY=<64 hex digits> xs-blast recv --bind ADDR [--quiet] > OUT
//!     XS_BLAST_KEY=<64 hex digits> xs-blast send --to ADDR [--rate MBPS] [--max-rate MBPS]
//!         [--symbol BYTES] [--window CHUNKS] [--workers N] < IN
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use raptorq::{EncodingPacket, ObjectTransmissionInformation, PayloadId, SourceBlockDecoder, SourceBlockEncoder};

const CHUNK: usize = 64 << 10;
const TAG: usize = 16;
const MAGIC: [u8; 2] = *b"XB";
const T_DATA: u8 = 1;
const T_FEEDBACK: u8 = 2;
const T_DONE: u8 = 3;
/// magic 2, type 1, flags 1, session 4, packet 8, time 4, chunk 8, length 4, symbol 4.
const DATA_HEADER: usize = 36;
/// Datagrams handed to the kernel per system call where it takes several (sendmmsg).
const BATCH: usize = 32;
const FEEDBACK_EVERY: Duration = Duration::from_millis(5);
const MAX_NACKS: usize = 64;

fn key() -> Result<LessSafeKey> {
    let hex = std::env::var("XS_BLAST_KEY").context("XS_BLAST_KEY: 64 hex digits, the same on both ends")?;
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("x"), 16))
        .collect::<Result<_, _>>()
        .map_err(|_| anyhow!("XS_BLAST_KEY is not hex"))?;
    let unbound = UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| anyhow!("XS_BLAST_KEY must be 32 bytes"))?;
    Ok(LessSafeKey::new(unbound))
}

fn nonce(seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&seq.to_le_bytes());
    Nonce::assume_unique_for_key(n)
}

/// A chunk's coding parameters: one source block of `len` bytes, padded to whole symbols of `symbol`
/// bytes (RaptorQ codes whole symbols; the last source symbol goes out padded with zeros as well).
fn oti(len: u32, symbol: u16) -> ObjectTransmissionInformation {
    ObjectTransmissionInformation::new(padded(len, symbol) as u64, symbol, 1, 1, 8)
}

fn padded(len: u32, symbol: u16) -> u32 {
    symbols_for(len, symbol) * symbol as u32
}

fn symbols_for(len: u32, symbol: u16) -> u32 {
    len.div_ceil(symbol as u32)
}

fn micros(epoch: Instant) -> u32 {
    epoch.elapsed().as_micros() as u32
}

fn socket(bind: SocketAddr) -> Result<UdpSocket> {
    let domain = if bind.is_ipv4() { socket2::Domain::IPV4 } else { socket2::Domain::IPV6 };
    let s = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    // Large buffers: at gigabit, 8 MiB is 60 ms of datagrams waiting to be sent or read.
    let _ = s.set_send_buffer_size(8 << 20);
    let _ = s.set_recv_buffer_size(8 << 20);
    s.bind(&bind.into())?;
    Ok(s.into())
}

/// Send datagrams; on Linux many per system call.
fn send_batch(sock: &UdpSocket, to: SocketAddr, datagrams: &[Vec<u8>]) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let addr: socket2::SockAddr = to.into();
        let mut iovs: Vec<libc::iovec> =
            datagrams.iter().map(|d| libc::iovec { iov_base: d.as_ptr() as *mut _, iov_len: d.len() }).collect();
        let mut msgs: Vec<libc::mmsghdr> = iovs
            .iter_mut()
            .map(|iov| {
                // SAFETY: an all-zero mmsghdr is valid; the fields set below point into live buffers.
                let mut m: libc::mmsghdr = unsafe { std::mem::zeroed() };
                m.msg_hdr.msg_name = addr.as_ptr() as *mut _;
                m.msg_hdr.msg_namelen = addr.len();
                m.msg_hdr.msg_iov = iov;
                m.msg_hdr.msg_iovlen = 1;
                m
            })
            .collect();
        let mut sent = 0;
        while sent < msgs.len() {
            // SAFETY: msgs[sent..] are initialised headers over buffers that outlive the call.
            let n =
                unsafe { libc::sendmmsg(sock.as_raw_fd(), msgs[sent..].as_mut_ptr(), (msgs.len() - sent) as u32, 0) };
            if n < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::WouldBlock || error.raw_os_error() == Some(libc::ENOBUFS) {
                    std::thread::sleep(Duration::from_micros(50));
                    continue;
                }
                return Err(error);
            }
            sent += n as usize;
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        for d in datagrams {
            loop {
                match sock.send_to(d, to) {
                    Ok(_) => break,
                    // ENOBUFS (55 on macOS): the interface queue is full; wait for it rather than drop.
                    Err(e) if e.raw_os_error() == Some(55) || e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- sender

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
    finished: bool,
}

struct SendOptions {
    to: SocketAddr,
    rate_mbps: f64,
    max_mbps: f64,
    symbol: u16,
    window: u64,
    workers: usize,
}

fn data_header(session: u32, epoch: Instant, packet: u64, seq: u64, len: u32, esi: u32, symbol: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(DATA_HEADER + symbol as usize);
    h.extend_from_slice(&MAGIC);
    h.push(T_DATA);
    h.push(0);
    h.extend_from_slice(&session.to_le_bytes());
    h.extend_from_slice(&packet.to_le_bytes());
    h.extend_from_slice(&micros(epoch).to_le_bytes());
    h.extend_from_slice(&seq.to_le_bytes());
    h.extend_from_slice(&len.to_le_bytes());
    h.extend_from_slice(&esi.to_le_bytes());
    h
}

fn run_send(o: SendOptions) -> Result<()> {
    let key = Arc::new(key()?);
    let session: u32 = rand_u32();
    let sock = socket(if o.to.is_ipv4() { "0.0.0.0:0".parse()? } else { "[::]:0".parse()? })?;
    sock.set_read_timeout(Some(Duration::from_millis(2)))?;
    let state = Arc::new((
        Mutex::new(Sending {
            chunks: BTreeMap::new(),
            delivered: 0,
            total: None,
            repair: VecDeque::new(),
            rate: o.rate_mbps * 1e6 / 8.0,
            loss: 0.0,
            min_rtt: None,
            rtt: Duration::from_millis(1),
            last_counts: (0, 0),
            finished: false,
        }),
        Condvar::new(),
    ));
    let epoch = Instant::now();
    let started = Instant::now();
    let window = o.window;

    // Reader and sealers: the input in 64 KiB chunks, sealed in parallel, kept until delivered.
    let (to_seal, sealing) = mpsc::sync_channel::<(u64, Vec<u8>)>(o.workers * 2);
    let sealing = Arc::new(Mutex::new(sealing));
    for _ in 0..o.workers {
        let (sealing, key, state) = (sealing.clone(), key.clone(), state.clone());
        std::thread::spawn(move || loop {
            let next = sealing.lock().unwrap().recv();
            let Ok((seq, mut data)) = next else { return };
            key.seal_in_place_append_tag(nonce(seq), Aad::from(session.to_le_bytes()), &mut data).expect("seal");
            let (lock, cv) = &*state;
            lock.lock().unwrap().chunks.insert(seq, Chunk { sealed: data, encoder: None, next_repair: 0, last_nack: None });
            cv.notify_all();
        });
    }
    let reader_state = state.clone();
    let reader = std::thread::spawn(move || -> Result<u64> {
        let mut input = std::io::stdin().lock();
        let (mut seq, mut bytes) = (0u64, 0u64);
        loop {
            let mut data = vec![0u8; CHUNK];
            let mut filled = 0;
            while filled < CHUNK {
                let n = input.read(&mut data[filled..])?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            data.truncate(filled);
            data.reserve(TAG);
            {
                let (lock, cv) = &*reader_state;
                let mut s = lock.lock().unwrap();
                while seq >= s.delivered + window {
                    s = cv.wait(s).unwrap();
                }
            }
            to_seal.send((seq, data)).map_err(|_| anyhow!("sealers stopped"))?;
            seq += 1;
            bytes += filled as u64;
            if filled < CHUNK {
                break;
            }
        }
        let (lock, cv) = &*reader_state;
        lock.lock().unwrap().total = Some(seq);
        cv.notify_all();
        Ok(bytes)
    });

    // Feedback: the receiver's reports set the delivered mark, the loss, the round trip and the rate.
    let fb_sock = sock.try_clone()?;
    let fb_state = state.clone();
    let max_rate = o.max_mbps * 1e6 / 8.0;
    let feedback = std::thread::spawn(move || {
        let mut buffer = [0u8; 2048];
        loop {
            let (lock, cv) = &*fb_state;
            if lock.lock().unwrap().finished {
                return;
            }
            let Ok((n, _)) = fb_sock.recv_from(&mut buffer) else { continue };
            let b = &buffer[..n];
            if n < 8 || b[..2] != MAGIC || b[2] != T_FEEDBACK || u32::from_le_bytes(b[4..8].try_into().unwrap()) != session {
                continue;
            }
            let mut d = Reader(&b[8..]);
            let (Some(next), Some(max_pkt), Some(received), Some(echo), Some(hold), Some(count)) =
                (d.u64(), d.u64(), d.u64(), d.u32(), d.u32(), d.u16())
            else {
                continue;
            };
            let mut s = lock.lock().unwrap();
            if next > s.delivered {
                s.delivered = next;
                let keep = s.chunks.split_off(&next);
                s.chunks = keep;
            }
            let now = Instant::now();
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
            let expected = max_pkt + 1;
            let (last_expected, last_received) = s.last_counts;
            if expected > last_expected {
                let lost = (expected - last_expected).saturating_sub(received.saturating_sub(last_received));
                let interval = lost as f64 / (expected - last_expected) as f64;
                s.loss = s.loss * 0.8 + interval * 0.2;
                s.last_counts = (expected, received);
            }
            let sample = Duration::from_micros(micros(epoch).wrapping_sub(echo).wrapping_sub(hold) as u64);
            if sample < Duration::from_secs(5) {
                s.rtt = sample;
                s.min_rtt = Some(s.min_rtt.map_or(sample, |m| m.min(sample)));
            }
            let queueing = s.rtt.saturating_sub(s.min_rtt.unwrap_or(s.rtt));
            // Up 5% a report while loss and queueing stay low; down 10% when either is high.
            let congested = s.loss > 0.02 || queueing > Duration::from_millis(10) + s.min_rtt.unwrap_or_default() / 4;
            s.rate = if congested { s.rate * 0.9 } else { (s.rate * 1.05).min(max_rate) };
            s.rate = s.rate.max(125_000.0);
            if s.total.is_some_and(|t| s.delivered >= t) {
                s.finished = true;
            }
            cv.notify_all();
        }
    });

    // The pacer: repairs first, then each chunk's source symbols and its share of up-front repair, at
    // the rate, in batches.
    let symbol = o.symbol;
    let (mut packet, mut cursor, mut tokens) = (0u64, 0u64, 0f64);
    let mut last = Instant::now();
    let (mut source_sent, mut repair_sent) = (0u64, 0u64);
    let mut batch: Vec<Vec<u8>> = Vec::with_capacity(BATCH * 2);
    loop {
        let mut done_marker = None;
        {
            let (lock, cv) = &*state;
            let mut s = lock.lock().unwrap();
            loop {
                if s.finished {
                    break;
                }
                let ready = !s.repair.is_empty()
                    || (s.chunks.contains_key(&cursor) && cursor < s.delivered + window)
                    || s.total.is_some_and(|t| cursor >= t);
                if ready {
                    break;
                }
                s = cv.wait_timeout(s, Duration::from_millis(5)).unwrap().0;
            }
            if s.finished {
                break;
            }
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
                        let mut d = data_header(session, epoch, packet, seq, len, p.payload_id().encoding_symbol_id(), symbol);
                        d.extend_from_slice(p.data());
                        batch.push(d);
                        packet += 1;
                        repair_sent += 1;
                    }
                    continue;
                }
                if cursor >= s.delivered + window {
                    break;
                }
                let Some(chunk) = s.chunks.get(&cursor) else { break };
                let len = chunk.sealed.len() as u32;
                let k = symbols_for(len, symbol);
                for esi in 0..k {
                    let start = esi as usize * symbol as usize;
                    let end = (start + symbol as usize).min(chunk.sealed.len());
                    let mut d = data_header(session, epoch, packet, cursor, len, esi, symbol);
                    d.extend_from_slice(&chunk.sealed[start..end]);
                    d.resize(DATA_HEADER + symbol as usize, 0);
                    batch.push(d);
                    packet += 1;
                    source_sent += 1;
                }
                let extra = (k as f64 * overhead).ceil() as u32;
                if extra > 0 {
                    s.repair.push_back((cursor, extra));
                }
                cursor += 1;
            }
            if batch.is_empty() {
                done_marker = s.total.filter(|&t| cursor >= t);
            }
        }
        if let Some(total) = done_marker {
            // Everything sent once: remind the receiver of the end until it reports it all delivered.
            let mut d = Vec::with_capacity(16);
            d.extend_from_slice(&MAGIC);
            d.push(T_DONE);
            d.push(0);
            d.extend_from_slice(&session.to_le_bytes());
            d.extend_from_slice(&total.to_le_bytes());
            let _ = sock.send_to(&d, o.to);
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        if batch.is_empty() {
            continue;
        }
        // Pace: the batch goes when the rate has earned its bytes.
        let bytes: usize = batch.iter().map(Vec::len).sum();
        loop {
            let now = Instant::now();
            let rate = state.0.lock().unwrap().rate;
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
        send_batch(&sock, o.to, &batch)?;
        batch.clear();
    }
    let bytes = reader.join().map_err(|_| anyhow!("reader panicked"))??;
    let _ = feedback.join();
    let s = state.0.lock().unwrap();
    let seconds = started.elapsed().as_secs_f64();
    eprintln!(
        "xs-blast: sent {bytes} bytes in {seconds:.2} s ({:.1} MB/s), {source_sent} source and {repair_sent} repair \
         datagrams, final rate {:.0} Mb/s, loss {:.2}%, rtt {:?} (min {:?})",
        bytes as f64 / seconds / 1e6,
        s.rate * 8.0 / 1e6,
        s.loss * 100.0,
        s.rtt,
        s.min_rtt.unwrap_or_default()
    );
    Ok(())
}

// ---------------------------------------------------------------- receiver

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

    /// The sealed chunk, once enough symbols are in: the source symbols joined when they all came,
    /// else RaptorQ's decoder over everything received. None: not yet decodable.
    fn rebuild(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.source.iter().all(Option::is_some) {
            let mut v: Vec<u8> = self.source.iter().flatten().flatten().copied().collect();
            v.truncate(self.len as usize);
            return Some((v, false));
        }
        let mut decoder =
            SourceBlockDecoder::new(0, &oti(self.len, self.symbol), padded(self.len, self.symbol) as u64);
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

fn run_recv(bind: SocketAddr, quiet: bool) -> Result<()> {
    let key = key()?;
    let sock = socket(bind)?;
    sock.set_read_timeout(Some(Duration::from_millis(1)))?;
    let (out_tx, out_rx) = mpsc::sync_channel::<Vec<u8>>(256);
    let writer = std::thread::spawn(move || -> std::io::Result<u64> {
        let mut out = std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock());
        let mut written = 0u64;
        for data in out_rx {
            out.write_all(&data)?;
            written += data.len() as u64;
        }
        out.flush()?;
        Ok(written)
    });
    let mut buffer = vec![0u8; 65536];
    let mut chunks: HashMap<u64, Incoming> = HashMap::new();
    let mut ready: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
    let mut completed: HashSet<u64> = HashSet::new();
    let (mut next, mut max_pkt, mut received, mut max_chunk) = (0u64, 0u64, 0u64, 0u64);
    let mut last_symbol = 1216u16;
    let mut echo: Option<(u32, Instant)> = None;
    let mut peer: Option<(SocketAddr, u32)> = None;
    let mut total: Option<u64> = None;
    let mut last_feedback = Instant::now();
    let mut started: Option<Instant> = None;
    let (mut decoded, mut assembled) = (0u64, 0u64);
    loop {
        if let Ok((n, from)) = sock.recv_from(&mut buffer) {
            let b = &buffer[..n];
            if n >= 8 && b[..2] == MAGIC {
                let session = u32::from_le_bytes(b[4..8].try_into().unwrap());
                let (peer_addr, peer_session) = *peer.get_or_insert_with(|| {
                    started = Some(Instant::now());
                    (from, session)
                });
                if session == peer_session && from == peer_addr {
                    match b[2] {
                        T_DATA if n > DATA_HEADER => {
                            let mut d = Reader(&b[8..DATA_HEADER]);
                            let (pkt, ts, seq, len, esi) =
                                (d.u64().unwrap(), d.u32().unwrap(), d.u64().unwrap(), d.u32().unwrap(), d.u32().unwrap());
                            received += 1;
                            max_pkt = max_pkt.max(pkt);
                            echo = Some((ts, Instant::now()));
                            max_chunk = max_chunk.max(seq);
                            let symbol = (n - DATA_HEADER) as u16;
                            last_symbol = symbol;
                            if seq >= next && !completed.contains(&seq) && (len as usize) <= CHUNK + TAG {
                                let c = chunks.entry(seq).or_insert_with(|| Incoming::new(len, symbol));
                                c.last_seen = Instant::now();
                                let payload = &b[DATA_HEADER..];
                                if esi < c.k() {
                                    if c.source[esi as usize].is_none() {
                                        c.source[esi as usize] = Some(payload.to_vec());
                                        c.have += 1;
                                    }
                                } else {
                                    c.repair.push(EncodingPacket::new(PayloadId::new(0, esi), payload.to_vec()));
                                    c.have += 1;
                                }
                                if c.have >= c.k() {
                                    if let Some((mut sealed, coded)) = c.rebuild() {
                                        chunks.remove(&seq);
                                        if coded {
                                            decoded += 1;
                                        } else {
                                            assembled += 1;
                                        }
                                        let plain_len = key
                                            .open_in_place(nonce(seq), Aad::from(session.to_le_bytes()), &mut sealed)
                                            .map_err(|_| anyhow!("chunk {seq} failed authentication"))?
                                            .len();
                                        sealed.truncate(plain_len);
                                        completed.insert(seq);
                                        ready.insert(seq, sealed);
                                        while let Some(data) = ready.remove(&next) {
                                            completed.remove(&next);
                                            out_tx.send(data).map_err(|_| anyhow!("the writer stopped"))?;
                                            next += 1;
                                        }
                                    }
                                }
                            }
                        }
                        T_DONE if n >= 16 => total = Some(u64::from_le_bytes(b[8..16].try_into().unwrap())),
                        _ => {}
                    }
                }
            }
        }
        let finished = total.is_some_and(|t| next >= t);
        if let Some((addr, session)) = peer {
            if finished || last_feedback.elapsed() >= FEEDBACK_EVERY {
                last_feedback = Instant::now();
                let mut f = Vec::with_capacity(64 + MAX_NACKS * 10);
                f.extend_from_slice(&MAGIC);
                f.push(T_FEEDBACK);
                f.push(0);
                f.extend_from_slice(&session.to_le_bytes());
                f.extend_from_slice(&next.to_le_bytes());
                f.extend_from_slice(&max_pkt.to_le_bytes());
                f.extend_from_slice(&received.to_le_bytes());
                let (ts, at) = echo.unwrap_or((0, Instant::now()));
                f.extend_from_slice(&ts.to_le_bytes());
                f.extend_from_slice(&(at.elapsed().as_micros() as u32).to_le_bytes());
                // Incomplete chunks that newer ones have overtaken, or that have gone quiet, and chunks
                // nothing has arrived for between the delivered mark and the newest seen.
                let mut nacks: Vec<(u64, u16)> = chunks
                    .iter()
                    .filter(|(&seq, c)| seq + 4 <= max_chunk || c.last_seen.elapsed() > Duration::from_millis(20))
                    .map(|(&seq, c)| (seq, c.k().saturating_sub(c.have) as u16))
                    .collect();
                let whole = symbols_for((CHUNK + TAG) as u32, last_symbol) as u16;
                for seq in next..max_chunk.min(next + 256) {
                    if !chunks.contains_key(&seq) && !completed.contains(&seq) {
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
                let _ = sock.send_to(&f, addr);
            }
        }
        if finished {
            // The sender stops at the report that covers the end; repeat it in case one is lost.
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(2));
            }
            break;
        }
    }
    drop(out_tx);
    let written = writer.join().map_err(|_| anyhow!("writer panicked"))??;
    if !quiet {
        let seconds = started.map_or(0.0, |s| s.elapsed().as_secs_f64());
        eprintln!(
            "xs-blast: received {written} bytes in {seconds:.2} s ({:.1} MB/s), {received} datagrams, \
             {assembled} chunks whole, {decoded} rebuilt from repair symbols",
            written as f64 / seconds.max(1e-9) / 1e6
        );
    }
    Ok(())
}

struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, tail) = self.0.split_at_checked(N)?;
        self.0 = tail;
        head.try_into().ok()
    }
    fn u16(&mut self) -> Option<u16> {
        self.take::<2>().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take::<4>().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take::<8>().map(u64::from_le_bytes)
    }
}

fn rand_u32() -> u32 {
    let mut b = [0u8; 4];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b));
    u32::from_le_bytes(b)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    match args.first().map(String::as_str) {
        Some("recv") => {
            let bind: SocketAddr = value("--bind").context("--bind ADDR")?.parse()?;
            run_recv(bind, args.iter().any(|a| a == "--quiet"))
        }
        Some("send") => {
            let to: SocketAddr = value("--to").context("--to ADDR")?.parse()?;
            run_send(SendOptions {
                to,
                rate_mbps: value("--rate").map_or(Ok(200.0), |v| v.parse()).context("--rate")?,
                max_mbps: value("--max-rate").map_or(Ok(10_000.0), |v| v.parse()).context("--max-rate")?,
                symbol: value("--symbol").map_or(Ok(1216), |v| v.parse()).context("--symbol")?,
                window: value("--window").map_or(Ok(1024), |v| v.parse()).context("--window")?,
                workers: value("--workers").map_or(Ok(4), |v| v.parse()).context("--workers")?,
            })
        }
        _ => bail!("usage: xs-blast recv --bind ADDR | xs-blast send --to ADDR [--rate MBPS] [--max-rate MBPS]"),
    }
}
