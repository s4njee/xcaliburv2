//! Isolated, camera-free stream benchmarks. The play fixture uses the same Streetlight
//! transport and xv software decoder as a session, with generated video and inputs.

mod encode;
mod scene;

use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use encode::{Encoder, MARKER_SIZE};
use serde::Serialize;
use streetlight_proto::control::{
    ClientCaps, Codec, ColorSpace, DisplayRequest, GamepadState, InputEvent, MouseButton,
    Permissions, StreamInfo, StreamRequest, pad_buttons,
};
use streetlight_proto::media::FrameOrigin;
use xv_server::desktop::{DesktopPlatform, Service, StreamFormat};
use xv_viewer::core::{Client, ConnectOptions, MediaSink, VideoContext, VideoFrame};
use xv_viewer::decode::{Decoder, Picture};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const PLAY_FPS: u32 = 120;
const WORK_FPS: u32 = 60;
const MOUSE_HZ: u32 = 1000;
const MOUSE: usize = 0;
const PAD: usize = 1;
const KEY: usize = 2;
const CLICK: usize = 3;
const MARKERS: usize = 4;
const KEY_A: u16 = 30;
const PROBE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, clap::ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scenario {
    /// 120 fps motion, 1000 Hz relative mouse input, and a controller stick sweep.
    Play,
    /// Send a key, mouse click, relative mouse move, and controller button through to video.
    Input,
    /// Static desktop, refreshed six times a second.
    Still,
    /// Source code scrolling smoothly at 60 fps.
    Scroll,
    /// Moving full-screen video test pattern at 60 fps.
    Video,
    /// A small window being dragged across a stationary desktop.
    Drag,
    /// A line of code appearing character by character.
    Typing,
    /// Send a known 10,000-count relative sweep through the control channel.
    Sweep,
}

impl Scenario {
    fn fps(self) -> u32 {
        if self.sends_input() {
            PLAY_FPS
        } else {
            WORK_FPS
        }
    }

    fn source_hz(self) -> u32 {
        match self {
            Self::Still => 6,
            _ => self.fps(),
        }
    }

    fn sends_input(self) -> bool {
        matches!(self, Self::Play | Self::Input)
    }
}

#[derive(Default)]
struct Platform {
    capture: Mutex<Option<u64>>,
    markers: AtomicU8,
    relative_x: AtomicI64,
    relative_y: AtomicI64,
}

impl DesktopPlatform for Platform {
    fn start(&self, epoch: u64, _: &StreamFormat) -> Result<(), String> {
        *self.capture.lock().unwrap() = Some(epoch);
        Ok(())
    }

    fn stop(&self, _: u64) {
        *self.capture.lock().unwrap() = None;
    }

    fn accepts_gamepads(&self) -> bool {
        true
    }

