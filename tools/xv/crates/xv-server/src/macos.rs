//! macOS: ScreenCaptureKit capture and audio, VideoToolbox encode, CGEvent input (E6).
//!
//! A port of Streetlight's Swift host (`clients/macos/Sources/HostCapture.swift` and
//! `MacHostInput.swift`) to Rust through the `objc2` framework crates:
//! - ScreenCaptureKit captures the main display as NV12 (BT.709, video range), scaled by the
//!   window server to the stream's size, with the cursor drawn in, plus 48 kHz stereo audio of
//!   everything but xv itself (XV-601, XV-604).
//! - VideoToolbox encodes H.264 and HEVC in real time without B-frames. Output is converted to
//!   Annex B with parameter sets on keyframes, as host-core expects.
//! - ScreenCaptureKit only delivers frames when the screen changes. Once the screen has been still
//!   for 500 ms, the last picture is encoded again a few times, each P-frame refining the one before,
//!   and then nothing is sent until the screen changes or a keyframe is requested (BL-109).
//!   Keyframes come only on request, as on Linux.
//! - Input is posted with CGEvent into the login session, mapped onto the shared display in
//!   points (XV-603).
//!
//! Screen Recording and Accessibility are separate grants (XV-602): without Screen Recording the
//! server cannot start; without Accessibility it serves view only.

pub const NAME: &str = "macos (screencapturekit, videotoolbox)";

pub use mac::{Grant, Mac, grants, hardware_encode_profiles, input_allowed};

