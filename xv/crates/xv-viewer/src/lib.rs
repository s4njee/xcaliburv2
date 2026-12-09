//! The viewer side of xv.
//!
//! Streetlight's `client-core` connects, pairs and reassembles the stream; this crate turns what it
//! delivers into a window (E8), keyboard and mouse input (E9) and sound (XV-906). It builds without
//! any server backend, so a viewer-only build pulls in no capture or encoder SDKs.
//!
//! Decoding happens on client-core's media thread, in [`Sink`]; the newest picture waits in a
//! one-slot mailbox for the window, so a slow display drops frames instead of adding latency.

pub use streetlight_client_core as core;

pub mod audio;
pub mod decode;
pub mod render;
mod window;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use streetlight_client_core::{Client, KeyframeRequester, MediaSink, StreamInfo, VideoFrame};
use winit::event_loop::{EventLoop, EventLoopProxy};

use crate::audio::AudioOut;
use crate::decode::{Decoder, Picture};

/// How the window behaves.
#[derive(Debug, Clone)]
pub struct Options {
    /// The window title, for example "xv — desk".
    pub title: String,
    pub view_only: bool,
    pub fullscreen: bool,
    /// Try VA-API before software decode.
    pub hardware_decode: bool,
    pub audio: bool,
    /// Play on the output device whose name contains this, instead of the default.
    pub audio_device: Option<String>,
    /// Close after presenting this many frames (tests and soak runs).
    pub frames: Option<u64>,
    /// Close after this long (soak runs).
    pub duration: Option<Duration>,
    /// Print stats to stderr this often.
    pub stats_every: Option<Duration>,
    /// Write client-core's stats as JSON here, every few seconds and at the end.
    pub stats_json: Option<PathBuf>,
    pub quiet: bool,
    /// While set, input is held back: this machine is being controlled from elsewhere, and
    /// sending would loop (BL-108).
    pub input_hold: Arc<AtomicBool>,
}

/// Why the window closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The user closed the window or pressed Ctrl+Alt+Shift+Q.
    Closed,
    /// Ctrl+C, or the caller's stop flag.
    Stopped,
    /// `frames` or `duration` was reached.
    Done,
    /// The server ended the stream or the connection dropped.
    Lost(String),
}

/// What the window is connected to. A supervisor may put a new connection in after the network
/// changes (BL-101); the window keeps showing the last picture meanwhile.
pub struct Link {
    inner: Mutex<(Arc<Client>, StreamInfo, LinkState)>,
    /// Bumped on every new connection, so the window notices without comparing clients.
    generation: std::sync::atomic::AtomicU64,
    supervised: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Up,
    /// Looking for the server again; why the connection was lost.
    Reconnecting(String),
    /// Given up; the window closes with [`Ended::Lost`].
    Down(String),
}

impl Link {
    /// `supervised`: something else watches this connection and reconnects it; otherwise the
    /// window closes as soon as the connection ends.
    pub fn new(client: Arc<Client>, info: StreamInfo, supervised: bool) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new((client, info, LinkState::Up)),
            generation: std::sync::atomic::AtomicU64::new(0),
            supervised,
        })
    }
    pub fn client(&self) -> Arc<Client> {
        self.inner.lock().unwrap().0.clone()
    }
    pub fn info(&self) -> StreamInfo {
        self.inner.lock().unwrap().1.clone()
    }
    pub fn state(&self) -> LinkState {
        self.inner.lock().unwrap().2.clone()
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    pub fn set_state(&self, state: LinkState) {
        self.inner.lock().unwrap().2 = state;
    }
    /// A new connection, streaming; returns the old one.
    pub fn replace(&self, client: Arc<Client>, info: StreamInfo) -> Arc<Client> {
        let mut inner = self.inner.lock().unwrap();
        let old = std::mem::replace(&mut inner.0, client);
        inner.1 = info;
        inner.2 = LinkState::Up;
        self.generation.fetch_add(1, Ordering::AcqRel);
        old
    }
    /// Why the window should close, if it should: the supervisor gave up, or with no supervisor,
    /// the connection ended.
    pub fn ended(&self) -> Option<String> {
        match self.state() {
            LinkState::Down(why) => Some(why),
            _ if !self.supervised => self.client().stopped_reason(),
            _ => None,
        }
    }
}

/// Makes media sinks for new connections to the same window.
#[derive(Clone)]
pub struct SinkMaker {
    hardware: bool,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Sender<Report>,
    want_audio: bool,
    audio_device: Option<String>,
    muted: Arc<AtomicBool>,
}

impl SinkMaker {
    pub fn make(&self, keyframes: KeyframeRequester) -> Sink {
        Sink {
            decoder: None,
            hardware: self.hardware,
            mailbox: self.mailbox.clone(),
            reports: self.reports.clone(),
            audio: None,
            want_audio: self.want_audio,
            audio_device: self.audio_device.clone(),
            muted: self.muted.clone(),
            keyframes,
            last_audio_report: Instant::now(),
        }
    }
}

/// Wakes the window when a picture arrives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wake;

