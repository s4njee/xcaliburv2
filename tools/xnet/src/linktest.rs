//! `xnet test HOST` and the run-scoped peer that runs on the other end.
//!
//! The client starts `xnet __peer` over ssh, xsh or (for this machine) a local copy of the
//! binary, with a random per-run token. The peer binds an ephemeral port, prints it, accepts
//! only connections presenting that token, and exits when the control connection closes, when
//! asked to quit, or when its stdin closes. Data streams are raw TCP sockets; control messages
//! are newline-delimited JSON. Every phase measures both ends' process CPU and sends small
//! PING/PONG probes over a separate connection while the link is full.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::diag::{self, AdapterInfo, HostSnapshot, NetCounters, Offloads, WifiInfo};
use crate::hosts::{self, Route};
use crate::rate;
pub use crate::rate::RateLimit;
use crate::schedule::ScheduleInfo;

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XNET_GIT"), ")");

/// Size of one read/write on a test data stream. 256 KiB keeps syscall overhead low enough to
/// match iperf3 on a fast idle link while staying small for rate-limited runs.
const STREAM_CHUNK: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Download,
    Upload,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Download => "download",
            Direction::Upload => "upload",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ResponseTimes {
    pub samples: usize,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PhaseResult {
    pub direction: Direction,
    pub streams: usize,
    /// Bytes counted by the receiving end.
    pub bytes: u64,
    pub seconds: f64,
    pub bytes_per_second: f64,
    pub bits_per_second: f64,
    pub cpu_client_percent: Option<f64>,
    pub cpu_peer_percent: Option<f64>,
    pub response_times: Option<ResponseTimes>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SideDiagnostics {
    pub adapter: Option<AdapterInfo>,
    pub wifi: Option<WifiInfo>,
    pub offloads: Option<Offloads>,
    pub path_mtu_bytes: Option<u32>,
    pub process_cpu_percent: Option<f64>,
    pub machine_busy_percent: Option<f64>,
    pub busiest_core_percent: Option<f64>,
    pub tcp_retransmitted_segments: Option<u64>,
    pub tcp_out_segments: Option<u64>,
    pub tcp_retransmit_percent: Option<f64>,
    pub interface_rx_dropped: Option<u64>,
    pub interface_tx_dropped: Option<u64>,
    pub interface_rx_errors: Option<u64>,
    pub interface_tx_errors: Option<u64>,
    pub unavailable: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub check: String,
    /// `measured`, `warning`, or `ok`.
    pub status: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct DiagnosticsReport {
    pub client: SideDiagnostics,
    pub peer: SideDiagnostics,
    pub path_mtu_bytes: Option<u32>,
    pub findings: Vec<Finding>,
    pub unavailable: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduleReport {
    pub client: Option<ScheduleInfo>,
    pub peer: Option<ScheduleInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preflight {
    pub duration_seconds: f64,
    pub phase_seconds: f64,
    pub stream_counts: Vec<usize>,
    pub total_phases: usize,
    pub limit_bytes_per_second: Option<f64>,
    pub estimated_bytes: Option<f64>,
    pub estimate_note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestReport {
    pub host: String,
    pub route: String,
    pub preflight: Preflight,
    pub phases: Vec<PhaseResult>,
    pub schedule: ScheduleReport,
    pub diagnostics: DiagnosticsReport,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientConfig {
    pub connect: String,
    pub token: String,
    pub host_label: String,
    pub route_label: String,
    pub duration_seconds: f64,
    pub multi_streams: usize,
    pub limit_bytes_per_second: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct TestOptions {
    pub duration_seconds: f64,
    pub multi_streams: usize,
    pub limit: Option<RateLimit>,
}

impl Default for TestOptions {
    fn default() -> Self {
        TestOptions {
            duration_seconds: 10.0,
            multi_streams: 4,
            limit: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PhasePlan {
    pub direction: Direction,
    pub streams: usize,
    pub seconds: f64,
}

/// Four phases (one-stream and several-stream tests in each direction) share the duration, so
/// the default run lasts ten seconds in total. With `multi_streams <= 1` there are two phases.
pub fn plan_phases(duration_seconds: f64, multi_streams: usize) -> Vec<PhasePlan> {
    let multi = multi_streams.max(1);
    let mut phases = Vec::new();
    if multi == 1 {
        let seconds = duration_seconds / 2.0;
        phases.push(PhasePlan {
            direction: Direction::Download,
            streams: 1,
            seconds,
        });
        phases.push(PhasePlan {
            direction: Direction::Upload,
            streams: 1,
            seconds,
        });
    } else {
        let seconds = duration_seconds / 4.0;
        phases.push(PhasePlan {
            direction: Direction::Download,
            streams: 1,
            seconds,
        });
        phases.push(PhasePlan {
            direction: Direction::Upload,
            streams: 1,
            seconds,
        });
        phases.push(PhasePlan {
            direction: Direction::Download,
            streams: multi,
            seconds,
        });
        phases.push(PhasePlan {
            direction: Direction::Upload,
            streams: multi,
            seconds,
        });
    }
    phases
}

pub fn compute_preflight(config: &ClientConfig, link_speed_mbps: Option<u32>) -> Preflight {
    let plans = plan_phases(config.duration_seconds, config.multi_streams);
    let phase_seconds = plans.first().map_or(0.0, |phase| phase.seconds);
    let stream_counts = {
        let mut counts: Vec<usize> = plans.iter().map(|phase| phase.streams).collect();
        counts.sort_unstable();
        counts.dedup();
        counts
    };
    let (estimated_bytes, estimate_note) = match config.limit_bytes_per_second {
        Some(limit) => {
            let bytes = limit * config.duration_seconds;
            (
                Some(bytes),
                format!(
                    "at most {} (limit {} for {:.1} s, plus a few small control probes)",
                    rate::format_bits(limit),
                    rate::format_bits(limit),
                    config.duration_seconds
                ),
            )
        }
        None => match link_speed_mbps {
            Some(mbps) => {
                let bytes = rate::estimate_bytes(f64::from(mbps), config.duration_seconds);
                (
                    Some(bytes),
                    format!(
                        "no --limit set; bounded by the local adapter's {} Mbit/s over {:.1} s (up to {:.1} GiB total across both directions)",
                        mbps,
                        config.duration_seconds,
                        bytes / (1024.0 * 1024.0 * 1024.0)
                    ),
                )
            }
            None => (
                None,
                format!(
                    "no --limit set and adapter speed is unknown; traffic is bounded only by the path over {:.1} s",
                    config.duration_seconds
                ),
            ),
        },
    };
    Preflight {
        duration_seconds: config.duration_seconds,
        phase_seconds,
        stream_counts,
        total_phases: plans.len(),
        limit_bytes_per_second: config.limit_bytes_per_second,
        estimated_bytes,
        estimate_note,
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ClientCmd {
    Hello {
        token: String,
    },
    Stats,
    Phase {
        id: u64,
        direction: Direction,
        streams: usize,
        seconds: f64,
        rate: Option<f64>,
    },
    Start {
        id: u64,
    },
    Quit,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum ServerEvent {
    Hello {
        ok: bool,
        version: String,
        schedule: Option<ScheduleInfo>,
        stats: HostSnapshot,
    },
    Ready {
        id: u64,
    },
    Started {
        id: u64,
    },
    PhaseDone {
        id: u64,
        bytes: u64,
        seconds: f64,
        cpu_ticks: Option<u64>,
        cpu_hz: Option<u64>,
    },
    Stats {
        stats: HostSnapshot,
    },
    Ok,
    Error {
        message: String,
    },
}

#[derive(Serialize, Deserialize)]
struct PeerConfig {
    token: String,
}

#[derive(Serialize, Deserialize)]
struct PortMessage {
    port: u16,
}

fn random_token() -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom")
        && file.read_exact(&mut bytes).is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
        ^ (u128::from(std::process::id()) << 32);
    format!("{seed:032x}")
}

fn connect_peer(address: SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, timeout)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn connect_string(connect: &str) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = connect
        .to_socket_addrs()
        .map_err(|error| format!("cannot resolve {connect}: {error}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("cannot resolve {connect}: no addresses"));
    }
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream.peer_addr().unwrap_or(addr));
            }
            Err(error) => last = Some(error),
        }
    }
    Err(format!(
        "cannot connect to {connect}: {}",
        last.map_or_else(|| "connection failed".into(), |e| e.to_string())
    ))
}

struct Control {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    token: String,
    peer_addr: SocketAddr,
    next_id: u64,
}

impl Control {
    fn connect(connect: &str, token: &str) -> Result<(Control, ServerEvent), String> {
        let peer_addr = connect_string(connect)?;
        let stream = connect_peer(peer_addr, Duration::from_secs(10))
            .map_err(|error| format!("control connection to {connect} failed: {error}"))?;
        stream.set_read_timeout(Some(Duration::from_secs(15))).ok();
        let writer = stream
            .try_clone()
            .map_err(|error| format!("control connection clone: {error}"))?;
        let mut control = Control {
            reader: BufReader::new(stream),
            writer,
            token: token.to_string(),
            peer_addr,
            next_id: 1,
        };
        control.send(&ClientCmd::Hello {
            token: token.to_string(),
        })?;
        let hello = control.read_event(Duration::from_secs(15))?;
        control
            .reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(90)))
            .ok();
        Ok((control, hello))
    }

    fn send<T: Serialize>(&mut self, message: &T) -> Result<(), String> {
        let line = serde_json::to_string(message).map_err(|e| e.to_string())?;
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.write_all(b"\n"))
            .and_then(|()| self.writer.flush())
            .map_err(|error| format!("sending to peer: {error}"))
    }

    fn read_event(&mut self, timeout: Duration) -> Result<ServerEvent, String> {
        let _ = self.reader.get_ref().set_read_timeout(Some(timeout));
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err("peer closed the control connection".into()),
            Ok(_) => serde_json::from_str(line.trim())
                .map_err(|error| format!("bad message from peer: {error} ({:?})", line.trim())),
            Err(error) => Err(format!("reading from peer: {error}")),
        }
    }

    fn stats(&mut self) -> Result<HostSnapshot, String> {
        self.send(&ClientCmd::Stats)?;
        match self.read_event(Duration::from_secs(15))? {
            ServerEvent::Stats { stats } => Ok(stats),
            ServerEvent::Error { message } => Err(message),
            other => Err(format!("unexpected reply to stats: {other:?}")),
        }
    }

    fn quit(&mut self) {
        let _ = self.send(&ClientCmd::Quit);
        let _ = self.writer.shutdown(Shutdown::Both);
    }
}

fn read_raw_line(stream: &mut TcpStream, max: usize) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut one = [0u8; 1];
    loop {
        match stream.read(&mut one) {
            Ok(0) => {
                if bytes.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "connection ended before handshake",
                    ));
                }
                break;
            }
            Ok(_) => {
                if one[0] == b'\n' {
                    break;
                }
                if bytes.len() >= max {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "handshake line too long",
                    ));
                }
                bytes.push(one[0]);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad handshake"))
}

fn paced_chunk(rate: Option<f64>, elapsed: f64, written: u64) -> Option<usize> {
    match rate {
        None => Some(STREAM_CHUNK),
        Some(rate) => {
            let allowed = rate * elapsed.max(0.0);
            if allowed <= written as f64 {
                None
            } else {
                Some(((allowed - written as f64).min(STREAM_CHUNK as f64) as usize).max(1))
            }
        }
    }
}

fn write_for_duration(
    stream: &mut TcpStream,
    start: Instant,
    deadline: Instant,
    per_stream_rate: Option<f64>,
) -> u64 {
    let buffer = vec![0u8; STREAM_CHUNK];
    let mut written = 0u64;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let elapsed = now.duration_since(start).as_secs_f64();
        let Some(chunk) = paced_chunk(per_stream_rate, elapsed, written) else {
            let wait = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(1));
            thread::sleep(wait);
            continue;
        };
        match stream.write(&buffer[..chunk]) {
            Ok(0) => break,
            Ok(n) => written += n as u64,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = stream.shutdown(Shutdown::Write);
    written
}

fn read_until_deadline(stream: &mut TcpStream, deadline: Instant) -> u64 {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
    let mut buffer = vec![0u8; STREAM_CHUNK];
    let mut bytes = 0u64;
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => bytes += n as u64,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                if Instant::now() >= deadline {
                    break;
                }
                continue;
            }
            Err(_) => break,
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    bytes
}

fn ping_responder(stream: TcpStream) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let reply = if let Some(rest) = line.strip_prefix("PING ") {
                    format!("PONG {rest}")
                } else {
                    line.clone()
                };
                if writer
                    .write_all(reply.as_bytes())
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}

