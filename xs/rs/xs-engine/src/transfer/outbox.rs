//! The writer thread both engines send through: a bounded queue of frames, one thread that
//! writes them with the rate limiter and feeds the compression policy, and the `FrameTx`
//! handle producers use. `send` never waits; `send_bounded` waits while `MAX_QUEUED` is full.

use std::collections::VecDeque;
use std::io::{self, BufWriter, Write};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use xs_wire::io_control::IoControl;

use crate::compression::{CompressionLink, Transport};
use crate::protocol::{frame_type, msg_kind};

/// Nanoseconds on the same monotonic clock for every compression observation.
fn link_now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// Write one frame, charging the rate limiter and giving the compression policy what the
/// transport saw. A keep-alive is not charged and does not count as activity.
fn write_observed(
    output: &mut impl Write,
    link: Option<&CompressionLink>,
    control: &IoControl,
    kind: u8,
    payload: &[u8],
    activity: bool,
) -> io::Result<()> {
    let mut header = [0u8; xs_wire::HEADER_LEN];
    header[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[4] = kind;
    let total = header.len() + payload.len();
    let started = activity.then(Instant::now);
    let holds = control.limiter().holds();
    // The header and the payload go out as they are, in pieces the rate limiter grants: the
    // buffered writer gathers small frames, and a large payload passes straight through it.
    // Unlimited, a frame is one piece, and one of 256 KiB or more is written without a copy.
    let piece = if activity && control.rate_limit() != 0 { 65536 } else { total };
    let mut written = 0;
    while written < total {
        let wanted = (total - written).min(piece);
        let count = if activity { control.limiter().acquire(wanted) } else { wanted };
        if count == 0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "I/O timeout"));
        }
        control.begin_write();
        let end = written + count;
        if written < header.len() {
            output.write_all(&header[written..end.min(header.len())])?;
        }
        if end > header.len() {
            output.write_all(&payload[written.max(header.len()) - header.len()..end - header.len()])?;
        }
        written = end;
        if control.limiter().held() {
            // These few bytes keep the connection alive only if they leave.
            output.flush()?;
        }
        control.note_write(activity);
    }
    // A time that someone held the copy says nothing about the link.
    let held = control.limiter().held() || control.limiter().holds() != holds;
    if let (Some(started), Some(link), false) = (started, link, held) {
        link.observe(total as u64, started.elapsed().as_nanos() as u64, Transport::Queued, link_now(), control.rate_limit());
    }
    Ok(())
}

/// Frames waiting for the writer thread, with the bytes they hold.
#[derive(Default)]
struct Queue {
    frames: VecDeque<(u8, Vec<u8>, bool)>,
    /// Bytes queued or taken by the writer and not yet written.
    bytes: usize,
    /// No more frames: `finish` was called, or the writer stopped.
    closed: bool,
}

struct Outbox {
    max_queued: usize,
    queue: Mutex<Queue>,
    /// The writer waits here for frames,
    ready: Condvar,
    /// and the sender's threads for room.
    room: Condvar,
}

/// The error a send gets once the writer thread has stopped: the stream's other end went
/// away, or this side closed it. Never the first cause, so it is not worth reporting when
/// the peer said why it ended (`stopped_writer`).
#[derive(Debug)]
struct WriterStopped;

impl std::fmt::Display for WriterStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the writer thread stopped")
    }
}

impl std::error::Error for WriterStopped {}

/// Whether `error` only says the writer thread had stopped.
pub(super) fn stopped_writer(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<WriterStopped>())
}

/// `Conn::MAX_Q` (`remote.cpp:254`): a sender's listings and data wait while this much is queued.
/// Frames the writer has taken count until they are written: when they stopped counting as
/// soon as they were taken, twice this could be held, and reading large files faster than
/// the link took a csearchv3 sender from about 110 MiB to 265.
/// A sender takes `Sizes::outbox` instead.
pub(super) const MAX_QUEUED: usize = 48 << 20;
/// The writer hands room back to waiting senders after this much is written, not per frame. It
/// wakes one of them: all would race for the lock that the writer itself needs next. On machines
/// busy with encodes that took 9% longer to copy mixed files over ssh.
const ROOM_STEP: usize = 1 << 20;
impl Outbox {
    fn new(max_queued: usize) -> Self {
        Self { max_queued, queue: Mutex::default(), ready: Condvar::new(), room: Condvar::new() }
    }

