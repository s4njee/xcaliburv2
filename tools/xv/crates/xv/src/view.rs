//! `xv HOST` (XV-201): connect, pair if needed, and receive the stream.
//!
//! The stream is shown in a window (E8, in `xv-viewer`) until it is closed, Ctrl+C, or the
//! server goes away. The hidden `--headless` flag counts frames without a window, for tests.

use xv_ctl::viewer::{EndReason, Event, Pin, Stage};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use xv_viewer::core::{
    AppInfo, Client, ClientCaps, Codec, ColorSpace, ConnectOptions, DisplayRequest, DisplayTarget,
    IdentityChanged, MediaSink, PairOutcome, StreamInfo, StreamRequest, VideoFrame, VideoProfile,
    Welcome,
};

use crate::config::Paths;
use crate::exit::{Code, fail};
use crate::hosts::{Hosts, short_fingerprint};
use crate::{reconnect, route};
use xv_viewer::Link;
use xv_viewer::core::KeyframeRequester;

/// What to view and how: the command line merged over `config.toml`.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub mode: crate::config::Mode,
    pub immediate: bool,
    pub audio_buffer_ms: u16,
    pub gamepads: bool,
    pub shortcuts: xv_ctl::shortcuts::Shortcuts,
    pub menu_buttons: Option<[String; 2]>,
    pub menu_hold_ms: Option<u16>,
    pub remote: Option<crate::remote::PeerConfig>,
    pub keymap: Option<crate::config::KeyMap>,
    pub clipboard: bool,
    pub clipboard_background: bool,
    pub hooks: Option<crate::hooks::Hooks>,
    pub other_presentation: Option<xv_viewer::PresentationProfile>,
    pub scaling: xv_viewer::render::Scaling,
    pub vsync: Option<xv_viewer::render::Vsync>,
    pub display: Option<String>,
    pub match_displays: bool,
    pub codec: Option<String>,
    pub bit_depth: Option<u8>,
    pub hdr: bool,
    pub tone_map: bool,
    pub bitrate: Option<String>,
    pub fps: Option<u32>,
    pub size: Option<(u32, u32)>,
    pub resize_remote: bool,
    pub curtain: Option<streetlight_proto::control::CurtainMode>,
    pub display_scale: Option<f32>,
    pub app: Option<String>,
    pub view_only: bool,
    /// Came with an invitation, whose PIN to ask for (BL-312).
    pub invited: bool,
    pub audio: bool,
    pub audio_device: Option<String>,
    /// Sends this computer's microphone (BL-215).
    pub mic: Option<xv_viewer::microphone::Source>,
    pub fullscreen: bool,
    /// Exit 0 after this many frames (tests).
    pub frames: Option<u64>,
    pub duration: Option<Duration>,
    pub stats_every: Option<Duration>,
    pub stats_json: Option<std::path::PathBuf>,
    pub software_decode: bool,
    pub kms: bool,
    pub headless: bool,
    /// Save the stream or a picture of it instead of showing it.
    pub capture: Option<Capture>,
    /// Where instant replays go, when they are on.
    pub replay_folder: Option<std::path::PathBuf>,
    /// Give up on an unanswered pairing after this long.
    pub pair_timeout: Duration,
    /// `--via`: one address, or one local interface.
    pub via: Option<String>,
    pub quiet: bool,
    pub save_last_frame: bool,
    pub pipe: Option<crate::session_pipe::Pipe>,
    pub connect_started: Option<Instant>,
}

/// What `xv shot` and `xv record` save.
#[derive(Debug, Clone)]
pub enum Capture {
    Shot(std::path::PathBuf),
    Record {
        file: std::path::PathBuf,
        length: Option<Duration>,
        audio: bool,
    },
}

/// "xv" in the videos folder, or in the home folder without one.
fn default_replay_folder() -> Option<std::path::PathBuf> {
    let user = directories::UserDirs::new()?;
    Some(user.video_dir().unwrap_or(user.home_dir()).join("xv"))
}

impl Options {
    pub fn new(
        flags: &crate::cli::ViewArgs,
        config: &crate::config::Config,
        host: &str,
        quiet: bool,
    ) -> Self {
        let profile = config.viewer_profile(
            host,
            flags
                .mode
                .or(flags.kms.then_some(crate::config::Mode::Play)),
        );
        let alternate = config.viewer_profile(host, Some(profile.mode.other()));
        let defaults = profile.settings;
        Self {
            mode: profile.mode,
            shortcuts: config.session_shortcuts(),
            vsync: flags.vsync,
            scaling: flags.scaling.or(defaults.scaling).unwrap_or_default(),
            immediate: defaults.immediate.unwrap_or(false),
            gamepads: defaults.gamepads.unwrap_or(false),
            menu_buttons: defaults.menu_buttons,
            menu_hold_ms: defaults.menu_hold_ms,
            remote: defaults.remote,
            keymap: defaults.keymap,
            clipboard: !flags.no_clipboard && defaults.clipboard.unwrap_or(true),
            clipboard_background: defaults.clipboard_background.unwrap_or(false),
            hooks: defaults.hooks.clone(),
            audio_buffer_ms: defaults
                .audio_buffer_ms
                .unwrap_or(xv_viewer::audio::DEFAULT_BUFFER_MS),
            other_presentation: Some(xv_viewer::PresentationProfile {
                name: alternate.mode.name(),
                relative_pointer: alternate.mode == crate::config::Mode::Play,
                gamepads: alternate.settings.gamepads.unwrap_or(false),
                immediate: alternate.settings.immediate.unwrap_or_default(),
                audio_buffer_ms: alternate
                    .settings
                    .audio_buffer_ms
                    .unwrap_or(xv_viewer::audio::DEFAULT_BUFFER_MS),
            }),
            display: if flags.curtain {
                None
            } else {
                flags.display.clone().or(defaults.display)
            },
            match_displays: flags.displays.is_some(),
            codec: flags.codec.clone().or(defaults.codec),
            bit_depth: flags.bit_depth.or(defaults.bit_depth),
            hdr: flags.hdr,
            tone_map: flags.tone_map,
            bitrate: defaults.bitrate,
            fps: flags.fps.or(defaults.fps),
            size: flags.size,
            resize_remote: flags.resize_remote,
            curtain: flags
                .curtain
                .then_some(streetlight_proto::control::CurtainMode {
                    local_input: flags.curtain_local_input,
                }),
            display_scale: None,
            app: None,
            view_only: flags.view_only || defaults.view_only.unwrap_or(false),
            invited: flags.invited,
            audio: !flags.no_audio && defaults.audio.unwrap_or(true),
            audio_device: flags.audio_device.clone().or(defaults.audio_device),
            mic: ((flags.mic || defaults.mic.unwrap_or(false))
                && !flags.view_only
                && !defaults.view_only.unwrap_or(false))
            .then_some(if flags.mic_tone {
                xv_viewer::microphone::Source::Tone
            } else {
                xv_viewer::microphone::Source::DefaultInput
            }),
            fullscreen: flags.fullscreen || defaults.fullscreen.unwrap_or(false),
            frames: flags.frames,
            duration: flags.duration.map(Duration::from_secs_f64),
            stats_every: flags.stats_every.map(Duration::from_secs_f64),
            stats_json: flags.stats_json.clone(),
            software_decode: flags.software_decode,
            kms: flags.kms,
            headless: flags.headless,
            capture: None,
            replay_folder: (flags.instant_replay || defaults.instant_replay.unwrap_or(false))
                .then(|| defaults.replay_folder.or_else(default_replay_folder))
                .flatten(),
            pair_timeout: Duration::from_secs(flags.pair_timeout.unwrap_or(60)),
            via: flags.via.clone(),
            quiet,
            save_last_frame: flags.save_last_frame,
            pipe: None,
            connect_started: Some(Instant::now()),
        }
    }
}

/// Where `host` points: an address with xv's port, and the pinned fingerprint if it is saved.
#[derive(Debug)]
pub struct Target {
    pub label: String,
    pub address: String,
    pub saved: Option<crate::hosts::Saved>,
}

/// A pairing arranged out of band (`xv ssh`): the server's fingerprint and the PIN it will accept.
#[derive(Debug, Clone)]
pub struct Ticket {
    pub fingerprint: String,
    pub pin: String,
}

fn resolve(host: &str, hosts: &Hosts, remote: bool) -> Result<Target> {
    if let Some(saved) = hosts.find(host)? {
        return Ok(Target {
            label: saved.name.clone(),
            address: saved.address.clone(),
            saved: Some(saved),
        });
    }
    let address = crate::addr::with_port(host, crate::cli::CONTROL_PORT);
    if remote {
        return Ok(Target {
            label: host.into(),
            address,
            saved: None,
        });
    }
    let resolves =
        || std::net::ToSocketAddrs::to_socket_addrs(&address).is_ok_and(|mut a| a.next().is_some());
    if !crate::addr::is_ip(&address) && !resolves() {
        // A plain name that DNS doesn't know: perhaps a server's announced name.
        if let Some(found) = crate::list::lookup(host, Duration::from_secs(2)) {
            let saved = hosts.at_address(&found);
            return Ok(Target {
                label: host.to_string(),
                address: found,
                saved,
            });
        }
        return Err(fail(
            Code::Unreachable,
            format!(
                "cannot find \"{host}\": not a saved host, not in DNS, and no xv server announces that name"
            ),
        ));
    }
    Ok(Target {
        label: host.to_string(),
        saved: hosts
            .at_address(&address)
            .filter(|_| crate::addr::is_ip(&address)),
        address,
    })
}

fn automatic_decode_profiles(opts: &Options) -> &'static [VideoProfile] {
    if opts.software_decode {
        return &[];
    }
    #[cfg(target_os = "linux")]
    if opts.kms {
        return xv_viewer::kms::decode_profiles();
    }
    xv_viewer::decode::automatic_profiles()
}