fn pinger(stream: TcpStream, stop: Arc<AtomicBool>, samples: Arc<Mutex<Vec<f64>>>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let mut reader = BufReader::new(stream);
    let mut sequence = 1u64;
    let period = Duration::from_millis(100);
    while !stop.load(Ordering::Relaxed) {
        let sent = Instant::now();
        let request = format!("PING {sequence}\n");
        if writer
            .write_all(request.as_bytes())
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
        let mut reply = String::new();
        match reader.read_line(&mut reply) {
            Ok(n) if n > 0 && reply.trim() == format!("PONG {sequence}") => {
                samples
                    .lock()
                    .unwrap()
                    .push(sent.elapsed().as_secs_f64() * 1000.0);
            }
            _ => break,
        }
        sequence += 1;
        let spent = sent.elapsed();
        let mut left = period.saturating_sub(spent);
        while !left.is_zero() && !stop.load(Ordering::Relaxed) {
            let slice = left.min(Duration::from_millis(10));
            thread::sleep(slice);
            left = left.saturating_sub(slice);
        }
    }
}

fn summarize_rtts(samples: &[f64]) -> Option<ResponseTimes> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    let p95_index = ((sorted.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    Some(ResponseTimes {
        samples: sorted.len(),
        median_ms: median,
        p95_ms: sorted[p95_index],
        max_ms: *sorted.last().unwrap(),
    })
}

fn phase_result(
    direction: Direction,
    streams: usize,
    bytes: u64,
    seconds: f64,
    cpu_client_percent: Option<f64>,
    cpu_peer_percent: Option<f64>,
    response_times: Option<ResponseTimes>,
) -> PhaseResult {
    let bytes_per_second = if seconds > 0.0 {
        bytes as f64 / seconds
    } else {
        0.0
    };
    PhaseResult {
        direction,
        streams,
        bytes,
        seconds,
        bytes_per_second,
        bits_per_second: bytes_per_second * 8.0,
        cpu_client_percent,
        cpu_peer_percent,
        response_times,
    }
}

fn run_client_phase(
    control: &mut Control,
    plan: &PhasePlan,
    rate_limit: Option<f64>,
) -> Result<PhaseResult, String> {
    let id = control.next_id;
    control.next_id += 1;
    let token = control.token.clone();
    let peer_addr = control.peer_addr;
    control.send(&ClientCmd::Phase {
        id,
        direction: plan.direction,
        streams: plan.streams,
        seconds: plan.seconds,
        rate: rate_limit,
    })?;

    let mut data_streams: Vec<TcpStream> = Vec::with_capacity(plan.streams);
    for index in 0..plan.streams {
        let mut stream = connect_peer(peer_addr, Duration::from_secs(10))
            .map_err(|error| format!("opening data stream {index}: {error}"))?;
        stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
        stream
            .write_all(format!("XNET1 DATA {token} {id} {index}\n").as_bytes())
            .and_then(|()| stream.flush())
            .map_err(|error| format!("data handshake: {error}"))?;
        data_streams.push(stream);
    }
    let mut ping_stream = connect_peer(peer_addr, Duration::from_secs(10))
        .map_err(|error| format!("opening response-time probe: {error}"))?;
    ping_stream
        .write_all(format!("XNET1 PING {token} {id}\n").as_bytes())
        .and_then(|()| ping_stream.flush())
        .map_err(|error| format!("probe handshake: {error}"))?;

    for stream in &mut data_streams {
        let reply = read_raw_line(stream, 64)
            .map_err(|error| format!("waiting for data stream acceptance: {error}"))?;
        if reply != "READY" {
            return Err(format!("peer refused data stream: {reply:?}"));
        }
        stream.set_read_timeout(None).ok();
    }

    match control.read_event(Duration::from_secs(20))? {
        ServerEvent::Ready { id: ready } if ready == id => {}
        ServerEvent::Error { message } => return Err(message),
        other => return Err(format!("unexpected reply while preparing phase: {other:?}")),
    }
    control.send(&ClientCmd::Start { id })?;

    let samples = Arc::new(Mutex::new(Vec::<f64>::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let per_stream_rate = rate_limit.map(|rate| rate / plan.streams as f64);
    let cpu_before = diag::process_cpu_ticks();
    let cpu_hz = diag::process_cpu_hz();

    // Download starts its clock once the peer has actually released the streams; upload
    // starts writing immediately, and both ends' deadlines then line up with the EOF.
    let mut pinger_handle: Option<JoinHandle<()>> = None;
    let (start, client_bytes) = if plan.direction == Direction::Download {
        match control.read_event(Duration::from_secs(20))? {
            ServerEvent::Started { id: started } if started == id => {}
            ServerEvent::Error { message } => return Err(message),
            other => return Err(format!("unexpected event starting phase: {other:?}")),
        }
        let start = Instant::now();
        let deadline = start + Duration::from_secs_f64(plan.seconds);
        if let Ok(clone) = ping_stream.try_clone() {
            let stop = Arc::clone(&stop);
            let samples = Arc::clone(&samples);
            pinger_handle = Some(thread::spawn(move || pinger(clone, stop, samples)));
        }
        let mut handles = Vec::new();
        for mut stream in data_streams {
            let grace = deadline + Duration::from_secs(5);
            handles.push(thread::spawn(move || {
                read_until_deadline(&mut stream, grace)
            }));
        }
        let mut total = 0u64;
        for handle in handles {
            total += handle.join().unwrap_or(0);
        }
        (start, total)
    } else {
        let start = Instant::now();
        let deadline = start + Duration::from_secs_f64(plan.seconds);
        if let Ok(clone) = ping_stream.try_clone() {
            let stop = Arc::clone(&stop);
            let samples = Arc::clone(&samples);
            pinger_handle = Some(thread::spawn(move || pinger(clone, stop, samples)));
        }
        let mut handles = Vec::new();
        for mut stream in data_streams {
            handles.push(thread::spawn(move || {
                write_for_duration(&mut stream, start, deadline, per_stream_rate)
            }));
        }
        let mut written = 0u64;
        for handle in handles {
            written += handle.join().unwrap_or(0);
        }
        // The server's received byte count is authoritative for upload throughput.
        (start, written)
    };
    let client_seconds = start.elapsed().as_secs_f64();
    let cpu_after = diag::process_cpu_ticks();

    stop.store(true, Ordering::Relaxed);
    let _ = ping_stream.shutdown(Shutdown::Both);
    if let Some(handle) = pinger_handle {
        let _ = handle.join();
    }
    let rtts = samples.lock().unwrap().clone();
    let response_times = summarize_rtts(&rtts);

    let (server_bytes, server_seconds, peer_ticks, peer_hz) =
        match control.read_event(Duration::from_secs_f64(plan.seconds + 30.0))? {
            ServerEvent::PhaseDone {
                id: done,
                bytes,
                seconds,
                cpu_ticks,
                cpu_hz,
            } if done == id => (bytes, seconds, cpu_ticks, cpu_hz),
            ServerEvent::Error { message } => return Err(message),
            other => return Err(format!("unexpected reply finishing phase: {other:?}")),
        };

    let (bytes, seconds) = match plan.direction {
        Direction::Download => (client_bytes, client_seconds),
        Direction::Upload => (server_bytes, server_seconds),
    };
    let cpu_client_percent = match (cpu_before, cpu_after, cpu_hz) {
        (Some(before), Some(after), Some(hz)) => {
            diag::process_cpu_percent(before, after, hz, client_seconds)
        }
        _ => None,
    };
    let cpu_peer_percent = match (peer_ticks, peer_hz) {
        (Some(ticks), Some(hz)) if server_seconds > 0.0 => {
            Some(ticks as f64 / hz as f64 / server_seconds * 100.0)
        }
        _ => None,
    };
    Ok(phase_result(
        plan.direction,
        plan.streams,
        bytes,
        seconds,
        cpu_client_percent,
        cpu_peer_percent,
        response_times,
    ))
}

fn delta_u64(before: Option<u64>, after: Option<u64>) -> Option<u64> {
    after?.checked_sub(before?)
}

fn build_side(before: &HostSnapshot, after: &HostSnapshot, total_seconds: f64) -> SideDiagnostics {
    let adapter = after.adapter.clone().or_else(|| before.adapter.clone());
    let wifi = after.wifi.clone().or_else(|| before.wifi.clone());
    let offloads = after.offloads.clone().or_else(|| before.offloads.clone());
    let path_mtu_bytes = before.path_mtu.or(after.path_mtu);
    let process_cpu_percent = match (
        before.process_cpu_ticks,
        after.process_cpu_ticks,
        after.process_cpu_hz.or(before.process_cpu_hz),
    ) {
        (Some(a), Some(b), Some(hz)) if total_seconds > 0.0 => {
            diag::process_cpu_percent(a, b, hz, total_seconds)
        }
        _ => None,
    };
    let (machine_busy_percent, busiest_core_percent) = match (&before.cpu, &after.cpu) {
        (Some(a), Some(b)) => diag::cpu_usage(a, b),
        _ => (None, None),
    };
    let tcp_out_segments = delta_u64(
        before.tcp.as_ref().map(|t| t.out_segments),
        after.tcp.as_ref().map(|t| t.out_segments),
    );
    let tcp_retransmitted_segments = delta_u64(
        before.tcp.as_ref().map(|t| t.retransmitted_segments),
        after.tcp.as_ref().map(|t| t.retransmitted_segments),
    );
    let tcp_retransmit_percent = match (tcp_out_segments, tcp_retransmitted_segments) {
        (Some(out), Some(retrans)) if out > 0 => Some(retrans as f64 * 100.0 / out as f64),
        _ => None,
    };
    let interface_delta = |pick: fn(&NetCounters) -> u64| -> Option<u64> {
        let before_net = before.net.as_ref()?;
        let after_net = after.net.as_ref()?;
        (before_net.interface == after_net.interface)
            .then(|| pick(after_net).saturating_sub(pick(before_net)))
    };
    let mut unavailable = after.unavailable.clone();
    for item in &before.unavailable {
        if !unavailable.contains(item) {
            unavailable.push(item.clone());
        }
    }
    unavailable.sort();
    unavailable.dedup();
    SideDiagnostics {
        adapter,
        wifi,
        offloads,
        path_mtu_bytes,
        process_cpu_percent,
        machine_busy_percent,
        busiest_core_percent,
        tcp_retransmitted_segments,
        tcp_out_segments,
        tcp_retransmit_percent,
        interface_rx_dropped: interface_delta(|n| n.rx_dropped),
        interface_tx_dropped: interface_delta(|n| n.tx_dropped),
        interface_rx_errors: interface_delta(|n| n.rx_errors),
        interface_tx_errors: interface_delta(|n| n.tx_errors),
        unavailable,
    }
}

fn build_diagnostics(
    client_before: &HostSnapshot,
    client_after: &HostSnapshot,
    peer_before: &HostSnapshot,
    peer_after: &HostSnapshot,
    total_seconds: f64,
) -> DiagnosticsReport {
    let client = build_side(client_before, client_after, total_seconds);
    let peer = build_side(peer_before, peer_after, total_seconds);
    let mut findings = Vec::new();
    let mut unavailable = Vec::new();
    for (who, side) in [("local", &client), ("peer", &peer)] {
        if let Some(adapter) = &side.adapter {
            let speed = adapter
                .speed_mbps
                .map_or_else(|| "speed unknown".into(), |s| format!("{s} Mbit/s"));
            let duplex = adapter
                .duplex
                .clone()
                .map_or_else(|| "duplex unknown".into(), |d| format!("{d} duplex"));
            let detail = format!(
                "{who} adapter {}: {speed}, {duplex}, MTU {}, state {}",
                adapter.interface,
                adapter
                    .mtu
                    .map_or_else(|| "unknown".into(), |m| m.to_string()),
                adapter.operstate.as_deref().unwrap_or("unknown")
            );
            let warn = adapter.speed_mbps.is_some_and(|s| s < 100)
                || adapter.duplex.as_deref() == Some("half");
            findings.push(Finding {
                check: "adapter".into(),
                status: if warn { "warning" } else { "measured" }.into(),
                detail,
            });
        } else {
            unavailable.push(format!("{who} adapter speed and duplex"));
        }
        if side
            .adapter
            .as_ref()
            .is_some_and(|a| a.speed_mbps.is_none())
        {
            unavailable.push(format!("{who} adapter speed"));
        }
        if side.adapter.as_ref().is_some_and(|a| a.duplex.is_none()) {
            unavailable.push(format!("{who} adapter duplex"));
        }
        match &side.wifi {
            Some(wifi) if !wifi.wireless => findings.push(Finding {
                check: "wifi".into(),
                status: "measured".into(),
                detail: format!("{who} interface is wired (not a Wi-Fi interface)"),
            }),
            Some(wifi) => {
                let weak = wifi.signal_dbm.is_some_and(|s| s < -70.0)
                    || wifi.quality_percent.is_some_and(|q| q < 40.0);
                let detail = format!(
                    "{who} Wi-Fi signal: {} dBm, quality {}, noise {}",
                    wifi.signal_dbm
                        .map_or_else(|| "unavailable".into(), |v| format!("{v:.0}")),
                    wifi.quality_percent
                        .map_or_else(|| "unavailable".into(), |v| format!("{v:.0}%")),
                    wifi.noise_dbm
                        .map_or_else(|| "unavailable".into(), |v| format!("{v:.0} dBm")),
                );
                findings.push(Finding {
                    check: "wifi".into(),
                    status: if weak { "warning" } else { "measured" }.into(),
                    detail,
                });
                if wifi.signal_dbm.is_none() && wifi.quality_percent.is_none() {
                    unavailable.push(format!("{who} Wi-Fi signal"));
                }
            }
            None => unavailable.push(format!("{who} Wi-Fi signal")),
        }
        if let Some(offloads) = &side.offloads {
            let disabled: Vec<&str> = offloads
                .features
                .iter()
                .filter(|f| !f.enabled && !f.fixed)
                .map(|f| f.name.as_str())
                .collect();
            let fixed_off = offloads
                .features
                .iter()
                .filter(|f| !f.enabled && f.fixed)
                .count();
            let detail = match (disabled.is_empty(), fixed_off) {
                (true, 0) => format!("{who} {}: every reported feature is on", offloads.interface),
                (true, n) => format!(
                    "{who} {}: no tunable feature is off ({n} fixed-off features listed in JSON)",
                    offloads.interface
                ),
                (false, 0) => format!("{who} {} off: {}", offloads.interface, disabled.join(", ")),
                (false, n) => format!(
                    "{who} {} off: {} (and {n} fixed-off features listed in JSON)",
                    offloads.interface,
                    disabled.join(", ")
                ),
            };
            findings.push(Finding {
                check: "offloads".into(),
                status: "measured".into(),
                detail,
            });
        } else {
            unavailable.push(format!("{who} offloads (ethtool)"));
        }
        if let Some(mtu) = side.path_mtu_bytes {
            findings.push(Finding {
                check: "path_mtu".into(),
                status: if mtu < 1500 { "warning" } else { "measured" }.into(),
                detail: if mtu < 1500 {
                    format!("{who} path MTU is {mtu} bytes (below 1500; headers or tunnels add overhead)")
                } else {
                    format!("{who} path MTU is {mtu} bytes")
                },
            });
        } else {
            unavailable.push(format!("{who} path MTU"));
        }
        match side.tcp_retransmit_percent {
            Some(percent) => {
                let retrans = side.tcp_retransmitted_segments.unwrap_or(0);
                let out = side.tcp_out_segments.unwrap_or(0);
                findings.push(Finding {
                    check: "loss_retransmits".into(),
                    status: if percent > 0.1 { "warning" } else { "measured" }.into(),
                    detail: format!(
                        "{who} TCP retransmitted {retrans} of {out} segments during the test ({percent:.2}%)"
                    ),
                });
            }
            None => unavailable.push(format!("{who} TCP retransmits")),
        }
        let dropped = side.interface_rx_dropped.zip(side.interface_tx_dropped);
        if let Some((rx, tx)) = dropped {
            let errors = side
                .interface_rx_errors
                .zip(side.interface_tx_errors)
                .map_or_else(|| "unknown".into(), |(a, b)| format!("rx {a}, tx {b}"));
            findings.push(Finding {
                check: "interface_drops".into(),
                status: if rx > 0 || tx > 0 {
                    "warning"
                } else {
                    "measured"
                }
                .into(),
                detail: format!(
                    "{who} interface drops during test: rx {rx}, tx {tx}; errors: {errors}"
                ),
            });
        } else {
            unavailable.push(format!("{who} interface loss counters"));
        }
        if let Some(busy) = side.machine_busy_percent {
            let busiest = side.busiest_core_percent;
            let saturated = busy > 90.0 || busiest.is_some_and(|b| b >= 95.0);
            findings.push(Finding {
                check: "cpu_saturation".into(),
                status: if saturated { "warning" } else { "measured" }.into(),
                detail: format!(
                    "{who} CPU during test: {busy:.0}% busy overall, busiest core {}",
                    busiest.map_or_else(|| "unknown".into(), |b| format!("{b:.0}%"))
                ),
            });
        } else {
            unavailable.push(format!("{who} CPU saturation"));
        }
    }
    let path_mtu_bytes = match (client.path_mtu_bytes, peer.path_mtu_bytes) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    unavailable.sort();
    unavailable.dedup();
    DiagnosticsReport {
        client,
        peer,
        path_mtu_bytes,
        findings,
        unavailable,
    }
}

fn build_report(
    config: &ClientConfig,
    hello: ServerEvent,
    client_before: HostSnapshot,
    client_after: HostSnapshot,
    peer_before: HostSnapshot,
    peer_after: HostSnapshot,
    phases: Vec<PhaseResult>,
) -> Result<TestReport, String> {
    let (peer_schedule, _) = match hello {
        ServerEvent::Hello {
            ok,
            schedule,
            stats,
            ..
        } => {
            if !ok {
                return Err("peer refused the run token".into());
            }
            (schedule, stats)
        }
        other => return Err(format!("unexpected hello reply: {other:?}")),
    };
    let _ = peer_schedule;
    let client_preflight = compute_preflight(
        config,
        client_before.adapter.as_ref().and_then(|a| a.speed_mbps),
    );
    let schedule = ScheduleReport {
        client: client_before.schedule.clone(),
        peer: peer_before.schedule.clone(),
    };
    let total_seconds = phases.iter().map(|phase| phase.seconds).sum::<f64>();
    let diagnostics = build_diagnostics(
        &client_before,
        &client_after,
        &peer_before,
        &peer_after,
        total_seconds,
    );
    let mut warnings = Vec::new();
    if let Some(info) = &schedule.client
        && let Some(warning) = info.warning("local end")
    {
        warnings.push(warning);
    }
    if let Some(info) = &schedule.peer
        && let Some(warning) = info.warning("peer end")
    {
        warnings.push(warning);
    }
    for finding in &diagnostics.findings {
        if finding.status == "warning" {
            warnings.push(format!("{}: {}", finding.check, finding.detail));
        }
    }
    Ok(TestReport {
        host: config.host_label.clone(),
        route: config.route_label.clone(),
        preflight: client_preflight,
        phases,
        schedule,
        diagnostics,
        warnings,
    })
}

pub fn run_client(
    config: &ClientConfig,
    progress: &mut dyn FnMut(&str),
) -> Result<TestReport, String> {
    if !config.duration_seconds.is_finite() || config.duration_seconds <= 0.0 {
        return Err("duration must be greater than zero".into());
    }
    if config.multi_streams == 0 {
        return Err("streams must be at least 1".into());
    }
    if let Some(rate) = config.limit_bytes_per_second
        && (!rate.is_finite() || rate <= 0.0)
    {
        return Err("limit must be a positive rate".into());
    }
    let (mut control, hello) = Control::connect(&config.connect, &config.token)?;
    let peer_before = match &hello {
        ServerEvent::Hello { stats, .. } => stats.clone(),
        ServerEvent::Error { message } => return Err(message.clone()),
        other => return Err(format!("unexpected hello reply: {other:?}")),
    };
    let plans = plan_phases(config.duration_seconds, config.multi_streams);
    // The local snapshot is the source for the preflight link estimate; take it now, before
    // any test traffic, and also return it to build the final report.
    let client_before =
        diag::snapshot(Some(control.peer_addr.ip()), Some(control.reader.get_ref()));
    let preflight = compute_preflight(
        config,
        client_before.adapter.as_ref().and_then(|a| a.speed_mbps),
    );
    progress(&format!(
        "Preflight: {} phase(s) over {:.1} s total ({:.2} s each), streams {}; estimated data {}",
        preflight.total_phases,
        preflight.duration_seconds,
        preflight.phase_seconds,
        preflight
            .stream_counts
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" and "),
        preflight.estimate_note
    ));
    let mut phases = Vec::new();
    for plan in &plans {
        let label = format!(
            "{} ({} stream{})",
            plan.direction.label(),
            plan.streams,
            if plan.streams == 1 { "" } else { "s" }
        );
        progress(&format!("Testing {label} for {:.2} s...", plan.seconds));
        let result = run_client_phase(&mut control, plan, config.limit_bytes_per_second)?;
        progress(&format!(
            "  {label}: {} ({})",
            rate::format_bits(result.bytes_per_second),
            rate::format_bytes_rate(Some(result.bytes_per_second))
        ));
        phases.push(result);
    }
    let peer_after = control.stats()?;
    let client_after = diag::snapshot(Some(control.peer_addr.ip()), Some(control.reader.get_ref()));
    control.quit();
    build_report(
        config,
        hello,
        client_before,
        client_after,
        peer_before,
        peer_after,
        phases,
    )
}

// ---------------------------------------------------------------------------------------------
// Peer server

struct ControlServer {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    token: String,
    peer_ip: IpAddr,
    stop: Arc<AtomicBool>,
}

enum PhaseAbort {
    Stopped,
    Io(io::Error),
}

impl ControlServer {
    fn send<T: Serialize>(&mut self, message: &T) -> io::Result<()> {
        let line = serde_json::to_string(message).map_err(io::Error::other)?;
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\n")?;
        self.writer.flush()
    }

    fn read_cmd(&mut self) -> io::Result<Option<ClientCmd>> {
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Ok(None),
            Ok(_) => serde_json::from_str(line.trim())
                .map(Some)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => self.read_cmd(),
            Err(error) => Err(error),
        }
    }

    fn serve(&mut self, listener: &TcpListener) -> io::Result<()> {
        loop {
            let Some(command) = self.read_cmd()? else {
                return Ok(());
            };
            match command {
                ClientCmd::Hello { .. } => {
                    let _ = self.send(&ServerEvent::Error {
                        message: "already greeted".into(),
                    });
                }
                ClientCmd::Quit => {
                    let _ = self.send(&ServerEvent::Ok);
                    return Ok(());
                }
                ClientCmd::Stats => {
                    let stats = diag::snapshot(Some(self.peer_ip), Some(self.reader.get_ref()));
                    self.send(&ServerEvent::Stats { stats })?;
                }
                ClientCmd::Start { .. } => {
                    let _ = self.send(&ServerEvent::Error {
                        message: "start without a phase".into(),
                    });
                }
                ClientCmd::Phase {
                    id,
                    direction,
                    streams,
                    seconds,
                    rate,
                } => {
                    if streams == 0
                        || streams > 1024
                        || !seconds.is_finite()
                        || seconds <= 0.0
                        || seconds > 86400.0
                    {
                        let _ = self.send(&ServerEvent::Error {
                            message: "invalid phase parameters".into(),
                        });
                        continue;
                    }
                    match self.run_phase(listener, id, direction, streams, seconds, rate) {
                        Ok(()) => {}
                        Err(PhaseAbort::Stopped) => return Ok(()),
                        Err(PhaseAbort::Io(error)) => return Err(error),
                    }
                }
            }
        }
    }

    fn run_phase(
        &mut self,
        listener: &TcpListener,
        id: u64,
        direction: Direction,
        streams: usize,
        seconds: f64,
        rate: Option<f64>,
    ) -> Result<(), PhaseAbort> {
        let accept_deadline = Instant::now() + Duration::from_secs_f64(seconds + 15.0);
        let mut data: Vec<Option<TcpStream>> = (0..streams).map(|_| None).collect();
        let mut ping_thread: Option<(TcpStream, JoinHandle<()>)> = None;
        while (data.iter().any(Option::is_none) || ping_thread.is_none())
            && Instant::now() < accept_deadline
        {
            if self.stop.load(Ordering::Relaxed) {
                return Err(PhaseAbort::Stopped);
            }
            match listener.accept() {
                Ok((mut stream, _addr)) => {
                    if stream.set_nonblocking(false).is_err() {
                        continue;
                    }
                    let _ = stream.set_nodelay(true);
                    stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
                    let line = match read_raw_line(&mut stream, 256) {
                        Ok(line) => line,
                        Err(_) => continue,
                    };
                    let tokens: Vec<&str> = line.split_whitespace().collect();
                    if tokens.len() == 5
                        && tokens[0] == "XNET1"
                        && tokens[1] == "DATA"
                        && tokens[2] == self.token
                    {
                        let Ok(phase_id) = tokens[3].parse::<u64>() else {
                            continue;
                        };
                        let Ok(index) = tokens[4].parse::<usize>() else {
                            continue;
                        };
                        if phase_id != id || index >= streams || data[index].is_some() {
                            continue;
                        }
                        stream.set_read_timeout(None).ok();
                        if stream
                            .write_all(b"READY\n")
                            .and_then(|()| stream.flush())
                            .is_err()
                        {
                            continue;
                        }
                        data[index] = Some(stream);
                    } else if tokens.len() == 4
                        && tokens[0] == "XNET1"
                        && tokens[1] == "PING"
                        && tokens[2] == self.token
                        && tokens[3].parse::<u64>().ok() == Some(id)
                        && ping_thread.is_none()
                    {
                        stream.set_read_timeout(None).ok();
                        if let Ok(clone) = stream.try_clone() {
                            let handle = thread::spawn(move || ping_responder(stream));
                            ping_thread = Some((clone, handle));
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(PhaseAbort::Io(error)),
            }
        }
        let Some(ping_thread) = ping_thread else {
            let _ = self.send(&ServerEvent::Error {
                message: "peer did not open the response-time probe".into(),
            });
            return Ok(());
        };
        let mut streams: Vec<TcpStream> = Vec::with_capacity(streams);
        for slot in data {
            let Some(stream) = slot else {
                let _ = self.send(&ServerEvent::Error {
                    message: "peer did not open every data stream in time".into(),
                });
                return Ok(());
            };
            streams.push(stream);
        }
        self.send(&ServerEvent::Ready { id })
            .map_err(PhaseAbort::Io)?;
        let start_command = match self.read_cmd() {
            Ok(Some(command)) => command,
            Ok(None) => return Err(PhaseAbort::Stopped),
            Err(error) => return Err(PhaseAbort::Io(error)),
        };
        match start_command {
            ClientCmd::Start { id: start_id } if start_id == id => {}
            _ => {
                let _ = self.send(&ServerEvent::Error {
                    message: "expected start command".into(),
                });
                return Ok(());
            }
        }

        let barrier = Arc::new(Barrier::new(streams.len() + 1));
        let per_stream_rate = rate.map(|rate| rate / streams.len() as f64);
        let mut handles: Vec<JoinHandle<u64>> = Vec::new();
        for stream in streams {
            let barrier = barrier.clone();
            match direction {
                Direction::Download => {
                    handles.push(thread::spawn(move || {
                        barrier.wait();
                        let start = Instant::now();
                        let deadline = start + Duration::from_secs_f64(seconds);
                        let mut stream = stream;
                        write_for_duration(&mut stream, start, deadline, per_stream_rate)
                    }));
                }
                Direction::Upload => {
                    handles.push(thread::spawn(move || {
                        barrier.wait();
                        let deadline = Instant::now() + Duration::from_secs_f64(seconds + 0.5);
                        let mut stream = stream;
                        read_until_deadline(&mut stream, deadline)
                    }));
                }
            }
        }
        let cpu_before = diag::process_cpu_ticks();
        let cpu_hz = diag::process_cpu_hz();
        if direction == Direction::Download {
            self.send(&ServerEvent::Started { id })
                .map_err(PhaseAbort::Io)?;
        }
        let start = Instant::now();
        barrier.wait();
        let mut bytes = 0u64;
        for handle in handles {
            bytes += handle.join().unwrap_or(0);
        }
        let elapsed = start.elapsed().as_secs_f64();
        let cpu_after = diag::process_cpu_ticks();
        let cpu_ticks = match (cpu_before, cpu_after) {
            (Some(a), Some(b)) => Some(b.saturating_sub(a)),
            _ => None,
        };
        let (ping_control, ping_handle) = ping_thread;
        let _ = ping_control.shutdown(Shutdown::Both);
        let _ = ping_handle.join();
        self.send(&ServerEvent::PhaseDone {
            id,
            bytes,
            seconds: elapsed,
            cpu_ticks,
            cpu_hz,
        })
        .map_err(PhaseAbort::Io)?;
        Ok(())
    }
}

/// The hidden peer server started on the other end of a test.
pub fn run_peer() -> Result<(), String> {
    let input = io::stdin();
    let mut line = String::new();
    input
        .read_line(&mut line)
        .map_err(|error| format!("reading peer startup line: {error}"))?;
    let config: PeerConfig =
        serde_json::from_str(line.trim()).map_err(|error| format!("peer startup: {error}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match input.read_line(&mut line) {
                Ok(0) => {
                    stop_thread.store(true, Ordering::Relaxed);
                    return;
                }
                Ok(_) => {}
                Err(_) => {
                    stop_thread.store(true, Ordering::Relaxed);
                    return;
                }
            }
        }
    });

    let listener =
        TcpListener::bind("0.0.0.0:0").map_err(|error| format!("binding peer: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("peer listener: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("peer listener address: {error}"))?
        .port();
    {
        let mut stdout = io::stdout().lock();
        let line = serde_json::to_string(&PortMessage { port }).map_err(|e| e.to_string())?;
        stdout
            .write_all(line.as_bytes())
            .and_then(|()| stdout.write_all(b"\n"))
            .and_then(|()| stdout.flush())
            .map_err(|error| format!("writing peer port: {error}"))?;
    }
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                let _ = stream.set_nodelay(true);
                stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let Ok(ClientCmd::Hello { token }) = serde_json::from_str::<ClientCmd>(line.trim())
                else {
                    continue;
                };
                if token != config.token {
                    continue;
                }
                let stats = diag::snapshot(Some(peer.ip().to_canonical()), Some(reader.get_ref()));
                let writer = match reader.get_ref().try_clone() {
                    Ok(writer) => writer,
                    Err(_) => continue,
                };
                reader.get_ref().set_read_timeout(None).ok();
                let mut control = ControlServer {
                    reader,
                    writer,
                    token: config.token.clone(),
                    peer_ip: peer.ip(),
                    stop: stop.clone(),
                };
                let hello = ServerEvent::Hello {
                    ok: true,
                    version: VERSION.into(),
                    schedule: crate::schedule::current(),
                    stats,
                };
                if control.send(&hello).is_err() {
                    return Ok(());
                }
                let _ = control.serve(&listener);
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(format!("accepting peer connection: {error}")),
        }
    }
}

/// The hidden remote-client entry point used for remote-to-remote pairs.
pub fn run_remote_client() -> Result<(), String> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|error| format!("reading client configuration: {error}"))?;
    let config: ClientConfig = serde_json::from_str(line.trim())
        .map_err(|error| format!("client configuration: {error}"))?;
    let report = run_client(&config, &mut |_| {})?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &report).map_err(|error| error.to_string())?;
    stdout.write_all(b"\n").map_err(|error| error.to_string())?;
    stdout.flush().map_err(|error| error.to_string())
}

