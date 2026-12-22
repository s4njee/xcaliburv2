//! The coordinator's in-flight AV1 state and FFmpeg's line-based progress protocol.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use x_term::event::{Kind, Value};
use xdis_media::ChunkSource;

use super::slots::Budget;
use crate::display::{
    ChunkPhase, Display, Meter, Mode, Snapshot, VideoChunk, VideoFile, VideoHost, VideoRow,
};
use crate::events;

pub(super) const LIVE_FILE: &str = "live-av1.json";
pub(super) const PULL_MARKER: &str = "XDIS_AV1_PROGRESS_PULL";

enum Message {
    Info(String),
    Error(String),
    Begin {
        file: String,
        chunks: Vec<ChunkSource>,
        labels: Vec<(String, u32)>,
        pinned_worker: Option<usize>,
    },
    State(&'static str),
    Chunk {
        index: u32,
        phase: ChunkPhase,
        worker: Option<usize>,
    },
    Frames {
        index: u32,
        frames: u64,
    },
    Published(String),
    Assigned {
        file: String,
        host: String,
    },
    EndScope,
    Exit,
}

pub(super) struct Reporter {
    tx: Sender<(usize, Message)>,
    scope: usize,
    pinned_worker: Option<usize>,
    thread: Option<JoinHandle<()>>,
}

impl Reporter {
    pub(super) fn new(live: PathBuf, hosts: Vec<(String, Budget)>) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel::<(usize, Message)>();
        let thread = std::thread::Builder::new()
            .name("xdis-av1-view".into())
            .spawn(move || {
                let mode = Mode::from_env(false);
                // A JSON envelope must have been opened by the AV1 command, not an old env setting.
                let mode = if mode == Mode::Json && !events::on() {
                    Mode::Lines {
                        every: Duration::from_secs(10),
                    }
                } else {
                    mode
                };
                let mut display = Display::new(io::stderr(), mode);
                display.set_quiet(mode == Mode::Off);
                display.publish_to(live);
                let mut trackers: BTreeMap<usize, Tracker> = BTreeMap::new();
                loop {
                    let next = rx.recv_timeout(Duration::from_millis(200));
                    let mut force = false;
                    let mut scope = 0;
                    let next = next.map(|(id, message)| {
                        scope = id;
                        message
                    });
                    match next {
                        Ok(Message::Exit) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Ok(Message::Info(line)) => display.info(line),
                        Ok(Message::Error(line)) => {
                            if events::on() {
                                events::error("av1_file", &line);
                            } else {
                                display.loud(format!("{line}\n").as_bytes());
                            }
                        }
                        Ok(Message::Assigned { file, host }) => {
                            display.info(format!("xdis: {file} assigned to {host}"));
                            events::emit(
                                Kind::Item,
                                &[
                                    ("item", "video".into()),
                                    ("phase", "assigned".into()),
                                    ("file", file.into()),
                                    ("host", host.into()),
                                ],
                            );
                        }
                        Ok(Message::EndScope) => {
                            trackers.remove(&scope);
                            force = true;
                        }
                        Ok(Message::Begin {
                            file,
                            chunks,
                            labels,
                            pinned_worker,
                        }) => {
                            let mut tracker = Tracker::new(file, &chunks);
                            tracker.pinned_worker = pinned_worker;
                            for (c, (name, span)) in tracker.chunks.iter_mut().zip(labels) {
                                c.rendition = Some((name, span));
                            }
                            trackers.insert(scope, tracker);
                            force = true;
                        }
                        Ok(Message::State(state)) => {
                            if let Some(view) = trackers.get_mut(&scope) {
                                if state == "Encoding" && view.state != state {
                                    view.meter = Meter::new(Duration::from_secs(8));
                                }
                                view.state = state;
                                force = matches!(
                                    state,
                                    "Muxing" | "Packaging" | "Verifying" | "Failed" | "Interrupted"
                                );
                            }
                        }
                        Ok(Message::Published(path)) => {
                            if let Some(view) = trackers.get_mut(&scope) {
                                view.state = "Published";
                            }
                            events::emit(
                                Kind::Item,
                                &[
                                    ("item", "video".into()),
                                    ("phase", "published".into()),
                                    ("path", path.into()),
                                ],
                            );
                            force = true;
                        }
                        Ok(Message::Chunk { index, phase, worker }) => {
                            if let Some(view) = trackers.get_mut(&scope) {
                                let now = Instant::now();
                                if let Some((worker, frames, rendition)) = view
                                    .stage(index, phase, worker, now)
                                    .map(|c| (c.worker, c.frames, c.rendition.clone()))
                                {
                                    let host =
                                        worker.and_then(|i| hosts.get(i)).map(|(name, _)| name.as_str());
                                    let mut fields = vec![
                                        ("item", "chunk".into()),
                                        ("file", view.file.as_str().into()),
                                        ("chunk", u64::from(index).into()),
                                        ("phase", phase.name().into()),
                                        ("host", host.map_or(Value::Null, Value::from)),
                                        ("frames", frames.into()),
                                    ];
                                    if let Some((name, span)) = rendition {
                                        fields.extend([
                                            ("rendition", name.into()),
                                            ("rendition_chunk", u64::from(span).into()),
                                        ]);
                                    }
                                    events::emit(Kind::Item, &fields);
                                }
                            }
                        }
                        Ok(Message::Frames { index, frames }) => {
                            if let Some(view) = trackers.get_mut(&scope) {
                                view.frames(index, frames, Instant::now());
                            }
                        }
                    }
                    let Some(focus) = (force && trackers.contains_key(&scope))
                        .then_some(scope)
                        .or_else(|| trackers.keys().next().copied())
                    else {
                        continue;
                    };
                    let now = Instant::now();
                    if force
                        || display.due(now)
                        || now.duration_since(trackers[&focus].last_snapshot) >= Duration::from_secs(1)
                    {
                        let mut active_workers = vec![0; hosts.len()];
                        let active_files = if focus == 0 {
                            Vec::new()
                        } else {
                            trackers
                                .values()
                                .filter_map(|t| {
                                    if matches!(t.state, "Published" | "Failed" | "Interrupted") {
                                        return None;
                                    }
                                    let worker = t.pinned_worker?;
                                    active_workers[worker] += 1;
                                    Some(VideoFile {
                                        name: t.file.clone(),
                                        host: hosts[worker].0.clone(),
                                        state: t.state.into(),
                                    })
                                })
                                .collect()
                        };
                        let mut s = trackers.get_mut(&focus).unwrap().snapshot(&hosts, now);
                        if let Some(video) = s.video.as_mut().filter(|_| focus != 0) {
                            // File lanes reserve their slots through packaging.
                            for (i, host) in video.hosts.iter_mut().enumerate() {
                                host.active = active_workers[i];
                                host.reserved = hosts[i].1.reserved(host.active);
                            }
                            video.active_files = active_files;
                        }
                        if force {
                            display.status_now(&s);
                        } else {
                            display.status(&s);
                        }
                    }
                }
            })?;
        Ok(Self {
            tx,
            scope: 0,
            pinned_worker: None,
            thread: Some(thread),
        })
    }

