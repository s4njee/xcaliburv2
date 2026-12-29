//! Input loop protection (BL-108), wrapped around any backend.
//!
//! The server drops input while the viewer is this machine's own xv viewer: its pointer would
//! chase itself. It also notes when it last injected input, so a viewer on this machine can hold
//! its own input back while someone else is driving this desktop. That is what breaks the loop
//! when two machines control each other through windows on both screens.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use streetlight_host_core::desktop::{DesktopPlatform, Service, SessionEnd, StreamFormat};
use streetlight_proto::control::{
    AppDetails, ClipboardAction, ClipboardReply, InputEvent, WakeTarget,
};

type WakeSender = fn(&[WakeTarget]) -> Result<bool, String>;

struct LockPolicy {
    should_lock: Box<dyn Fn(SocketAddr) -> bool + Send + Sync>,
    schedule: Mutex<crate::leave_lock::LeaveLock>,
}

/// Says whether a viewer's fingerprint is this computer's own.
type ViewerCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// What a session's viewer has done so far, for the server's log (BL-311).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Used(u8);

impl Used {
    pub const CONTROL: Self = Self(1);
    pub const GAMEPAD: Self = Self(2);
    pub const CLIPBOARD_READ: Self = Self(4);
    pub const CLIPBOARD_WRITE: Self = Self(8);
    pub const APPS: Self = Self(16);
    pub const MICROPHONE: Self = Self(32);