    fn input(&self, epoch: u64, event: InputEvent) {
        if *self.capture.lock().unwrap() != Some(epoch) {
            return;
        }
        if let InputEvent::MouseMove { dx, dy } = event {
            self.relative_x.fetch_add(i64::from(dx), Ordering::Relaxed);
            self.relative_y.fetch_add(i64::from(dy), Ordering::Relaxed);
        }
        let bit = match event {
            InputEvent::MouseMove { dy: 1.., .. } => MOUSE,
            InputEvent::Gamepad(pad) if pad.rx == i16::MAX || pad.buttons & pad_buttons::A != 0 => {
                PAD
            }
            InputEvent::Key {
                code: KEY_A,
                down: true,
            } => KEY,
            InputEvent::MouseButton {
                button: MouseButton::Left,
                down: true,
            } => CLICK,
            _ => return,
        };
        self.markers.fetch_xor(1 << bit, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Probe {
    sent: u64,
    pending: Option<(Instant, bool)>,
    latency: Vec<Duration>,
}

impl Probe {
    fn send(&mut self, now: Instant, visible: bool) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.sent += 1;
        self.pending = Some((now, !visible));
        true
    }

    fn observe(&mut self, now: Instant, visible: bool) {
        if let Some((sent, expected)) = self.pending
            && visible == expected
            && now >= sent
        {
            self.latency.push(now - sent);
            self.pending = None;
        }
    }

    fn report(&self) -> ProbeReport {
        ProbeReport {
            sent: self.sent,
            received: self.latency.len(),
            latency_ms: Percentiles::of(&self.latency),
        }
    }
}

struct Measurements {
    start: Instant,
    end: Instant,
    last_picture: Option<Instant>,
    markers: u8,
    frames: u64,
    refreshes: u64,
    decode_errors: u64,
    decode: Vec<Duration>,
    intervals: Vec<Duration>,
    probes: [Probe; MARKERS],
}

impl Measurements {
    fn picture(&mut self, now: Instant, bits: u8, decode: Duration, origin: FrameOrigin) {
        self.markers = bits;
        for (bit, probe) in self.probes.iter_mut().enumerate() {
            probe.observe(now, bits & (1 << bit) != 0);
        }
        if now >= self.start && now < self.end {
            if let Some(previous) = self.last_picture.replace(now) {
                self.intervals.push(now - previous);
            }
            self.frames += 1;
            self.refreshes += u64::from(origin == FrameOrigin::Refresh);
            self.decode.push(decode);
        }
    }

    fn probe(&mut self, now: Instant, bit: usize) -> bool {
        self.probes[bit].send(now, self.markers & (1 << bit) != 0)
    }
}

#[derive(Serialize)]
struct Percentiles {
    p50: f64,
    p95: f64,
    p99: f64,
}

impl Percentiles {
    fn of(samples: &[Duration]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let rank = |p: usize| sorted[(sorted.len() * p).div_ceil(100) - 1].as_secs_f64() * 1000.0;
        Some(Self {
            p50: rank(50),
            p95: rank(95),
            p99: rank(99),
        })
    }
}

#[derive(Serialize)]
struct ProbeReport {
    sent: u64,
    received: usize,
    latency_ms: Option<Percentiles>,
}

struct Sink {
    decoder: Decoder,
    measurements: Arc<Mutex<Measurements>>,
}

impl MediaSink for Sink {
    fn video(&mut self, frame: VideoFrame) {
        self.video_with_context(frame, VideoContext::default());
    }

    fn video_with_context(&mut self, frame: VideoFrame, context: VideoContext) {
        let decode_started = Instant::now();
        match self.decoder.decode(&frame.data) {
            Ok(Some(picture)) => {
                let now = Instant::now();
                self.measurements.lock().unwrap().picture(
                    now,
                    marker_bits(&picture),
                    now - decode_started,
                    context.origin,
                );
            }
            Ok(None) => {}
            Err(error) => {
                self.measurements.lock().unwrap().decode_errors += 1;
                tracing::warn!(%error, "benchmark decode");
            }
        }
    }

    fn audio(&mut self, _: &[u8]) {}
}

fn marker_bits(picture: &Picture) -> u8 {
    let center = MARKER_SIZE / 2;
    (0..MARKERS).fold(0, |mask, bit| {
        let offset = center * picture.width as usize + bit * MARKER_SIZE + center;
        mask | (u8::from(picture.planes[0][offset] > 128) << bit)
    })
}

pub fn run(scenario: Scenario, duration: Duration) -> Result<()> {
    let report = measure(scenario, duration, true)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if matches!(scenario, Scenario::Sweep) {
        let relative = &report["relative_counts"];
        ensure!(
            relative["received_x"] == relative["sent_x"]
                && relative["received_y"] == relative["sent_y"],
            "relative sweep did not preserve all counts"
        );
    }
    Ok(())
}

fn measure(
    scenario: Scenario,
    duration: Duration,
    gamepad_grant: bool,
) -> Result<serde_json::Value> {
    let fps = scenario.fps();
    let source_hz = scenario.source_hz();
    let mut encoder = Encoder::new(WIDTH, HEIGHT, fps)?;
    let decoder = Decoder::new(Codec::H264, false)?;

    let dir = tempfile::tempdir().context("create private benchmark state")?;
    let mut config = xv_server::service_config("xv bench", &dir.path().join("host"), WIDTH, HEIGHT);
    config.control_port = 0;
    config.media_port = 0;
    config.loopback_only = true;
    config.audio = false;
    config.max_fps = fps;
    config.new_device_permissions = Permissions::basic(true, true, false);
    let platform = Arc::new(Platform::default());
    let server = Service::open(config, platform.clone())?;
    let (client, _) = Client::connect_pinned(
        ConnectOptions {
            host: format!("127.0.0.1:{}", server.port()),
            client_name: "xv bench viewer".into(),
            data_dir: dir.path().join("viewer"),
            caps: ClientCaps {
                codecs: vec![Codec::H264],
                hdr: false,
                max_width: WIDTH,
                max_height: HEIGHT,
                max_fps: fps,
                cursor_metadata: false,
                audio_channels: 0,
            },
        },
        Some(&server.fingerprint()),
    )?;
    pair(&server, &client)?;
    if scenario.sends_input() && gamepad_grant {
        let viewer = server
            .status()
            .devices
            .into_iter()
            .next()
            .context("benchmark pair did not persist")?;
        server.set_device_policy_with_gamepad(&viewer.fingerprint, viewer.permissions, true)?;
    }

    let warmup = Instant::now() + Duration::from_millis(500);
    let end = warmup + duration;
    let measurements = Arc::new(Mutex::new(Measurements {
        start: warmup,
        end,
        last_picture: None,
        markers: 0,
        frames: 0,
        refreshes: 0,
        decode_errors: 0,
        decode: Vec::new(),
        intervals: Vec::new(),
        probes: Default::default(),
    }));
    let info = client.start(
        StreamRequest {
            display: DisplayRequest {
                width: WIDTH,
                height: HEIGHT,
                fps,
                scale: 1.0,
                virtual_display: false,
            },
            codec: Codec::H264,
            color: ColorSpace::Sdr709,
            bitrate_kbps: 20_000,
            fec_percent: 20,
            max_shard_bytes: 1200,
            pace_mbps: 0,
            app: None,
        },
        Sink {
            decoder,
            measurements: measurements.clone(),
        },
    )?;
    check_format(&info, fps)?;
    let epoch = platform
        .capture
        .lock()
        .unwrap()
        .context("benchmark source did not start")?;
    #[cfg(test)]
    {
        let sent = server.gamepad_rumble(epoch, 2, 1000, 2000, 250);
        assert_eq!(sent, gamepad_grant);
        if gamepad_grant {
            let deadline = Instant::now() + Duration::from_millis(100);
            loop {
                if let Some(message) = client.take_gamepad_rumble().first() {
                    assert_eq!(
                        (message.id, message.low, message.high, message.duration_ms),
                        (2, 1000, 2000, 250)
                    );
                    break;
                }
                assert!(Instant::now() < deadline, "gamepad rumble did not arrive");
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
    let video_start = Instant::now();

    let mut capture_to_encoded = Vec::new();
    let (encoded, encoded_bytes, process_cpu, (mouse_sent, pad_sent)) =
        thread::scope(|scope| -> Result<_> {
            let input = match scenario {
                Scenario::Sweep => Some(scope.spawn(|| drive_sweep(&client, warmup))),
                _ if scenario.sends_input() => {
                    Some(scope.spawn(|| drive_input(scenario, &client, &measurements, warmup, end)))
                }
                _ => None,
            };
            let mut encoded = 0u64;
            let mut encoded_bytes = 0u64;
            let mut cpu_start = None;
            for tick in Ticks::new(video_start, source_hz, end) {
                let started = Instant::now();
                if started >= warmup && encoded == 0 {
                    cpu_start = process_cpu_time().map(|cpu| (cpu, started));
                }
                let capture = streetlight_proto::now_us();
                let Some(control) = server.video_controls(epoch) else {
                    anyhow::bail!("benchmark stream stopped");
                };
                let markers = platform.markers.load(Ordering::Relaxed);
                let (data, keyframe) =
                    encoder.frame(scenario, tick as usize, markers, control.keyframe)?;
                if started >= warmup {
                    capture_to_encoded.push(started.elapsed());
                    encoded += 1;
                    encoded_bytes += data.len() as u64;
                }
                let origin = if matches!(scenario, Scenario::Still) && tick != 0 {
                    FrameOrigin::Refresh
                } else {
                    FrameOrigin::Capture
                };
                server.video_with_origin(epoch, data, keyframe, capture as u32, origin);
            }
            let process_cpu = cpu_start
                .zip(process_cpu_time())
                .map(|((before, wall), after)| {
                    100.0 * after.saturating_sub(before).as_secs_f64()
                        / wall.elapsed().as_secs_f64()
                });
            Ok((
                encoded,
                encoded_bytes,
                process_cpu,
                input.map_or((0, 0), |thread| {
                    thread.join().expect("benchmark input thread panicked")
                }),
            ))
        })?;
    // Allow the last pictures to reach the sink before stopping its media thread.
    thread::sleep(Duration::from_millis(100));
    client.stop();
    let clock = client.clock_report();
    let host_now = streetlight_proto::now_us();
    let loopback_reference_error =
        clock.map(|_| host_now.abs_diff(client.host_to_local_us(host_now as u32)));

    let measured = measurements.lock().unwrap();
    ensure!(
        measured.frames > 1,
        "benchmark received fewer than two decoded pictures"
    );
    let gap_limit = Duration::from_secs_f64(2.0 / f64::from(source_hz));
    let mut json = serde_json::json!({
        "scenario": scenario,
        "path": "loopback",
        "video": { "width": WIDTH, "height": HEIGHT, "target_fps": fps, "source_hz": source_hz, "codec": "h264",
                   "encoder": "libx264", "decoder": "software" },
        "seconds": duration.as_secs_f64(),
        "endpoint": "decoded_marker",
        "one_way_clock": clock,
        "loopback_clock_reference_error_us": loopback_reference_error,
        "frames_encoded": encoded,
        "frames_decoded": measured.frames,
        "frames_refreshed": measured.refreshes,
        "fps": measured.frames as f64 / duration.as_secs_f64(),
        "encoded_bitrate_mbps": (encoded_bytes * 8) as f64 / duration.as_secs_f64() / 1_000_000.0,
        "loopback_cpu_pct_of_one_core": process_cpu,
        "decode_errors": measured.decode_errors,
        "frame_stages_ms": {
            "capture_to_encoded": Percentiles::of(&capture_to_encoded),
            "decode": Percentiles::of(&measured.decode),
        },
        "frame_time_ms": Percentiles::of(&measured.intervals),
        "frame_gaps_over_two_frames": measured.intervals.iter().filter(|&&gap| gap > gap_limit).count(),
    });
    if scenario.sends_input() {
        json["relative_mouse"] = serde_json::json!({
            "target_hz": MOUSE_HZ, "events_sent": mouse_sent,
            "input_to_decoded_marker": measured.probes[MOUSE].report(),
        });
        json["controller"] = serde_json::json!({
            "events_sent": pad_sent,
            "stimulus": if matches!(scenario, Scenario::Play) { "stick" } else { "button" },
            "input_to_decoded_marker": measured.probes[PAD].report(),
        });
    }
    if matches!(scenario, Scenario::Input) {
        for (kind, bit) in [("key", KEY), ("mouse_click", CLICK)] {
            json[kind] = serde_json::json!({
                "input_to_decoded_marker": measured.probes[bit].report()
            });
        }
    }
    let received_x = platform.relative_x.load(Ordering::Relaxed);
    let received_y = platform.relative_y.load(Ordering::Relaxed);
    if matches!(scenario, Scenario::Sweep) {
        json["relative_counts"] = serde_json::json!({
            "sent_x": 10_000, "sent_y": -10_000, "received_x": received_x, "received_y": received_y,
        });
    }
    Ok(json)
}

#[cfg(unix)]
fn process_cpu_time() -> Option<Duration> {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes one timespec and retains no pointer.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut stamp) };
    (status == 0).then(|| Duration::new(stamp.tv_sec as u64, stamp.tv_nsec as u32))
}

#[cfg(not(unix))]
fn process_cpu_time() -> Option<Duration> {
    None
}

fn check_format(info: &StreamInfo, fps: u32) -> Result<()> {
    ensure!(
        (info.width, info.height, info.fps, info.codec) == (WIDTH, HEIGHT, fps, Codec::H264),
        "benchmark stream negotiated {}x{} at {} fps ({:?})",
        info.width,
        info.height,
        info.fps,
        info.codec
    );
    Ok(())
}

fn pair(server: &Service, client: &Client) -> Result<()> {
    let pin = xv_viewer::core::random_pin();
    thread::scope(|scope| {
        let approval = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if let Some(prompt) = server.status().pending
                    && server.respond(prompt.owner, Some(&pin), true, false)
                {
                    return;
                }
                thread::sleep(Duration::from_millis(2));
            }
            server.halt();
        });
        let paired = client.pair(&pin);
        approval.join().expect("benchmark pairing thread panicked");
        ensure!(paired?, "benchmark loopback pairing was refused");
        Ok(())
    })
}

