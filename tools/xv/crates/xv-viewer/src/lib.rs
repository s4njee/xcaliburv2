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
mod clipboard;
pub mod decode;
mod displays;
#[cfg(target_os = "macos")]
mod drag;
mod drops;
mod gamepads;
pub mod microphone;
pub use gamepads::{MenuController, MenuPress};
mod menu;
pub use menu::MenuShortcut;
pub mod capture;
mod grab;
mod keyboard;
#[cfg(target_os = "linux")]
pub mod kms;
mod overlay;
mod pointer;
pub mod render;
pub mod requests;
mod session;
mod session_theme;
mod typing;
pub use session::{LinkUse, Percentiles, Stall, Window};
mod timing;
mod transfer;
mod window;
pub use window::SessionControl;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use streetlight_client_core::{
    Client, KeyframeRequester, MediaSink, StreamInfo, VideoContext, VideoFrame,
};
use winit::application::ApplicationHandler;

#[cfg(target_os = "linux")]
mod wayland_color;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand;

use crate::audio::AudioOut;
use crate::decode::{Decoder, Picture};

/// The parts of a work or play profile that the viewer can change during a session.
#[derive(Clone, Copy, Debug)]
pub struct PresentationProfile {
    pub name: &'static str,
    pub immediate: bool,
    pub audio_buffer_ms: u16,
    pub relative_pointer: bool,
    pub gamepads: bool,
}

/// How the window behaves.
#[derive(Debug, Clone)]
pub struct Options {
    /// The window title, for example "xv — desk".
    pub title: String,
    pub view_only: bool,
    pub clipboard: bool,
    pub clipboard_background: bool,
    pub keymap: std::collections::BTreeMap<u16, u16>,
    pub fullscreen: bool,
    /// Try VA-API before software decode.
    pub hardware_decode: bool,
    pub require_hardware_decode: bool,
    pub audio: bool,
    /// Play on the output device whose name contains this, instead of the default.
    pub audio_device: Option<String>,
    pub presentation: PresentationProfile,
    pub shortcuts: xv_ctl::shortcuts::Shortcuts,
    pub menu_shortcut: MenuShortcut,
    pub other_presentation: Option<PresentationProfile>,
    pub vsync: Option<render::Vsync>,
    pub scaling: render::Scaling,
    pub tone_map: bool,
    pub fit_to_stream: bool,
    /// Close after presenting this many frames (tests and soak runs).
    pub frames: Option<u64>,
    /// Close after this long (soak runs).
    pub duration: Option<Duration>,
    /// Print stats to stderr this often.
    pub stats_every: Option<Duration>,
    /// Write client-core's stats as JSON here, every few seconds and at the end.
    pub stats_json: Option<PathBuf>,
    /// Keep the last 30 seconds, and save them here when asked (P11.1).
    pub replay_folder: Option<PathBuf>,
    pub quiet: bool,
    /// While set, input is held back: this machine is being controlled from elsewhere, and
    /// sending would loop (BL-108).
    pub input_hold: Arc<AtomicBool>,
    pub session_process: bool,
    pub connect_started: Option<Instant>,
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
    play: AtomicBool,
    rate_prompt_available: AtomicBool,
    bandwidth_choice: Mutex<BandwidthChoice>,
    /// What the whole session measured, over every connection it used (P11.2).
    session: Mutex<session::Session>,
    /// The route in words, for the overlay (BL-210).
    path: Mutex<String>,
    display: Mutex<DisplaySwitch>,
    /// What to say, and whether it is only progress, which stays out of the terminal.
    notice: Mutex<Option<(String, bool)>>,
    /// Whether the server should hear this computer; `None` without `--mic` (BL-215).
    microphone: Mutex<Option<bool>>,
}

/// Another display to show, for the supervisor to switch to (plan.md XV-803).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayChoice {
    Next,
    /// As `--display` numbers them, from 1.
    Number(usize),
    All,
}

