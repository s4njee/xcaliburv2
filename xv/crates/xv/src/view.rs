//! `xv HOST` (XV-201): connect, pair if needed, and receive the stream.
//!
//! The stream is shown in a window (E8, in `xv-viewer`) until it is closed, Ctrl+C, or the
//! server goes away. The hidden `--headless` flag counts frames without a window, for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use xv_viewer::core::{
    Client, ClientCaps, Codec, ColorSpace, ConnectOptions, DisplayRequest, DisplayTarget,
    IdentityChanged, MediaSink, PairOutcome, StreamRequest, VideoFrame, Welcome,
};

use crate::config::{Paths, ViewerDefaults};
use crate::exit::{Code, fail};
use crate::hosts::{Hosts, short_fingerprint};
use crate::{reconnect, route};
use xv_viewer::Link;
use xv_viewer::core::KeyframeRequester;

/// What to view and how: the command line merged over `config.toml`.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub display: Option<String>,
    pub codec: Option<String>,
    pub bitrate: Option<String>,
    pub fps: Option<u32>,
    pub view_only: bool,
    pub audio: bool,
    pub audio_device: Option<String>,
    pub fullscreen: bool,
    /// Exit 0 after this many frames (tests).
    pub frames: Option<u64>,
    pub duration: Option<Duration>,
    pub stats_every: Option<Duration>,
    pub stats_json: Option<std::path::PathBuf>,
    pub software_decode: bool,
    pub headless: bool,
    /// Give up on an unanswered pairing after this long.
    pub pair_timeout: Duration,
    /// `--via`: one address, or one local interface.
    pub via: Option<String>,
    pub quiet: bool,
}