    pub fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn and(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// A session starting or ending, in the order it happened.
#[derive(Debug, Clone)]
pub enum Activity {
    Started {
        peer: SocketAddr,
        /// The viewer's certificate fingerprint, as hex.
        viewer: String,
        /// None when it only sends input.
        format: Option<StreamFormat>,
    },
    Ended {
        reason: SessionEnd,
        used: Used,
    },
}

#[derive(Default)]
struct Sessions {
    /// Who asked for the session that is starting.
    starting: (String, Option<StreamFormat>),
    activity: Vec<Activity>,
}

pub struct Guard {
    inner: Arc<dyn DesktopPlatform>,
    clipboard: Option<bool>,
    wake_sender: Option<WakeSender>,
    lock_policy: Option<LockPolicy>,
    service: std::sync::OnceLock<std::sync::Weak<Service>>,
    own_viewer: Option<ViewerCheck>,
    /// Input is dropped: the viewer is this machine.
    blocked: AtomicBool,
    /// A session started and nobody has said yet whether its viewer is this machine.
    undecided: AtomicBool,
    sharing_paused: AtomicBool,
    started: Instant,
    /// Milliseconds after `started` of the last event passed on, plus one; 0 for never.
    last_input: AtomicU64,
    used: AtomicU8,
    sessions: Mutex<Sessions>,
}

impl Guard {
    pub fn new(inner: Arc<dyn DesktopPlatform>) -> Self {
        Self {
            inner,
            clipboard: None,
            wake_sender: None,
            lock_policy: None,
            service: std::sync::OnceLock::new(),
            own_viewer: None,
            blocked: AtomicBool::new(false),
            undecided: AtomicBool::new(false),
            sharing_paused: AtomicBool::new(false),
            started: Instant::now(),
            last_input: AtomicU64::new(0),
            used: AtomicU8::new(0),
            sessions: Mutex::default(),
        }
    }

    /// Sessions that started or ended since the last call.
    pub fn take_activity(&self) -> Vec<Activity> {
        std::mem::take(&mut self.sessions.lock().unwrap().activity)
    }

    /// What the current session's viewer has done.
    pub fn used(&self) -> Used {
        Used(self.used.load(Ordering::Relaxed))
    }

    fn note(&self, used: Used) {
        self.used.fetch_or(used.0, Ordering::Relaxed);
    }

    fn starting(&self, viewer: &str, format: Option<&StreamFormat>) {
        self.sessions.lock().unwrap().starting = (viewer.into(), format.cloned());
    }

    fn admit(&self, event: &InputEvent) -> bool {
        let admitted = self.admit_input();
        if admitted {
            self.note(if event.is_gamepad() {
                Used::GAMEPAD
            } else {
                Used::CONTROL
            });
        }
        admitted
    }

    pub fn with_clipboard(mut self, enabled: bool) -> Self {
        self.clipboard = Some(enabled && xv_clipboard::available());
        self
    }

    pub fn with_own_viewer(
        mut self,
        matches: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.own_viewer = Some(Box::new(matches));
        self
    }

    pub fn with_wake_sender(mut self, sender: WakeSender) -> Self {
        self.wake_sender = Some(sender);
        self
    }

    pub fn with_lock_on_leave(
        mut self,
        should_lock: impl Fn(SocketAddr) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.lock_policy = Some(LockPolicy {
            should_lock: Box::new(should_lock),
            schedule: Mutex::default(),
        });
        self
    }

    pub fn lock_pending(&self) -> bool {
        self.lock_policy
            .as_ref()
            .is_some_and(|lock| lock.schedule.lock().unwrap().deadline().is_some())
    }

    pub fn lock_when_due(&self, service: &Service) {
        let Some(lock) = &self.lock_policy else {
            return;
        };
        let deadline = lock.schedule.lock().unwrap().deadline();
        if deadline.is_none_or(|when| when > Instant::now()) {
            return;
        }
        service.try_while_idle(|| self.lock_due());
    }

    /// Runs the due action. The caller must prevent another stream from starting.
    pub fn lock_due(&self) {
        if let Some(lock) = &self.lock_policy
            && lock.schedule.lock().unwrap().take_due(Instant::now())
        {
            match crate::leave_lock::lock_desktop() {
                Ok(()) => tracing::info!("requested desktop lock after the viewer left"),
                Err(error) => {
                    tracing::warn!(%error, "could not lock the desktop after the viewer left")
                }
            }
        }
    }

    pub fn bind_service(&self, service: &Arc<Service>) {
        let _ = self.service.set(Arc::downgrade(service));
    }

    /// Says whether the current session's viewer is this machine; until then its input waits.
    pub fn decide(&self, own_viewer: bool) {
        self.blocked.store(own_viewer, Ordering::Release);
        self.undecided.store(false, Ordering::Release);
    }

    pub fn sharing_paused(&self, paused: bool) {
        self.sharing_paused.store(paused, Ordering::Release);
    }

    fn require_sharing(&self) -> Result<(), String> {
        if self.sharing_paused.load(Ordering::Acquire) {
            return Err("sharing is paused on the host".into());
        }
        Ok(())
    }

    pub fn blocked(&self) -> bool {
        self.blocked.load(Ordering::Acquire)
    }

    fn admit_input(&self) -> bool {
        if self.sharing_paused.load(Ordering::Acquire)
            || self.blocked.load(Ordering::Acquire)
            || self.undecided.load(Ordering::Acquire)
        {
            return false;
        }
        self.last_input.store(
            self.started.elapsed().as_millis() as u64 + 1,
            Ordering::Relaxed,
        );
        true
    }

    /// How long ago input was last injected here.
    pub fn since_input(&self) -> Option<Duration> {
        match self.last_input.load(Ordering::Relaxed) {
            0 => None,
            at => Some(
                self.started
                    .elapsed()
                    .saturating_sub(Duration::from_millis(at - 1)),
            ),
        }
    }
}

impl DesktopPlatform for Guard {
    fn start(&self, epoch: u64, format: &StreamFormat) -> Result<(), String> {
        self.require_sharing()?;
        self.undecided.store(true, Ordering::Release);
        self.starting(&format.viewer, Some(format));
        self.inner.start(epoch, format)
    }

    fn stop(&self, epoch: u64) {
        self.inner.stop(epoch)
    }

    fn session_ready(&self, epoch: u64, peer: SocketAddr) {
        if let Some(lock) = &self.lock_policy {
            let enabled = (lock.should_lock)(peer);
            lock.schedule.lock().unwrap().started(epoch, enabled);
        }
        {
            let mut sessions = self.sessions.lock().unwrap();
            let (viewer, format) = sessions.starting.clone();
            sessions.activity.push(Activity::Started {
                peer,
                viewer,
                format,
            });
        }
        self.inner.session_ready(epoch, peer);
    }

    fn session_ended(&self, epoch: u64, reason: SessionEnd) {
        if let Some(lock) = &self.lock_policy {
            lock.schedule
                .lock()
                .unwrap()
                .ended(epoch, reason, Instant::now());
        }
        let used = Used(self.used.swap(0, Ordering::Relaxed));
        self.sessions
            .lock()
            .unwrap()
            .activity
            .push(Activity::Ended { reason, used });
        self.inner.session_ended(epoch, reason);
    }

    fn supports_apps(&self) -> bool {
        self.inner.supports_apps()
    }

    fn supports_wake_relay(&self) -> bool {
        self.wake_sender.is_some()
    }

    fn supports_curtain(&self) -> bool {
        self.inner.supports_curtain()
    }

    fn supports_input_only(&self) -> bool {
        self.inner.supports_input_only()
    }

    fn supports_microphone(&self) -> bool {
        self.inner.supports_microphone()
    }

    fn start_microphone(&self, viewer: &str) -> Result<(), String> {
        self.inner.start_microphone(viewer)
    }

    fn microphone(&self, pcm: &[f32]) {
        // Silence is not use: a muted microphone still sends it.
        if pcm.iter().any(|sample| sample.abs() > 1e-3) {
            self.note(Used::MICROPHONE);
        }
        self.inner.microphone(pcm);
    }

    fn stop_microphone(&self, viewer: &str) {
        self.inner.stop_microphone(viewer);
    }

    fn supports_cursor_metadata(&self) -> bool {
        self.inner.supports_cursor_metadata()
    }

    fn start_input_only(&self, epoch: u64, fingerprint: &str) -> Result<(), String> {
        self.require_sharing()?;
        if let Some(matches) = &self.own_viewer {
            if matches(fingerprint) {
                return Err(
                    "this computer's own viewer is not allowed to control it through KVM".into(),
                );
            }
            self.decide(false);
        } else {
            self.undecided.store(true, Ordering::Release);
        }
        self.starting(fingerprint, None);
        self.inner.start_input_only(epoch, fingerprint)
    }

    fn input_only(&self, epoch: u64, event: InputEvent) {
        if self.admit(&event) {
            self.inner.input_only(epoch, event);
        }
    }

    fn stop_input_only(&self, epoch: u64) {
        self.inner.stop_input_only(epoch);
    }
    fn send_wake(&self, targets: &[WakeTarget]) -> Result<bool, String> {
        match self.wake_sender {
            Some(sender) => sender(targets),
            None => Ok(false),
        }
    }

    fn app_details(&self) -> Vec<AppDetails> {
        self.inner.app_details()
    }

    fn app_artwork(&self, app: &AppDetails) -> Option<Vec<u8>> {
        self.inner.app_artwork(app)
    }

    fn app_capture_limits(&self, app: &AppDetails) -> Option<(u32, u32)> {
        self.inner.app_capture_limits(app)
    }

    fn app_capture_supports_color(
        &self,
        app: &AppDetails,
        color: streetlight_proto::control::ColorSpace,
    ) -> bool {
        self.inner.app_capture_supports_color(app, color)
    }

    fn capture_path(&self) -> Option<&'static str> {
        self.inner.capture_path()
    }

    fn start_app(
        &self,
        epoch: u64,
        format: &StreamFormat,
        app: &AppDetails,
        allowed: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.require_sharing()?;
        self.undecided.store(true, Ordering::Release);
        self.starting(&format.viewer, Some(format));
        self.inner.start_app(epoch, format, app, allowed)?;
        self.note(Used::APPS);
        Ok(())
    }

    fn input(&self, epoch: u64, event: InputEvent) {
        if self.admit(&event) {
            self.inner.input(epoch, event);
        }
    }

    fn supports_text(&self) -> bool {
        self.inner.supports_text()
    }

    fn accepts_gamepads(&self) -> bool {
        self.inner.accepts_gamepads()
    }

    fn audio_channels(&self) -> u8 {
        self.inner.audio_channels()
    }

    fn virtual_display_limit(&self) -> Option<(u32, u32)> {
        self.inner.virtual_display_limit()
    }

    fn supports_h264_444(&self) -> bool {
        self.inner.supports_h264_444()
    }

    fn supports_dragged_file(&self) -> bool {
        self.inner.supports_dragged_file()
    }

    fn take_dragged_file(&self, epoch: u64) -> Option<std::path::PathBuf> {
        if self.sharing_paused.load(Ordering::Acquire)
            || self.blocked.load(Ordering::Acquire)
            || self.undecided.load(Ordering::Acquire)
        {
            return None;
        }
        self.inner.take_dragged_file(epoch)
    }

    fn clipboard_available(&self) -> bool {
        self.clipboard
            .unwrap_or_else(|| self.inner.clipboard_available())
    }

    fn rich_clipboard_available(&self) -> bool {
        self.clipboard
            .unwrap_or_else(|| self.inner.rich_clipboard_available())
    }

    fn clipboard(&self, epoch: u64, action: ClipboardAction) -> ClipboardReply {
        let writing = action.is_write();
        let reply = self.exchange_clipboard(epoch, action);
        match reply {
            ClipboardReply::Text(Some(_)) | ClipboardReply::Content(Some(_)) => {
                self.note(Used::CLIPBOARD_READ);
            }
            ClipboardReply::Written if writing => self.note(Used::CLIPBOARD_WRITE),
            _ => {}
        }
        reply
    }
}

impl Guard {
    fn exchange_clipboard(&self, epoch: u64, action: ClipboardAction) -> ClipboardReply {
        let Some(enabled) = self.clipboard else {
            return self.inner.clipboard(epoch, action);
        };
        if !enabled {
            return ClipboardReply::Unavailable;
        }
        let writing = action.is_write();
        xv_clipboard::exchange(action, || {
            #[cfg(windows)]
            if !crate::platform::user_desktop() {
                return false;
            }
            !self.blocked.load(Ordering::Acquire)
                && !self.undecided.load(Ordering::Acquire)
                && self
                    .service
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                    .is_some_and(|service| service.clipboard_allowed(epoch, writing))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakePlatform;

    #[test]
    fn holds_input_until_decided_and_drops_it_for_this_machine() {
        let fake = Arc::new(FakePlatform::default());
        let guard = Guard::new(fake.clone());
        let format = StreamFormat {
            width: 64,
            height: 64,
            fps: 30,
            codec: streetlight_proto::control::Codec::H264,
            color: streetlight_proto::control::ColorSpace::Sdr709,
            hdr_metadata: None,
            hardware_required: false,
            audio: false,
            audio_channels: 0,
            displays: Vec::new(),
            layout: None,
            curtain: None,
            cursor_metadata: false,
            viewer: String::new(),
        };
        guard.start(1, &format).unwrap();
        let key = InputEvent::Key {
            code: 30,
            down: true,
        };
        guard.input(1, key.clone());
        assert!(guard.since_input().is_none(), "undecided: dropped");
        guard.decide(true);
        guard.input(1, key.clone());
        assert!(guard.since_input().is_none(), "own viewer: dropped");
        guard.decide(false);
        guard.input(1, key);
        assert!(guard.since_input().unwrap() < Duration::from_secs(1));
        assert_eq!(fake.input().len(), 1);

        assert!(guard.used().has(Used::CONTROL) && !guard.used().has(Used::GAMEPAD));
        guard.session_ready(1, "127.0.0.1:9".parse().unwrap());
        guard.session_ended(1, SessionEnd::Disconnected);
        assert!(matches!(
            guard.take_activity().as_slice(),
            [
                Activity::Started { .. },
                Activity::Ended {
                    used: Used::CONTROL,
                    ..
                }
            ]
        ));
        assert_eq!(guard.used(), Used::default());
    }
}
