//! Windows desktop capture, FFmpeg hardware encoders and SendInput (E7).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use streetlight_host_core::desktop::{DesktopPlatform, Service, StreamFormat};
use streetlight_proto::control::{AppDetails, Codec, DisplayInfo, InputEvent};
use streetlight_proto::media::FrameOrigin;
use streetlight_proto::video_caps::VideoProfile;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Dxgi::DXGI_ERROR_ACCESS_LOST;
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTSActive, WTSConnectState,
    WTSFreeMemory, WTSQuerySessionInformationW,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
    OpenInputDesktop, UOI_NAME,
};
use windows::core::PWSTR;

use crate::held::Held;

#[path = "windows/audio.rs"]
mod audio;
#[path = "windows/capture.rs"]
mod capture;
#[path = "windows/encoder.rs"]
mod encoder;
#[path = "windows/firewall.rs"]
mod firewall;
#[path = "windows/gamepad.rs"]
mod gamepad;
#[path = "windows/hdr.rs"]
mod hdr;
#[path = "windows/input.rs"]
mod input;
#[path = "windows/privilege.rs"]
mod privilege;
#[path = "windows/window.rs"]
mod window;
use window::Window;

pub const NAME: &str = "windows (DXGI, FFmpeg)";

pub use capture::displays;
pub use encoder::EncoderChoice;
pub use firewall::allow_private_networks;
pub use gamepad::{gamepad_driver, install_gamepad_driver};
pub use privilege::{
    blocked_foreground_window, current_input_integrity, is_elevated, relaunch_elevated,
};

pub fn probe_encoder() -> Result<(String, Vec<VideoProfile>)> {
    let selection = encoder::Selection::probe(EncoderChoice::Auto)?;
    Ok((selection.summary(), selection.hardware_profiles()))
}

const RETRY: Duration = Duration::from_millis(250);
const REFRESH: Duration = Duration::from_secs(1);
const RATE_CHANGE_GAP: Duration = Duration::from_secs(1);

pub struct Windows {
    pub displays: Vec<DisplayInfo>,
    window: Option<Window>,
    pub input_integrity: Option<u32>,
    gamepads_available: bool,
    encoders: Arc<encoder::Selection>,
    service: OnceLock<Weak<Service>>,
    session: Mutex<Option<Session>>,
    input: Arc<Mutex<DesktopInput>>,
}

#[derive(Default)]
struct DesktopInput {
    input_only: Option<u64>,
    region: Option<capture::Region>,
    held: Held,
    gamepads: Option<gamepad::Gamepads>,
    last_blocked_check: Option<Instant>,
    last_blocked_window: Option<String>,
}

impl DesktopInput {
    fn pause(&mut self) {
        self.region = None;
        if !self.held.is_empty() && user_desktop() {
            input::release(&mut self.held);
        }
    }

    fn suspend(&mut self) {
        self.pause();
        if let Some(pads) = &mut self.gamepads {
            pads.clear();
        }
    }
}

impl Windows {
    pub fn probe(encoder: EncoderChoice) -> Result<Self> {
        require_user_desktop()?;
        let displays = displays()?
            .into_iter()
            .map(|display| display.info)
            .collect::<Vec<_>>();
        ensure!(
            !displays.is_empty(),
            "DXGI found no display attached to the desktop"
        );
        let gamepads = gamepad::Gamepads::connect()
            .inspect_err(|error| tracing::debug!(%error, "ViGEmBus is unavailable"))
            .ok();
        Ok(Self {
            displays,
            window: None,
            input_integrity: current_input_integrity().ok(),
            gamepads_available: gamepads.is_some(),
            encoders: Arc::new(encoder::Selection::probe(encoder)?),
            service: OnceLock::new(),
            session: Mutex::new(None),
            input: Arc::new(Mutex::new(DesktopInput {
                gamepads,
                ..Default::default()
            })),
        })
    }

    pub fn hardware_encode_profiles(&self) -> Vec<VideoProfile> {
        self.encoders.hardware_profiles()
    }

    pub fn with_window(mut self, query: &str) -> Result<Self> {
        self.window = Some(Window::select(query)?);
        Ok(self)
    }