mod mac {
    use std::collections::BTreeSet;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr::{self, NonNull};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};
    use block2::RcBlock;
    use dispatch2::DispatchQueue;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL};
    use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
    use objc2_core_foundation::{
        CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect,
    };
    use objc2_core_graphics::{
        CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGEvent, CGEventField,
        CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType,
        CGMainDisplayID, CGMouseButton, CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess,
        CGRequestPostEventAccess, CGRequestScreenCaptureAccess, CGScrollEventUnit,
        kCGColorSpaceITUR_709,
    };
    use objc2_core_media::{
        CMBlockBuffer, CMClock, CMFormatDescription, CMSampleBuffer, CMTime,
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
        CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
        kCMFormatDescriptionColorPrimaries_ITU_R_709_2,
        kCMFormatDescriptionTransferFunction_ITU_R_709_2,
        kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2, kCMSampleAttachmentKey_NotSync,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, kCMTimeInvalid,
        kCMVideoCodecType_H264 as H264_FOURCC, kCMVideoCodecType_HEVC as HEVC_FOURCC,
    };
    use objc2_core_video::CVImageBuffer;
    use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSURL};
    use objc2_screen_capture_kit::{
        SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
        SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType, SCWindow,
    };
    use objc2_video_toolbox::{
        VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty,
        kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AllowOpenGOP,
        kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ColorPrimaries,
        kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxFrameDelayCount,
        kVTCompressionPropertyKey_MaxKeyFrameInterval,
        kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
        kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
        kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
        kVTEncodeFrameOptionKey_ForceKeyFrame, kVTProfileLevel_H264_Main_AutoLevel,
        kVTProfileLevel_HEVC_Main_AutoLevel,
        kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
        kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
    };
    use streetlight_host_core::desktop::{DesktopPlatform, Service, StreamFormat};
    use streetlight_proto::control::{Codec, InputEvent, MouseButton};
    use streetlight_proto::video_caps::VideoProfile;

    pub fn hardware_encode_profiles() -> Vec<VideoProfile> {
        [VideoProfile::H264Main, VideoProfile::HevcMain]
            .into_iter()
            .filter(|profile| {
                let format = StreamFormat {
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    codec: profile.codec(),
                    color: streetlight_proto::control::ColorSpace::Sdr709,
                    hdr_metadata: None,
            hardware_required: true,
                    audio: false,
                    audio_channels: 0,
                    displays: Vec::new(),
                    layout: None,
                    curtain: None,
                    cursor_metadata: false,
                    viewer: String::new(),
                };
                match Encoder::create(&format, ptr::null_mut()) {
                    Ok(session) => {
                        // The probe submits no frames or callback context.
                        unsafe { session.invalidate() };
                        true
                    }
                    Err(error) => {
                        tracing::debug!(codec = profile.name(), %error, "VideoToolbox hardware encode probe failed");
                        false
                    }
                }
            })
            .collect()
    }

    /// '420v': NV12, video range.
    const NV12_VIDEO_RANGE: u32 = 0x3432_3076;
    /// Encode the last picture again after this long without a new one.
    /// A still screen is refined this long after it last changed…
    const SETTLE: Duration = Duration::from_millis(500);
    /// …with this many re-encodes of the same picture, this far apart, and then left alone.
    const REFINE_FRAMES: u32 = 3;
    const REFINE_GAP: Duration = Duration::from_millis(60);
    /// Marks events xv posted, as Streetlight's host does.
    const EVENT_MARKER: i64 = 0x5354_4c54_484f_5354;

    unsafe extern "C" {
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFNumberGetValue(number: *const c_void, kind: isize, out: *mut c_void) -> bool;
        fn CFBooleanGetValue(boolean: *const c_void) -> bool;
        fn CFRelease(cf: *const c_void);
    }
    /// kCFNumberSInt64Type.
    const CF_NUMBER_I64: isize = 4;

    /// The main display, shared whole.
    /// A macOS privacy permission xv uses, as System Settings names it (BL-106).
    #[derive(Debug, Clone)]
    pub struct Grant {
        pub name: &'static str,
        /// What it is for.
        pub why: &'static str,
        /// Opens the right System Settings pane with `open`.
        pub pane: &'static str,
        /// For this process, which macOS attributes to the app that started it: the terminal,
        /// or xv.app.
        pub granted: bool,
    }

    /// Screen Recording and Accessibility, checked without asking.
    pub fn grants() -> Vec<Grant> {
        vec![
            Grant {
                name: "Screen & System Audio Recording",
                why: "to share the screen and its sound",
                pane: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                granted: CGPreflightScreenCaptureAccess(),
            },
            Grant {
                name: "Accessibility",
                why: "to let viewers control the keyboard and mouse",
                pane: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                granted: CGPreflightPostEventAccess(),
            },
        ]
    }

    /// Whether xv may post input now, without asking. Accessibility applies at once, so a server
    /// can turn control on when it appears; Screen Recording needs the process to start again.
    pub fn input_allowed() -> bool {
        CGPreflightPostEventAccess()
    }

    pub struct Mac {
        display: u32,
        /// The display in global points, top-left origin, for input.
        bounds: CGRect,
        /// The display's size in pixels.
        pub size: (u32, u32),
        window: Option<Window>,
        service: OnceLock<Weak<Service>>,
        session: Mutex<Option<Session>>,
        input: Mutex<Input>,
    }

    struct Window {
        id: u32,
        pid: i32,
        title: String,
    }

    impl Window {
        fn from(window: &SCWindow) -> Option<Self> {
            if unsafe { !window.isOnScreen() || window.windowLayer() != 0 } {
                return None;
            }
            let owner = unsafe { window.owningApplication() }?;
            let bundle = unsafe { owner.bundleIdentifier() }
                .to_string()
                .to_ascii_lowercase();
            if bundle.is_empty()
                || matches!(
                    bundle.as_str(),
                    "com.apple.dock"
                        | "com.apple.systemuiserver"
                        | "com.apple.controlcenter"
                        | "com.apple.notificationcenterui"
                        | "com.apple.windowmanager"
                        | "com.apple.loginwindow"
                        | "com.apple.screensaver.engine"
                )
            {
                return None;
            }
            let app = unsafe { owner.applicationName() }.to_string();
            let title = unsafe { window.title() }
                .map(|title| title.to_string())
                .filter(|title| !title.is_empty())
                .unwrap_or(app);
            Some(Self {
                id: unsafe { window.windowID() },
                pid: unsafe { owner.processID() },
                title,
            })
        }
    }

    impl Mac {
        /// Finds the main display and checks the Screen Recording grant, asking for it when
        /// missing (the prompt appears on the Mac's screen).
        pub fn probe() -> Result<Self> {
            let display = CGMainDisplayID();
            let bounds = CGDisplayBounds(display);
            let mode = CGDisplayCopyDisplayMode(display);
            let (w, h) = (
                CGDisplayMode::pixel_width(mode.as_deref()),
                CGDisplayMode::pixel_height(mode.as_deref()),
            );
            anyhow::ensure!(w > 0 && h > 0, "cannot read the main display's size");
            if !CGPreflightScreenCaptureAccess() {
                // Ask for both at once, so one visit to System Settings is enough.
                CGRequestScreenCaptureAccess();
                if !CGPreflightPostEventAccess() {
                    CGRequestPostEventAccess();
                }
                bail!(
                    "xv needs Screen Recording permission. Allow it in System Settings > Privacy & \
                     Security > Screen & System Audio Recording (for the terminal app, or xv.app \
                     when run as a service), then start `xv server` again"
                );
            }
            Ok(Self {
                display,
                bounds,
                size: ((w as u32) & !1, (h as u32) & !1),
                window: None,
                service: OnceLock::new(),
                session: Mutex::new(None),
                input: Mutex::new(Input::default()),
            })
        }

        pub fn display_id(&self) -> u32 {
            self.display
        }

        pub fn window_title(&self) -> Option<&str> {
            self.window.as_ref().map(|window| window.title.as_str())
        }

        pub fn with_window(mut self, query: &str) -> Result<Self> {
            let content = shareable_content()?;
            let candidates: Vec<_> = unsafe { content.0.windows() }
                .iter()
                .filter_map(|window| {
                    let selected = Window::from(&window)?;
                    let size = unsafe { window.frame() }.size;
                    (size.width >= 32.0 && size.height >= 32.0).then(|| {
                        (
                            selected.id.to_string(),
                            selected,
                            (size.width as u32 & !1, size.height as u32 & !1),
                        )
                    })
                })
                .collect();
            let index = crate::window::select(
                candidates
                    .iter()
                    .enumerate()
                    .map(|(index, (id, window, _))| (id.as_str(), window.title.as_str(), index)),
                query,
            )?;
            let (_, selected, size) = candidates.into_iter().nth(index).unwrap();
            self.size = size;
            self.window = Some(selected);
            Ok(self)
        }

        /// Whether xv may post input; asks for Accessibility when not (view only until then).
        /// See [`input_allowed`] to check again without asking.
        pub fn input_check(&self) -> Result<(), String> {
            if CGPreflightPostEventAccess() {
                return Ok(());
            }
            CGRequestPostEventAccess();
            Err(
                "macOS has not allowed xv to control this Mac. Allow it in System Settings > \
                 Privacy & Security > Accessibility, then start `xv server` again"
                    .into(),
            )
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
            let shared = Arc::new(Shared {
                epoch,
                window_capture: self.window.is_some(),
                native_fps: format.fps,
                service: Arc::downgrade(&service),
                running: AtomicBool::new(true),
                enc: Mutex::new(Encoder::default()),
            });
            let vt = Encoder::create(format, Arc::as_ptr(&shared) as *mut c_void)?;
            shared.enc.lock().unwrap().session = Some(vt);

            let content = shareable_content()?;
            let filter = if let Some(selected) = &self.window {
                let window = unsafe { content.0.windows() }
                    .iter()
                    .find(|window| {
                        Window::from(window)
                            .is_some_and(|item| (item.id, item.pid) == (selected.id, selected.pid))
                    })
                    .context("the shared application window is unavailable")?;
                unsafe {
                    SCContentFilter::initWithDesktopIndependentWindow(
                        SCContentFilter::alloc(),
                        &window,
                    )
                }
            } else {
                let display: Retained<SCDisplay> = unsafe { content.0.displays() }
                    .iter()
                    .find(|d| unsafe { d.displayID() } == self.display)
                    .context(
                        "the main display is not offered for capture (is the screen locked?)",
                    )?;
                unsafe {
                    SCContentFilter::initWithDisplay_excludingWindows(
                        SCContentFilter::alloc(),
                        &display,
                        &NSArray::new(),
                    )
                }
            };
            let config = unsafe { SCStreamConfiguration::new() };
            unsafe {
                config.setWidth(format.width as usize);
                config.setHeight(format.height as usize);
                config.setPixelFormat(NV12_VIDEO_RANGE);
                config.setColorMatrix(kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2);
                config.setColorSpaceName(kCGColorSpaceITUR_709);
                config.setMinimumFrameInterval(CMTime::new(1, format.fps.max(1) as i32));
                config.setQueueDepth(3);
                config.setShowsCursor(self.window.is_none());
                if self.window.is_some()
                    && config.respondsToSelector(objc2::sel!(setIncludeChildWindows:))
                {
                    config.setIncludeChildWindows(false);
                }
                config.setCapturesAudio(format.audio);
                config.setSampleRate(48_000);
                config.setChannelCount(2);
                config.setExcludesCurrentProcessAudio(true);
            }
            let output = Output::new(shared.clone());
            let stream = unsafe {
                SCStream::initWithFilter_configuration_delegate(
                    SCStream::alloc(),
                    &filter,
                    &config,
                    Some(ProtocolObject::from_ref(&*output)),
                )
            };
            let video_queue = DispatchQueue::new("dev.xv.capture.video", None);
            let audio_queue = DispatchQueue::new("dev.xv.capture.audio", None);
            unsafe {
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*output),
                        SCStreamOutputType::Screen,
                        Some(&video_queue),
                    )
                    .map_err(|e| anyhow::anyhow!("adding the video output: {}", describe(&e)))?;
                if format.audio {
                    stream
                        .addStreamOutput_type_sampleHandlerQueue_error(
                            ProtocolObject::from_ref(&*output),
                            SCStreamOutputType::Audio,
                            Some(&audio_queue),
                        )
                        .map_err(|e| {
                            anyhow::anyhow!("adding the audio output: {}", describe(&e))
                        })?;
                }
            }
            wait_for(|done| unsafe { stream.startCaptureWithCompletionHandler(Some(done)) })
                .context("ScreenCaptureKit did not start")?;

            let ticker = {
                let shared = shared.clone();
                std::thread::Builder::new()
                    .name("xv-refresh".into())
                    .spawn(move || {
                        while shared.running.load(Ordering::Relaxed) {
                            shared.refresh();
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    })?
            };
            Ok(Session {
                epoch,
                stream,
                _output: output,
                shared,
                ticker: Some(ticker),
            })
        }
    }

    impl DesktopPlatform for Mac {
        fn supports_input_only(&self) -> bool {
            self.window.is_none()
        }

        fn start_input_only(&self, epoch: u64, _fingerprint: &str) -> Result<(), String> {
            if !CGPreflightPostEventAccess() {
                return Err("Accessibility permission is required to control this Mac".into());
            }
            let mut input = self.input.lock().unwrap();
            input.release_all();
            input.input_only = Some(epoch);
            Ok(())
        }

        fn input_only(&self, epoch: u64, event: InputEvent) {
            let mut input = self.input.lock().unwrap();
            if input.input_only == Some(epoch) {
                if CGPreflightPostEventAccess() {
                    input.deliver(event, self.bounds);
                } else {
                    input.forget();
                }
            }
        }

        fn stop_input_only(&self, epoch: u64) {
            let mut input = self.input.lock().unwrap();
            if input.input_only == Some(epoch) {
                input.input_only = None;
                input.release_all();
            }
        }

        fn start(&self, epoch: u64, format: &StreamFormat) -> Result<(), String> {
            let previous = self.session.lock().unwrap().take();
            self.input.lock().unwrap().release_all();
            drop(previous);
            if !CGPreflightScreenCaptureAccess() {
                return Err("macOS no longer allows xv to record the screen".into());
            }
            let session = self
                .start_session(epoch, format)
                .map_err(|e| format!("{e:#}"))?;
            tracing::info!(epoch, ?format, "capture started");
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
                self.input.lock().unwrap().release_all();
                tracing::info!(epoch, "capture stopped");
            }
        }

        fn input(&self, epoch: u64, event: InputEvent) {
            let session = self.session.lock().unwrap();
            if !session
                .as_ref()
                .is_some_and(|s| s.epoch == epoch && s.shared.running.load(Ordering::Relaxed))
            {
                return;
            }
            let mut input = self.input.lock().unwrap();
            if !CGPreflightPostEventAccess() {
                input.forget();
                return;
            }
            input.deliver(event, self.bounds);
        }

        fn supports_text(&self) -> bool {
            true
        }

        fn supports_dragged_file(&self) -> bool {
            true
        }

        fn take_dragged_file(&self, epoch: u64) -> Option<PathBuf> {
            let session = self.session.lock().unwrap();
            let _active = session
                .as_ref()
                .filter(|s| s.epoch == epoch && s.shared.running.load(Ordering::Relaxed))?;
            if !CGPreflightPostEventAccess() {
                return None;
            }
            self.input.lock().unwrap().take_dragged_file()
        }
    }

    impl Drop for Mac {
        fn drop(&mut self) {
            self.session.lock().unwrap().take();
            self.input.lock().unwrap().release_all();
        }
    }

    // ---- capture ---------------------------------------------------------------------------

    struct Content(Retained<SCShareableContent>);
    // Only read on the thread that asked for it, after the completion handler sent it.
    unsafe impl Send for Content {}

    fn shareable_content() -> Result<Content> {
        let (tx, rx) = mpsc::channel::<Result<Content, String>>();
        let block = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                let result = match unsafe { Retained::retain(content) } {
                    Some(c) => Ok(Content(c)),
                    None => Err(unsafe { error.as_ref() }.map_or("no content".into(), describe)),
                };
                let _ = tx.send(result);
            },
        );
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false, true, &block,
            )
        };
        rx.recv_timeout(Duration::from_secs(10))
            .context("ScreenCaptureKit did not list the displays in time")?
            .map_err(|e| anyhow::anyhow!("cannot list the displays: {e}"))
    }

    /// Runs `start` with a completion block and waits for it.
    fn wait_for(start: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> Result<()> {
        let (tx, rx) = mpsc::channel::<Option<String>>();
        let block = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(unsafe { error.as_ref() }.map(describe));
        });
        start(&block);
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(None) => Ok(()),
            Ok(Some(e)) => bail!("{e}"),
            Err(_) => bail!("no answer in 10 s"),
        }
    }

    fn describe(error: &NSError) -> String {
        error.localizedDescription().to_string()
    }

    struct Session {
        epoch: u64,
        stream: Retained<SCStream>,
        _output: Retained<Output>,
        shared: Arc<Shared>,
        ticker: Option<std::thread::JoinHandle<()>>,
    }
    // The stream is only started and stopped under the platform's session lock.
    unsafe impl Send for Session {}

    impl Drop for Session {
        fn drop(&mut self) {
            self.shared.running.store(false, Ordering::Relaxed);
            if let Some(t) = self.ticker.take() {
                let _ = t.join();
            }
            let stream = &self.stream;
            if let Err(e) =
                wait_for(|done| unsafe { stream.stopCaptureWithCompletionHandler(Some(done)) })
            {
                tracing::debug!("stopping capture: {e:#}");
            }
            // No encoder callbacks may run after this: they point at `shared`.
            if let Some(vt) = self.shared.enc.lock().unwrap().session.take() {
                unsafe { vt.invalidate() };
            }
        }
    }

    /// What capture callbacks, the encoder callback and the refresh thread share.
    struct Shared {
        epoch: u64,
        window_capture: bool,
        native_fps: u32,
        service: Weak<Service>,
        running: AtomicBool,
        enc: Mutex<Encoder>,
    }

    impl Shared {
        fn on_video(&self, sample: &CMSampleBuffer) {
            if frame_status(sample) != Some(0) {
                return; // idle, blank or suspended: no new picture
            }
            if let Some(image) = unsafe { sample.image_buffer() } {
                self.encode(Some(image), false);
            }
        }

        /// Re-encodes the last picture for a keyframe request, or to refine a still screen.
        fn refresh(&self) {
            let Some(service) = self.service.upgrade() else {
                return;
            };
            let Some(c) = service.video_controls(self.epoch) else {
                return;
            };
            if c.keyframe {
                return self.encode(None, true);
            }
            let refine = {
                let mut enc = self.enc.lock().unwrap();
                let due = enc.last.is_some()
                    && enc.changed.elapsed() >= SETTLE
                    && enc.refined < REFINE_FRAMES
                    && enc.last_submit.elapsed() >= REFINE_GAP;
                if due {
                    enc.refined += 1;
                }
                due
            };
            if refine {
                self.encode(None, false);
            }
        }

        fn encode(&self, image: Option<CFRetained<CVImageBuffer>>, force: bool) {
            let refresh = image.is_none();
            let Some(service) = self.service.upgrade() else {
                return;
            };
            let Some(c) = service.video_controls(self.epoch) else {
                return;
            };
            let mut enc = self.enc.lock().unwrap();
            if force || c.keyframe || enc.pending_force {
                tracing::debug!(
                    refresh = force,
                    requested = c.keyframe,
                    pending = enc.pending_force,
                    "keyframe"
                );
            }
            let force = force || c.keyframe || enc.pending_force;
            if let Some(image) = image {
                enc.last = Some(image);
                enc.changed = Some(Instant::now());
                enc.refined = 0;
            }
            if !enc.pacer.allow(Instant::now(), c.fps, self.native_fps) {
                enc.pending_force = force;
                return;
            }
            let Some(image) = enc.last.clone() else {
                enc.pending_force = force;
                return;
            };
            let Some(vt) = enc.session.clone() else {
                return;
            };
            if enc.rate != c.bitrate_kbps {
                set(
                    &vt,
                    unsafe { kVTCompressionPropertyKey_AverageBitRate },
                    &CFNumber::new_i64(i64::from(c.bitrate_kbps) * 1000),
                );
                // VideoToolbox applies a new average bitrate to the frames that follow; a keyframe
                // here would only spend bits, and host-core changes the rate often.
                enc.rate = c.bitrate_kbps;
            }
            let options = force.then(|| {
                let key: &CFString = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
                let value: &CFType = CFBoolean::new(true);
                objc2_core_foundation::CFDictionary::<CFString, CFType>::from_slices(
                    &[key],
                    &[value],
                )
            });
            let capture = streetlight_proto::now_us() as u32;
            // Keep the low 32 bits for capture time and the next bit for a repeated source frame.
            let frame_context = (usize::from(refresh) << 32) | capture as usize;
            let pts = unsafe { CMClock::host_time_clock().time() };
            let mut flags = VTEncodeInfoFlags(0);
            let status = unsafe {
                vt.encode_frame(
                    &image,
                    pts,
                    kCMTimeInvalid,
                    options.as_deref().map(|d| d.as_opaque()),
                    (frame_context + 1) as *mut c_void,
                    &mut flags,
                )
            };
            enc.last_submit = Some(Instant::now());
            enc.pending_force = false;
            if status != 0 || flags.0 & VTEncodeInfoFlags::FrameDropped.0 != 0 {
                tracing::debug!(status, "VideoToolbox dropped a frame");
                service.force_keyframe(self.epoch);
            }
        }

        fn on_audio(&self, sample: &CMSampleBuffer) {
            let Some(pcm) = stereo_f32(sample) else {
                return;
            };
            let Some(service) = self.service.upgrade() else {
                return;
            };
            for chunk in pcm.chunks(16_384) {
                service.pcm(self.epoch, chunk);
            }
        }
    }

    /// SCFrameStatus of a screen sample (0 = complete).
    fn frame_status(sample: &CMSampleBuffer) -> Option<i64> {
        let array = unsafe { sample.sample_attachments_array(false) }?;
        let array_ptr = CFRetained::as_ptr(&array).as_ptr() as *const c_void;
        unsafe {
            if CFArrayGetCount(array_ptr) < 1 {
                return None;
            }
            let dict = CFArrayGetValueAtIndex(array_ptr, 0);
            let key = SCStreamFrameInfoStatus as *const _ as *const c_void;
            let number = CFDictionaryGetValue(dict, key);
            if number.is_null() {
                return None;
            }
            let mut value = 0i64;
            CFNumberGetValue(number, CF_NUMBER_I64, &mut value as *mut i64 as *mut c_void)
                .then_some(value)
        }
    }

    /// Interleaved stereo f32 from ScreenCaptureKit's audio (planar or interleaved float).
    fn stereo_f32(sample: &CMSampleBuffer) -> Option<Vec<f32>> {
        #[repr(C)]
        struct TwoBuffers {
            count: u32,
            buffers: [AudioBuffer; 2],
        }
        let frames = unsafe { sample.num_samples() } as usize;
        if !(1..=8192).contains(&frames) {
            return None;
        }
        let mut list = TwoBuffers {
            count: 0,
            buffers: [AudioBuffer {
                mNumberChannels: 0,
                mDataByteSize: 0,
                mData: ptr::null_mut(),
            }; 2],
        };
        let mut block: *mut CMBlockBuffer = ptr::null_mut();
        let status = unsafe {
            sample.audio_buffer_list_with_retained_block_buffer(
                ptr::null_mut(),
                &mut list as *mut TwoBuffers as *mut AudioBufferList,
                std::mem::size_of::<TwoBuffers>(),
                None,
                None,
                kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
                &mut block,
            )
        };
        if status != 0 {
            return None;
        }
        let pcm = unsafe {
            let b = &list.buffers;
            match list.count {
                1 if b[0].mDataByteSize as usize >= frames * 8 && !b[0].mData.is_null() => {
                    Some(std::slice::from_raw_parts(b[0].mData as *const f32, frames * 2).to_vec())
                }
                2 if b[0].mDataByteSize as usize >= frames * 4
                    && b[1].mDataByteSize as usize >= frames * 4
                    && !b[0].mData.is_null()
                    && !b[1].mData.is_null() =>
                {
                    let l = std::slice::from_raw_parts(b[0].mData as *const f32, frames);
                    let r = std::slice::from_raw_parts(b[1].mData as *const f32, frames);
                    Some(l.iter().zip(r).flat_map(|(a, b)| [*a, *b]).collect())
                }
                _ => None,
            }
        };
        if !block.is_null() {
            unsafe { CFRelease(block as *const c_void) };
        }
        pcm
    }

    define_class!(
        /// Receives ScreenCaptureKit's samples on its dispatch queues.
        #[unsafe(super(NSObject))]
        #[name = "XVStreamOutput"]
        #[ivars = Arc<Shared>]
        struct Output;

        unsafe impl NSObjectProtocol for Output {}

        unsafe impl SCStreamOutput for Output {
            #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
            fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
                let shared = self.ivars();
                if !shared.running.load(Ordering::Relaxed) || !unsafe { sample.is_valid() } {
                    return;
                }
                if kind == SCStreamOutputType::Screen {
                    shared.on_video(sample);
                } else if kind == SCStreamOutputType::Audio {
                    shared.on_audio(sample);
                }
            }
        }

        unsafe impl SCStreamDelegate for Output {
            #[unsafe(method(stream:didStopWithError:))]
            fn did_stop(&self, _stream: &SCStream, error: &NSError) {
                let shared = self.ivars();
                if shared.running.swap(false, Ordering::Relaxed) {
                    tracing::warn!("capture stopped: {}", describe(error));
                    if shared.window_capture && let Some(service) = shared.service.upgrade() {
                        service.disconnect_viewer_epoch(shared.epoch, b"shared window closed");
                    }
                }
            }
        }
    );

    impl Output {
        fn new(shared: Arc<Shared>) -> Retained<Self> {
            let this = Self::alloc().set_ivars(shared);
            unsafe { msg_send![super(this), init] }
        }
    }

    // ---- encode ----------------------------------------------------------------------------

    #[derive(Default)]
    struct Encoder {
        session: Option<CFRetained<VTCompressionSession>>,
        last: Option<CFRetained<CVImageBuffer>>,
        last_submit: Option<Instant>,
        /// When the screen last changed, and how many refinements of it went out since.
        changed: Option<Instant>,
        refined: u32,
        rate: u32,
        pending_force: bool,
        pacer: streetlight_host_core::adaptive::FramePacer,
    }

    // VideoToolbox sessions and pixel buffers are thread-safe; the mutex serialises encodes.
    unsafe impl Send for Encoder {}

    trait Elapsed {
        fn elapsed(&self) -> Duration;
    }
    impl Elapsed for Option<Instant> {
        fn elapsed(&self) -> Duration {
            self.map_or(Duration::MAX, |t| t.elapsed())
        }
    }

    fn set(vt: &VTCompressionSession, key: &CFString, value: &CFType) {
        let status = unsafe { VTSessionSetProperty(vt, key, Some(value)) };
        if status != 0 {
            tracing::debug!(status, key = %key, "VideoToolbox property refused");
        }
    }

    impl Encoder {
        /// A real-time compression session. Output goes to the `Shared` in `refcon`.
        fn create(
            format: &StreamFormat,
            refcon: *mut c_void,
        ) -> Result<CFRetained<VTCompressionSession>> {
            let (codec, profile) = unsafe {
                match format.codec {
                    Codec::H264 => (H264_FOURCC, kVTProfileLevel_H264_Main_AutoLevel),
                    Codec::Hevc => (HEVC_FOURCC, kVTProfileLevel_HEVC_Main_AutoLevel),
                    other => bail!("the macOS server has no {other:?} encoder"),
                }
            };
            let spec = {
                let key: &CFString = unsafe {
                    if format.hardware_required {
                        kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder
                    } else {
                        kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder
                    }
                };
                let value: &CFType = CFBoolean::new(true);
                objc2_core_foundation::CFDictionary::<CFString, CFType>::from_slices(
                    &[key],
                    &[value],
                )
            };
            let mut out: *mut VTCompressionSession = ptr::null_mut();
            let status = unsafe {
                VTCompressionSession::create(
                    None,
                    format.width as i32,
                    format.height as i32,
                    codec,
                    Some(spec.as_opaque()),
                    None,
                    None,
                    if refcon.is_null() {
                        None
                    } else {
                        Some(encoded)
                    },
                    refcon,
                    NonNull::from(&mut out),
                )
            };
            let vt = NonNull::new(out)
                .filter(|_| status == 0)
                .map(|p| unsafe { CFRetained::from_raw(p) })
                .with_context(|| {
                    format!(
                        "VideoToolbox has no {:?} encoder here (error {status})",
                        format.codec
                    )
                })?;
            let yes: &CFType = CFBoolean::new(true);
            let no: &CFType = CFBoolean::new(false);
            let fps = CFNumber::new_i32(format.fps.max(1) as i32);
            // Keyframes only when host-core asks (a new viewer, loss), as Streetlight's Linux
            // encoder does with an endless GOP: periodic ones cost a lot on a still desktop.
            let never = CFNumber::new_i32(i32::from(i16::MAX));
            let unlimited = CFNumber::new_f64(0.0);
            let two = CFNumber::new_i32(2);
            unsafe {
                set(&vt, kVTCompressionPropertyKey_RealTime, yes);
                set(&vt, kVTCompressionPropertyKey_AllowFrameReordering, no);
                set(&vt, kVTCompressionPropertyKey_AllowOpenGOP, no);
                set(&vt, kVTCompressionPropertyKey_ExpectedFrameRate, &fps);
                set(&vt, kVTCompressionPropertyKey_MaxKeyFrameInterval, &never);
                set(
                    &vt,
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                    &unlimited,
                );
                set(&vt, kVTCompressionPropertyKey_MaxFrameDelayCount, &two);
                set(
                    &vt,
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2,
                );
                set(
                    &vt,
                    kVTCompressionPropertyKey_ColorPrimaries,
                    kCMFormatDescriptionColorPrimaries_ITU_R_709_2,
                );
                set(
                    &vt,
                    kVTCompressionPropertyKey_TransferFunction,
                    kCMFormatDescriptionTransferFunction_ITU_R_709_2,
                );
                let status = VTSessionSetProperty(
                    &vt,
                    kVTCompressionPropertyKey_ProfileLevel,
                    Some(profile),
                );
                if status != 0 {
                    vt.invalidate();
                    bail!(
                        "VideoToolbox rejected the {:?} profile (error {status})",
                        format.codec
                    );
                }
                let ready = vt.prepare_to_encode_frames();
                if ready != 0 {
                    vt.invalidate();
                    bail!("VideoToolbox could not prepare to encode (error {ready})");
                }
            }
            Ok(vt)
        }
    }

    /// VideoToolbox's output callback.
    unsafe extern "C-unwind" fn encoded(
        refcon: *mut c_void,
        frame_refcon: *mut c_void,
        status: i32,
        _flags: VTEncodeInfoFlags,
        sample: *mut CMSampleBuffer,
    ) {
        if status != 0 || sample.is_null() || refcon.is_null() {
            return;
        }
        let shared = unsafe { &*(refcon as *const Shared) };
        let sample = unsafe { &*sample };
        let frame_context = (frame_refcon as usize).wrapping_sub(1);
        let capture = frame_context as u32;
        let origin = if frame_context >> 32 == 0 {
            streetlight_proto::media::FrameOrigin::Capture
        } else {
            streetlight_proto::media::FrameOrigin::Refresh
        };
        let Some((data, keyframe)) = annex_b(sample) else {
            return;
        };
        if let Some(service) = shared.service.upgrade() {
            service.video_with_origin(shared.epoch, data, keyframe, capture, origin);
        }
    }

    /// The encoded sample as Annex B, with codec parameter sets before a keyframe.
    fn annex_b(sample: &CMSampleBuffer) -> Option<(Vec<u8>, bool)> {
        let keyframe = !not_sync(sample);
        let format: CFRetained<CMFormatDescription> = unsafe { sample.format_description() }?;
        let block: CFRetained<CMBlockBuffer> = unsafe { sample.data_buffer() }?;
        let parameter_set = match unsafe { format.media_sub_type() } {
            H264_FOURCC => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
            HEVC_FOURCC => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
            _ => return None,
        };
        let (mut count, mut nal_len) = (0usize, 0i32);
        let mut params = Vec::new();
        if unsafe {
            parameter_set(
                &format,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut count,
                &mut nal_len,
            )
        } != 0
        {
            return None;
        }
        if keyframe {
            for i in 0..count {
                let (mut p, mut size) = (ptr::null(), 0usize);
                if unsafe {
                    parameter_set(
                        &format,
                        i,
                        &mut p,
                        &mut size,
                        ptr::null_mut(),
                        ptr::null_mut(),
                    )
                } != 0
                    || p.is_null()
                    || size == 0
                {
                    return None;
                }
                params.push(unsafe { std::slice::from_raw_parts(p, size) });
            }
        }
        let len = unsafe { block.data_length() };
        let mut avcc = vec![0u8; len];
        let copied = unsafe {
            block.copy_data_bytes(0, len, NonNull::new(avcc.as_mut_ptr() as *mut c_void)?)
        };
        if copied != 0 {
            return None;
        }
        crate::platform::avcc_to_annex_b(&params, &avcc, nal_len as usize).map(|d| (d, keyframe))
    }

    fn not_sync(sample: &CMSampleBuffer) -> bool {
        let Some(array) = (unsafe { sample.sample_attachments_array(false) }) else {
            return false;
        };
        let array_ptr = CFRetained::as_ptr(&array).as_ptr() as *const c_void;
        unsafe {
            if CFArrayGetCount(array_ptr) < 1 {
                return false;
            }
            let dict = CFArrayGetValueAtIndex(array_ptr, 0);
            let key = kCMSampleAttachmentKey_NotSync as *const CFString as *const c_void;
            let value = CFDictionaryGetValue(dict, key);
            !value.is_null() && CFBooleanGetValue(value)
        }
    }

    // ---- input -----------------------------------------------------------------------------

    #[derive(Default)]
    struct Input {
        input_only: Option<u64>,
        source: Option<CFRetained<CGEventSource>>,
        keys: BTreeSet<u16>,
        buttons: BTreeSet<u32>,
        point: Option<CGPoint>,
        scroll: (i32, i32),
        drag: Option<(isize, CGPoint)>,
    }
    // CGEventSource is used under the platform's input lock only.
    unsafe impl Send for Input {}

    impl Input {
        fn deliver(&mut self, event: InputEvent, bounds: CGRect) {
            if self.source.is_none() {
                self.source = CGEventSource::new(CGEventSourceStateID::Private);
            }
            match event {
                InputEvent::Key { code, down } => {
                    if let Some(key) = xv_keymap::evdev_to_mac(code) {
                        self.key(key, down);
                    }
                }
                InputEvent::Text(text) => {
                    for character in text.chars() {
                        self.character(character);
                    }
                }
                InputEvent::MouseAbs { x, y } => {
                    self.point = Some(to_display(x, y, bounds));
                    self.moved(None);
                }
                InputEvent::MouseMove { dx, dy } => {
                    let point = self
                        .point
                        .or_else(|| CGEvent::new(None).map(|event| CGEvent::location(Some(&event))))
                        .unwrap_or_else(|| to_display(32768, 32768, bounds));
                    self.point = Some(CGPoint::new(
                        (point.x + f64::from(dx)).clamp(
                            bounds.origin.x,
                            bounds.origin.x + bounds.size.width.max(1.0) - 1.0,
                        ),
                        (point.y + f64::from(dy)).clamp(
                            bounds.origin.y,
                            bounds.origin.y + bounds.size.height.max(1.0) - 1.0,
                        ),
                    ));
                    self.moved(Some((dx, dy)));
                }
                InputEvent::MouseButton { button, down } => {
                    let number = match button {
                        MouseButton::Left => 0,
                        MouseButton::Right => 1,
                        MouseButton::Middle => 2,
                        MouseButton::Back => 3,
                        MouseButton::Forward => 4,
                    };
                    if number == 0 {
                        if !down {
                            self.drag = None;
                        } else if !self.buttons.contains(&0) {
                            self.drag = self.point.map(|point| {
                                (
                                    objc2::rc::autoreleasepool(|_| drag_pasteboard().changeCount()),
                                    point,
                                )
                            });
                        }
                    }
                    if self.point.is_some() || !down {
                        self.button(number, down);
                    }
                }
                InputEvent::Scroll { dx, dy } => {
                    let Some(point) = self.point else { return };
                    // 120 units a notch on the wire; macOS pixel scrolling, 15 px a notch.
                    self.scroll.0 += dx.clamp(-1200, 1200);
                    self.scroll.1 += dy.clamp(-1200, 1200);
                    let (x, y) = (self.scroll.0 / 8, self.scroll.1 / 8);
                    self.scroll = (self.scroll.0 % 8, self.scroll.1 % 8);
                    if x != 0 || y != 0 {
                        let event = CGEvent::new_scroll_wheel_event2(
                            self.source.as_deref(),
                            CGScrollEventUnit::Pixel,
                            2,
                            y,
                            x,
                            0,
                        );
                        CGEvent::set_location(event.as_deref(), point);
                        self.post(event);
                    }
                }
                _ => {}
            }
        }

        fn take_dragged_file(&mut self) -> Option<PathBuf> {
            let (count, start) = self.drag?;
            let point = self.point?;
            if !self.buttons.contains(&0) || (point.x - start.x).hypot(point.y - start.y) < 4.0 {
                return None;
            }
            let path = objc2::rc::autoreleasepool(|_| {
                let pasteboard = drag_pasteboard();
                let current = pasteboard.changeCount();
                if current == count {
                    return None;
                }
                let items = pasteboard.pasteboardItems()?;
                if items.count() != 1 {
                    return None;
                }
                let file = items
                    .objectAtIndex(0)
                    .stringForType(unsafe { NSPasteboardTypeFileURL })?;
                let url = NSURL::URLWithString(&file)?;
                if !url.isFileURL() || pasteboard.changeCount() != current {
                    return None;
                }
                let path = PathBuf::from(url.path()?.to_string());
                path.is_absolute().then_some(path)
            })?;
            self.drag = None;
            Some(path)
        }

        fn flags(&self) -> CGEventFlags {
            let mut flags = CGEventFlags::empty();
            for key in &self.keys {
                flags |= match key {
                    54 | 55 => CGEventFlags::MaskCommand,
                    56 | 60 => CGEventFlags::MaskShift,
                    58 | 61 => CGEventFlags::MaskAlternate,
                    59 | 62 => CGEventFlags::MaskControl,
                    _ => CGEventFlags::empty(),
                };
            }
            flags
        }

        fn post(&self, event: Option<CFRetained<CGEvent>>) {
            let Some(event) = event else { return };
            CGEvent::set_flags(Some(&event), self.flags());
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::EventSourceUserData,
                EVENT_MARKER,
            );
            CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
        }

        fn key(&mut self, key: u16, down: bool) {
            let changed = if down {
                self.keys.insert(key)
            } else {
                self.keys.remove(&key)
            };
            if !changed {
                return;
            }
            let event = CGEvent::new_keyboard_event(self.source.as_deref(), key, down);
            if matches!(key, 54..=62) {
                CGEvent::set_type(event.as_deref(), CGEventType::FlagsChanged);
            }
            self.post(event);
        }

        /// Types a character whatever the keyboard layout. Never log it: it may be a password.
        fn character(&mut self, character: char) {
            let key = match character {
                '\n' => 36,
                '\t' => 48,
                '\u{8}' => 51,
                _ => 0,
            };
            let mut units = [0; 2];
            let units = character.encode_utf16(&mut units);
            for down in [true, false] {
                let event = CGEvent::new_keyboard_event(self.source.as_deref(), key, down);
                if key == 0 {
                    // SAFETY: the pointer and length describe `units`, which outlives the call.
                    unsafe {
                        CGEvent::keyboard_set_unicode_string(
                            event.as_deref(),
                            units.len() as _,
                            units.as_ptr(),
                        );
                    }
                }
                self.post(event);
            }
        }

        fn button(&mut self, number: u32, down: bool) {
            let changed = if down {
                self.buttons.insert(number)
            } else {
                self.buttons.remove(&number)
            };
            if !changed {
                return;
            }
            let kind = match (number, down) {
                (0, true) => CGEventType::LeftMouseDown,
                (0, false) => CGEventType::LeftMouseUp,
                (1, true) => CGEventType::RightMouseDown,
                (1, false) => CGEventType::RightMouseUp,
                (_, true) => CGEventType::OtherMouseDown,
                (_, false) => CGEventType::OtherMouseUp,
            };
            self.mouse(kind, number, None);
        }

        fn moved(&mut self, delta: Option<(i32, i32)>) {
            let kind = if self.buttons.contains(&0) {
                (CGEventType::LeftMouseDragged, 0)
            } else if self.buttons.contains(&1) {
                (CGEventType::RightMouseDragged, 1)
            } else if let Some(b) = self.buttons.first() {
                (CGEventType::OtherMouseDragged, *b)
            } else {
                (CGEventType::MouseMoved, 0)
            };
            self.mouse(kind.0, kind.1, delta);
        }

        fn mouse(&self, kind: CGEventType, number: u32, delta: Option<(i32, i32)>) {
            let Some(point) = self.point else { return };
            let button = match number {
                0 => CGMouseButton::Left,
                1 => CGMouseButton::Right,
                _ => CGMouseButton::Center,
            };
            let event = CGEvent::new_mouse_event(self.source.as_deref(), kind, point, button);
            CGEvent::set_integer_value_field(
                event.as_deref(),
                CGEventField::MouseEventButtonNumber,
                i64::from(number),
            );
            CGEvent::set_integer_value_field(
                event.as_deref(),
                CGEventField::MouseEventClickState,
                1,
            );
            if let Some((dx, dy)) = delta {
                CGEvent::set_integer_value_field(
                    event.as_deref(),
                    CGEventField::MouseEventDeltaX,
                    i64::from(dx),
                );
                CGEvent::set_integer_value_field(
                    event.as_deref(),
                    CGEventField::MouseEventDeltaY,
                    i64::from(dy),
                );
            }
            self.post(event);
        }

        /// Lets go of every key and button xv holds down.
        fn release_all(&mut self) {
            if CGPreflightPostEventAccess() {
                for b in self.buttons.clone() {
                    self.button(b, false);
                }
                for k in self.keys.clone() {
                    self.key(k, false);
                }
            }
            self.forget();
        }

        fn forget(&mut self) {
            self.keys.clear();
            self.buttons.clear();
            self.scroll = (0, 0);
            self.point = None;
            self.drag = None;
        }
    }

    fn drag_pasteboard() -> Retained<NSPasteboard> {
        NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag })
    }

    /// 0..=65535 across the display → global points.
    fn to_display(x: u16, y: u16, bounds: CGRect) -> CGPoint {
        let w = (bounds.size.width - 1.0).max(0.0);
        let h = (bounds.size.height - 1.0).max(0.0);
        CGPoint {
            x: bounds.origin.x + f64::from(x) * w / 65535.0,
            y: bounds.origin.y + f64::from(y) * h / 65535.0,
        }
    }
}