fn drive_input(
    scenario: Scenario,
    client: &Client,
    measurements: &Mutex<Measurements>,
    start: Instant,
    end: Instant,
) -> (u64, u64) {
    let mut mouse_sent = 0;
    let mut pad_sent = 0;
    let mut next_mouse_probe = start;
    let mut next_pad_probe = start + Duration::from_millis(137);
    let mut next_key_probe = start + Duration::from_millis(63);
    let mut next_click_probe = start + Duration::from_millis(191);
    let mut next_pad = start;
    for _ in Ticks::new(start, MOUSE_HZ, end) {
        let now = Instant::now();
        let can_probe = now + Duration::from_millis(100) < end;
        let mouse_marker = can_probe && now >= next_mouse_probe && {
            next_mouse_probe = now + PROBE_INTERVAL;
            measurements.lock().unwrap().probe(Instant::now(), MOUSE)
        };
        client.send_input(InputEvent::MouseMove {
            dx: 1,
            dy: i32::from(mouse_marker),
        });
        mouse_sent += 1;
        let pad_marker = can_probe && now >= next_pad_probe && {
            next_pad_probe = now + PROBE_INTERVAL;
            measurements.lock().unwrap().probe(Instant::now(), PAD)
        };
        if now >= next_pad || pad_marker {
            let phase = now.saturating_duration_since(start).as_secs_f64() * std::f64::consts::TAU;
            let (rx, buttons) = match (pad_marker, scenario) {
                (true, Scenario::Play) => (i16::MAX, 0),
                (true, Scenario::Input) => (0, pad_buttons::A),
                _ => (0, 0),
            };
            client.send_input(InputEvent::Gamepad(GamepadState {
                lx: (phase.sin() * f64::from(i16::MAX)) as i16,
                ly: (phase.cos() * f64::from(i16::MAX)) as i16,
                rx,
                buttons,
                ..Default::default()
            }));
            pad_sent += 1;
            next_pad = now + Duration::from_secs_f64(1.0 / f64::from(PLAY_FPS));
        }
        if matches!(scenario, Scenario::Input) && can_probe {
            if now >= next_key_probe {
                next_key_probe = now + PROBE_INTERVAL;
                if measurements.lock().unwrap().probe(Instant::now(), KEY) {
                    for down in [true, false] {
                        client.send_input(InputEvent::Key { code: KEY_A, down });
                    }
                }
            }
            if now >= next_click_probe {
                next_click_probe = now + PROBE_INTERVAL;
                if measurements.lock().unwrap().probe(Instant::now(), CLICK) {
                    for down in [true, false] {
                        client.send_input(InputEvent::MouseButton {
                            button: MouseButton::Left,
                            down,
                        });
                    }
                }
            }
        }
    }
    client.send_input(InputEvent::GamepadDisconnected { id: 0 });
    (mouse_sent, pad_sent)
}