// ---------------------------------------------------------------------------------------------
// Run-scoped peer process lifecycle

struct PeerHandle {
    child: Child,
    stdin: Option<ChildStdin>,
    temp_dir: Option<std::path::PathBuf>,
    stderr: Option<JoinHandle<String>>,
    token: String,
    port: u16,
}

impl PeerHandle {
    fn start(route: &Route) -> Result<PeerHandle, String> {
        let (mut command, temp_dir) = hosts::remote_command(route, "__peer")
            .map_err(|error| format!("preparing peer: {error}"))?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("starting peer on {}: {error}", route.destination_label()))?;
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stderr_thread = thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut stderr) = stderr {
                let _ = stderr.read_to_string(&mut text);
            }
            text
        });
        let token = random_token();
        let config = PeerConfig {
            token: token.clone(),
        };
        let line = serde_json::to_string(&config).map_err(|e| e.to_string())?;
        if let Some(stdin) = stdin.as_mut() {
            let _ = stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush());
        }
        let (send, receive) = std::sync::mpsc::channel();
        let stdout_thread = thread::spawn(move || {
            let result = (|| -> Result<String, String> {
                let Some(stdout) = stdout else {
                    return Err("peer has no stdout".into());
                };
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                reader
                    .read_line(&mut line)
                    .map_err(|error| format!("reading peer port: {error}"))?;
                if line.is_empty() {
                    return Err("peer ended before reporting its port".into());
                }
                Ok(line)
            })();
            let _ = send.send(result);
        });
        let port_line = match receive.recv_timeout(Duration::from_secs(25)) {
            Ok(Ok(line)) => line,
            Ok(Err(message)) => {
                let _ = child.kill();
                let _ = child.wait();
                let stderr = stderr_thread.join().unwrap_or_default();
                hosts::remove_temp(temp_dir);
                let _ = stdout_thread.join();
                let detail = stderr.trim();
                return Err(if detail.is_empty() {
                    message
                } else {
                    format!("{message}: {detail}")
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                let stderr = stderr_thread.join().unwrap_or_default();
                hosts::remove_temp(temp_dir);
                let _ = stdout_thread.join();
                let detail = stderr.trim();
                return Err(if detail.is_empty() {
                    format!(
                        "peer on {} did not report a port in time",
                        route.destination_label()
                    )
                } else {
                    format!(
                        "peer on {} did not report a port in time: {detail}",
                        route.destination_label()
                    )
                });
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.kill();
                let _ = child.wait();
                hosts::remove_temp(temp_dir);
                return Err("peer output reader stopped".into());
            }
        };
        let _ = stdout_thread.join();
        let message: PortMessage = serde_json::from_str(port_line.trim()).map_err(|error| {
            format!(
                "bad port message from peer: {error} ({:?})",
                port_line.trim()
            )
        })?;
        Ok(PeerHandle {
            child,
            stdin,
            temp_dir,
            stderr: Some(stderr_thread),
            token,
            port: message.port,
        })
    }

    fn stop(mut self) {
        self.stdin.take(); // closing stdin ends the remote sampler if it is still running
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        hosts::remove_temp(self.temp_dir.take());
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.join();
        }
    }
}

