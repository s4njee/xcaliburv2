//! What a download has done so far, per stream, cheap enough to read ten times a second.
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub(crate) const UNKNOWN: u64 = u64::MAX;

/// What one stream is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamState {
    /// Opening its connection and sending the request.
    Connecting,
    Receiving,
    /// Waiting before it tries again, after a failed request or read.
    Retrying,
    /// Held by [`Control::pause`](crate::Control::pause), its connection closed.
    Paused,
    Done,
    /// Ended without finishing: the download failed or was cancelled.
    Stopped,
}

impl StreamState {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Connecting,
            1 => Self::Receiving,
            2 => Self::Retrying,
            3 => Self::Paused,
            4 => Self::Done,
            _ => Self::Stopped,
        }
    }
}

/// A validator the server sent, which lets a stopped download resume safely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValidatorKind {
    /// A strong ETag. Staged bytes are kept between runs only with one (or with `--checksum`).
    Etag,
    LastModified,
}

/// What the server said about the file, once it has answered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerAnswer {
    /// Whether it serves byte ranges; `None` until it has answered.
    pub ranges: Option<bool>,
    pub validator: Option<ValidatorKind>,
}

/// One piece of the file and the stream fetching it. A stream that finishes its piece takes the
/// back of another's, which adds a piece here and shortens the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamSnapshot {
    /// Where its piece starts in the file.
    pub first: u64,
    /// The piece's length; `None` for a single stream of unknown length.
    pub len: Option<u64>,
    /// Bytes of the piece received so far, a resumed prefix included.
    pub done: u64,
    pub state: StreamState,
}

/// Where a download stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Bytes received, over all streams.
    pub done: u64,
    /// The file's size, once the server has said it.
    pub total: Option<u64>,
    /// Every piece so far, in the order they were begun; the first ones are in file order. There
    /// can be more than there are connections. Empty until the transfer starts.
    pub streams: Vec<StreamSnapshot>,
    pub server: ServerAnswer,
    /// The whole file is in and being checked against `--checksum`.
    pub verifying: bool,
    pub finished: bool,
}

/// Reads a download's progress from any thread.
#[derive(Clone)]
pub struct Progress(Arc<Shared>);

pub(crate) struct Shared {
    done: AtomicU64,
    total: AtomicU64,
    streams: Mutex<Vec<Arc<Stream>>>,
    server: Mutex<ServerAnswer>,
    /// 0 transferring, 1 verifying, 2 finished.
    phase: AtomicU8,
}

pub(crate) struct Stream {
    first: u64,
    len: AtomicU64,
    done: AtomicU64,
    state: AtomicU8,
}

impl Stream {
    fn new(first: u64, len: u64) -> Arc<Self> {
        let state = AtomicU8::new(StreamState::Connecting as u8);
        Arc::new(Self { first, len: AtomicU64::new(len), done: AtomicU64::new(0), state })
    }

    /// Another stream took everything past `len`.
    pub fn shorten(&self, len: u64) {
        self.len.store(len, Relaxed);
    }

    pub fn set(&self, state: StreamState) {
        self.state.store(state as u8, Relaxed);
    }

    pub fn state(&self) -> StreamState {
        StreamState::from_u8(self.state.load(Relaxed))
    }
}

impl Default for Progress {
    fn default() -> Self {
        Self(Arc::new(Shared {
            done: AtomicU64::new(0),
            total: AtomicU64::new(UNKNOWN),
            streams: Mutex::default(),
            server: Mutex::new(ServerAnswer::default()),
            phase: AtomicU8::new(0),
        }))
    }
}

impl Progress {
    /// Bytes received so far: one atomic read.
    pub fn done(&self) -> u64 {
        self.0.done.load(Relaxed)
    }

    /// The file's size, once known: one atomic read.
    pub fn total(&self) -> Option<u64> {
        Some(self.0.total.load(Relaxed)).filter(|&n| n != UNKNOWN)
    }