impl Options {
    pub fn new(flags: &crate::cli::ViewArgs, defaults: ViewerDefaults, quiet: bool) -> Self {
        Self {
            display: flags.display.clone().or(defaults.display),
            codec: defaults.codec,
            bitrate: defaults.bitrate,
            fps: defaults.fps,
            view_only: flags.view_only || defaults.view_only.unwrap_or(false),
            audio: !flags.no_audio && defaults.audio.unwrap_or(true),
            audio_device: flags.audio_device.clone().or(defaults.audio_device),
            fullscreen: flags.fullscreen || defaults.fullscreen.unwrap_or(false),
            frames: flags.frames,
            duration: flags.duration.map(Duration::from_secs_f64),
            stats_every: flags.stats_every.map(Duration::from_secs_f64),
            stats_json: flags.stats_json.clone(),
            software_decode: flags.software_decode,
            headless: flags.headless,
            pair_timeout: Duration::from_secs(flags.pair_timeout.unwrap_or(60)),
            via: flags.via.clone(),
            quiet,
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

fn resolve(host: &str, hosts: &Hosts) -> Result<Target> {
    if let Some(saved) = hosts.find(host)? {
        return Ok(Target {
            label: saved.name.clone(),
            address: saved.address.clone(),
            saved: Some(saved),
        });
    }
    let address = crate::addr::with_port(host, crate::cli::CONTROL_PORT);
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

fn caps(opts: &Options) -> ClientCaps {
    ClientCaps {
        codecs: vec![Codec::H264],
        hdr: false,
        max_width: 3840,
        max_height: 2160,
        max_fps: 120,
        cursor_metadata: false,
        audio_channels: if opts.audio { 2 } else { 0 },
    }
}

pub fn parse_codec(text: &str) -> Result<Codec> {
    match text.to_ascii_lowercase().as_str() {
        "h264" | "h.264" | "avc" => Ok(Codec::H264),
        "h265" | "h.265" | "hevc" => Ok(Codec::Hevc),
        "av1" => Ok(Codec::Av1),
        "auto" => Ok(Codec::Auto),
        _ => Err(fail(
            Code::Usage,
            format!("unknown codec \"{text}\" (h264, hevc, av1 or auto)"),
        )),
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

fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "H.264",
        Codec::Hevc => "HEVC",
        Codec::Av1 => "AV1",
        Codec::Auto => "auto",
    }
}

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
        return fail(
            Code::IdentityChanged,
            format!(
                "the server at {} is not the one saved as \"{name}\".\n  saved:     {}\n  presented: {}\n\
                 It may have been reinstalled, or something else is answering at that address. Compare the \
                 fingerprint `xv server status` prints there. If it is right, run `xv hosts forget {name}` \
                 and connect again to pair",
                target.address,
                expected
                    .as_deref()
                    .map_or("unknown".into(), group_fingerprint),
                group_fingerprint(&changed.actual),
            ),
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

/// The whole fingerprint in groups of four.
fn group_fingerprint(fp: &str) -> String {
    fp.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

fn start_error(err: anyhow::Error) -> anyhow::Error {
    let text = format!("{err:#}");
    let lower = text.to_ascii_lowercase();
    let code = if lower.contains("codec") {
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

pub fn run(paths: &Paths, host: &str, opts: &Options) -> Result<()> {
    if opts.audio_device.as_deref() == Some("list") {
        for name in xv_viewer::audio::output_devices() {
            println!("{name}");
        }
        return Ok(());
    }
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let target = resolve(host, &Hosts::load(&viewer_dir))?;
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
        if !opts.quiet {
            eprintln!("{text}")
        }
    };
    let viewer_dir = paths.ensure(&paths.viewer_dir())?;
    let mut hosts = Hosts::load(&viewer_dir);
    let via = opts.via.as_deref().map(route::Via::parse);
    // A saved host is looked for by identity on every route it may be on (BL-102, BL-103).
    let routes = match (&ticket, &target.saved) {
        (None, Some(saved)) => {
            let chosen = find_routes(&target, saved, &viewer_dir, via.as_ref(), &hosts)?;
            target.address = chosen[0].addr.clone();
            chosen
        }
        _ => {
            if let Some(route::Via::Address(a)) = &via {
                target.address = a.clone();
            }
            Vec::new()
        }
    };
    let request = build_request(opts)?;
    let hold = Arc::new(AtomicBool::new(false));
    // Open the window's event loop first, so a missing graphical session fails before pairing.
    let mut window = if opts.headless {
        None
    } else {
        Some(xv_viewer::Viewer::new(window_options(
            opts,
            &target.label,
            hold.clone(),
        ))?)
    };
    let connect_opts = ConnectOptions {
        host: target.address.clone(),
        client_name: crate::this_computer(),
        data_dir: viewer_dir.clone(),
        caps: caps(opts),
    };

    say(match routes.first() {
        Some(r) => format!(
            "connecting to {} ({}, {})…",
            target.label,
            target.address,
            r.describe()
        ),
        None => format!("connecting to {} ({})…", target.label, target.address),
    });
    let expected = ticket
        .as_ref()
        .map(|t| t.fingerprint.clone())
        .or_else(|| target.saved.as_ref().map(|s| s.fingerprint.clone()));
    let (client, welcome) = Client::connect_pinned(connect_opts, expected.as_deref())
        .map_err(|e| connect_error(e, &target, &hosts))?;
    if !welcome.paired {
        // Paired, or let in as a guest: either way the session goes on over this connection.
        pair(
            &client,
            &welcome,
            ticket.as_ref().map(|t| t.pin.as_str()),
            opts.pair_timeout,
            &say,
        )?;
    }
    hosts = Hosts::load(&viewer_dir);
    hosts.note_typed_address(&welcome.host_fingerprint, &target.address)?;
    if let Some((chosen, others)) = routes.split_first()
        && let Err(e) =
            route::Routes::load(&viewer_dir).remember(&welcome.host_fingerprint, chosen, others)
    {
        tracing::debug!("routes.json: {e:#}");
    }
    say(format!(
        "connected to \"{}\" ({})",
        welcome.host_name,
        short_fingerprint(&welcome.host_fingerprint)
    ));

    // Viewing this computer's own server: control would chase its own pointer (BL-108).
    let mut own = opts.clone();
    if !opts.view_only
        && crate::serve::own_server_fingerprint(paths)
            .is_some_and(|fp| fp.eq_ignore_ascii_case(&welcome.host_fingerprint))
    {
        own.view_only = true;
        if let Some(w) = window.as_mut() {
            w.force_view_only();
        }
        say(
            "this is this computer's own xv server: view only, since control would chase its own pointer"
                .into(),
        );
    }
    let opts = &own;

    let display = select_display(&client, opts.display.as_deref())?;
    // What a reconnection needs (BL-101). Not for `xv ssh`, whose server ends with the session.
    let plan = ticket.is_none().then(|| reconnect::Plan {
        label: target.label.clone(),
        fingerprint: welcome.host_fingerprint.clone(),
        known: std::iter::once(target.address.clone())
            .chain(target.saved.iter().flat_map(|s| s.known.clone()))
            .collect(),
        via: via.clone(),
        viewer_dir: viewer_dir.clone(),
        caps: caps(opts),
        request: request.clone(),
        display: display.clone(),
        view_only: opts.view_only,
        quiet: opts.quiet,
    });
    let request = client.compatible_request(request, &caps(opts));
    let client = Arc::new(client);
    let address = target.address.clone();
    crate::signal::install();
    let done = Arc::new(AtomicBool::new(false));
    let watcher = (!opts.view_only).then(|| {
        let (dir, hold, done) = (paths.server_dir(), hold.clone(), done.clone());
        std::thread::spawn(move || hold_while_controlled(&dir, &hold, &done))
    });
    let session = Session {
        client,
        request,
        display,
        plan,
        address,
    };
    let result = match window {
        Some(window) => show(session, window, opts, &say),
        None => count(session, opts, &say),
    };
    done.store(true, Ordering::Relaxed);
    if let Some(w) = watcher {
        let _ = w.join();
    }
    result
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
fn find_routes(
    target: &Target,
    saved: &crate::hosts::Saved,
    viewer_dir: &std::path::Path,
    via: Option<&route::Via>,
    hosts: &Hosts,
) -> Result<Vec<route::Route>> {
    let mut known = vec![target.address.clone()];
    known.extend(saved.known.iter().cloned());
    match route::find(&saved.fingerprint, &known, viewer_dir, via, true) {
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

fn window_options(opts: &Options, label: &str, hold: Arc<AtomicBool>) -> xv_viewer::Options {
    xv_viewer::Options {
        title: format!("xv — {label}"),
        view_only: opts.view_only,
        fullscreen: opts.fullscreen,
        hardware_decode: !opts.software_decode,
        audio: opts.audio,
        audio_device: opts.audio_device.clone(),
        frames: opts.frames,
        duration: opts.duration,
        stats_every: opts.stats_every,
        stats_json: opts.stats_json.clone(),
        quiet: opts.quiet,
        input_hold: hold,
    }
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
    display: Option<DisplayTarget>,
    plan: Option<reconnect::Plan>,
    /// The address in use.
    address: String,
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
        display,
        plan,
        address,
    } = session;
    let info = client
        .start_display(request, display, make_sink(client.keyframe_requester()))
        .map_err(start_error)?;
    client.set_local_input_enabled(!opts.view_only);
    say(format!(
        "streaming {}×{}@{} {} {}",
        info.width,
        info.height,
        info.fps,
        codec_name(info.codec),
        mode(&client, opts)
    ));
    let link = Link::new(client, info, plan.is_some());
    let done = Arc::new(AtomicBool::new(false));
    let supervisor = plan.map(|plan| {
        let (link, done) = (link.clone(), done.clone());
        std::thread::spawn(move || {
            reconnect::supervise(&link, &plan, &make_sink, address, &done);
        })
    });
    let out = run(&link);
    done.store(true, Ordering::Relaxed);
    if let Some(s) = supervisor {
        let _ = s.join();
    }
    let client = link.client();
    client.stop();
    client.disconnect();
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
    if !opts.quiet && !opts.view_only {
        say("Ctrl+Alt+Shift: Q quit, F fullscreen, V view only, M mute, S stats".into());
    }
    let (ended, link) = supervised(
        session,
        opts,
        say,
        move |k| sinks.make(k),
        |link| window.run(link.clone(), &crate::signal::stopping),
    )?;
    let stats = link.client().stats();
    say(format!(
        "{} frames decoded, {} decode errors, {} lost and {} recovered",
        stats.frames_decoded, stats.decode_errors, stats.frames_lost, stats.frames_recovered
    ));
    match ended? {
        xv_viewer::Ended::Lost(reason) => Err(fail(Code::ConnectionLost, reason)),
        _ => Ok(()),
    }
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

fn pair(
    client: &Client,
    welcome: &Welcome,
    preset: Option<&str>,
    timeout: Duration,
    say: &impl Fn(String),
) -> Result<()> {
    let pin = match preset {
        Some(pin) => {
            say(format!("pairing with \"{}\" over ssh…", welcome.host_name));
            pin.to_string()
        }
        None => {
            let pin = xv_viewer::core::random_pin();
            say(format!(
                "\"{}\" has not paired with this computer. On the server, type this PIN \
                 (or run `xv server pair {pin}` there):\n\n    {pin}\n\n\
                 waiting up to {} s for the server (fingerprint {})…",
                welcome.host_name,
                timeout.as_secs(),
                short_fingerprint(&welcome.host_fingerprint)
            ));
            pin
        }
    };
    let outcome = std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let pin = &pin;
        scope.spawn(move || {
            let _ = tx.send(client.pair_outcome(pin));
        });
        match rx.recv_timeout(timeout) {
            Ok(result) => Some(result),
            Err(_) => {
                // Closing the connection ends the pairing call, so the scope can finish.
                client.disconnect();
                None
            }
        }
    });
    let refused = |m: String| Err(fail(Code::PairingRefused, m));
    match outcome {
        Some(Ok(PairOutcome::Paired)) => {
            say("paired".into());
            Ok(())
        }
        Some(Ok(PairOutcome::Refused)) => refused("the server refused to pair".into()),
        Some(Ok(PairOutcome::WrongPin)) => refused(format!(
            "the PIN typed on the server was not {pin}; not paired"
        )),
        Some(Err(e)) => refused(format!("pairing did not finish: {e:#}")),
        None => refused(format!(
            "no answer from the server within {} s; not paired",
            timeout.as_secs()
        )),
    }
}

fn build_request(opts: &Options) -> Result<StreamRequest> {
    let codec = opts
        .codec
        .as_deref()
        .map(parse_codec)
        .transpose()?
        .unwrap_or(Codec::H264);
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
    Ok(StreamRequest {
        display: DisplayRequest {
            width: 1920,
            height: 1080,
            fps,
            scale: 1.0,
            virtual_display: false,
        },
        codec,
        color: ColorSpace::Sdr709,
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
                    devices: 0,
                    input_ms_ago: Some(r.load(Ordering::Relaxed)),
                    own_viewer: false,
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