fn caps(opts: &Options) -> ClientCaps {
    let bit_depth = if opts.hdr {
        10
    } else {
        opts.bit_depth.unwrap_or(8)
    };
    let (max_width, max_height) = if opts.match_displays {
        let limit = streetlight_proto::display_layout::MAX_LAYOUT_EDGE;
        (limit, limit)
    } else {
        (3840, 2160)
    };
    ClientCaps {
        codecs: match parse_codec(opts.codec.as_deref().unwrap_or("auto")) {
            Ok(Codec::Auto) => [Codec::Av1, Codec::Hevc, Codec::H264]
                .into_iter()
                .filter(|codec| {
                    automatic_decode_profiles(opts).iter().any(|profile| {
                        profile.bit_depth() == bit_depth && profile.codec() == *codec
                    })
                })
                .collect(),
            Ok(Codec::H264444) => vec![Codec::H264],
            Ok(codec) => vec![codec],
            Err(_) => Vec::new(),
        },
        hdr: opts.hdr,
        max_width,
        max_height,
        max_fps: opts.fps.unwrap_or(120).max(120),
        cursor_metadata: draws_pointer(opts),
        audio_channels: if opts.audio { 8 } else { 0 },
    }
}

/// Whether the viewer draws the host's pointer itself, which tells it when a game takes the mouse
/// (P2.2). A replay then lacks the pointer, so an ordinary desktop window leaves it in the
/// picture. Someone who watches says yes, or could not join a player's stream.
fn draws_pointer(opts: &Options) -> bool {
    let window = !opts.headless && !opts.kms && !opts.match_displays && opts.capture.is_none();
    window && (opts.mode == crate::config::Mode::Play || opts.fullscreen || opts.view_only)
}

pub fn parse_codec(text: &str) -> Result<Codec> {
    match text.to_ascii_lowercase().as_str() {
        "h264" | "h.264" | "avc" => Ok(Codec::H264),
        "h264-444" => Ok(Codec::H264444),
        "h265" | "h.265" | "hevc" => Ok(Codec::Hevc),
        "av1" => Ok(Codec::Av1),
        "auto" => Ok(Codec::Auto),
        _ => Err(fail(
            Code::Usage,
            format!("unknown codec \"{text}\" (h264, h264-444, hevc, av1 or auto)"),
        )),
    }
}

pub(crate) fn negotiate_request(
    client: &Client,
    request: StreamRequest,
    caps: &ClientCaps,
    decoder_profiles: &[VideoProfile],
) -> Result<(StreamRequest, Option<VideoProfile>)> {
    let requested = request.codec;
    let bit_depth = request.color.bit_depth();
    if request.color == ColorSpace::Hdr10 && !client.supports_hdr10_capture() {
        return Err(fail(
            Code::NoCodec,
            "the server did not advertise HDR10 capture",
        ));
    }
    let mut request = client.compatible_request(request, caps);
    // Keep display compatibility, but never substitute an explicitly requested codec.
    request.codec = requested;
    let profile = if requested == Codec::Auto || bit_depth == 10 {
        let encoders = client
            .video_capabilities(decoder_profiles.to_vec())
            .map_err(|error| {
                let hint = if bit_depth == 10 {
                    "10-bit streaming requires a server that reports 10-bit encoding support"
                } else {
                    "choose a codec with --codec to allow software"
                };
                fail(Code::NoCodec, format!("{error}; {hint}"))
            })?;
        if requested == Codec::Auto {
            let common =
                streetlight_proto::video_caps::common_sdr(&encoders, decoder_profiles, bit_depth);
            Some(common.into_iter().find(|profile| caps.codecs.contains(&profile.codec())).ok_or_else(|| {
                fail(Code::NoCodec, format!("no shared {bit_depth}-bit hardware codec; choose a codec with --codec to allow software decoding"))
            })?)
        } else {
            if !encoders
                .iter()
                .any(|profile| profile.codec() == requested && profile.bit_depth() == 10)
            {
                return Err(fail(
                    Code::NoCodec,
                    format!("the server has no 10-bit {} encoder", codec_name(requested)),
                ));
            }
            None
        }
    } else {
        None
    };
    Ok((request, profile))
}

pub(crate) fn confirm_stream(
    request: &StreamRequest,
    profile: Option<VideoProfile>,
    info: &StreamInfo,
) -> Result<()> {
    let expected = profile.map_or(request.codec, VideoProfile::codec);
    if info.codec != expected || info.color != request.color {
        return Err(fail(
            Code::NoCodec,
            format!(
                "expected {} {:?}, server started {} {:?}",
                codec_name(expected),
                request.color,
                codec_name(info.codec),
                info.color,
            ),
        ));
    }
    Ok(())
}

fn selection_reason(profile: Option<VideoProfile>, color: ColorSpace) -> String {
    let reason = match profile {
        Some(profile) => format!(
            "highest-priority shared hardware profile, {} {}-bit",
            profile.name(),
            profile.bit_depth()
        ),
        None if color == ColorSpace::Sdr70910 => "explicit codec selection, 10-bit SDR".into(),
        None => "explicit codec selection".into(),
    };
    if color == ColorSpace::Hdr10 {
        format!("{reason}, HDR10")
    } else {
        reason
    }
}

/// "20M", "20m", "800k" or a bare number of Mbit/s, as kbit/s.
pub fn parse_bitrate(text: &str) -> Result<u32> {
    let t = text.trim().to_ascii_lowercase();
    let (number, scale) = if let Some(n) = t.strip_suffix('k') {
        (n, 1.0)
    } else {
        (t.strip_suffix('m').unwrap_or(&t), 1000.0)
    };
    match number.trim().parse::<f64>() {
        Ok(n) if n > 0.0 && n * scale >= 100.0 && n * scale <= 500_000.0 => Ok((n * scale) as u32),
        _ => Err(fail(
            Code::Usage,
            format!("bitrate \"{text}\" should be like 20M or 800k, between 100k and 500M"),
        )),
    }
}

pub(crate) fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::H264444 => "H.264 4:4:4",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
        Codec::Auto => "auto",
    }
}

#[derive(Default)]
struct Counter {
    frames: Arc<AtomicU64>,
    bytes: Arc<AtomicU64>,
}

impl MediaSink for Counter {
    fn video(&mut self, frame: VideoFrame) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.bytes
            .fetch_add(frame.data.len() as u64, Ordering::Relaxed);
    }
    fn audio(&mut self, _: &[u8]) {}
}

/// Maps a connection error to an exit code by what it says; client-core's errors are text.
fn connect_error(err: anyhow::Error, target: &Target, hosts: &Hosts) -> anyhow::Error {
    if let Some(changed) = err.downcast_ref::<IdentityChanged>() {
        let saved = changed
            .expected
            .as_deref()
            .and_then(|fp| hosts.list().into_iter().find(|h| h.fingerprint == fp))
            .or_else(|| target.saved.clone());
        let name = saved
            .as_ref()
            .map_or(target.label.clone(), |s| s.name.clone());
        let expected = changed
            .expected
            .clone()
            .or_else(|| saved.map(|s| s.fingerprint));
        return crate::exit::identity_changed(
            format!(
                "the server at {} is not the one saved as \"{name}\".\n  saved:     {}\n  presented: {}\n\
                 It may have been reinstalled, or something else is answering at that address. Compare the \
                 full certificate fingerprint from `xv server status --json` on that machine. If it matches the \
                 presented fingerprint, run `xv hosts forget {name}` \
                 and connect again to pair",
                target.address,
                expected
                    .as_deref()
                    .map_or("unknown".into(), group_fingerprint),
                group_fingerprint(&changed.actual),
            ),
            expected,
            changed.actual.clone(),
        );
    }
    let text = format!("{err:#}");
    if text.contains("identity changed") {
        return fail(Code::IdentityChanged, text);
    }
    fail(
        Code::Unreachable,
        format!("cannot reach {} ({}): {text}", target.label, target.address),
    )
}

/// Include the full pin in an identity-change diagnostic for out-of-band comparison.
fn group_fingerprint(fp: &str) -> String {
    let full = fp
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    format!("{} ({full})", short_fingerprint(fp))
}

fn start_error(err: anyhow::Error) -> anyhow::Error {
    let text = format!("{err:#}");
    let lower = text.to_ascii_lowercase();
    let code = if lower.contains("host busy") {
        return fail(Code::Busy, "Another viewer is using this machine");
    } else if lower.contains("codec") {
        Code::NoCodec
    } else if lower.contains("permission")
        || lower.contains("denied")
        || lower.contains("not allowed")
        || lower.contains("not paired")
    {
        Code::PermissionDenied
    } else if lower.contains("capture") || lower.contains("encod") {
        Code::ServerCapture
    } else {
        Code::Usage
    };
    fail(code, format!("the server did not start the stream: {text}"))
}

fn stage(opts: &Options, stage: Stage) -> Result<()> {
    if let Some(pipe) = &opts.pipe {
        pipe.stage(stage)?;
    }
    Ok(())
}

pub fn run(paths: &Paths, host: &str, opts: &Options) -> Result<()> {
    stage(opts, Stage::Resolve)?;
    if opts.audio_device.as_deref() == Some("list") {
        if opts.pipe.is_some() {
            return Err(fail(
                Code::Usage,
                "audio device listing is unavailable in a session pipe",
            ));
        }
        for name in xv_viewer::audio::output_devices() {
            println!("{name}");
        }
        return Ok(());
    }
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let target = resolve(host, &Hosts::load(&viewer_dir), opts.remote.is_some())?;
    view(paths, target, opts, None)
}