    fn send(&self, m: Message) {
        let _ = self.tx.send((self.scope, m));
    }

    pub(super) fn for_file(&self, scope: usize, worker: usize) -> Self {
        Self {
            tx: self.tx.clone(),
            scope,
            pinned_worker: Some(worker),
            thread: None,
        }
    }

    pub(super) fn assigned(&self, source: &Path, host: &str) {
        let file = source.file_name().unwrap_or(source.as_os_str()).to_string_lossy();
        self.send(Message::Assigned {
            file: safe_text(&file),
            host: safe_text(host),
        });
    }

    pub(super) fn info(&self, line: String) {
        self.send(Message::Info(line));
    }
    pub(super) fn error(&self, line: String) {
        self.send(Message::Error(line));
    }
    pub(super) fn begin(&self, source: &Path, chunks: &[ChunkSource]) {
        let name = source.file_name().unwrap_or(source.as_os_str()).to_string_lossy();
        self.send(Message::Begin {
            file: safe_text(&name),
            chunks: chunks.to_vec(),
            labels: Vec::new(),
            pinned_worker: self.pinned_worker,
        });
    }
    pub(super) fn begin_ladder(&self, source: &Path, chunks: &[(ChunkSource, (String, u32))]) {
        let name = source.file_name().unwrap_or(source.as_os_str()).to_string_lossy();
        let (chunks, labels) = chunks.iter().cloned().unzip();
        self.send(Message::Begin {
            file: safe_text(&name),
            chunks,
            labels,
            pinned_worker: self.pinned_worker,
        });
    }
    pub(super) fn state(&self, state: &'static str) {
        self.send(Message::State(state));
    }
    pub(super) fn published(&self, path: &Path) {
        self.send(Message::Published(path.to_string_lossy().into_owned()));
    }
    pub(super) fn stage(&self, index: u32, phase: ChunkPhase, worker: Option<usize>) {
        self.chunk(index, worker).stage(phase);
    }
    pub(super) fn chunk(&self, index: u32, worker: Option<usize>) -> Observer {
        Observer {
            tx: self.tx.clone(),
            scope: self.scope,
            index,
            worker: worker.map(|w| self.pinned_worker.unwrap_or(w)),
        }
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.send(Message::Exit);
            let _ = thread.join();
        } else {
            self.send(Message::EndScope);
        }
    }
}