#[derive(Default)]
struct DisplaySwitch {
    wanted: Option<DisplayChoice>,
    showing: String,
    available: DisplayButtons,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DisplayButtons {
    pub count: usize,
    pub all: bool,
    /// Zero represents the selection "all".
    pub selected: Option<usize>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum BandwidthChoice {
    #[default]
    Idle,
    Pending,
    Answer(bool),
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
            play: AtomicBool::new(false),
            rate_prompt_available: AtomicBool::new(false),
            bandwidth_choice: Mutex::default(),
            session: Mutex::default(),
            path: Mutex::default(),
            display: Mutex::default(),
            notice: Mutex::default(),
            microphone: Mutex::default(),
        })
    }
    pub fn set_microphone(&self, on: bool) {
        *self.microphone.lock().unwrap() = Some(on);
    }
    pub fn microphone(&self) -> Option<bool> {
        *self.microphone.lock().unwrap()
    }
    pub fn set_path(&self, path: String) {
        *self.path.lock().unwrap() = path;
    }
    pub(crate) fn choose_display(&self, choice: DisplayChoice) {
        self.display.lock().unwrap().wanted = Some(choice);
    }
    pub fn take_display_choice(&self) -> Option<DisplayChoice> {
        self.display.lock().unwrap().wanted.take()
    }
    /// The display being shown, in words, for the menu.
    pub fn set_display(&self, name: String) {
        let mut display = self.display.lock().unwrap();
        display.available.selected = if name == "all" {
            Some(0)
        } else {
            name.split_whitespace()
                .next()
                .and_then(|number| number.parse().ok())
        };
        display.showing = name;
    }
    pub fn set_display_buttons(&self, count: usize, all: bool, selected: Option<usize>) {
        self.display.lock().unwrap().available = DisplayButtons {
            count,
            all,
            selected,
        };
    }

    pub(crate) fn display_buttons(&self) -> DisplayButtons {
        self.display.lock().unwrap().available
    }

    pub(crate) fn display(&self) -> String {
        self.display.lock().unwrap().showing.clone()
    }
    /// Something the window should tell the person.
    pub fn notify(&self, text: String) {
        *self.notice.lock().unwrap() = Some((text, false));
    }
    /// How far something is. A notice that is still waiting comes first.
    pub(crate) fn show_progress(&self, text: String) {
        let mut notice = self.notice.lock().unwrap();
        if notice.as_ref().is_none_or(|(_, progress)| *progress) {
            *notice = Some((text, true));
        }
    }
    pub(crate) fn take_notice(&self) -> Option<(String, bool)> {
        self.notice.lock().unwrap().take()
    }
    pub(crate) fn path(&self) -> String {
        self.path.lock().unwrap().clone()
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
    pub fn set_play(&self, play: bool) {
        self.play.store(play, Ordering::Relaxed);
    }
    pub fn is_play(&self) -> bool {
        self.play.load(Ordering::Relaxed)
    }
    pub fn set_frame_rate_prompt_available(&self, available: bool) {
        self.rate_prompt_available
            .store(available, Ordering::Relaxed);
    }
    pub fn frame_rate_prompt_available(&self) -> bool {
        self.rate_prompt_available.load(Ordering::Relaxed)
    }
    pub fn request_lower_frame_rate(&self) {
        *self.bandwidth_choice.lock().unwrap() = BandwidthChoice::Pending;
    }
    pub fn lower_frame_rate_pending(&self) -> bool {
        *self.bandwidth_choice.lock().unwrap() == BandwidthChoice::Pending
    }
    pub fn answer_lower_frame_rate(&self, accept: bool) {
        let mut choice = self.bandwidth_choice.lock().unwrap();
        if *choice == BandwidthChoice::Pending {
            *choice = BandwidthChoice::Answer(accept);
        }
    }
    pub fn take_frame_rate_answer(&self) -> Option<bool> {
        let mut choice = self.bandwidth_choice.lock().unwrap();
        match *choice {
            BandwidthChoice::Answer(accept) => {
                *choice = BandwidthChoice::Idle;
                Some(accept)
            }
            _ => None,
        }
    }
    pub fn clear_frame_rate_prompt(&self) {
        *self.bandwidth_choice.lock().unwrap() = BandwidthChoice::Idle;
    }
    /// A new connection, streaming; returns the old one.
    pub fn replace(&self, client: Arc<Client>, info: StreamInfo) -> Arc<Client> {
        let mut inner = self.inner.lock().unwrap();
        if !Arc::ptr_eq(&inner.0, &client) {
            self.session.lock().unwrap().reconnected(&inner.0.stats());
        }
        let old = std::mem::replace(&mut inner.0, client);
        inner.1 = info;
        inner.2 = LinkState::Up;
        self.generation.fetch_add(1, Ordering::AcqRel);
        old
    }
    /// Notes the round trip and bandwidth now; the supervisor calls this about once a second.
    pub fn sample(&self) {
        let stats = self.client().stats();
        self.session.lock().unwrap().sample(&stats);
    }
    /// Keeps the current connection's counts before its stream starts again, which resets them.
    pub fn restarting(&self) {
        let stats = self.client().stats();
        self.session.lock().unwrap().add(&stats);
    }
    pub(crate) fn frame_shown(&self, frame: session::Shown) {
        self.session.lock().unwrap().shown(frame);
    }
    /// Totals for the session so far, and what the window measured if it showed anything.
    pub fn summary(&self) -> (LinkUse, Option<Window>) {
        let stats = self.client().stats();
        let session = self.session.lock().unwrap();
        (session.link(&stats), session.window())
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
    require_hardware: bool,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Sender<Report>,
    want_audio: bool,
    audio_device: Arc<Mutex<Option<String>>>,
    audio_buffer_ms: Arc<AtomicU16>,
    muted: Arc<AtomicBool>,
    tape: Option<Arc<capture::Tape>>,
}

impl SinkMaker {
    pub fn make(&self, keyframes: KeyframeRequester) -> Sink {
        Sink {
            decoder: None,
            stream_token: [0; 16],
            ten_bit: false,
            hardware: self.hardware,
            require_hardware: self.require_hardware,
            mailbox: self.mailbox.clone(),
            reports: self.reports.clone(),
            audio: None,
            want_audio: self.want_audio,
            audio_device: self.audio_device.clone(),
            audio_buffer_ms: self.audio_buffer_ms.clone(),
            muted: self.muted.clone(),
            keyframes,
            tape: self.tape.clone(),
            last_audio_report: Instant::now(),
        }
    }
}

/// Wakes the window when a picture arrives.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wake;

/// The newest decoded picture, waiting for the window.
pub(crate) struct Mailbox {
    picture: Mutex<Option<DecodedFrame>>,
    pub(crate) overwritten: AtomicU64,
    proxy: EventLoopProxy<Wake>,
}

impl Mailbox {
    fn put(&self, picture: DecodedFrame) {
        if self.picture.lock().unwrap().replace(picture).is_some() {
            self.overwritten.fetch_add(1, Ordering::Relaxed);
        }
        let _ = self.proxy.send_event(Wake);
    }

    pub(crate) fn take(&self) -> Option<DecodedFrame> {
        self.picture.lock().unwrap().take()
    }
}

pub(crate) struct DecodedFrame {
    pub stream_token: [u8; 16],
    pub picture: Picture,
    pub received_us: u64,
    pub decode_started_us: u64,
    pub context: VideoContext,
}

/// What the media thread tells the window, which forwards it to client-core.
pub(crate) enum Report {
    /// Something to tell the person, from another thread.
    Say(String),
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
    audio_buffer_ms: Arc<AtomicU16>,
    audio_device: Arc<Mutex<Option<String>>>,
    opts: Options,
    control: Option<SessionControl>,
    view_only_locked: bool,
    tape: Option<Arc<capture::Tape>>,
    monitors: Vec<displays::MonitorTile>,
}

#[derive(Clone, Copy)]
pub struct DisplayMetrics {
    pub size: (u32, u32),
    pub scale: f32,
    pub refresh_hz: Option<u32>,
}

impl Viewer {
    pub fn new(opts: Options) -> Result<Self> {
        let mut builder = EventLoop::<Wake>::with_user_event();
        #[cfg(target_os = "macos")]
        if opts.session_process {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
        }
        let event_loop = builder.build().context(
            "cannot open a window here (no graphical session: is WAYLAND_DISPLAY or DISPLAY set?)",
        )?;
        let mailbox = Arc::new(Mailbox {
            picture: Mutex::new(None),
            overwritten: AtomicU64::new(0),
            proxy: event_loop.create_proxy(),
        });
        Ok(Self {
            event_loop,
            mailbox,
            reports: mpsc::channel(),
            muted: Arc::new(AtomicBool::new(false)),
            audio_buffer_ms: Arc::new(AtomicU16::new(opts.presentation.audio_buffer_ms)),
            audio_device: Arc::new(Mutex::new(opts.audio_device.clone())),
            tape: opts.replay_folder.is_some().then(Arc::default),
            opts,
            control: None,
            view_only_locked: false,
            monitors: Vec::new(),
        })
    }

    /// Read the default screen's physical size, scale and rate before negotiation.
    pub fn display_metrics(&mut self) -> Result<Option<DisplayMetrics>> {
        #[derive(Default)]
        struct DisplayProbe(Option<DisplayMetrics>);

        impl ApplicationHandler<Wake> for DisplayProbe {
            fn resumed(&mut self, event_loop: &ActiveEventLoop) {
                self.0 = event_loop
                    .primary_monitor()
                    .or_else(|| event_loop.available_monitors().next())
                    .map(|monitor| {
                        let size = monitor.size();
                        let refresh_hz = monitor
                            .refresh_rate_millihertz()
                            .filter(|&mhz| mhz > 0)
                            .map(|mhz| (mhz.saturating_add(500) / 1000).clamp(1, 240));
                        DisplayMetrics {
                            size: (size.width, size.height),
                            scale: monitor.scale_factor() as f32,
                            refresh_hz,
                        }
                    });
                event_loop.exit();
            }

            fn window_event(
                &mut self,
                _: &ActiveEventLoop,
                _: winit::window::WindowId,
                _: winit::event::WindowEvent,
            ) {
            }
        }

        let mut probe = DisplayProbe::default();
        self.event_loop
            .run_app_on_demand(&mut probe)
            .context("read display metrics")?;
        Ok(probe.0)
    }

    /// Records the current monitor handles for the fullscreen windows, before negotiating capture.
    pub fn match_layout(&mut self) -> Result<streetlight_proto::display_layout::DisplayLayout> {
        let mut probe = displays::Probe(None);
        self.event_loop
            .run_app_on_demand(&mut probe)
            .context("read monitor layout")?;
        let (layout, monitors) = probe.0.context("the display probe did not run")??;
        self.monitors = monitors;
        Ok(layout)
    }

    /// Sends no input, whatever the options said.
    pub fn force_view_only(&mut self) {
        self.opts.view_only = true;
        self.view_only_locked = true;
    }

    pub fn control(&mut self, control: SessionControl) {
        self.control = Some(control);
    }

    /// Makes the media sinks for this window's connections.
    pub fn sinks(&self) -> SinkMaker {
        SinkMaker {
            hardware: self.opts.hardware_decode,
            require_hardware: self.opts.require_hardware_decode,
            mailbox: self.mailbox.clone(),
            reports: self.reports.0.clone(),
            want_audio: self.opts.audio,
            audio_device: self.audio_device.clone(),
            audio_buffer_ms: self.audio_buffer_ms.clone(),
            muted: self.muted.clone(),
            tape: self.tape.clone(),
        }
    }

    /// The media sink to start the stream with.
    pub fn sink(&self, keyframes: KeyframeRequester) -> Sink {
        self.sinks().make(keyframes)
    }

    /// Shows the stream until the window closes, the link goes down or `stop` says so.
    pub fn run(self, link: Arc<Link>, stop: &dyn Fn() -> bool) -> Result<Ended> {
        self.run_with_picture(link, stop, None)
    }

    /// Retains the last presented picture for callers that explicitly requested it.
    pub fn run_with_picture(
        mut self,
        link: Arc<Link>,
        stop: &dyn Fn() -> bool,
        last: Option<&mut Option<decode::Picture>>,
    ) -> Result<Ended> {
        let mut app = window::App::new(
            link,
            self.opts,
            self.mailbox,
            self.reports.1,
            self.muted,
            self.audio_buffer_ms,
            stop,
        );
        app.monitors = self.monitors;
        app.control = self.control;
        app.view_only_locked = self.view_only_locked;
        app.replay = self.tape;
        app.later = Some(self.reports.0);
        app.audio_device = self.audio_device;
        app.keep_picture = last.is_some();
        app.init_gamepads();
        self.event_loop
            .run_app_on_demand(&mut app)
            .context("window event loop")?;
        if let Some(last) = last {
            *last = app.last_picture.take();
        }
        app.finish()
    }
}

/// Decodes video and plays audio on client-core's media thread.
pub struct Sink {
    stream_token: [u8; 16],
    decoder: Option<Decoder>,
    ten_bit: bool,
    hardware: bool,
    require_hardware: bool,
    mailbox: Arc<Mailbox>,
    reports: mpsc::Sender<Report>,
    audio: Option<AudioOut>,
    want_audio: bool,
    audio_device: Arc<Mutex<Option<String>>>,
    audio_buffer_ms: Arc<AtomicU16>,
    muted: Arc<AtomicBool>,
    keyframes: KeyframeRequester,
    tape: Option<Arc<capture::Tape>>,
    last_audio_report: Instant,
}

impl MediaSink for Sink {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        self.stream_token = info.token;
        let bit_depth = info.color.bit_depth();
        let decoder = if self.require_hardware {
            Decoder::hardware_only(info.codec, bit_depth)?
        } else {
            Decoder::new(info.codec, self.hardware)?
        };
        let _ = self
            .reports
            .send(Report::Decoder(decoder.description.clone()));
        self.decoder = Some(decoder);
        if let Some(tape) = &self.tape {
            tape.configure(info, self.keyframes.clone());
        }
        self.ten_bit = bit_depth == 10;
        if self.want_audio && info.audio_channels > 0 {
            match AudioOut::new(
                self.muted.clone(),
                self.audio_device.lock().unwrap().clone(),
                self.audio_buffer_ms.load(Ordering::Relaxed),
                info.audio_channels,
            ) {
                Ok(a) => self.audio = Some(a),
                Err(e) => tracing::warn!("no sound: {e:#}"),
            }
        }
        Ok(())
    }

    fn video(&mut self, frame: VideoFrame) {
        self.video_with_context(frame, VideoContext::default());
    }

    fn video_with_context(&mut self, frame: VideoFrame, context: VideoContext) {
        let Some(decoder) = self.decoder.as_mut() else {
            return;
        };
        let decode_started_us = streetlight_client_core::now_us();
        let result = decoder.decode(&frame.data).and_then(|picture| {
            anyhow::ensure!(
                !self.ten_bit
                    || picture
                        .as_ref()
                        .is_none_or(|p| p.layout == decode::Layout::P010),
                "the decoder returned an 8-bit picture for a 10-bit stream"
            );
            Ok(picture)
        });
        match result {
            Ok(Some(mut picture)) => {
                picture.decoded_us = streetlight_client_core::now_us();
                picture.capture_us = frame.capture_us;
                let _ = self.reports.send(Report::Decoded(
                    picture.decoded_us.saturating_sub(decode_started_us) as u32,
                ));
                self.mailbox.put(DecodedFrame {
                    stream_token: self.stream_token,
                    picture,
                    received_us: frame.received_us,
                    decode_started_us,
                    context,
                });
            }
            Ok(None) => {}
            Err(e) => {
                let _ = self.reports.send(Report::DecodeError(format!("{e:#}")));
                self.keyframes.request();
            }
        }
        if let Some(tape) = &self.tape {
            tape.video(frame, context.frames_lost);
        }
    }

    fn audio(&mut self, packet: &[u8]) {
        if let Some(tape) = &self.tape {
            tape.audio(packet);
        }
        if let Some(a) = self.audio.as_mut() {
            a.set_device(self.audio_device.lock().unwrap().clone());
            a.set_minimum(self.audio_buffer_ms.load(Ordering::Relaxed));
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
        if let Some(tape) = &self.tape {
            tape.audio_lost();
        }
        if let Some(a) = self.audio.as_mut() {
            a.push(&[]);
        }
    }
}