/// Connects to `target`, pairs if needed (with `ticket`'s PIN when given), and streams until done.
pub fn view(
    paths: &Paths,
    mut target: Target,
    opts: &Options,
    ticket: Option<Ticket>,
) -> Result<()> {
    let say = |text: String| {
        if !opts.quiet && opts.pipe.is_none() {
            eprintln!("{text}")
        }
    };
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    // The transport's pairing client persists a successful pin. Guests get a separate,
    // private identity and pin store that live only as long as this viewer.
    let guest = opts
        .invited
        .then(|| tempfile::Builder::new().prefix("xv-guest-").tempdir())
        .transpose()?;
    let viewer_dir = guest
        .as_ref()
        .map_or(viewer_dir, |root| root.path().to_owned());
    let via = opts.via.as_deref().map(route::Via::parse);
    crate::signal::install();
    stage(opts, Stage::Route)?;
    let routes = routes_to(
        &mut target,
        paths,
        via.as_ref(),
        ticket.as_ref(),
        Some(&say),
        opts.remote.as_ref(),
        opts.pipe.as_ref(),
    )?;
    if opts.audio && !(5..=200).contains(&opts.audio_buffer_ms) {
        return Err(fail(
            Code::Usage,
            "audio_buffer_ms should be between 5 and 200",
        ));
    }
    let hold = Arc::new(AtomicBool::new(false));
    #[cfg(not(target_os = "linux"))]
    if opts.kms {
        return Err(fail(Code::Usage, "--kms requires Linux"));
    }
    #[cfg(target_os = "linux")]
    let mut kms = if opts.kms {
        if opts.bit_depth.is_some_and(|depth| depth != 8)
            || !matches!(
                parse_codec(opts.codec.as_deref().unwrap_or("auto"))?,
                Codec::Auto | Codec::Hevc
            )
        {
            return Err(fail(Code::NoCodec, "--kms requires 8-bit HEVC"));
        }
        if xv_viewer::kms::decode_profiles().is_empty() {
            return Err(fail(
                Code::NoCodec,
                "direct TV playback requires Raspberry Pi's V4L2 Request HEVC decoder",
            ));
        }
        Some(xv_viewer::kms::Viewer::new(window_options(
            opts,
            &target.label,
            hold.clone(),
        )?)?)
    } else {
        None
    };
    // Open the window's event loop first, so a missing graphical session fails before pairing.
    let mut window = if opts.headless || opts.kms {
        None
    } else {
        let mut viewer =
            xv_viewer::Viewer::new(window_options(opts, &target.label, hold.clone())?)?;
        if let Some(pipe) = &opts.pipe {
            viewer.control(pipe.control());
        }
        Some(viewer)
    };
    let mut options = opts.clone();
    #[cfg(target_os = "linux")]
    if let Some(kms) = &kms {
        let (w, h, fps) = kms.metrics();
        options.size.get_or_insert((w, h));
        options.fps.get_or_insert(fps.clamp(1, 60));
        options.display_scale = Some(1.0);
    }
    let matched = if options.match_displays {
        let viewer = window
            .as_mut()
            .ok_or_else(|| fail(Code::Usage, "--displays match needs a graphical viewer"))?;
        let layout = viewer
            .match_layout()
            .map_err(|e| fail(Code::Usage, format!("cannot match viewer monitors: {e:#}")))?;
        options.size = Some(layout.frame_size().ok_or_else(|| {
            fail(
                Code::Usage,
                "the viewer's monitor arrangement exceeds the 8192-pixel capture limit",
            )
        })?);
        Some(DisplayTarget::Match(layout))
    } else {
        None
    };
    let auto_rate = options.mode == crate::config::Mode::Play && options.fps.is_none();
    if (auto_rate || options.resize_remote)
        && let Some(window) = window.as_mut()
        && let Some(metrics) = window.display_metrics()?
    {
        if auto_rate {
            options.fps = metrics.refresh_hz;
        }
        if options.resize_remote {
            options.display_scale = Some(metrics.scale);
            if options.size.is_none() {
                // Reserve space for desktop decorations in windowed mode.
                let initial = |pixels: u32, max| {
                    let pixels = if options.fullscreen {
                        pixels
                    } else {
                        pixels.saturating_mul(9) / 10
                    };
                    pixels.clamp(64, max) & !1
                };
                options.size = Some((initial(metrics.size.0, 3840), initial(metrics.size.1, 2160)));
            }
        }
    }
    let opts = &options;
    let mut request = build_request(opts)?;
    let viewer_caps = caps(opts);
    if request.codec == Codec::Auto && viewer_caps.codecs.is_empty() {
        return Err(fail(
            Code::NoCodec,
            "no supported hardware decoder; choose a codec with --codec to allow software",
        ));
    }
    tracing::debug!(
        mode = opts.mode.name(),
        fps = request.display.fps,
        width = request.display.width,
        height = request.display.height,
        scale = request.display.scale,
        virtual_display = request.display.virtual_display,
        "stream requested"
    );
    let (client, welcome, connection) = connect_to(
        &target,
        &viewer_dir,
        routes,
        opts,
        ticket.as_ref(),
        true,
        &say,
    )?;
    if matched.is_some() && !client.supports_display_layout() {
        return Err(fail(
            Code::Usage,
            format!("{} does not support --displays match", target.label),
        ));
    }
    if opts.resize_remote
        && welcome
            .capabilities
            .as_ref()
            .is_some_and(|caps| !caps.virtual_display)
    {
        return Err(fail(
            Code::Usage,
            format!("{} does not offer virtual displays", target.label),
        ));
    }
    if let Some(query) = &opts.app {
        let apps: Vec<_> = client
            .app_details()
            .context("cannot list launchable apps on the server")?
            .into_iter()
            .map(AppInfo::from)
            .collect();
        remember_apps(&viewer_dir, &welcome.host_fingerprint, &apps);
        let app = select_app(query, &apps, &target.label)?;
        say(format!("starting {} on {}", app.name, target.label));
        request.app = Some(app.id.clone());
    }

    // Viewing this computer's own server: control would chase its own pointer (BL-108).
    let mut own = opts.clone();
    if crate::serve::own_server_fingerprint(paths)
        .is_some_and(|fp| fp.eq_ignore_ascii_case(&welcome.host_fingerprint))
    {
        own.view_only = true;
        own.mic = None;
        if let Some(w) = window.as_mut() {
            w.force_view_only();
        }
        #[cfg(target_os = "linux")]
        if let Some(viewer) = kms.as_mut() {
            viewer.force_view_only();
        }
        say(
            "this is this computer's own xv server: view only, since control would chase its own pointer"
                .into(),
        );
    }
    if opts.invited {
        own.view_only = true;
        own.mic = None;
        if let Some(w) = window.as_mut() {
            w.force_view_only();
        }
    }
    let opts = &own;

    stage(opts, Stage::Negotiate)?;
    let display = if matched.is_some() {
        matched
    } else {
        select_display(&client, opts.display.as_deref())?
    };
    // What a reconnection needs (BL-101). Not for `xv ssh`, whose server ends with the session.
    let decoder_profiles = if request.codec == Codec::Auto {
        automatic_decode_profiles(opts)
    } else {
        &[]
    };
    let plan = reconnect::Plan {
        label: target.label.clone(),
        fingerprint: welcome.host_fingerprint.clone(),
        known: std::iter::once(target.address.clone())
            .chain(target.saved.iter().flat_map(|s| s.known.clone()))
            .collect(),
        via: via.clone(),
        remote: opts.remote.clone(),
        viewer_dir: viewer_dir.clone(),
        caps: viewer_caps.clone(),
        decoder_profiles: decoder_profiles.to_vec(),
        request: request.clone(),
        display: display.clone(),
        curtain: opts.curtain,
        view_only: opts.view_only,
        quiet: opts.quiet,
        // A recording ends with its connection, so that it never hides a gap.
        reconnect: ticket.is_none() && opts.capture.is_none() && !opts.invited,
    };
    let (mut request, profile) =
        negotiate_request(&client, request, &viewer_caps, decoder_profiles)?;
    if connection.prepare_video(&client, &mut request) {
        say(format!(
            "starting off-LAN video at {} kbit/s ceiling",
            request.bitrate_kbps
        ));
    }
    let client = Arc::new(client);
    crate::signal::install();
    let done = Arc::new(AtomicBool::new(false));
    let watcher = (!opts.view_only || opts.pipe.is_some()).then(|| {
        let (dir, hold, done) = (paths.server_dir(), hold.clone(), done.clone());
        std::thread::spawn(move || hold_while_controlled(&dir, &hold, &done))
    });
    let session = Session {
        client,
        request,
        profile,
        display,
        plan,
        connection,
    };
    #[cfg(target_os = "linux")]
    let result = match kms {
        Some(viewer) => show_kms(session, viewer, opts, &say),
        None => match window {
            Some(window) => show(session, window, opts, &say),
            None => headless(session, opts, &say),
        },
    };
    #[cfg(not(target_os = "linux"))]
    let result = match window {
        Some(window) => show(session, window, opts, &say),
        None => headless(session, opts, &say),
    };
    done.store(true, Ordering::Relaxed);
    if let Some(w) = watcher {
        let _ = w.join();
    }
    result
}

#[allow(clippy::large_enum_variant)] // One lives at a time.
enum Dial {
    Native(Vec<route::Route>),
    Remote(crate::remote::Tunnel),
}