pub(super) fn safe_text(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Clone)]
pub(super) struct Observer {
    tx: Sender<(usize, Message)>,
    scope: usize,
    index: u32,
    worker: Option<usize>,
}

impl Observer {
    pub(super) fn stage(&self, phase: ChunkPhase) {
        let _ = self.tx.send((
            self.scope,
            Message::Chunk {
                index: self.index,
                phase,
                worker: self.worker,
            },
        ));
    }

    pub(super) fn tap(&self) -> impl FnMut(&[u8]) -> bool + Send + 'static {
        let this = self.clone();
        let mut parser = FfmpegProgress::default();
        move |line| {
            parser.consume(line, |event| match event {
                Update::Frames(frames) => {
                    let _ = this.tx.send((
                        this.scope,
                        Message::Frames {
                            index: this.index,
                            frames,
                        },
                    ));
                }
                Update::Pulling => this.stage(ChunkPhase::Pulling),
            })
        }
    }
}

enum Update {
    Frames(u64),
    Pulling,
}

#[derive(Default)]
struct FfmpegProgress {
    frame: Option<u64>,
}

impl FfmpegProgress {
    fn consume(&mut self, line: &[u8], mut event: impl FnMut(Update)) -> bool {
        let Ok(line) = std::str::from_utf8(line) else {
            return false;
        };
        let line = line.trim_end();
        if line == PULL_MARKER {
            event(Update::Pulling);
            return true;
        }
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        match key {
            "frame" => {
                let Ok(frame) = value.trim().parse() else {
                    return false;
                };
                self.frame = Some(frame);
            }
            "progress" if matches!(value, "continue" | "end") => {
                if let Some(frame) = self.frame.take() {
                    event(Update::Frames(frame));
                }
            }
            "fps" | "bitrate" | "total_size" | "out_time_us" | "out_time_ms" | "out_time" | "dup_frames"
            | "drop_frames" | "speed" => {}
            key if key
                .strip_prefix("stream_")
                .and_then(|v| v.strip_suffix("_q"))
                .and_then(|v| v.split_once('_'))
                .is_some_and(|(i, j)| i.parse::<u32>().is_ok() && j.parse::<u32>().is_ok()) => {}
            _ => return false,
        }
        true
    }
}