    fn push(&self, kind: u8, payload: Vec<u8>, activity: bool, bounded: bool) -> io::Result<()> {
        let mut queue = self.queue.lock().unwrap();
        let charge = payload.capacity();
        // A legal control frame can exceed the queue limit. Let it through alone.
        while bounded && queue.bytes != 0 && charge > self.max_queued.saturating_sub(queue.bytes) && !queue.closed {
            queue = self.room.wait(queue).unwrap();
        }
        if queue.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, WriterStopped));
        }
        // What a frame holds is its capacity, which a payload built in a reused buffer can
        // exceed its length by far.
        queue.bytes += charge;
        queue.frames.push_back((kind, payload, activity));
        let room = bounded && queue.bytes < self.max_queued;
        drop(queue);
        self.ready.notify_one();
        if room {
            // The writer wakes one waiting thread at a time; that one passes it on while there is room.
            self.room.notify_one();
        }
        Ok(())
    }

    fn close(&self) {
        self.queue.lock().unwrap().closed = true;
        self.ready.notify_all();
        self.room.notify_all();
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;
    use std::sync::mpsc::{channel, RecvTimeoutError};

    #[test]
    fn the_next_data_frame_has_to_fit_in_the_remaining_budget() {
        let outbox = Outbox::new(MAX_QUEUED);
        outbox.push(frame_type::DATA, Vec::with_capacity(MAX_QUEUED - 1), true, true).unwrap();
        let (started, ready) = channel();
        let (sent, received) = channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                started.send(()).unwrap();
                sent.send(outbox.push(frame_type::DATA, Vec::with_capacity(2), true, true)).unwrap();
            });
            ready.recv().unwrap();
            let early = received.recv_timeout(Duration::from_millis(50));
            outbox.close();
            assert!(matches!(early, Err(RecvTimeoutError::Timeout)));
            assert!(stopped_writer(&received.recv().unwrap().unwrap_err()));
        });
    }

    /// OPT-W3: what a stalled writer holds counts as waiting too, and nothing does once it is written.
    #[test]
    fn what_waits_for_a_slow_link_is_known() {
        let (reader, writer) = crate::ffi::make_pipe().unwrap();
        let out = FrameOut::new(writer, None, Arc::new(IoControl::default()));
        let tx = out.tx();
        assert_eq!(tx.waiting(), 0);
        tx.send_bounded(frame_type::DATA, vec![0; 4 << 20]).unwrap();
        assert!(tx.waiting() >= 4 << 20);
        let drain = std::thread::spawn(move || io::copy(&mut { reader }, &mut io::sink()));
        let start = Instant::now();
        while tx.waiting() != 0 {
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(tx);
        out.finish().unwrap();
        assert!(drain.join().unwrap().unwrap() >= 4 << 20);
    }

    /// The writer wakes one waiting thread, which wakes the next: none may be left asleep, whatever
    /// the frames' sizes, or the copy hangs.
    #[test]
    fn every_waiting_sender_gets_its_turn() {
        const THREADS: usize = 12;
        const FRAMES: usize = 400;
        let (done, finished) = channel();
        std::thread::spawn(move || {
            let out = FrameOut::with_budget(io::sink(), None, Arc::new(IoControl::default()), 3 << 20);
            let tx = out.tx();
            std::thread::scope(|scope| {
                for thread in 0..THREADS {
                    let tx = tx.clone();
                    scope.spawn(move || {
                        for n in 0..FRAMES {
                            // From a few bytes to more than the whole budget.
                            let size = [16, 70 << 10, 900 << 10, 2 << 20, 4 << 20][(thread + n) % 5];
                            tx.send_bounded(frame_type::DATA, Vec::with_capacity(size)).unwrap();
                        }
                    });
                }
            });
            done.send(out.finish().is_ok()).unwrap();
        });
        assert!(finished.recv_timeout(Duration::from_secs(60)).expect("a sender was never woken"));
    }
}

/// A writer thread and its queue. `send` never waits, so a receiver that answers each
/// listing with a NEED never deadlocks against a sender that is busy writing; the sender's
/// threads write through `FrameTx::send_bounded`, which waits while `MAX_QUEUED` is queued.
pub(crate) struct FrameOut<W: Write + Send + 'static> {
    outbox: Arc<Outbox>,
    handle: Option<JoinHandle<io::Result<()>>>,
    _marker: std::marker::PhantomData<W>,
}

/// A handle on a `FrameOut`'s queue that other threads can hold.
#[derive(Clone)]
pub(crate) struct FrameTx {
    outbox: Arc<Outbox>,
}

impl FrameTx {
    pub(super) fn send(&self, kind: u8, payload: Vec<u8>) -> io::Result<()> {
        self.outbox.push(kind, payload, true, false)
    }

    pub(crate) fn send_bounded(&self, kind: u8, payload: Vec<u8>) -> io::Result<()> {
        self.outbox.push(kind, payload, true, true)
    }

    /// Bytes that the writer has still to write.
    pub(super) fn waiting(&self) -> usize {
        self.outbox.queue.lock().unwrap().bytes
    }

    /// Stop the stream: queued frames are still written, and waiting or later sends fail.
    pub(super) fn close(&self) {
        self.outbox.close();
    }
}