impl Drop for PeerHandle {
    fn drop(&mut self) {
        let _ = self.stdin.take();
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        hosts::remove_temp(self.temp_dir.take());
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.join();
        }
    }
}

/// Run one link test against `host_name`, resolving it through hosts.toml/ssh/xsh.
pub fn run_test_host(
    host_name: &str,
    options: &TestOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<TestReport, String> {
    let route = hosts::resolve(host_name)?;
    let peer = PeerHandle::start(&route)?;
    let config = ClientConfig {
        connect: format!("{}:{}", route.connect_host(), peer.port),
        token: peer.token.clone(),
        host_label: host_name.to_string(),
        route_label: route.label().to_string(),
        duration_seconds: options.duration_seconds,
        multi_streams: options.multi_streams,
        limit_bytes_per_second: options.limit.map(|limit| limit.bytes_per_second),
    };
    let result = run_client(&config, progress);
    peer.stop();
    result
}

/// Run a remote-to-remote pair: peer on `target`, client launched on `source`. The caller must
/// have already started the peer process and supplies its handle/port/token.
fn run_remote_pair_client(
    source: &Route,
    target: &Route,
    peer: &PeerHandle,
    target_label: &str,
    options: &TestOptions,
) -> Result<TestReport, String> {
    let config = ClientConfig {
        connect: format!("{}:{}", target.connect_host(), peer.port),
        token: peer.token.clone(),
        host_label: target_label.to_string(),
        route_label: format!("{} -> {}", source.label(), target.label()),
        duration_seconds: options.duration_seconds,
        multi_streams: options.multi_streams,
        limit_bytes_per_second: options.limit.map(|limit| limit.bytes_per_second),
    };
    let (mut command, temp_dir) = hosts::remote_command(source, "__client")
        .map_err(|error| format!("preparing pair client: {error}"))?;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        format!(
            "starting pair client on {}: {error}",
            source.destination_label()
        )
    })?;
    {
        let mut stdin = child.stdin.take().ok_or("pair client has no stdin")?;
        let line = serde_json::to_string(&config).map_err(|e| e.to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .map_err(|error| format!("sending pair configuration: {error}"))?;
        // closing stdin tells the remote client there is no more configuration
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("waiting for pair client: {error}"))?;
    hosts::remove_temp(temp_dir);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "pair client on {} failed ({}): {}",
            source.destination_label(),
            output.status,
            stderr.trim()
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("bad pair client output: {error}"))
}