struct Chunk {
    index: u32,
    rendition: Option<(String, u32)>,
    phase: ChunkPhase,
    worker: Option<usize>,
    frames: u64,
    total: u64,
    started: Option<Instant>,
    last_report: Option<Instant>,
}

struct Tracker {
    file: String,
    pinned_worker: Option<usize>,
    state: &'static str,
    started: Instant,
    last_snapshot: Instant,
    chunks: Vec<Chunk>,
    meter: Meter,
}

impl Tracker {
    fn new(file: String, chunks: &[ChunkSource]) -> Self {
        let now = Instant::now();
        Self {
            file,
            pinned_worker: None,
            state: "Planning",
            started: now,
            last_snapshot: now,
            chunks: chunks
                .iter()
                .map(|c| Chunk {
                    index: c.index,
                    rendition: None,
                    phase: ChunkPhase::Planned,
                    worker: None,
                    frames: 0,
                    total: c.frames,
                    started: None,
                    last_report: None,
                })
                .collect(),
            meter: Meter::new(Duration::from_secs(8)),
        }
    }

    fn stage(
        &mut self,
        index: u32,
        phase: ChunkPhase,
        worker: Option<usize>,
        now: Instant,
    ) -> Option<&Chunk> {
        let c = self.chunks.get_mut(index as usize)?;
        if let Some(worker) = worker {
            c.worker = Some(worker);
        }
        c.phase = phase;
        if phase == ChunkPhase::Encoding && c.started.is_none() {
            c.started = Some(now);
        }
        if phase == ChunkPhase::Verified {
            // Cached chunks contribute to totals, never to measured throughput.
            if c.started.is_some() && c.frames < c.total {
                self.meter.add(now, c.total - c.frames);
            }
            c.frames = c.total;
        }
        Some(c)
    }

    fn frames(&mut self, index: u32, reported: u64, now: Instant) {
        if let Some(c) = self
            .chunks
            .get_mut(index as usize)
            .filter(|c| c.phase == ChunkPhase::Encoding)
        {
            let frames = reported.min(c.total).max(c.frames);
            if frames > c.frames {
                self.meter.add(now, frames - c.frames);
            }
            c.frames = frames;
            c.last_report = Some(now);
        }
    }