/// AVCC (length-prefixed NAL units) → Annex B with start codes, `params` first.
pub fn avcc_to_annex_b(params: &[&[u8]], avcc: &[u8], nal_len: usize) -> Option<Vec<u8>> {
    if !(1..=4).contains(&nal_len) {
        return None;
    }
    let mut out = Vec::with_capacity(avcc.len() + 64);
    for p in params {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(p);
    }
    let mut at = 0;
    while at < avcc.len() {
        let header = avcc.get(at..at + nal_len)?;
        let size = header.iter().fold(0usize, |n, b| (n << 8) | *b as usize);
        at += nal_len;
        let nal = avcc.get(at..at + size).filter(|n| !n.is_empty())?;
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        at += size;
    }
    (out.len() > params.len() * 4).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::avcc_to_annex_b;

    #[test]
    fn avcc_becomes_annex_b() {
        let avcc = [0, 0, 0, 2, 0x65, 0xaa, 0, 0, 0, 1, 0x41];
        let out = avcc_to_annex_b(&[&[0x67, 1], &[0x68, 2]], &avcc, 4).unwrap();
        assert_eq!(
            out,
            [
                0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 0xaa, 0, 0, 0, 1, 0x41
            ]
        );
        assert!(
            avcc_to_annex_b(&[], &[0, 0, 0, 9, 1], 4).is_none(),
            "truncated"
        );
        assert!(avcc_to_annex_b(&[], &avcc, 0).is_none());
    }
}