    pub fn window_info(&self) -> Result<Option<(&str, u32, u32)>> {
        self.window
            .as_ref()
            .map(|window| {
                let rect = window.region()?;
                Ok((
                    window.title.as_str(),
                    rect.width as u32 & !1,
                    rect.height as u32 & !1,
                ))
            })
            .transpose()
    }

    pub fn codecs(&self) -> Vec<Codec> {
        self.encoders.codecs()
    }

    pub fn encoder_name(&self) -> String {
        self.encoders.name()
    }

    pub fn last_blocked_window(&self) -> Option<String> {
        self.input.lock().unwrap().last_blocked_window.clone()
    }

    pub fn attach(&self, service: &Arc<Service>) {
        let _ = self.service.set(Arc::downgrade(service));
    }

    fn begin(
        &self,
        epoch: u64,
        format: &StreamFormat,
        window: Option<Window>,
    ) -> Result<(), String> {
        let mut active = self.session.lock().unwrap();
        drop(active.take());
        {
            let mut input = self.input.lock().unwrap();
            input.last_blocked_check = None;
            input.last_blocked_window = None;
        }
        let service = self
            .service
            .get()
            .cloned()
            .ok_or("Windows capture has no host service")?;
        *active = Some(
            Session::start(
                epoch,
                format.clone(),
                window,
                service,
                self.input.clone(),
                self.encoders.clone(),
            )
            .map_err(|error| format!("{error:#}"))?,
        );
        Ok(())
    }
}

impl DesktopPlatform for Windows {
    fn supports_input_only(&self) -> bool {
        self.window.is_none()
    }

    fn start_input_only(&self, epoch: u64, _fingerprint: &str) -> Result<(), String> {
        require_user_desktop().map_err(|error| format!("{error:#}"))?;
        let displays = displays().map_err(|error| format!("{error:#}"))?;
        let display = &displays
            .first()
            .ok_or("no interactive Windows display")?
            .info;
        let mut input = self.input.lock().unwrap();
        input.suspend();
        input.input_only = Some(epoch);
        input.region = Some(capture::Region {
            x: display.x,
            y: display.y,
            width: display.width as usize,
            height: display.height as usize,
        });
        Ok(())
    }

    fn input_only(&self, epoch: u64, event: InputEvent) {
        let mut input = self.input.lock().unwrap();
        if input.input_only == Some(epoch)
            && user_desktop()
            && let Some(region) = input.region
        {
            self::input::deliver(&mut input.held, region, event);
        }
    }

    fn stop_input_only(&self, epoch: u64) {
        let mut input = self.input.lock().unwrap();
        if input.input_only == Some(epoch) {
            input.input_only = None;
            input.suspend();
        }
    }

    fn supports_apps(&self) -> bool {
        self.window.is_none()
    }

    fn app_details(&self) -> Vec<AppDetails> {
        if self.window.is_none() {
            crate::steam::apps()
        } else {
            Vec::new()
        }
    }

    fn launch_app(&self, app: &AppDetails) -> Result<(), String> {
        require_user_desktop().map_err(|error| format!("{error:#}"))?;
        crate::steam::launch(app)
    }

    fn app_capture_limits(&self, _: &AppDetails) -> Option<(u32, u32)> {
        self.window.is_none().then_some((3840, 2160))
    }

    fn app_capture_supports_color(
        &self,
        _: &AppDetails,
        color: streetlight_proto::control::ColorSpace,
    ) -> bool {
        color != streetlight_proto::control::ColorSpace::Sdr601Full
    }