    fn snapshot(&mut self, fleet: &[(String, Budget)], now: Instant) -> Snapshot {
        self.last_snapshot = now;
        let fps = self.meter.per_sec(now);
        let total = self.chunks.iter().map(|c| c.total).sum::<u64>();
        let encoded = self.chunks.iter().map(|c| c.frames).sum::<u64>();
        let verified = self
            .chunks
            .iter()
            .filter(|c| c.phase == ChunkPhase::Verified)
            .map(|c| c.total)
            .sum::<u64>();
        let left = total.saturating_sub(encoded);
        let eta = (self.state == "Encoding"
            && left > 0
            && fps > 0.0
            && !self.chunks.iter().any(|c| c.phase == ChunkPhase::Failed))
        .then(|| Duration::try_from_secs_f64(left as f64 / fps).ok())
        .flatten();
        let mut hosts: Vec<_> = fleet
            .iter()
            .map(|(name, budget)| VideoHost {
                name: name.clone(),
                tasks: budget.lanes(),
                slots: budget.slots(),
                active: 0,
                reserved: 0,
            })
            .collect();
        let chunks = self
            .chunks
            .iter()
            .map(|c| {
                if !matches!(
                    c.phase,
                    ChunkPhase::Planned
                        | ChunkPhase::Prefetching
                        | ChunkPhase::Buffered
                        | ChunkPhase::Verified
                        | ChunkPhase::Failed
                ) {
                    if let Some(i) = c.worker {
                        hosts[i].active += 1;
                        hosts[i].reserved = fleet[i].1.reserved(hosts[i].active);
                    }
                }
                VideoChunk {
                    index: c.index,
                    rendition: c.rendition.as_ref().map(|(name, _)| name.clone()),
                    rendition_chunk: c.rendition.as_ref().map(|(_, span)| *span),
                    phase: c.phase,
                    host: c.worker.map(|i| hosts[i].name.clone()),
                    frames: c.frames,
                    total: c.total,
                    fps: (c.phase == ChunkPhase::Encoding && c.frames > 0).then(|| {
                        let start = c.started.unwrap_or(now);
                        let end = c.last_report.unwrap_or(now);
                        // Preserve useful precision on short chunks without division by zero.
                        c.frames as f64 / end.saturating_duration_since(start).as_secs_f64().max(0.001)
                    }),
                }
            })
            .collect();
        Snapshot {
            state: self.state,
            eta,
            elapsed: now.duration_since(self.started),
            video: Some(VideoRow {
                name: self.file.clone(),
                active_files: Vec::new(),
                frames_total: total,
                frames_encoded: encoded,
                frames_verified: verified,
                fps,
                hosts,
                chunks,
            }),
            ..Snapshot::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_groups_without_eating_diagnostics() {
        let mut parser = FfmpegProgress::default();
        let mut updates = Vec::new();
        assert!(parser.consume(b"frame=  28\r\n", |v| updates.push(v)));
        assert!(parser.consume(b"fps=14.0\n", |v| updates.push(v)));
        assert!(!parser.consume(b"decoder: failed to read=field\n", |v| updates.push(v)));
        assert!(updates.is_empty());
        assert!(parser.consume(b"progress=continue\n", |v| updates.push(v)));
        assert!(parser.consume(PULL_MARKER.as_bytes(), |v| updates.push(v)));
        assert!(matches!(
            updates.as_slice(),
            [Update::Frames(28), Update::Pulling]
        ));
    }

    #[test]
    fn fps_and_eta_use_new_frames_not_chunks_or_cache_hits() {
        let spans: Vec<_> = [100, 160, 140]
            .into_iter()
            .enumerate()
            .map(|(index, frames)| ChunkSource {
                index: index as u32,
                start_frame: 0,
                frames,
                first_segment: 0,
                last_segment: 0,
                trim_start: 0,
                source_frames: frames,
            })
            .collect();
        let budget = Budget::new(5.try_into().unwrap(), 2.try_into().unwrap()).unwrap();
        let fleet = [("neo.local".to_owned(), budget)];
        let mut tracker = Tracker::new("film.mkv".into(), &spans);
        let start = tracker.started;
        tracker.state = "Encoding";
        tracker.stage(0, ChunkPhase::Verified, None, start);
        tracker.stage(1, ChunkPhase::Encoding, Some(0), start);
        tracker.stage(2, ChunkPhase::Prefetching, Some(0), start);
        assert_eq!(tracker.snapshot(&fleet, start).video.unwrap().hosts[0].reserved, 2);
        tracker.stage(2, ChunkPhase::Buffered, Some(0), start);
        let now = start + Duration::from_secs(2);
        tracker.frames(1, 80, now);
        tracker.frames(1, 72, now);
        let snapshot = tracker.snapshot(&fleet, now);
        let video = snapshot.video.unwrap();
        assert_eq!(
            (video.frames_encoded, video.frames_verified, video.frames_total),
            (180, 100, 400)
        );
        assert!((video.fps - 40.0).abs() < 0.1);
        assert!((snapshot.eta.unwrap().as_secs_f64() - 5.5).abs() < 0.1);
        assert_eq!(video.chunks[1].fps, Some(40.0));
        assert_eq!(video.hosts[0].reserved, 2);
        tracker.stage(1, ChunkPhase::Pulled, Some(0), now);
        assert_eq!(tracker.snapshot(&fleet, now).video.unwrap().frames_encoded, 180);
        tracker.stage(1, ChunkPhase::Verified, Some(0), now);
        assert_eq!(tracker.snapshot(&fleet, now).video.unwrap().hosts[0].reserved, 0);
    }
}