/// The newest decoded picture, waiting for the window.
pub(crate) struct Mailbox {
    picture: Mutex<Option<Picture>>,
    proxy: EventLoopProxy<Wake>,
}

impl Mailbox {
    fn put(&self, picture: Picture) {
        *self.picture.lock().unwrap() = Some(picture);
        let _ = self.proxy.send_event(Wake);
    }

    pub(crate) fn take(&self) -> Option<Picture> {
        self.picture.lock().unwrap().take()
    }
}

/// What the media thread tells the window, which forwards it to client-core.
pub(crate) enum Report {
    Decoder(String),
    Decoded(u32),
    DecodeError(String),
    Audio {
        underruns: u64,
        errors: u64,
        delay_ms: usize,
    },
}

/// The window, made before the stream starts so the decoder can wake it.
pub struct Viewer {
    event_loop: EventLoop<Wake>,
    mailbox: Arc<Mailbox>,
    reports: (mpsc::Sender<Report>, mpsc::Receiver<Report>),
    muted: Arc<AtomicBool>,
    opts: Options,
}

impl Viewer {
    pub fn new(opts: Options) -> Result<Self> {
        let event_loop = EventLoop::<Wake>::with_user_event().build().context(
            "cannot open a window here (no graphical session: is WAYLAND_DISPLAY or DISPLAY set?)",
        )?;
        let mailbox = Arc::new(Mailbox {
            picture: Mutex::new(None),
            proxy: event_loop.create_proxy(),
        });
        Ok(Self {
            event_loop,
            mailbox,
            reports: mpsc::channel(),
            muted: Arc::new(AtomicBool::new(false)),
            opts,
        })
    }

    /// Sends no input, whatever the options said.
    pub fn force_view_only(&mut self) {
        self.opts.view_only = true;
    }

    /// Makes the media sinks for this window's connections.
    pub fn sinks(&self) -> SinkMaker {
        SinkMaker {
            hardware: self.opts.hardware_decode,
            mailbox: self.mailbox.clone(),
            reports: self.reports.0.clone(),
            want_audio: self.opts.audio,
            audio_device: self.opts.audio_device.clone(),
            muted: self.muted.clone(),
        }
    }

    /// The media sink to start the stream with.
    pub fn sink(&self, keyframes: KeyframeRequester) -> Sink {
        self.sinks().make(keyframes)
    }

    /// Shows the stream until the window closes, the link goes down or `stop` says so.
    pub fn run(self, link: Arc<Link>, stop: &dyn Fn() -> bool) -> Result<Ended> {
        let mut app = window::App::new(
            link,
            self.opts,
            self.mailbox,
            self.reports.1,
            self.muted,
            stop,
        );
        self.event_loop
            .run_app(&mut app)
            .context("window event loop")?;
        app.finish()
    }
}

/// Decodes video and plays audio on client-core's media thread.
pub struct Sink {
    decoder: Option<Decoder>,
    hardware: bool,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Sender<Report>,
    audio: Option<AudioOut>,
    want_audio: bool,
    audio_device: Option<String>,
    muted: Arc<AtomicBool>,
    keyframes: KeyframeRequester,
    last_audio_report: Instant,
}

impl MediaSink for Sink {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        let decoder = Decoder::new(info.codec, self.hardware)?;
        let _ = self
            .reports
            .send(Report::Decoder(decoder.description.clone()));
        self.decoder = Some(decoder);
        if self.want_audio && info.audio_channels > 0 {
            match AudioOut::new(self.muted.clone(), self.audio_device.clone()) {
                Ok(a) => self.audio = Some(a),
                Err(e) => tracing::warn!("no sound: {e:#}"),
            }
        }
        Ok(())
    }

    fn video(&mut self, frame: VideoFrame) {
        let Some(decoder) = self.decoder.as_mut() else {
            return;
        };
        let started = Instant::now();
        match decoder.decode(&frame.data) {
            Ok(Some(mut picture)) => {
                picture.decoded_us = streetlight_client_core::now_us();
                picture.capture_us = frame.capture_us;
                let _ = self
                    .reports
                    .send(Report::Decoded(started.elapsed().as_micros() as u32));
                self.mailbox.put(picture);
            }
            Ok(None) => {}
            Err(e) => {
                let _ = self.reports.send(Report::DecodeError(format!("{e:#}")));
                self.keyframes.request();
            }
        }
    }

    fn audio(&mut self, packet: &[u8]) {
        if let Some(a) = self.audio.as_mut() {
            a.push(packet);
            if self.last_audio_report.elapsed() >= Duration::from_secs(1) {
                self.last_audio_report = Instant::now();
                let _ = self.reports.send(Report::Audio {
                    underruns: a.underruns.load(Ordering::Relaxed),
                    errors: a.errors.load(Ordering::Relaxed),
                    delay_ms: a.delay_ms(),
                });
            }
        }
    }

    fn audio_lost(&mut self) {
        if let Some(a) = self.audio.as_mut() {
            a.push(&[]);
        }
    }
}