    fn start_app(
        &self,
        epoch: u64,
        format: &StreamFormat,
        app: &AppDetails,
        allowed: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        let prepare = || -> Result<Window> {
            ensure!(self.window.is_none(), "this server shares one window");
            let directories = crate::steam::installed_directories(app);
            ensure!(
                !directories.is_empty(),
                "cannot locate the installed files for {}",
                app.name
            );
            ensure!(allowed(), "this device is not allowed to launch apps");
            self.launch_app(app).map_err(anyhow::Error::msg)?;
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                ensure!(allowed(), "this device is not allowed to launch apps");
                let windows: Vec<_> = Window::list()?
                    .into_iter()
                    .filter(|window| {
                        window.image.canonicalize().is_ok_and(|image| {
                            directories
                                .iter()
                                .any(|directory| window::installed_in(&image, directory))
                        })
                    })
                    .collect();
                if windows.len() == 1 {
                    return Ok(windows.into_iter().next().unwrap());
                }
                let mut matches = windows
                    .iter()
                    .filter(|window| window.title.eq_ignore_ascii_case(&app.name));
                if let (Some(matching), None) = (matches.next(), matches.next()) {
                    return Ok(matching.clone());
                }
                thread::sleep(Duration::from_millis(200));
            }
            bail!(
                "could not identify one shareable window owned by {}",
                app.name
            );
        };
        let window = prepare().map_err(|error| format!("{error:#}"))?;
        self.begin(epoch, format, Some(window))
    }

    fn audio_channels(&self) -> u8 {
        audio::default_channels()
    }

    fn accepts_gamepads(&self) -> bool {
        self.gamepads_available
    }

    fn start(&self, epoch: u64, format: &StreamFormat) -> Result<(), String> {
        self.begin(epoch, format, self.window.clone())
    }

    fn stop(&self, epoch: u64) {
        let mut active = self.session.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|session| session.epoch == epoch)
        {
            drop(active.take());
        }
    }

    fn supports_text(&self) -> bool {
        true
    }

    fn input(&self, epoch: u64, event: InputEvent) {
        let active = self.session.lock().unwrap();
        let Some(active) = active.as_ref().filter(|session| session.epoch == epoch) else {
            return;
        };
        let mut input = self.input.lock().unwrap();
        if let InputEvent::GamepadDisconnected { id } = event {
            if let Some(pads) = &mut input.gamepads {
                pads.remove(id);
            }
            return;
        }
        if user_desktop() {
            if let Some(window) = &active.window {
                if !window.foreground() {
                    input.suspend();
                    return;
                }
                if !self::input::targets_window(window, input.region, &event) {
                    input.pause();
                    return;
                }
            }
            if let InputEvent::Gamepad(state) = event {
                if let Some(pads) = &mut input.gamepads {
                    pads.update(state);
                }
                return;
            }
            if let Some(region) = input.region
                && self::input::deliver(&mut input.held, region, event)
                && let Some(integrity) = self.input_integrity
                && input
                    .last_blocked_check
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(2))
            {
                input.last_blocked_check = Some(Instant::now());
                if let Ok(Some(window)) = blocked_foreground_window(integrity)
                    && input.last_blocked_window.as_ref() != Some(&window)
                {
                    tracing::warn!(
                        ?window,
                        "Windows blocked remote input to the elevated foreground window"
                    );
                    input.last_blocked_window = Some(window);
                }
            }
        } else {
            input.suspend();
        }
    }
}

struct Session {
    epoch: u64,
    window: Option<Window>,
    running: Arc<AtomicBool>,
    video: Option<JoinHandle<()>>,
    audio: Option<JoinHandle<()>>,
}

