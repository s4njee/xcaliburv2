//! Linux: KWin capture on KDE, the XDG portals elsewhere, VA-API or x264 encode, libei or uinput
//! input (E5).
//!
//! With the `streetlight-linux` feature this is Streetlight's KDE path (XV-501): KWin's
//! `zkde_screencast` mirrors one output into PipeWire as DMA-BUF, VA-API scales and encodes it,
//! uinput injects keyboard and mouse mapped onto that output, and PipeWire's default-sink monitor
//! is the audio (XV-504). The portal path (GNOME, wlroots) and x264 fallback are XV-502/XV-503.

pub const NAME: &str = if cfg!(feature = "streetlight-linux") {
    "linux kde (kwin, va-api)"
} else {
    "linux"
};

#[cfg(feature = "streetlight-linux")]
pub use kde::Kde;

#[cfg(feature = "streetlight-linux")]
mod kde {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::time::Duration;

    use anyhow::{Context, Result};
    use streetlight_host::audio::AudioCapture;
    use streetlight_host::capture::layout::{self, AbsMap};
    use streetlight_host::capture::virtual_output::{CursorMode, Source};
    use streetlight_host::encode::EncoderConfig;
    use streetlight_host::input::{Injector, OutputTarget};
    use streetlight_host::video::{VideoConfig, VideoPipeline};
    use streetlight_host_core::desktop::{DesktopPlatform, Service, StreamFormat};
    use streetlight_proto::control::{ColorSpace, InputEvent};

    use crate::held::Held;

    /// One mirrored KDE output.
    pub struct Kde {
        output: String,
        map: AbsMap,
        /// The output's size in pixels.
        pub size: (u32, u32),
        render_node: String,
        service: OnceLock<Weak<Service>>,
        session: Mutex<Option<Session>>,
        input: Mutex<Input>,
    }

    struct Session {
        epoch: u64,
        video: Arc<VideoPipeline>,
        _audio: Option<AudioCapture>,
        running: Arc<AtomicBool>,
        controls: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Session {
        fn drop(&mut self) {
            self.running.store(false, Ordering::Relaxed);
            if let Some(t) = self.controls.take() {
                let _ = t.join();
            }
        }
    }

    #[derive(Default)]
    struct Input {
        injector: Option<Injector>,
        /// Why there is no injector, once it failed.
        failed: Option<String>,
        held: Held,
    }

    impl Kde {
        /// Finds the output to mirror (the first named one, as Streetlight does) and checks that
        /// KWin and the encoder are there. `render_node` is the VA-API device.
        pub fn probe(render_node: &str) -> Result<Self> {
            std::env::var_os("WAYLAND_DISPLAY").context("no Wayland session here (WAYLAND_DISPLAY is not set); run `xv server` inside the KDE session")?;
            let (output, map) = layout::mirror_target()
                .context("cannot list KWin's outputs (is this KDE Plasma on Wayland?)")?;
            let inventory = layout::inventory().context("cannot read the output layout")?;
            let size = inventory
                .displays
                .iter()
                .find(|d| d.id == output)
                .map(|d| (d.pixel_width, d.pixel_height))
                .unwrap_or((map.output.w as u32, map.output.h as u32));
            anyhow::ensure!(
                std::path::Path::new(render_node).exists(),
                "no GPU render node at {render_node}"
            );
            Ok(Self {
                output,
                map,
                size: (size.0 & !1, size.1 & !1),
                render_node: render_node.into(),
                service: OnceLock::new(),
                session: Mutex::new(None),
                input: Mutex::new(Input::default()),
            })
        }

        pub fn output(&self) -> &str {
            &self.output
        }

        /// Whether uinput can be opened; the reason when not.
        pub fn input_check(&self) -> Result<(), String> {
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/uinput")
                .map(drop)
                .map_err(|e| format!("cannot open /dev/uinput ({e}); install Streetlight's 60-streetlight-uinput.rules or add yourself to the input group"))
        }

        /// Called once the service exists, so captures can deliver frames to it.
        pub fn attach(&self, service: &Arc<Service>) {
            let _ = self.service.set(Arc::downgrade(service));
        }

        fn service(&self) -> Option<Arc<Service>> {
            self.service.get().and_then(Weak::upgrade)
        }

