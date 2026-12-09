//! A backend with no capture, for tests and `xv server --fake-capture`.
//!
//! It accepts every stream, logs the input it receives, and leaves the frames to the caller:
//! [`FakePlatform::frame`] makes a numbered placeholder access unit that no decoder can show.
//! The real test pattern (XV-401) needs an encoder and comes with E4.

use std::sync::Mutex;

use streetlight_host_core::desktop::{DesktopPlatform, StreamFormat};
use streetlight_proto::control::InputEvent;

#[derive(Default)]
pub struct FakePlatform {
    active: Mutex<Option<(u64, StreamFormat)>>,
    input: Mutex<Vec<(u64, InputEvent)>>,
}

impl FakePlatform {
    /// The epoch and format being "captured", if any.
    pub fn active(&self) -> Option<(u64, StreamFormat)> {
        self.active.lock().unwrap().clone()
    }

    /// The input received so far, oldest first (at most the last 1000 events).
    pub fn input(&self) -> Vec<(u64, InputEvent)> {
        self.input.lock().unwrap().clone()
    }

    /// Placeholder access unit number `n`.
    pub fn frame(n: u64) -> Vec<u8> {
        format!("xv fake frame {n}").into_bytes()
    }
}

impl DesktopPlatform for FakePlatform {
    fn start(&self, epoch: u64, format: &StreamFormat) -> Result<(), String> {
        tracing::info!(epoch, ?format, "fake capture started");
        *self.active.lock().unwrap() = Some((epoch, format.clone()));
        Ok(())
    }

    fn stop(&self, epoch: u64) {
        let mut active = self.active.lock().unwrap();
        if active.as_ref().is_some_and(|(e, _)| *e == epoch) {
            *active = None;
            tracing::info!(epoch, "fake capture stopped");
        }
    }

    fn input(&self, epoch: u64, event: InputEvent) {
        tracing::info!(target: "xv::input", ?event, "input");
        let mut input = self.input.lock().unwrap();
        if input.len() == 1000 {
            input.remove(0);
        }
        input.push((epoch, event));
    }
}