fn routes_to(
    target: &mut Target,
    paths: &Paths,
    via: Option<&route::Via>,
    ticket: Option<&Ticket>,
    wake: Option<&dyn Fn(String)>,
    remote: Option<&crate::remote::PeerConfig>,
    pipe: Option<&crate::session_pipe::Pipe>,
) -> Result<Dial> {
    let viewer_dir = paths.viewer_dir();
    let remote = remote.filter(|_| ticket.is_none() && via.is_none());
    let saved = target.saved.as_ref().filter(|_| ticket.is_none());
    let known = saved.map_or_else(Vec::new, |saved| {
        std::iter::once(target.address.clone())
            .chain(saved.known.clone())
            .collect()
    });
    let mut found = if let Some(saved) = saved {
        match route::find(&saved.fingerprint, &known, &viewer_dir, via, true) {
            route::Found::Routes(routes) => {
                target.address = routes[0].addr.clone();
                return Ok(Dial::Native(routes));
            }
            found => found,
        }
    } else {
        route::Found::Nothing(Vec::new())
    };
    let remote_error = match remote {
        Some(remote) => match crate::remote::Tunnel::connect(remote, &viewer_dir) {
            Ok(tunnel) => return Ok(Dial::Remote(tunnel)),
            Err(error) => Some(error),
        },
        None => None,
    };
    if let (Some(saved), Some(say)) = (saved, wake)
        && !saved.wake_targets.is_empty()
        && (matches!(found, route::Found::Nothing(_)) || remote.is_some())
        && let Some(woken) = crate::wake::wait(paths, saved, &known, via, remote, say, pipe)?
    {
        match woken {
            crate::wake::Woken::Remote(tunnel) => return Ok(Dial::Remote(tunnel)),
            crate::wake::Woken::Native(result) => found = result,
        }
    }
    if let Some(saved) = saved {
        match checked_routes(target, saved, &known, via, &Hosts::load(&viewer_dir), found) {
            Ok(routes) => {
                target.address = routes[0].addr.clone();
                return Ok(Dial::Native(routes));
            }
            Err(error)
                if remote_error.is_none()
                    || crate::exit::code_of(&error) == Code::IdentityChanged.number() =>
            {
                return Err(error);
            }
            Err(_) => {}
        }
    }
    if let Some(error) = remote_error {
        return Err(fail(
            Code::Unreachable,
            format!("cannot reach {} over iroh: {error:#}", target.label),
        ));
    }
    if let Some(route::Via::Address(a)) = via {
        target.address = a.clone();
    }
    Ok(Dial::Native(Vec::new()))
}

fn paired_query(
    paths: &Paths,
    config: &crate::config::Config,
    host: &str,
    kvm: bool,
) -> Result<(Client, Welcome, reconnect::Connection, bool)> {
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let hosts = Hosts::load(&viewer_dir);
    let profile = config.viewer_profile(host, None).settings;
    let mut target = resolve(host, &hosts, profile.remote.is_some())?;
    let saved = target
        .saved
        .as_ref()
        .ok_or_else(|| fail(Code::PermissionDenied, "pair with this desktop first"))?;
    let fingerprint = saved.fingerprint.clone();
    if kvm && crate::serve::own_server_fingerprint(paths).as_deref() == Some(&fingerprint) {
        return Err(fail(Code::Usage, "xv kvm needs a second computer"));
    }
    let dial = routes_to(
        &mut target,
        paths,
        None,
        None,
        None,
        profile.remote.as_ref(),
        None,
    )?;
    let options = ConnectOptions {
        host: target.address.clone(),
        client_name: crate::this_computer(),
        data_dir: viewer_dir,
        caps: ClientCaps {
            codecs: Vec::new(),
            max_width: 0,
            max_height: 0,
            max_fps: 0,
            cursor_metadata: false,
            audio_channels: 0,
            hdr: false,
        },
    };
    let (client, welcome, tunnel) = match dial {
        Dial::Remote(tunnel) => {
            let (client, welcome) = tunnel
                .client(options, Some(&fingerprint))
                .map_err(|error| connect_error(error, &target, &hosts))?;
            (client, welcome, Some(tunnel))
        }
        Dial::Native(_) => {
            let (client, welcome) = Client::connect_pinned(options, Some(&fingerprint))
                .map_err(|error| connect_error(error, &target, &hosts))?;
            (client, welcome, None)
        }
    };
    if !welcome.paired {
        return Err(fail(Code::PermissionDenied, "pair with this desktop first"));
    }
    Ok((
        client,
        welcome,
        reconnect::Connection {
            path: tunnel
                .as_ref()
                .map_or_else(|| target.address.clone(), crate::remote::Tunnel::path),
            address: target.address,
            tunnel,
        },
        profile.clipboard.unwrap_or(true),
    ))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn connect_input_only(
    paths: &Paths,
    config: &crate::config::Config,
    host: &str,
) -> Result<(Client, reconnect::Connection, bool)> {
    let (client, _, connection, clipboard) = paired_query(paths, config, host, true)?;
    Ok((client, connection, clipboard))
}

pub fn inspect(
    paths: &Paths,
    config: &crate::config::Config,
    host: &str,
    json: bool,
) -> Result<()> {
    let (client, welcome, _connection, _) = paired_query(paths, config, host, false)?;
    let busy = client
        .supports_viewers()
        .then(|| {
            client
                .follow_viewers()
                .ok()
                .map(|room| !room.viewers.is_empty())
        })
        .flatten();
    let displays = client
        .supports_displays()
        .then(|| client.displays().ok())
        .flatten();
    if json {
        println!(
            "{}",
            serde_json::json!({ "fingerprint": welcome.host_fingerprint, "busy": busy, "displays": displays })
        );
    } else {
        println!(
            "{}",
            match busy {
                Some(true) => "In use",
                Some(false) => "Available",
                None => "Viewer status unavailable",
            }
        );
        if let Some(displays) = displays {
            for (i, display) in displays.displays.iter().enumerate() {
                println!(
                    "{}  {}  {} × {}",
                    i + 1,
                    display.name,
                    display.pixel_width,
                    display.pixel_height
                );
            }
        }
    }
    client.disconnect();
    Ok(())
}

fn connect_to(
    target: &Target,
    viewer_dir: &Path,
    route: Dial,
    opts: &Options,
    ticket: Option<&Ticket>,
    allow_pairing: bool,
    say: &impl Fn(String),
) -> Result<(Client, Welcome, reconnect::Connection)> {
    stage(opts, Stage::Connect)?;
    let connect_opts = ConnectOptions {
        host: target.address.clone(),
        client_name: if opts.invited {
            format!("{}{}", crate::this_computer(), crate::invites::MARK)
        } else {
            crate::this_computer()
        },
        data_dir: viewer_dir.to_path_buf(),
        caps: caps(opts),
    };

    say(match &route {
        Dial::Remote(tunnel) => format!("connecting to {} ({})…", target.label, tunnel.path()),
        Dial::Native(routes) if let Some(r) = routes.first() => format!(
            "connecting to {} ({}, {})…",
            target.label,
            target.address,
            r.describe()
        ),
        Dial::Native(_) => format!("connecting to {} ({})…", target.label, target.address),
    });
    let expected = ticket
        .map(|t| t.fingerprint.clone())
        .or_else(|| target.saved.as_ref().map(|s| s.fingerprint.clone()));
    let (client, welcome) = match &route {
        Dial::Remote(tunnel) => tunnel.client(connect_opts, expected.as_deref()),
        Dial::Native(_) => Client::connect_pinned(connect_opts, expected.as_deref()),
    }
    .map_err(|e| connect_error(e, target, &Hosts::load(viewer_dir)))?;
    if !welcome.paired {
        if !allow_pairing {
            client.disconnect();
            anyhow::bail!("Open a session to pair with this machine before sending files.");
        }
        // Paired, or let in as a guest: either way the session goes on over this connection.
        stage(opts, Stage::Pair)?;
        let known = match ticket {
            Some(ticket) => Some((ticket.pin.clone(), Known::Ssh)),
            None if opts.invited => {
                let pin = if let Some(pipe) = &opts.pipe {
                    pipe.invitation_pin(opts.pair_timeout)?
                } else {
                    invitation_pin()?
                };
                Some((pin, Known::Invitation))
            }
            None => None,
        };
        pair(
            &client,
            &welcome,
            known,
            opts.pair_timeout,
            say,
            opts.pipe.as_ref(),
        )?;
    }
    let mut hosts = Hosts::load(viewer_dir);
    match &route {
        Dial::Remote(_) if target.saved.is_none() => {
            hosts.note_remote_alias(&welcome.host_fingerprint, &target.address, &target.label)?;
        }
        Dial::Native(_) => hosts.note_typed_address(&welcome.host_fingerprint, &target.address)?,
        Dial::Remote(_) => {}
    }
    match client.wake_targets() {
        Ok(Some(targets)) => {
            if let Err(error) =
                Hosts::load(viewer_dir).remember_wake(&welcome.host_fingerprint, targets)
            {
                tracing::debug!(%error, "could not save wake targets");
            }
        }
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "wake targets unavailable"),
    }
    if let Dial::Native(routes) = &route
        && let Some((chosen, others)) = routes.split_first()
        && let Err(e) =
            route::Routes::load(viewer_dir).remember(&welcome.host_fingerprint, chosen, others)
    {
        tracing::debug!("routes.json: {e:#}");
    }
    let (tunnel, description, path) = match route {
        Dial::Native(routes) => {
            let path = routes.first().map_or_else(
                || target.address.clone(),
                |route| format!("{}, {}", target.address, route.describe()),
            );
            (None, String::new(), path)
        }
        Dial::Remote(tunnel) => {
            let path = tunnel.path();
            (Some(tunnel), format!(", {path}"), path)
        }
    };
    say(format!(
        "connected to \"{}\" ({}{description})",
        welcome.host_name,
        short_fingerprint(&welcome.host_fingerprint)
    ));
    Ok((
        client,
        welcome,
        reconnect::Connection {
            address: target.address.clone(),
            path,
            tunnel,
        },
    ))
}

pub enum FileExchange {
    Send(Vec<PathBuf>),
    Receive(PathBuf),
}

/// Prints how a transfer is going, every tenth of the way.
pub(crate) fn transfer_progress<'a>(say: &'a dyn Fn(String)) -> impl Fn(u8, u64, u64) -> bool + 'a {
    let last = std::cell::Cell::new(None);
    move |phase: u8, done: u64, total: u64| {
        if crate::signal::stopping() {
            return false;
        }
        let step = done.saturating_mul(100).checked_div(total).unwrap_or(100);
        let previous = last.get();
        if previous.is_none_or(|(old_phase, old_step)| {
            old_phase != phase || step >= old_step + 10 || (step == 100 && step != old_step)
        }) {
            last.set(Some((phase, step)));
            if phase == xv_viewer::core::FILE_WAITING_FOR_HOST {
                say("Waiting for the host to approve the destination.".into());
            } else {
                say(format!("{done}/{total} bytes"));
            }
        }
        true
    }
}

