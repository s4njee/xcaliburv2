//! Input loop protection (BL-108), wrapped around any backend.
//!
//! The server drops input while the viewer is this machine's own xv viewer: its pointer would
//! chase itself. It also notes when it last injected input, so a viewer on this machine can hold
//! its own input back while someone else is driving this desktop. That is what breaks the loop
//! when two machines control each other through windows on both screens.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use streetlight_host_core::desktop::{DesktopPlatform, StreamFormat};
use streetlight_proto::control::{ClipboardAction, ClipboardReply, InputEvent};

pub struct Guard {
    inner: Arc<dyn DesktopPlatform>,
    /// Input is dropped: the viewer is this machine.
    blocked: AtomicBool,
    /// A session started and nobody has said yet whether its viewer is this machine.
    undecided: AtomicBool,
    started: Instant,
    /// Milliseconds after `started` of the last event passed on, plus one; 0 for never.
    last_input: AtomicU64,
}

impl Guard {
    pub fn new(inner: Arc<dyn DesktopPlatform>) -> Self {
        Self {
            inner,
            blocked: AtomicBool::new(false),
            undecided: AtomicBool::new(false),
            started: Instant::now(),
            last_input: AtomicU64::new(0),
        }
    }

    /// Says whether the current session's viewer is this machine; until then its input waits.
    pub fn decide(&self, own_viewer: bool) {
        self.blocked.store(own_viewer, Ordering::Release);
        self.undecided.store(false, Ordering::Release);
    }

    pub fn blocked(&self) -> bool {
        self.blocked.load(Ordering::Acquire)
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
        self.undecided.store(true, Ordering::Release);
        self.inner.start(epoch, format)
    }

    fn stop(&self, epoch: u64) {
        self.inner.stop(epoch)
    }

    fn input(&self, epoch: u64, event: InputEvent) {
        if self.blocked.load(Ordering::Acquire) || self.undecided.load(Ordering::Acquire) {
            return;
        }
        self.last_input.store(
            self.started.elapsed().as_millis() as u64 + 1,
            Ordering::Relaxed,
        );
        self.inner.input(epoch, event)
    }

    fn clipboard_available(&self) -> bool {
        self.inner.clipboard_available()
    }

    fn clipboard(&self, epoch: u64, action: ClipboardAction) -> ClipboardReply {
        self.inner.clipboard(epoch, action)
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
            audio: false,
            displays: Vec::new(),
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
    }
}