impl Session {
    fn start(
        epoch: u64,
        format: StreamFormat,
        window: Option<Window>,
        service: Weak<Service>,
        input: Arc<Mutex<DesktopInput>>,
        encoders: Arc<encoder::Selection>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let audio_channels = format.audio_channels;
        let running = Arc::new(AtomicBool::new(true));
        let keep_running = running.clone();
        let video_service = service.clone();
        let video_window = window.clone();
        let video = thread::Builder::new()
            .name("xv-dxgi".into())
            .spawn(move || {
                let mut ready = Some(tx);
                let result = stream(
                    epoch,
                    &format,
                    video_window.as_ref(),
                    &video_service,
                    &keep_running,
                    &input,
                    &encoders,
                    &mut ready,
                );
                encoders.set_current(&format, None);
                input.lock().unwrap().suspend();
                if let Some(ready) = ready {
                    let error = result.err().map_or_else(
                        || "Windows capture stopped before the first keyframe".into(),
                        |error| format!("{error:#}"),
                    );
                    let _ = ready.send(Err(error));
                } else if let Err(error) = result {
                    tracing::error!(epoch, error = %format!("{error:#}"), "Windows stream failed");
                    end_failed_session(epoch, &video_service, &keep_running);
                }
            })?;
        let mut session = Self {
            epoch,
            window,
            running,
            video: Some(video),
            audio: None,
        };
        rx.recv_timeout(Duration::from_secs(8))
            .context("Windows capture did not produce a keyframe in time")?
            .map_err(anyhow::Error::msg)?;
        if audio_channels != 0 {
            let running = session.running.clone();
            session.audio = Some(thread::Builder::new().name("xv-wasapi".into()).spawn(
                move || {
                    if let Err(error) = audio::stream(epoch, audio_channels, service, running) {
                        tracing::warn!(epoch, %error, "Windows loopback audio stopped");
                    }
                },
            )?);
        }
        Ok(session)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        for worker in [&self.video, &self.audio].into_iter().flatten() {
            worker.thread().unpark();
        }
        for worker in [self.video.take(), self.audio.take()].into_iter().flatten() {
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
    }
}

fn end_failed_session(epoch: u64, service: &Weak<Service>, running: &AtomicBool) {
    // The worker can fail just after signaling ready, before host-core has
    // published the new active session. Allow the Start reply to finish.
    let until = Instant::now() + Duration::from_secs(1);
    while running.load(Ordering::Acquire) && Instant::now() < until {
        let Some(service) = service.upgrade() else {
            break;
        };
        if service.disconnect_viewer_epoch(epoch, b"Windows capture or encoder failed") {
            break;
        }
        drop(service);
        thread::park_timeout(Duration::from_millis(20));
    }
}

fn stream(
    epoch: u64,
    format: &StreamFormat,
    window: Option<&Window>,
    service: &Weak<Service>,
    running: &AtomicBool,
    input: &Mutex<DesktopInput>,
    encoders: &encoder::Selection,
    ready: &mut Option<mpsc::SyncSender<Result<(), String>>>,
) -> Result<()> {
    let _apartment = capture::Apartment::enter().ok();
    let mut desktop = None;
    let mut codec: Option<encoder::Encoder> = None;
    let mut encoder_index = 0;
    let mut bitrate = 0u32;
    let mut last_rate_change = Instant::now();
    let mut keyframe = true;
    let mut last_submitted = Instant::now();
    let mut picture = None;
    let mut reported_error = false;
    while running.load(Ordering::Acquire) {
        let Some(service) = service.upgrade() else {
            break;
        };
        let Some(controls) = service.video_controls(epoch) else {
            break;
        };
        let period = Duration::from_secs_f64(1.0 / f64::from(controls.fps));
        keyframe |= controls.keyframe;
        if !user_desktop() {
            ensure!(
                window.is_none(),
                "the shared window is unavailable while the Windows desktop is locked"
            );
            ensure!(ready.is_none(), "the interactive Windows desktop is locked");
            input.lock().unwrap().suspend();
            desktop = None;
            codec = None;
            picture = None;
            drop(service);
            thread::park_timeout(RETRY);
            continue;
        }
        let rumble = input
            .lock()
            .unwrap()
            .gamepads
            .as_mut()
            .map_or_else(Vec::new, gamepad::Gamepads::poll);
        for (id, low, high, duration) in rumble {
            service.gamepad_rumble(epoch, id, low, high, duration);
        }
        if desktop.is_none() {
            let opened = match window {
                Some(window) => capture::Desktop::open_window(window, format.color),
                None => capture::Desktop::open(&format.displays, format.color),
            };
            match opened {
                Ok(capture) => {
                    desktop = Some(capture);
                    reported_error = false;
                }
                Err(error) if ready.is_some() || window.is_some() => return Err(error),
                Err(error) => {
                    if !reported_error {
                        tracing::warn!(epoch, error = %format!("{error:#}"), "waiting for the Windows display to return");
                        reported_error = true;
                    }
                    drop(service);
                    thread::park_timeout(RETRY);
                    continue;
                }
            }
        }
        let next = Instant::now() + period;
        let scene = desktop.as_mut().unwrap();
        if let Some(window) = window {
            let region = window.region()?;
            scene.move_window(region.x, region.y);
        }
        let changed = match scene.poll() {
            Ok(changed) => changed,
            Err(error) => {
                if window.is_some() {
                    return Err(error);
                }
                let access_lost = error
                    .downcast_ref::<windows::core::Error>()
                    .is_some_and(|error| error.code() == DXGI_ERROR_ACCESS_LOST);
                tracing::debug!(epoch, %error, "reopening Windows display capture");
                input.lock().unwrap().pause();
                desktop = None;
                codec = None;
                picture = None;
                drop(service);
                // DXGI invalidates duplication on a display mode or full-screen
                // transition. Try the new mode on the next frame. A failed
                // reopen uses the normal retry interval above.
                thread::park_timeout(if access_lost { period } else { RETRY });
                continue;
            }
        };
        if changed {
            picture = Some(streetlight_proto::now_us() as u32);
        }
        if let Some(time) = picture {
            let rate_delta = bitrate.abs_diff(controls.bitrate_kbps);
            let awaiting_keyframe = codec
                .as_ref()
                .is_some_and(encoder::Encoder::awaiting_keyframe);
            let change_rate = !awaiting_keyframe
                && rate_delta >= bitrate / 4
                && last_rate_change.elapsed() >= RATE_CHANGE_GAP;
            if codec.is_none() || change_rate {
                let (encoder, index) =
                    encoders.open(format, controls.bitrate_kbps, encoder_index)?;
                codec = Some(encoder);
                encoder_index = index;
                bitrate = controls.bitrate_kbps;
                last_rate_change = Instant::now();
                keyframe = true;
            }
            if changed || keyframe || awaiting_keyframe || last_submitted.elapsed() >= REFRESH {
                let stamp = encoder::Stamp {
                    time,
                    origin: if changed {
                        FrameOrigin::Capture
                    } else {
                        FrameOrigin::Refresh
                    },
                };
                let encoded =
                    codec
                        .as_mut()
                        .unwrap()
                        .send(scene, keyframe, stamp, |bytes, key, stamp| {
                            if !running.load(Ordering::Acquire) || !user_desktop() {
                                return;
                            }
                            service.video_with_origin(epoch, bytes, key, stamp.time, stamp.origin);
                            if key {
                                encoders.set_current(format, Some(encoder_index));
                                if let Some(ready) = ready.take() {
                                    let _ = ready.send(Ok(()));
                                }
                            }
                        });
                if let Err(error) = encoded {
                    tracing::warn!(epoch, %error, "falling back after Windows encoder failed");
                    codec = None;
                    encoder_index += 1;
                    continue;
                }
                keyframe = false;
                last_submitted = Instant::now();
                if !codec.as_ref().unwrap().awaiting_keyframe() {
                    let mut input = input.lock().unwrap();
                    if input.region.is_none() {
                        self::input::release(&mut input.held);
                    }
                    if input.region.is_none() || window.is_some() {
                        input.region = Some(scene.region);
                    }
                }
            }
        }
        drop(service);
        thread::park_timeout(next.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

fn require_user_desktop() -> Result<()> {
    let mut session = 0;
    // Session zero belongs to services. Do not capture or inject there.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session)? };
    ensure!(
        session != 0,
        "Session 0 cannot share a signed-in Windows desktop. Start xv server from the desktop."
    );
    ensure!(
        user_desktop(),
        "unlock the interactive Windows desktop before sharing it"
    );
    Ok(())
}

pub(crate) fn user_desktop() -> bool {
    // Query the input desktop's name with read-only access. Capture and input
    // workers run only while the user's Default desktop is active.
    unsafe {
        let Ok(desktop) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
        else {
            return false;
        };
        let mut name = [0u16; 128];
        let result = GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            None,
        );
        let _ = CloseDesktop(desktop);
        if !result.is_ok() || !wide_name(&name).eq_ignore_ascii_case("Default") {
            return false;
        }
        // On a disconnected session OpenInputDesktop can refer to the desktop
        // that *will* be active on reconnection. Check the session itself too.
        let mut state = PWSTR::null();
        let mut len = 0;
        if WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSConnectState,
            &mut state,
            &mut len,
        )
        .is_err()
        {
            return false;
        }
        if state.is_null() {
            return false;
        }
        let active = len as usize >= std::mem::size_of::<WTS_CONNECTSTATE_CLASS>()
            && state.0.cast::<WTS_CONNECTSTATE_CLASS>().read_unaligned() == WTSActive;
        WTSFreeMemory(state.0.cast());
        active
    }
}

fn wide_name(buffer: &[u16]) -> String {
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}