/// Runs `body` in a desktop session of its own, without a window or input, and ends the session.
pub(crate) fn brief_session<T>(
    paths: &Paths,
    host: &str,
    opts: &Options,
    body: impl FnOnce(&Client, u64, &dyn Fn(String)) -> Result<T>,
) -> Result<T> {
    brief_session_with_occupancy(paths, host, opts, false, body)
}

fn brief_session_with_occupancy<T>(
    paths: &Paths,
    host: &str,
    opts: &Options,
    only_idle: bool,
    body: impl FnOnce(&Client, u64, &dyn Fn(String)) -> Result<T>,
) -> Result<T> {
    let say = |text: String| {
        if !opts.quiet {
            eprintln!("{text}");
        }
    };
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let mut target = resolve(host, &Hosts::load(&viewer_dir), opts.remote.is_some())?;
    if only_idle && target.saved.is_none() {
        anyhow::bail!("Open a session to pair with this machine before sending files.");
    }
    let routes = routes_to(
        &mut target,
        paths,
        None,
        None,
        None,
        opts.remote.as_ref(),
        None,
    )?;
    let options = Options {
        pair_timeout: opts.pair_timeout,
        codec: Some("h264".into()),
        size: Some((320, 180)),
        fps: Some(10),
        bitrate: Some("1m".into()),
        ..Options::default()
    };
    crate::signal::install();
    let (client, _, connection) = connect_to(
        &target,
        &viewer_dir,
        routes,
        &options,
        None,
        !only_idle,
        &say,
    )?;
    if only_idle {
        if !client.supports_viewers() {
            client.disconnect();
            anyhow::bail!("This host cannot confirm it is free. Open a session to send files.");
        }
        if !client.follow_viewers()?.viewers.is_empty() {
            client.disconnect();
            return Err(fail(
                Code::Busy,
                "A viewer already has this machine open. Send files from that session.",
            ));
        }
    }
    client.set_local_input_enabled(false);
    let mut request = client.compatible_request(build_request(&options)?, &caps(&options));
    if connection.tunnel.is_some() {
        crate::remote::fit_media_datagram(&mut request);
    }
    let info = client
        .start(request, Counter::default())
        .map_err(start_error)?;
    let epoch = u64::from_le_bytes(info.token[..8].try_into().unwrap()).max(1);
    let result = body(&client, epoch, &say);
    if result.is_ok() {
        // Time for the host to note how the transfer ended before its session does (BL-311).
        std::thread::sleep(Duration::from_millis(200));
    }
    client.stop();
    client.disconnect();
    result
}

/// The same file offer as xv send, with structured progress for the launcher.
pub fn send_files_json(
    paths: &Paths,
    host: &str,
    opts: &Options,
    sources: Vec<PathBuf>,
    control_stdin: bool,
) -> Result<()> {
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, Read, Write};
    use streetlight_proto::transfer::Direction;
    use xv_ctl::viewer::{FileDirection, FilePhase, FileTransfer};

    let print = |row: &FileTransfer| {
        let mut stdout = std::io::stdout().lock();
        if serde_json::to_writer(&mut stdout, row).is_ok() {
            let _ = stdout.write_all(b"\n");
            let _ = stdout.flush();
        }
    };
    let rows: Vec<_> = sources
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let row = FileTransfer {
                id: index as u64 + 1,
                name: path.file_name().map_or_else(
                    || "Selected item".into(),
                    |name| name.to_string_lossy().into_owned(),
                ),
                direction: FileDirection::Upload,
                phase: FilePhase::Queued,
                bytes: 0,
                total: 0,
                elapsed_ms: 0,
                error: None,
            };
            print(&row);
            RefCell::new(row)
        })
        .collect();
    crate::signal::install();
    if control_stdin {
        std::thread::spawn(|| {
            let mut line = String::new();
            if std::io::stdin()
                .lock()
                .take(64)
                .read_line(&mut line)
                .is_ok()
                && line.trim() == "cancel"
            {
                crate::signal::request_stop();
            }
        });
    }
    let result = brief_session_with_occupancy(paths, host, opts, true, |client, epoch, _| {
        anyhow::ensure!(
            client.supports_file_transfer(),
            "host does not support file transfer"
        );
        anyhow::ensure!(
            client
                .permissions()
                .is_some_and(|grant| Direction::ToHost.allowed(grant)),
            "file transfer permission not granted"
        );
        for (source, row) in sources.iter().zip(&rows) {
            anyhow::ensure!(!crate::signal::stopping(), "transfer cancelled");
            let started = Instant::now();
            let last = Cell::new(None);
            let send = client.send_file_at(epoch, source, &|stage, bytes, total| {
                let mut row = row.borrow_mut();
                let phase = if stage == xv_viewer::core::FILE_WAITING_FOR_HOST {
                    FilePhase::Waiting
                } else {
                    FilePhase::Moving
                };
                if phase != row.phase
                    || last
                        .get()
                        .is_none_or(|last: Instant| last.elapsed() >= Duration::from_millis(200))
                {
                    last.set(Some(Instant::now()));
                    row.phase = phase;
                    row.bytes = bytes;
                    row.total = total;
                    row.elapsed_ms = started.elapsed().as_millis() as u64;
                    print(&row);
                }
                !crate::signal::stopping()
            });
            send?;
            let mut row = row.borrow_mut();
            row.phase = FilePhase::Complete;
            row.bytes = row.total;
            row.elapsed_ms = started.elapsed().as_millis() as u64;
            print(&row);
        }
        Ok(())
    });
    for mut row in rows
        .into_iter()
        .map(RefCell::into_inner)
        .filter(|row| !row.phase.finished())
    {
        row.phase = if crate::signal::stopping() {
            FilePhase::Cancelled
        } else {
            FilePhase::Failed
        };
        if let Err(error) = &result
            && row.phase == FilePhase::Failed
        {
            row.error = Some(format!("{error:#}"));
        }
        print(&row);
    }
    result
}

/// `xv send` and `xv recv`: the person at the host approves or offers each file.
pub fn exchange_files(
    paths: &Paths,
    host: &str,
    opts: &Options,
    exchange: FileExchange,
) -> Result<()> {
    use streetlight_proto::transfer::Direction;

    brief_session(paths, host, opts, |client, epoch, say| {
        anyhow::ensure!(
            client.supports_file_transfer(),
            "host does not support file transfer"
        );
        let direction = match &exchange {
            FileExchange::Send(_) => Direction::ToHost,
            FileExchange::Receive(_) => Direction::ToViewer,
        };
        anyhow::ensure!(
            client
                .permissions()
                .is_some_and(|grant| direction.allowed(grant)),
            "file transfer permission not granted"
        );
        match exchange {
            FileExchange::Send(sources) => {
                for source in sources {
                    let source = std::path::absolute(source)?;
                    say(format!("Offering {}", source.display()));
                    client.send_file_at(epoch, &source, &transfer_progress(say))?;
                    say(format!("Sent {}", source.display()));
                }
            }
            FileExchange::Receive(directory) => {
                let directory = std::path::absolute(directory)?;
                say("Waiting for a file offer from the host.".into());
                let deadline = Instant::now() + Duration::from_secs(110);
                let offer = loop {
                    anyhow::ensure!(!crate::signal::stopping(), "file transfer cancelled");
                    if let Some(offer) = client.offered_file_at(epoch)? {
                        break offer;
                    }
                    anyhow::ensure!(Instant::now() < deadline, "no file offer from the host");
                    std::thread::sleep(Duration::from_millis(200));
                };
                say(format!("Receiving {:?}", offer.manifest.name));
                client.receive_file_at(epoch, &offer, &directory, &transfer_progress(say))?;
                say(format!(
                    "Saved to {}",
                    directory.join(&offer.manifest.name).display()
                ));
            }
        }
        Ok(())
    })
}

pub fn list_apps(
    paths: &Paths,
    host: &str,
    opts: &Options,
    json: bool,
    paired_only: bool,
    artwork_dir: Option<&std::path::Path>,
) -> Result<()> {
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let mut target = resolve(host, &Hosts::load(&viewer_dir), opts.remote.is_some())?;
    if paired_only && target.saved.is_none() {
        anyhow::bail!("Open a session to pair with this machine before listing games.");
    }
    if let Some(dir) = artwork_dir {
        anyhow::ensure!(dir.is_dir(), "artwork directory does not exist");
    }
    let routes = routes_to(
        &mut target,
        paths,
        None,
        None,
        None,
        opts.remote.as_ref(),
        None,
    )?;
    let say = |text| {
        if !opts.quiet {
            eprintln!("{text}");
        }
    };
    let (client, welcome, _connection) =
        connect_to(&target, &viewer_dir, routes, opts, None, !paired_only, &say)?;
    let apps = client
        .app_details()
        .context("cannot list launchable apps on the server");
    let apps = apps?;
    let saved: Vec<_> = apps.iter().cloned().map(AppInfo::from).collect();
    remember_apps(&viewer_dir, &welcome.host_fingerprint, &saved);
    for app in apps {
        if json {
            let mut entry = serde_json::json!({ "id": app.id, "name": app.name });
            if let Some(uri) = app.launch_uri {
                entry["launch_uri"] = uri.into();
            }
            if let Some(url) = app.artwork_url {
                entry["artwork_url"] = url.into();
            }
            if let Some(dir) = artwork_dir
                && let Ok(Some(art)) = client.app_artwork(&app.id)
            {
                use std::io::Write;
                let extension = if art.starts_with(b"\x89PNG") {
                    ".png"
                } else {
                    ".jpg"
                };
                let mut file = tempfile::Builder::new()
                    .prefix("cover-")
                    .suffix(extension)
                    .tempfile_in(dir)?;
                file.write_all(&art)?;
                let (_, path) = file.keep()?;
                entry["artwork_file"] = serde_json::to_value(path)?;
            }
            println!("{}", entry);
        } else {
            println!("{}\t{}", app.id, app.name);
        }
    }
    client.disconnect();
    Ok(())
}