        fn start_session(&self, epoch: u64, format: &StreamFormat) -> Result<Session> {
            let service = self.service().context("server is shutting down")?;
            let bitrate = service
                .video_controls(epoch)
                .map_or(20_000, |c| c.bitrate_kbps);
            let force_idr = Arc::new(AtomicBool::new(true));
            let cfg = VideoConfig {
                source: Source::Output {
                    name: Some(self.output.clone()),
                },
                cursor: CursorMode::Embedded,
                encoder: EncoderConfig {
                    codec: format.codec,
                    width: format.width,
                    height: format.height,
                    fps: format.fps,
                    bitrate_kbps: bitrate,
                    ten_bit: false,
                    hdr_metadata: None,
                    color: ColorSpace::Sdr709,
                    render_node: self.render_node.clone(),
                    rc_mode: "VBR".into(),
                },
                force_idr: force_idr.clone(),
            };
            let sink_service = Arc::downgrade(&service);
            let sink = move |f: streetlight_host::video::EncodedFrame| {
                if let Some(s) = sink_service.upgrade() {
                    s.video(epoch, f.data, f.keyframe, f.capture_us as u32);
                }
            };
            let video = Arc::new(
                VideoPipeline::start_desktop(cfg, self.size, sink)
                    .context("KWin capture or VA-API encode did not start")?,
            );

            let audio = if format.audio {
                let pcm_service = Arc::downgrade(&service);
                match AudioCapture::start_pcm(move |samples, _| {
                    if let Some(s) = pcm_service.upgrade() {
                        s.pcm(epoch, samples);
                    }
                }) {
                    Ok(a) => Some(a),
                    Err(e) => {
                        tracing::warn!("no audio: {e:#}");
                        None
                    }
                }
            } else {
                None
            };

            // Follow the service's bitrate and keyframe requests.
            let running = Arc::new(AtomicBool::new(true));
            let controls = {
                let (running, video, service) =
                    (running.clone(), video.clone(), Arc::downgrade(&service));
                std::thread::Builder::new()
                    .name("xv-controls".into())
                    .spawn(move || {
                        while running.load(Ordering::Relaxed) {
                            let Some(c) = service.upgrade().and_then(|s| s.video_controls(epoch))
                            else {
                                break;
                            };
                            video.set_bitrate(c.bitrate_kbps);
                            if c.keyframe {
                                video.request_idr();
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    })?
            };
            Ok(Session {
                epoch,
                video,
                _audio: audio,
                running,
                controls: Some(controls),
            })
        }

        fn release_input(&self) {
            let mut input = self.input.lock().unwrap();
            let Input { injector, held, .. } = &mut *input;
            if let Some(inj) = injector.as_mut() {
                for event in held.release_all() {
                    let _ = inj.inject(&event);
                }
            } else {
                held.release_all();
            }
        }
    }

    impl DesktopPlatform for Kde {
        fn start(&self, epoch: u64, format: &StreamFormat) -> Result<(), String> {
            self.release_input();
            let previous = self.session.lock().unwrap().take();
            drop(previous);
            let session = self
                .start_session(epoch, format)
                .map_err(|e| format!("{e:#}"))?;
            tracing::info!(epoch, output = %self.output, ?format, "capture started");
            *self.session.lock().unwrap() = Some(session);
            Ok(())
        }

        fn stop(&self, epoch: u64) {
            let session = {
                let mut s = self.session.lock().unwrap();
                if s.as_ref().is_some_and(|s| s.epoch == epoch) {
                    s.take()
                } else {
                    None
                }
            };
            if let Some(session) = session {
                drop(session);
                self.release_input();
                tracing::info!(epoch, "capture stopped");
            }
        }

        fn input(&self, epoch: u64, event: InputEvent) {
            if !self
                .session
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|s| s.epoch == epoch && s.video.alive.load(Ordering::Relaxed))
            {
                return;
            }
            let mut input = self.input.lock().unwrap();
            if input.injector.is_none() && input.failed.is_none() {
                let target = Arc::new(Mutex::new(OutputTarget {
                    name: self.output.clone(),
                    map: Some(self.map),
                    mirrored: true,
                    ..Default::default()
                }));
                match Injector::new(target) {
                    Ok(i) => input.injector = Some(i),
                    Err(e) => {
                        tracing::error!("input disabled: {e:#}");
                        input.failed = Some(format!("{e:#}"));
                    }
                }
            }
            let Input { injector, held, .. } = &mut *input;
            if let Some(inj) = injector.as_mut() {
                held.record(&event);
                if let Err(e) = inj.inject(&event) {
                    tracing::warn!("input: {e:#}");
                }
            }
        }
    }

    impl Drop for Kde {
        fn drop(&mut self) {
            self.session.lock().unwrap().take();
            self.release_input();
        }
    }
}