    pub fn snapshot(&self) -> Snapshot {
        let streams = self.0.streams.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let phase = self.0.phase.load(Relaxed);
        Snapshot {
            done: self.done(),
            total: self.total(),
            streams: streams
                .iter()
                .map(|s| StreamSnapshot {
                    first: s.first,
                    len: Some(s.len.load(Relaxed)).filter(|&n| n != UNKNOWN),
                    done: s.done.load(Relaxed),
                    state: s.state(),
                })
                .collect(),
            server: *self.0.server.lock().unwrap_or_else(|e| e.into_inner()),
            verifying: phase == 1,
            finished: phase == 2,
        }
    }

    pub(crate) fn add(&self, stream: &Stream, n: u64) {
        stream.done.fetch_add(n, Relaxed);
        self.0.done.fetch_add(n, Relaxed);
    }

    /// Takes back bytes a stream must receive again.
    pub(crate) fn take_back(&self, stream: &Stream, n: u64) {
        stream.done.fetch_sub(n, Relaxed);
        self.0.done.fetch_sub(n, Relaxed);
    }

    /// A single stream starting over: `done` is reset with it.
    pub(crate) fn restart(&self, stream: &Stream) {
        stream.done.store(0, Relaxed);
        self.0.done.store(0, Relaxed);
    }

    pub(crate) fn set_total(&self, total: Option<u64>) {
        self.0.total.store(total.unwrap_or(UNKNOWN), Relaxed);
    }

    pub(crate) fn set_server(&self, answer: ServerAnswer) {
        *self.0.server.lock().unwrap_or_else(|e| e.into_inner()) = answer;
    }

    /// Lays out the streams; `done` starts again from what they hold.
    pub(crate) fn lay_out(&self, pieces: impl IntoIterator<Item = (u64, u64)>) -> Vec<Arc<Stream>> {
        let streams: Vec<_> = pieces.into_iter().map(|(first, len)| Stream::new(first, len)).collect();
        self.0.done.store(0, Relaxed);
        self.0.streams.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&streams);
        streams
    }

    pub(crate) fn add_stream(&self, first: u64, len: u64) -> Arc<Stream> {
        let stream = Stream::new(first, len);
        self.0.streams.lock().unwrap_or_else(|e| e.into_inner()).push(stream.clone());
        stream
    }

    pub(crate) fn verifying(&self) {
        self.0.phase.store(1, Relaxed);
    }

    pub(crate) fn finish(&self, size: u64) {
        self.0.done.store(size, Relaxed);
        self.0.total.store(size, Relaxed);
        self.0.phase.store(2, Relaxed);
    }

    /// Marks the streams that did not finish as stopped.
    pub(crate) fn stop(&self) {
        let streams = self.0.streams.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for stream in streams.iter().filter(|s| s.state() != StreamState::Done) {
            stream.set(StreamState::Stopped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_lists_each_stream() {
        let progress = Progress::default();
        assert_eq!(progress.snapshot(), Snapshot::default());
        progress.set_total(Some(300));
        progress.set_server(ServerAnswer { ranges: Some(true), validator: Some(ValidatorKind::Etag) });
        let streams = progress.lay_out([(0, 100), (100, 100), (200, 100)]);
        progress.add(&streams[0], 100);
        streams[0].set(StreamState::Done);
        progress.add(&streams[1], 40);
        streams[1].set(StreamState::Receiving);
        streams[2].set(StreamState::Retrying);
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.done, 140);
        assert_eq!(snapshot.total, Some(300));
        assert_eq!(snapshot.server.ranges, Some(true));
        let states: Vec<_> = snapshot.streams.iter().map(|s| (s.first, s.done, s.state)).collect();
        assert_eq!(states, [(0, 100, StreamState::Done), (100, 40, StreamState::Receiving), (200, 0, StreamState::Retrying)]);
        progress.stop();
        let states: Vec<_> = progress.snapshot().streams.iter().map(|s| s.state).collect();
        assert_eq!(states, [StreamState::Done, StreamState::Stopped, StreamState::Stopped]);
    }

    #[test]
    fn a_snapshot_is_cheap() {
        let progress = Progress::default();
        let streams = progress.lay_out((0..16).map(|i| (i << 20, 1 << 20)));
        progress.add(&streams[3], 5);
        let started = std::time::Instant::now();
        for _ in 0..1_000 {
            std::hint::black_box(progress.snapshot());
        }
        // Ten a second is the need: a thousand take well under a second, even in a debug build.
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
    }
}