fn remember_apps(viewer_dir: &std::path::Path, fingerprint: &str, apps: &[AppInfo]) {
    if let Err(error) = Hosts::load(viewer_dir).remember_apps(fingerprint, apps) {
        tracing::debug!(%error, "could not save the host's app list");
    }
}

fn select_app<'a>(query: &str, apps: &'a [AppInfo], host: &str) -> Result<&'a AppInfo> {
    if let Some(exact) = apps.iter().find(|app| app.id == query) {
        return Ok(exact);
    }
    let mut matches = apps
        .iter()
        .filter(|app| app.name.eq_ignore_ascii_case(query));
    match (matches.next(), matches.next()) {
        (Some(app), None) => Ok(app),
        (Some(_), Some(_)) => Err(fail(
            Code::Usage,
            format!("more than one app is named {query:?}; use an ID from `xv apps {host}`"),
        )),
        _ => Err(fail(
            Code::Usage,
            format!("{host} has no app named {query:?}; see `xv apps {host}`"),
        )),
    }
}

/// What a short headless stream received, for `xv doctor`.
pub struct Trial {
    pub frames: u64,
    pub mbps: f64,
    pub lost: u64,
}

/// Streams from `address` for two seconds without a window. Pairs with nothing: an unpaired
/// server is an error.
pub fn trial_stream(paths: &Paths, address: &str, fingerprint: Option<&str>) -> Result<Trial> {
    let opts = Options {
        codec: Some("h264".into()),
        audio: false,
        quiet: true,
        ..Default::default()
    };
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let (client, welcome) = Client::connect_pinned(
        ConnectOptions {
            host: address.to_string(),
            client_name: crate::this_computer(),
            data_dir: viewer_dir,
            caps: caps(&opts),
        },
        fingerprint,
    )?;
    if !welcome.paired {
        client.disconnect();
        anyhow::bail!("not paired with {}", welcome.host_name);
    }
    let request = client.compatible_request(build_request(&opts)?, &caps(&opts));
    let frames = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let result = client.start_display(
        request,
        None,
        Counter {
            frames: frames.clone(),
            bytes: bytes.clone(),
        },
    );
    if result.is_ok() {
        std::thread::sleep(Duration::from_secs(2));
    }
    client.stop();
    client.disconnect();
    result?;
    let secs = started.elapsed().as_secs_f64();
    Ok(Trial {
        frames: frames.load(Ordering::Relaxed),
        mbps: bytes.load(Ordering::Relaxed) as f64 * 8.0 / secs / 1e6,
        lost: client.stats().frames_lost,
    })
}

