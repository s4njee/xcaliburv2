//! A backend with no capture, for tests and `xv server --fake-capture`.
//!
//! It accepts every stream, logs the input it receives, and leaves the frames to the caller:
//! [`FakePlatform::frame`] is one plain blue H.264 keyframe, the same every time.
//! The real test pattern (XV-401) needs an encoder and comes with E4.

use std::sync::Mutex;

use streetlight_host_core::desktop::{DesktopPlatform, StreamFormat};
use streetlight_proto::control::InputEvent;

#[derive(Default)]
pub struct FakePlatform {
    active: Mutex<Option<(u64, StreamFormat)>>,
    input_only: Mutex<Option<u64>>,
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

    /// The access unit to send for every frame: 128 by 72 pixels, whatever the stream's size.
    pub fn frame() -> Vec<u8> {
        include_bytes!("../fixtures/frame.h264").to_vec()
    }
}

impl DesktopPlatform for FakePlatform {
    fn supports_apps(&self) -> bool {
        true
    }

    fn app_details(&self) -> Vec<streetlight_proto::control::AppDetails> {
        vec![streetlight_proto::control::AppDetails {
            id: "fixture-game".into(),
            name: "Fixture Game".into(),
            launch_uri: None,
            artwork_url: None,
        }]
    }

    fn app_artwork(&self, app: &streetlight_proto::control::AppDetails) -> Option<Vec<u8>> {
        (app.id == "fixture-game").then(|| include_bytes!("../fixtures/game-cover.png").to_vec())
    }

    fn launch_app(&self, app: &streetlight_proto::control::AppDetails) -> Result<(), String> {
        if app.id == "fixture-game" {
            Ok(())
        } else {
            Err("unknown fixture game".into())
        }
    }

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

    fn accepts_gamepads(&self) -> bool {
        true
    }

    fn supports_input_only(&self) -> bool {
        true
    }

    fn supports_microphone(&self) -> bool {
        true
    }

    fn start_microphone(&self, viewer: &str) -> Result<(), String> {
        tracing::info!(viewer, "fake microphone on");
        Ok(())
    }

    fn start_input_only(&self, epoch: u64, _fingerprint: &str) -> Result<(), String> {
        *self.input_only.lock().unwrap() = Some(epoch);
        Ok(())
    }

    fn input_only(&self, epoch: u64, event: InputEvent) {
        if *self.input_only.lock().unwrap() == Some(epoch) {
            DesktopPlatform::input(self, epoch, event);
        }
    }

    fn stop_input_only(&self, epoch: u64) {
        let mut active = self.input_only.lock().unwrap();
        if *active == Some(epoch) {
            *active = None;
        }
    }
}