/// Start a peer on `route` for the pair runner.
pub struct StartedPeer(PeerHandle);

impl StartedPeer {
    pub fn start(route: &Route) -> Result<StartedPeer, String> {
        PeerHandle::start(route).map(StartedPeer)
    }

    pub fn run_client_from(
        &self,
        source: &Route,
        target: &Route,
        target_label: &str,
        options: &TestOptions,
    ) -> Result<TestReport, String> {
        run_remote_pair_client(source, target, &self.0, target_label, options)
    }

    pub fn stop(self) {
        self.0.stop();
    }
}

/// Parse a `--limit` value for the CLI.
pub fn parse_limit(text: &str) -> Result<RateLimit, String> {
    rate::parse_rate_limit(text).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_share_the_total_duration() {
        let plans = plan_phases(10.0, 4);
        assert_eq!(plans.len(), 4);
        assert_eq!(plans[0].direction, Direction::Download);
        assert_eq!(plans[0].streams, 1);
        assert_eq!(plans[1].direction, Direction::Upload);
        assert_eq!(plans[2].streams, 4);
        let total: f64 = plans.iter().map(|p| p.seconds).sum();
        assert!((total - 10.0).abs() < 1e-9);
        let single = plan_phases(10.0, 1);
        assert_eq!(single.len(), 2);
        assert!((single[0].seconds - 5.0).abs() < 1e-9);
    }

    #[test]
    fn preflight_estimates_from_limit_or_adapter_speed() {
        let mut config = ClientConfig {
            connect: "127.0.0.1:1".into(),
            token: "x".into(),
            host_label: "h".into(),
            route_label: "local".into(),
            duration_seconds: 10.0,
            multi_streams: 4,
            limit_bytes_per_second: Some(12_500_000.0),
        };
        let preflight = compute_preflight(&config, Some(1000));
        assert_eq!(preflight.estimated_bytes, Some(125_000_000.0));
        assert!(preflight.estimate_note.contains("100.0 Mbit/s"));
        config.limit_bytes_per_second = None;
        let preflight = compute_preflight(&config, Some(1000));
        // 1000 Mbit/s = 125 MB/s for 10 s = 1.25 GB.
        assert_eq!(preflight.estimated_bytes, Some(1_250_000_000.0));
        let unknown = compute_preflight(&config, None);
        assert_eq!(unknown.estimated_bytes, None);
        assert!(unknown.estimate_note.contains("unknown"));
    }

    #[test]
    fn response_times_summarise_samples() {
        let summary = summarize_rtts(&[4.0, 1.0, 3.0, 2.0, 100.0]).unwrap();
        assert_eq!(summary.samples, 5);
        assert_eq!(summary.median_ms, 3.0);
        assert_eq!(summary.p95_ms, 100.0);
        assert_eq!(summary.max_ms, 100.0);
        assert!(summarize_rtts(&[]).is_none());
    }
}