/// Sets `hold` while this computer's own xv server has injected a viewer's input within the last
/// second (BL-108): with windows on both screens, two computers controlling each other would
/// otherwise send each pointer move round and round.
fn hold_while_controlled(server_dir: &std::path::Path, hold: &AtomicBool, done: &AtomicBool) {
    const RECENT_MS: u64 = 1000;
    while !done.load(Ordering::Relaxed) {
        let wait = match xv_ctl::call(server_dir, &xv_ctl::Request::Status) {
            Ok(xv_ctl::Reply::Status(s)) => {
                hold.store(
                    s.input_ms_ago.is_some_and(|ms| ms < RECENT_MS),
                    Ordering::Relaxed,
                );
                Duration::from_millis(200)
            }
            // No server here: check now and then in case one starts.
            _ => {
                hold.store(false, Ordering::Relaxed);
                Duration::from_secs(2)
            }
        };
        let until = Instant::now() + wait;
        while Instant::now() < until && !done.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The routes on which `saved` answers with its pinned identity, best first; or the reason why
/// there are none.
fn checked_routes(
    target: &Target,
    saved: &crate::hosts::Saved,
    known: &[String],
    via: Option<&route::Via>,
    hosts: &Hosts,
    found: route::Found,
) -> Result<Vec<route::Route>> {
    match found {
        route::Found::Routes(routes) => Ok(routes),
        route::Found::Others(others) => {
            // An address this host is saved at answers as another server: treat it as the
            // identity change it may be. Elsewhere it is only someone else's address now.
            let saved_at = |a: &str| {
                known
                    .iter()
                    .any(|k| crate::addr::with_port(k, crate::cli::CONTROL_PORT) == a)
            };
            if let Some((addr, actual)) = others.iter().find(|(a, _)| saved_at(a)) {
                let changed = IdentityChanged {
                    expected: Some(saved.fingerprint.clone()),
                    actual: actual.clone(),
                };
                let at = Target {
                    label: target.label.clone(),
                    address: addr.clone(),
                    saved: target.saved.clone(),
                };
                return Err(connect_error(changed.into(), &at, hosts));
            }
            Err(fail(
                Code::Unreachable,
                format!(
                    "cannot find {}: {} answered as other servers, and it did not answer anywhere else",
                    target.label,
                    others
                        .iter()
                        .map(|(a, _)| a.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ))
        }
        route::Found::Nothing(tried) => Err(fail(
            Code::Unreachable,
            format!(
                "cannot reach {}: no answer at {}{}. Is `xv server` running there, and is this \
                 machine on the same network or VPN? `xv doctor {}` checks the path",
                target.label,
                tried.join(", "),
                if matches!(via, Some(route::Via::Address(_))) {
                    ""
                } else {
                    ", and no xv server on this network announces it"
                },
                target.label
            ),
        )),
    }
}

fn window_options(
    opts: &Options,
    label: &str,
    hold: Arc<AtomicBool>,
) -> Result<xv_viewer::Options> {
    let keymap = opts
        .keymap
        .as_ref()
        .map(crate::config::KeyMap::compile)
        .transpose()?
        .unwrap_or_default();
    Ok(xv_viewer::Options {
        title: format!("xv — {label}"),
        view_only: opts.view_only,
        keymap,
        clipboard: opts.clipboard,
        clipboard_background: opts.clipboard_background,
        fullscreen: opts.fullscreen,
        hardware_decode: !opts.software_decode,
        require_hardware_decode: parse_codec(opts.codec.as_deref().unwrap_or("auto"))?
            == Codec::Auto,
        audio: opts.audio,
        audio_device: opts.audio_device.clone(),
        presentation: xv_viewer::PresentationProfile {
            name: opts.mode.name(),
            relative_pointer: opts.mode == crate::config::Mode::Play,
            gamepads: opts.gamepads,
            audio_buffer_ms: opts.audio_buffer_ms,
            immediate: opts.immediate,
        },
        shortcuts: opts.shortcuts.clone(),
        menu_shortcut: xv_viewer::MenuShortcut::new(opts.menu_buttons.as_ref(), opts.menu_hold_ms)
            .map_err(|e| fail(Code::Usage, e.to_string()))?,
        other_presentation: opts.other_presentation,
        vsync: opts.vsync,
        scaling: opts.scaling,
        tone_map: opts.tone_map,
        fit_to_stream: opts.resize_remote,
        frames: opts.frames,
        duration: opts.duration,
        stats_every: opts.stats_every,
        stats_json: opts.stats_json.clone(),
        replay_folder: opts.replay_folder.clone(),
        quiet: opts.quiet,
        input_hold: hold,
        session_process: opts.pipe.is_some(),
        connect_started: opts.connect_started,
    })
}

fn mode(client: &Client, opts: &Options) -> &'static str {
    match client.permissions() {
        _ if opts.view_only => "view only",
        Some(p) if p.control => "with control",
        Some(_) => "view only: the server has not allowed control",
        None => "",
    }
}

/// A connected client, what to stream, and how to reconnect.
struct Session {
    client: Arc<Client>,
    request: StreamRequest,
    profile: Option<VideoProfile>,
    display: Option<DisplayTarget>,
    plan: reconnect::Plan,
    connection: reconnect::Connection,
}

/// Starts the stream with `sink`, then keeps the link up from another thread while `run` goes.
fn supervised<S: MediaSink, T>(
    session: Session,
    opts: &Options,
    say: &dyn Fn(String),
    make_sink: impl Fn(KeyframeRequester) -> S + Send + 'static,
    run: impl FnOnce(&Arc<Link>) -> T,
) -> Result<(T, Arc<Link>)> {
    let Session {
        client,
        request,
        profile,
        display,
        mut plan,
        mut connection,
    } = session;
    let display_buttons = if opts.pipe.is_some()
        && !opts.headless
        && opts.curtain.is_none()
        && !matches!(display, Some(DisplayTarget::Match(_)))
        && std::env::var_os("XCAL_XV_VIEWER_THEME").is_some()
        && client.supports_displays()
    {
        client.displays().ok().map(|list| {
            let selected = if display == Some(DisplayTarget::All) {
                Some(0)
            } else {
                list.selection(display.as_ref())
                    .and_then(|matches| matches.first().copied())
                    .and_then(|selected| {
                        list.displays.iter().position(|item| item.id == selected.id)
                    })
                    .map(|index| index + 1)
            };
            (list.displays.len(), list.all, selected)
        })
    } else {
        None
    };
    stage(opts, Stage::StartStream)?;
    let info = client
        .start_session(
            request.clone(),
            display,
            opts.curtain,
            make_sink(client.keyframe_requester()),
        )
        .map_err(start_error)?;
    if let Err(error) = confirm_stream(&request, profile, &info) {
        client.stop();
        client.disconnect();
        return Err(error);
    }
    client.set_local_input_enabled(!opts.view_only);
    say(format!(
        "streaming {}×{}@{} {} {} ({})",
        info.width,
        info.height,
        info.fps,
        codec_name(info.codec),
        mode(&client, opts),
        selection_reason(profile, info.color),
    ));
    // A screenshot or a recording is not a session to report on.
    let record = (opts.capture.is_none() && !opts.invited)
        .then(|| crate::sessions::Recorder::start(&plan, &info, &connection.path, opts));
    let hooks = crate::hooks::Runner::new(opts.hooks.as_ref());
    let mut about = crate::hooks::About {
        host: plan.label.clone(),
        device: crate::this_computer(),
        fingerprint: plan.fingerprint.clone(),
        address: connection.address.clone(),
        reason: String::new(),
    };
    hooks.run(crate::hooks::Event::Connect, about.clone());
    if !opts.view_only && client.permissions().is_some_and(|p| p.control) {
        hooks.run(crate::hooks::Event::Control, about.clone());
    }
    let link = Link::new(client, info, true);
    link.set_path(connection.path.clone());
    link.set_display(opts.display.clone().unwrap_or_else(|| "main".into()));
    if let Some((count, all, selected)) = display_buttons {
        link.set_display_buttons(count, all, selected);
    }
    link.set_play(opts.mode == crate::config::Mode::Play);
    link.set_frame_rate_prompt_available(!opts.headless);
    let done = Arc::new(AtomicBool::new(false));
    let supervisor = {
        let (link, done) = (link.clone(), done.clone());
        std::thread::spawn(move || {
            reconnect::supervise(&link, &mut plan, &make_sink, &mut connection, &done);
            connection
        })
    };
    let recorder = {
        let (link, done) = (link.clone(), done.clone());
        std::thread::spawn(move || record.map(|record| record.follow(&link, &done)))
    };
    let microphone = opts
        .mic
        .or_else(|| {
            opts.pipe
                .as_ref()
                .map(|_| xv_viewer::microphone::Source::DefaultInput)
        })
        .map(|source| {
            link.set_microphone(opts.mic.is_some());
            let (link, done) = (link.clone(), done.clone());
            let (window, quiet) = (!opts.headless && !opts.kms, opts.quiet);
            std::thread::spawn(move || {
                let say = |text: String| match window {
                    true => link.notify(text),
                    false if !quiet => eprintln!("{text}"),
                    false => {}
                };
                xv_viewer::microphone::run(&link, source, &say, &done);
            })
        });
    let out = run(&link);
    done.store(true, Ordering::Relaxed);
    if let Some(microphone) = microphone {
        let _ = microphone.join();
    }
    let record = recorder.join();
    let _connection = supervisor.join().ok();
    if let Ok(Some(record)) = record {
        about.reason = record.finish(&link);
    }
    let client = link.client();
    client.stop();
    client.disconnect();
    hooks.run(crate::hooks::Event::Disconnect, about);
    Ok((out, link))
}

/// Shows the stream in a window until it closes.
fn show(
    session: Session,
    window: xv_viewer::Viewer,
    opts: &Options,
    say: &dyn Fn(String),
) -> Result<()> {
    let sinks = window.sinks();
    let thumbnail = (opts.save_last_frame && !opts.invited).then(|| {
        (
            session.plan.viewer_dir.clone(),
            session.plan.fingerprint.clone(),
        )
    });
    let mut last_picture = None;
    if !opts.quiet && !opts.view_only {
        say("Ctrl+Alt+Shift: Q quit, F fullscreen, V view only, M mute, S connection, T type the clipboard, I save a replay".into());
    }
    let (ended, link) = supervised(
        session,
        opts,
        say,
        move |k| sinks.make(k),
        |link| {
            stage(opts, Stage::OpenWindow)?;
            window.run_with_picture(
                link.clone(),
                &crate::signal::stopping,
                thumbnail.as_ref().map(|_| &mut last_picture),
            )
        },
    )?;
    let stats = link.client().stats();
    say(format!(
        "{} frames decoded, {} decode errors, {} lost and {} recovered",
        stats.frames_decoded, stats.decode_errors, stats.frames_lost, stats.frames_recovered
    ));
    let ended = ended?;
    if let Some(((directory, fingerprint), picture)) = thumbnail.zip(last_picture)
        && let Err(error) = crate::thumbnails::save(&directory, &fingerprint, &picture)
    {
        say(format!("could not save the last frame: {error:#}"));
    }
    if let Some(pipe) = &opts.pipe {
        pipe.ended(match ended {
            xv_viewer::Ended::Closed => EndReason::Closed,
            xv_viewer::Ended::Stopped => EndReason::Stopped,
            xv_viewer::Ended::Done => EndReason::Done,
            xv_viewer::Ended::Lost(_) => EndReason::Lost,
        });
    }
    match ended {
        xv_viewer::Ended::Lost(reason) => Err(fail(Code::ConnectionLost, reason)),
        _ => Ok(()),
    }
}

#[cfg(target_os = "linux")]
fn show_kms(
    session: Session,
    viewer: xv_viewer::kms::Viewer,
    opts: &Options,
    say: &dyn Fn(String),
) -> Result<()> {
    let sinks = viewer.sinks();
    let (ended, link) = supervised(session, opts, say, sinks, |link| {
        viewer.run(link, crate::signal::stopping)
    })?;
    let stats = link.client().stats();
    say(format!(
        "{} KMS frames presented, {} decode errors, {} lost",
        stats.frames_presented, stats.decode_errors, stats.frames_lost
    ));
    match ended? {
        xv_viewer::Ended::Lost(reason) => Err(fail(Code::ConnectionLost, reason)),
        _ => Ok(()),
    }
}

fn headless(session: Session, opts: &Options, say: &dyn Fn(String)) -> Result<()> {
    match opts.capture.clone() {
        None => count(session, opts, say),
        Some(Capture::Shot(file)) => shoot(session, opts, say, &file),
        Some(Capture::Record { file, length, .. }) => record(session, opts, say, file, length),
    }
}

/// `xv shot` and `xv record`: a session that only watches.
pub fn capture(
    paths: &Paths,
    config: &crate::config::Config,
    host: &str,
    source: crate::cli::SourceArgs,
    what: Capture,
    quiet: bool,
) -> Result<()> {
    let (Capture::Shot(file) | Capture::Record { file, .. }) = &what;
    let png = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if matches!(what, Capture::Shot(_)) && !png {
        return Err(fail(
            Code::Usage,
            format!("{} should end in .png", file.display()),
        ));
    }
    xv_viewer::capture::check_target(file).map_err(|e| fail(Code::Usage, e.to_string()))?;
    let flags = crate::cli::ViewArgs {
        display: source.display,
        size: source.size.or(Some((3840, 2160))),
        codec: Some(source.codec),
        via: source.via,
        pair_timeout: source.pair_timeout,
        view_only: true,
        no_clipboard: true,
        no_audio: !matches!(what, Capture::Record { audio: true, .. }),
        headless: true,
        ..Default::default()
    };
    let mut opts = Options::new(&flags, config, host, quiet);
    opts.capture = Some(what);
    opts.hooks = None;
    opts.replay_folder = None;
    run(paths, host, &opts)
}

/// Waits until `done`, a signal, or the end of the connection. Says why if it was the last.
fn wait_until(link: &Link, mut done: impl FnMut() -> bool) -> Option<String> {
    loop {
        if done() || crate::signal::stopping() {
            return None;
        }
        if let Some(reason) = link.ended() {
            return Some(reason);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

const FIRST_PICTURE: Duration = Duration::from_secs(10);

fn shoot(
    session: Session,
    opts: &Options,
    say: &dyn Fn(String),
    file: &std::path::Path,
) -> Result<()> {
    let shot = xv_viewer::capture::Shot::default();
    let sinks = shot.sinks(!opts.software_decode);
    let (lost, _) = supervised(session, opts, say, sinks, |link| {
        let started = Instant::now();
        wait_until(link, || shot.ready() || started.elapsed() >= FIRST_PICTURE)
    })?;
    if let Some(reason) = lost {
        return Err(fail(Code::ConnectionLost, reason));
    }
    let (file, width, height) = shot.save(file)?;
    say(format!("saved {} ({width}×{height})", file.display()));
    Ok(())
}

fn record(
    session: Session,
    opts: &Options,
    say: &dyn Fn(String),
    file: std::path::PathBuf,
    length: Option<Duration>,
) -> Result<()> {
    let recorder = xv_viewer::capture::Recorder::start(file)
        .map_err(|e| fail(Code::Usage, format!("{e:#}")))?;
    let (lost, link) = supervised(session, opts, say, recorder.sinks(), |link| {
        let asked = Instant::now();
        let mut started = None;
        wait_until(link, || {
            if started.is_none() && recorder.started() {
                started = Some(Instant::now());
                say(match length {
                    Some(length) => {
                        format!(
                            "recording for {}",
                            crate::sessions::length(length.as_secs_f64())
                        )
                    }
                    None => "recording; press Ctrl+C to stop".into(),
                });
            }
            recorder.failed()
                || match started {
                    Some(at) => length.is_some_and(|length| at.elapsed() >= length),
                    None => asked.elapsed() >= FIRST_PICTURE,
                }
        })
    })?;
    // The client holds the last sink, and the writer ends with it.
    drop(link);
    let done = recorder.finish();
    for file in &done.files {
        say(format!("saved {}", file.display()));
    }
    if let Some(error) = done.error {
        anyhow::bail!("the recording stopped after {:.0} s: {error}", done.seconds);
    }
    if let Some(reason) = lost {
        return Err(fail(Code::ConnectionLost, reason));
    }
    anyhow::ensure!(!done.files.is_empty(), "no picture arrived");
    say(format!(
        "recorded {}",
        crate::sessions::length(done.seconds)
    ));
    Ok(())
}

/// Counts what arrives, without a window or decoding (`--headless`).
fn count(session: Session, opts: &Options, say: &dyn Fn(String)) -> Result<()> {
    let frames = Arc::new(AtomicU64::new(0));
    let bytes = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    let make = {
        let (frames, bytes) = (frames.clone(), bytes.clone());
        move |_| Counter {
            frames: frames.clone(),
            bytes: bytes.clone(),
        }
    };
    let (outcome, _) = supervised(session, opts, say, make, |link| {
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let n = frames.load(Ordering::Relaxed);
            if crate::signal::stopping()
                || opts.frames.is_some_and(|want| n >= want)
                || opts.duration.is_some_and(|d| started.elapsed() >= d)
            {
                break Ok(());
            }
            if let Some(reason) = link.ended() {
                break Err(fail(Code::ConnectionLost, reason));
            }
        }
    })?;
    say(format!(
        "received {} frames ({:.1} MB) in {:.1} s",
        frames.load(Ordering::Relaxed),
        bytes.load(Ordering::Relaxed) as f64 / 1e6,
        started.elapsed().as_secs_f64()
    ));
    outcome
}

/// Where a PIN that this viewer did not make itself came from.
enum Known {
    Ssh,
    Invitation,
}

/// Asked for rather than taken as an argument, which other users of this computer could see.
fn invitation_pin() -> Result<String> {
    eprint!("PIN from the invitation: ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let pin = line.trim();
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(fail(Code::Usage, "an invitation's PIN has 4 digits"));
    }
    Ok(pin.into())
}

fn pair(
    client: &Client,
    welcome: &Welcome,
    preset: Option<(String, Known)>,
    timeout: Duration,
    say: &impl Fn(String),
    pipe: Option<&crate::session_pipe::Pipe>,
) -> Result<()> {
    let invited = matches!(preset, Some((_, Known::Invitation)));
    let pin = match preset {
        Some((pin, Known::Ssh)) => {
            say(format!("pairing with \"{}\" over ssh…", welcome.host_name));
            pin
        }
        Some((pin, Known::Invitation)) => {
            say(format!(
                "using the invitation to \"{}\"…",
                welcome.host_name
            ));
            pin
        }
        None => {
            let pin = xv_viewer::core::random_pin();
            if let Some(pipe) = pipe {
                let shown = Pin::try_from(pin.clone()).expect("xv makes four-digit PINs");
                pipe.emit(Event::ShowPin {
                    pin: shown,
                    fingerprint: short_fingerprint(&welcome.host_fingerprint),
                    timeout_seconds: timeout.as_secs(),
                });
            } else {
                say(format!(
                    "\"{}\" has not paired with this computer. On the server, type this PIN \
                 (or run `xv server pair {pin}` there):\n\n    {pin}\n\n\
                 waiting up to {} s for the server (fingerprint {})…",
                    welcome.host_name,
                    timeout.as_secs(),
                    short_fingerprint(&welcome.host_fingerprint)
                ));
            }
            pin
        }
    };
    let outcome = std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let pin = &pin;
        scope.spawn(move || {
            let _ = tx.send(client.pair_outcome(pin));
        });
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if crate::signal::stopping() || remaining.is_zero() {
                // Closing the connection ends the pairing call, so the scope can finish.
                client.disconnect();
                break None;
            }
            match rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
                Ok(result) => break Some(result),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break None,
            }
        }
    });
    let refused = |m: String| Err(fail(Code::PairingRefused, m));
    match outcome {
        Some(Ok(PairOutcome::Paired)) => {
            say(if invited {
                "let in as a guest"
            } else {
                "paired"
            }
            .into());
            Ok(())
        }
        Some(Ok(PairOutcome::Refused)) if invited => {
            refused("the invitation is not open; ask for a new one".into())
        }
        Some(Ok(PairOutcome::Refused)) => refused("the server refused to pair".into()),
        Some(Ok(PairOutcome::WrongPin)) if invited => {
            refused("that is not the invitation's PIN".into())
        }
        Some(Ok(PairOutcome::WrongPin)) if pipe.is_some() => {
            refused("the server entered a different PIN; not paired".into())
        }
        Some(Ok(PairOutcome::WrongPin)) => refused(format!(
            "the PIN typed on the server was not {pin}; not paired"
        )),
        Some(Err(_)) if pipe.is_some() => refused("pairing did not finish".into()),
        Some(Err(e)) => refused(format!("pairing did not finish: {e:#}")),
        None => refused(format!(
            "no answer from the server within {} s; not paired",
            timeout.as_secs()
        )),
    }
}

fn build_request(opts: &Options) -> Result<StreamRequest> {
    let codec = parse_codec(opts.codec.as_deref().unwrap_or("auto"))?;
    let color = if opts.hdr {
        if !matches!(codec, Codec::Auto | Codec::Av1 | Codec::Hevc) {
            return Err(fail(Code::Usage, "HDR10 uses HEVC or AV1"));
        }
        ColorSpace::Hdr10
    } else {
        match opts.bit_depth.unwrap_or(8) {
            8 => ColorSpace::Sdr709,
            10 if matches!(codec, Codec::Auto | Codec::Av1 | Codec::Hevc) => ColorSpace::Sdr70910,
            10 => return Err(fail(Code::Usage, "10-bit SDR uses HEVC or AV1")),
            _ => return Err(fail(Code::Usage, "bit depth must be 8 or 10")),
        }
    };
    let bitrate_kbps = opts
        .bitrate
        .as_deref()
        .map(parse_bitrate)
        .transpose()?
        .unwrap_or(20_000);
    let fps = opts.fps.unwrap_or(60);
    if !(1..=240).contains(&fps) {
        return Err(fail(
            Code::Usage,
            format!("fps {fps} should be between 1 and 240"),
        ));
    }
    let (width, height) = opts.size.unwrap_or((1920, 1080));
    Ok(StreamRequest {
        display: DisplayRequest {
            width,
            height,
            fps,
            scale: opts.display_scale.unwrap_or(1.0),
            virtual_display: opts.resize_remote || opts.match_displays || opts.curtain.is_some(),
        },
        codec,
        color,
        bitrate_kbps,
        fec_percent: 20,
        max_shard_bytes: 1200,
        pace_mbps: 0,
        app: None,
    })
}

fn select_display(client: &Client, wanted: Option<&str>) -> Result<Option<DisplayTarget>> {
    let Some(wanted) = wanted else {
        return Ok(None);
    };
    if !client.supports_displays() {
        return Err(fail(
            Code::Usage,
            "this server does not offer a choice of displays",
        ));
    }
    if wanted.eq_ignore_ascii_case("all") {
        return Ok(Some(DisplayTarget::All));
    }
    let list = client
        .displays()
        .context("asking the server for its displays")?;
    let n: usize = wanted.parse().map_err(|_| {
        fail(
            Code::Usage,
            format!("--display takes a number or \"all\", not \"{wanted}\""),
        )
    })?;
    let names = || {
        list.displays
            .iter()
            .enumerate()
            .map(|(i, d)| format!("{} {}", i + 1, d.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match n.checked_sub(1).and_then(|i| list.displays.get(i)) {
        Some(d) => Ok(Some(DisplayTarget::Display(d.id.clone()))),
        None => Err(fail(
            Code::Usage,
            format!("the server has no display {n}; it has {}", names()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_playback_and_transport_keep_sdr_as_the_default() {
        let mut opts = Options {
            codec: Some("hevc".into()),
            ..Default::default()
        };
        assert_eq!(build_request(&opts).unwrap().color, ColorSpace::Sdr709);
        assert!(!caps(&opts).hdr);
        opts.hdr = true;
        assert_eq!(build_request(&opts).unwrap().color, ColorSpace::Hdr10);
        opts.headless = true;
        assert_eq!(build_request(&opts).unwrap().color, ColorSpace::Hdr10);
        assert!(caps(&opts).hdr);
        opts.codec = Some("h264".into());
        assert!(build_request(&opts).is_err());
    }

    #[test]
    fn virtual_display_request_preserves_pixels_and_scale() {
        let opts = Options {
            size: Some((2280, 1280)),
            display_scale: Some(1.5),
            resize_remote: true,
            ..Default::default()
        };
        let display = build_request(&opts).unwrap().display;
        assert!(display.virtual_display);
        assert_eq!(
            (display.width, display.height, display.scale),
            (2280, 1280, 1.5)
        );
    }

    #[test]
    fn bitrates() {
        assert_eq!(parse_bitrate("20M").unwrap(), 20_000);
        assert_eq!(parse_bitrate("800k").unwrap(), 800);
        assert_eq!(parse_bitrate("2.5").unwrap(), 2_500);
        assert!(parse_bitrate("5k").is_err() && parse_bitrate("fast").is_err());
    }

    #[test]
    fn codecs() {
        assert_eq!(parse_codec("HEVC").unwrap(), Codec::Hevc);
        assert_eq!(crate::exit::code_of(&parse_codec("vp9").unwrap_err()), 1);
    }

    #[test]
    fn input_is_held_while_this_computer_is_being_controlled() {
        let dir = tempfile::tempdir().unwrap();
        let recent = Arc::new(AtomicU64::new(10));
        let r = recent.clone();
        xv_ctl::Listener::bind(dir.path())
            .unwrap()
            .spawn(move |_| {
                xv_ctl::Reply::Status(xv_ctl::ServerStatus {
                    name: "here".into(),
                    pid: 1,
                    version: "0".into(),
                    port: 1,
                    media_port: 2,
                    fingerprint: "ab".into(),
                    pending: None,
                    viewer: None,
                    stream: None,
                    encoder: None,
                    hardware_encode_profiles: Vec::new(),
                    input_integrity: None,
                    last_blocked_input_window: None,
                    devices: 0,
                    input_ms_ago: Some(r.load(Ordering::Relaxed)),
                    own_viewer: false,
                    paused_until: None,
                    curtain_available: false,
                    viewers_control: false,
                    watchers: Vec::new(),
                    lock_on_leave: None,
                })
            })
            .unwrap();
        let (hold, done) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let watcher = {
            let (dir, hold, done) = (dir.path().to_path_buf(), hold.clone(), done.clone());
            std::thread::spawn(move || hold_while_controlled(&dir, &hold, &done))
        };
        let until = |want: bool| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while hold.load(Ordering::Relaxed) != want {
                assert!(Instant::now() < deadline, "hold never became {want}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until(true);
        recent.store(5_000, Ordering::Relaxed);
        until(false);
        done.store(true, Ordering::Relaxed);
        watcher.join().unwrap();
    }

    #[test]
    fn start_errors_get_codes() {
        let code = |m: &str| crate::exit::code_of(&start_error(anyhow::anyhow!("{m}")));
        assert_eq!(code("no shared codec"), 6);
        assert_eq!(code("permission denied"), 5);
        assert_eq!(code("Mac capture did not start"), 10);
    }
}