fn drive_sweep(client: &Client, start: Instant) -> (u64, u64) {
    for i in 0..1000 {
        let due = start + Duration::from_millis(i);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            thread::sleep(wait);
        }
        client.send_input(InputEvent::MouseMove { dx: 10, dy: -10 });
    }
    (1000, 0)
}

/// Deadlines relative to one epoch. Skip missed slots instead of sending stale work in a burst.
struct Ticks {
    start: Instant,
    rate: u32,
    end: Instant,
    next: u64,
}

impl Ticks {
    fn new(start: Instant, rate: u32, end: Instant) -> Self {
        Self {
            start,
            rate,
            end,
            next: 0,
        }
    }
}

impl Iterator for Ticks {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        let rate = u128::from(self.rate);
        let deadline = self.start
            + Duration::from_nanos((u128::from(self.next) * 1_000_000_000 / rate) as u64);
        if deadline >= self.end {
            return None;
        }
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            thread::sleep(wait);
        }
        let now = Instant::now();
        if now >= self.end {
            return None;
        }
        let slot =
            (now.saturating_duration_since(self.start).as_nanos() * rate / 1_000_000_000) as u64;
        let tick = self.next.max(slot);
        self.next = tick + 1;
        Some(tick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_without_the_gamepad_grant_cannot_deliver_a_controller_button() {
        let report = measure(Scenario::Input, Duration::from_secs(2), false).unwrap();
        let controller = &report["controller"]["input_to_decoded_marker"];
        assert!(controller["sent"].as_u64().unwrap() > 0);
        assert_eq!(controller["received"], 0);
        assert!(
            report["key"]["input_to_decoded_marker"]["received"]
                .as_u64()
                .unwrap()
                > 0
        );
    }

    #[test]
    fn paired_controller_receives_rumble_from_the_host() {
        measure(Scenario::Input, Duration::from_secs(2), true).unwrap();
    }
}