impl<W: Write + Send + 'static> FrameOut<W> {
    pub(crate) fn new(output: W, link: Option<Arc<CompressionLink>>, control: Arc<IoControl>) -> Self {
        Self::with_budget(output, link, control, MAX_QUEUED)
    }

    pub(super) fn with_budget(output: W, link: Option<Arc<CompressionLink>>, control: Arc<IoControl>, max_queued: usize) -> Self {
        let outbox = Arc::new(Outbox::new(max_queued));
        control.set_writer_active(true);
        let worker_control = control.clone();
        let writer_outbox = outbox.clone();
        let handle = crate::context::spawn(move || -> io::Result<()> {
            let outbox = writer_outbox;
            let result = (|| -> io::Result<()> {
                let mut output = BufWriter::with_capacity(256 << 10, output);
                loop {
                    let mut queue = outbox.queue.lock().unwrap();
                    if queue.frames.is_empty() && !queue.closed {
                        queue = outbox.ready.wait_timeout(queue, Duration::from_millis(100)).unwrap().0;
                    }
                    if queue.frames.is_empty() {
                        let closed = queue.closed;
                        drop(queue);
                        if closed {
                            break;
                        }
                        if worker_control.heartbeat_due() {
                            write_observed(&mut output, link.as_deref(), &worker_control, frame_type::KEEPALIVE, &[], false)?;
                            output.flush()?;
                        }
                        if worker_control.timed_out() {
                            return Err(io::Error::new(io::ErrorKind::TimedOut, "I/O timeout"));
                        }
                        continue;
                    }
                    // Take everything queued at once, as `Conn::writer` swaps its queue out. The
                    // frames still count against the budget until each is written.
                    let frames = std::mem::take(&mut queue.frames);
                    drop(queue);
                    let mut written = 0;
                    for (kind, payload, activity) in frames {
                        write_observed(&mut output, link.as_deref(), &worker_control, kind, &payload, activity)?;
                        written += payload.capacity();
                        crate::buffers::give(payload);
                        if written >= ROOM_STEP {
                            outbox.queue.lock().unwrap().bytes -= written;
                            outbox.room.notify_one();
                            written = 0;
                        }
                    }
                    if written > 0 {
                        outbox.queue.lock().unwrap().bytes -= written;
                        outbox.room.notify_one();
                    }
                    if outbox.queue.lock().unwrap().frames.is_empty() {
                        output.flush()?;
                    }
                }
                output.flush()
            })();
            outbox.close();
            control.set_writer_active(false);
            if result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe) {
                // The peer stopped listening. This side may have nothing more to send, so no other
                // thread would notice; its reader waits no longer than for the peer's reason.
                control.request_stop_after(super::LAST_WORD);
            }
            result
        });
        Self { outbox, handle: Some(handle), _marker: std::marker::PhantomData }
    }

    pub(crate) fn tx(&self) -> FrameTx {
        FrameTx { outbox: self.outbox.clone() }
    }

    /// Use the primary writer's frame queue for diagnostics in a stream server.
    pub(crate) fn route_diagnostics(&self) {
        crate::context::with(|ctx| {
            if let Some(sink) = &ctx.peer_diagnostics {
                let tx = self.tx();
                *sink.lock().unwrap() = Some(Arc::new(move |message| {
                    let kind = match message.stream {
                        crate::Stream::Stdout => msg_kind::OUT,
                        crate::Stream::Stderr => msg_kind::ERROR,
                    };
                    let text = message.text.strip_prefix("xs: ").unwrap_or(&message.text).to_string();
                    let wire = xs_wire::Message { kind, code: message.code.unwrap_or(0) as u64, text };
                    let _ = tx.send(frame_type::MSG, wire.encode());
                }));
            }
        });
    }

    /// A server whose client asked for error records (XDO-02) sends them on this stream.
    pub(crate) fn route_records(&self, opts: &crate::protocol::Options) {
        if opts.am_server && opts.extended & xs_wire::consts::extended::ERROR_RECORDS != 0 {
            let tx = self.tx();
            crate::errors::forward(Some(Arc::new(move |record: xs_wire::ErrorRecord| {
                let _ = tx.send(frame_type::MSG, record.encode());
            })));
        }
    }

    pub(super) fn send(&mut self, kind: u8, payload: &[u8]) -> io::Result<()> {
        self.send_with(kind, payload, true)
    }

    pub(super) fn send_with(&mut self, kind: u8, payload: &[u8], activity: bool) -> io::Result<()> {
        self.outbox.push(kind, payload.to_vec(), activity, false)
    }

    pub(crate) fn finish(mut self) -> io::Result<()> {
        self.outbox.close();
        match self.handle.take().unwrap().join() {
            Ok(result) => result,
            Err(_) => Err(io::Error::other("the writer thread panicked")),
        }
    }
}

impl<W: Write + Send + 'static> Drop for FrameOut<W> {
    fn drop(&mut self) {
        self.outbox.close();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub(super) fn send_fatal(output: &mut FrameOut<impl Write + Send + 'static>, text: &str) -> io::Result<()> {
    let message = xs_wire::Message { kind: msg_kind::FATAL, code: 2, text: text.to_string() };
    output.send(frame_type::MSG, &message.encode())
}
