//! Opus → speakers (XV-906): Opus packet-loss concealment, mute, and a playout queue whose depth
//! follows the network (BL-110). Adapted from Streetlight's Linux client.
//!
//! The queue starts playing once it holds the target delay. The target rides out the measured
//! arrival jitter, rises after each underrun, and comes back down while the network is calm,
//! between 20 and 200 ms. Above the target plus 40 ms the oldest samples are dropped, so a burst
//! never turns into lasting delay.
//!
//! cpal's ALSA backend does not recover from an xrun reported as POLLERR, so a failed stream is
//! rebuilt from the media thread, at most once a second. Each rebuild looks for the output
//! device again, so an unplugged device falls back to the default one.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// Playout delay bounds, and the slack above the target before old samples are dropped.
const MIN_MS: f64 = 20.0;
const MAX_MS: f64 = 200.0;
const SLACK_MS: usize = 40;
/// Give up on sound after this many failed streams.
const MAX_REBUILDS: u64 = 20;

/// Interleaved samples in `ms` milliseconds.
fn samples(ms: usize) -> usize {
    RATE as usize * CHANNELS * ms / 1000
}

/// The output devices this computer has, default first, for `--audio-device list`.
pub fn output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.name().ok());
    let mut names: Vec<String> = host
        .output_devices()
        .map(|list| list.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    names.dedup();
    if let Some(d) = &default {
        names.retain(|n| n != d);
        names.insert(0, format!("{d} (default)"));
    }
    names
}

/// The output device whose name contains `wanted` (any case), else the default one.
fn pick(wanted: Option<&str>) -> Result<cpal::Device> {
    let host = cpal::default_host();
    if let Some(wanted) = wanted {
        let w = wanted.to_lowercase();
        if let Some(d) = host.output_devices().ok().and_then(|mut list| {
            list.find(|d| d.name().is_ok_and(|n| n.to_lowercase().contains(&w)))
        }) {
            return Ok(d);
        }
    }
    host.default_output_device()
        .context("no audio output device")
}

/// How far back the arrival spread looks.
const WINDOW: Duration = Duration::from_secs(10);

/// Chooses the playout delay from packet arrivals and underruns.
///
/// Each packet's transit is its arrival time minus its place in the audio. The spread between
/// the earliest and latest transit over the last 10 s is the delay that would have ridden out
/// every stall in that time; a margin goes on top. A windowed spread also absorbs clock drift.
#[derive(Debug)]
pub(crate) struct Playout {
    start: Instant,
    /// Milliseconds of audio received or concealed so far.
    media_ms: f64,
    /// (arrival, transit in ms) over the last WINDOW.
    transits: VecDeque<(Instant, f64)>,
    /// Raised by underruns, lowered while calm.
    floor_ms: f64,
    underruns: u64,
    last_underrun: Option<Instant>,
    last_decay: Instant,
    pub target_ms: usize,
}

impl Playout {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            start: now,
            media_ms: 0.0,
            transits: VecDeque::new(),
            floor_ms: MIN_MS,
            underruns: 0,
            last_underrun: None,
            last_decay: now,
            target_ms: MIN_MS as usize,
        }
    }

    /// A packet holding `duration_ms` of audio arrived at `now`.
    pub(crate) fn arrived(&mut self, now: Instant, duration_ms: f64) {
        let transit = now.duration_since(self.start).as_secs_f64() * 1000.0 - self.media_ms;
        self.transits.push_back((now, transit));
        while self
            .transits
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > WINDOW)
        {
            self.transits.pop_front();
        }
        self.media_ms += duration_ms;
    }

    /// A lost packet of `duration_ms` was concealed: the audio moved on without an arrival.
    pub(crate) fn concealed(&mut self, duration_ms: f64) {
        self.media_ms += duration_ms;
    }

    /// The spread of transit times in the window, in ms.
    fn spread_ms(&self) -> f64 {
        let (lo, hi) = self
            .transits
            .iter()
            .fold((f64::MAX, f64::MIN), |(lo, hi), (_, t)| {
                (lo.min(*t), hi.max(*t))
            });
        if lo > hi { 0.0 } else { hi - lo }
    }

    /// Folds in the stream's underrun count and returns the target delay in ms.
    pub(crate) fn update(&mut self, now: Instant, underruns: u64) -> usize {
        if underruns > self.underruns {
            tracing::debug!(
                "audio underrun ({underruns} so far) at {} ms delay, transit spread {:.0} ms",
                self.target_ms,
                self.spread_ms()
            );
            // Each underrun costs a gap of silence: make the next one much less likely.
            self.floor_ms = (self.floor_ms.max(self.target_ms as f64) + 20.0).min(MAX_MS);
            self.underruns = underruns;
            self.last_underrun = Some(now);
            self.last_decay = now;
        } else if self
            .last_underrun
            .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(15))
            && now.duration_since(self.last_decay) >= Duration::from_secs(5)
        {
            self.floor_ms = (self.floor_ms - 5.0).max(MIN_MS);
            self.last_decay = now;
        }
        let from_jitter = 10.0 + self.spread_ms();
        self.target_ms = from_jitter.max(self.floor_ms).clamp(MIN_MS, MAX_MS) as usize;
        self.target_ms
    }
}

pub struct AudioOut {
    dec: opus::Decoder,
    device: cpal::Device,
    wanted: Option<String>,
    queue: Arc<Mutex<VecDeque<f32>>>,
    pcm: Vec<f32>,
    pub underruns: Arc<AtomicU64>,
    /// Streams that failed.
    pub errors: Arc<AtomicU64>,
    pub muted: Arc<AtomicBool>,
    /// The playout delay, in interleaved samples, read by the output callback.
    target: Arc<AtomicUsize>,
    playout: Playout,
    last_update: Instant,
    broken: Arc<AtomicBool>,
    fixed: bool,
    last_build: Instant,
    stream: Option<cpal::Stream>,
}

// cpal::Stream is !Send on some backends; it is only touched from the media thread that made it.
unsafe impl Send for AudioOut {}

impl AudioOut {
    /// Plays on the output device whose name contains `device`, or the default one.
    pub fn new(muted: Arc<AtomicBool>, device: Option<String>) -> Result<Self> {
        let picked = pick(device.as_deref())?;
        if let Some(want) = &device {
            let name = picked.name().unwrap_or_default();
            if !name.to_lowercase().contains(&want.to_lowercase()) {
                tracing::warn!(
                    "no audio output matches \"{want}\"; using {name}. Outputs: {}",
                    output_devices().join(", ")
                );
            }
        }
        let now = Instant::now();
        let mut out = Self {
            dec: opus::Decoder::new(RATE, opus::Channels::Stereo)?,
            device: picked,
            wanted: device,
            queue: Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize))),
            pcm: vec![0.0; 5760 * CHANNELS],
            underruns: Arc::new(AtomicU64::new(0)),
            errors: Arc::new(AtomicU64::new(0)),
            muted,
            target: Arc::new(AtomicUsize::new(samples(MIN_MS as usize))),
            playout: Playout::new(now),
            last_update: now,
            broken: Arc::new(AtomicBool::new(false)),
            fixed: true,
            last_build: now,
            stream: None,
        };
        out.build()?;
        Ok(out)
    }

    /// The playout delay now, in ms.
    pub fn delay_ms(&self) -> usize {
        self.playout.target_ms
    }

    fn build(&mut self) -> Result<()> {
        self.stream = None;
        self.broken.store(false, Ordering::Relaxed);
        self.last_build = Instant::now();
        let make = |buffer: cpal::BufferSize| {
            let (q, under, broken, mute, target) = (
                self.queue.clone(),
                self.underruns.clone(),
                self.broken.clone(),
                self.muted.clone(),
                self.target.clone(),
            );
            let mut primed = false;
            self.device.build_output_stream(
                &cpal::StreamConfig {
                    channels: CHANNELS as u16,
                    sample_rate: cpal::SampleRate(RATE),
                    buffer_size: buffer,
                },
                move |out: &mut [f32], _| {
                    let mut q = q.lock().unwrap();
                    let target = target.load(Ordering::Relaxed).max(out.len());
                    if !primed && q.len() < target {
                        out.fill(0.0);
                        return;
                    }
                    primed = true;
                    if q.len() < out.len() {
                        under.fetch_add(1, Ordering::Relaxed);
                        primed = false;
                    }
                    let silent = mute.load(Ordering::Relaxed);
                    for s in out.iter_mut() {
                        let v = q.pop_front().unwrap_or(0.0);
                        *s = if silent { 0.0 } else { v };
                    }
                },
                move |e| {
                    if !broken.swap(true, Ordering::Relaxed) {
                        tracing::debug!("audio output: {e}");
                    }
                },
                None,
            )
        };
        let stream = if self.fixed {
            make(cpal::BufferSize::Fixed(480)).or_else(|e| {
                tracing::debug!(
                    "audio: a 10 ms buffer was refused ({e}); using the device default"
                );
                self.fixed = false;
                make(cpal::BufferSize::Default)
            })?
        } else {
            make(cpal::BufferSize::Default)?
        };
        stream.play()?;
        self.stream = Some(stream);
        Ok(())
    }

    /// Rebuilds a failed stream; false once sound has been given up on.
    fn healthy(&mut self) -> bool {
        if !self.broken.load(Ordering::Relaxed) {
            return self.stream.is_some();
        }
        if self.last_build.elapsed() < Duration::from_secs(1) {
            return false;
        }
        let failures = self.errors.fetch_add(1, Ordering::Relaxed) + 1;
        if failures > MAX_REBUILDS {
            if self.stream.take().is_some() {
                tracing::warn!("audio output keeps failing; no more sound this session");
            }
            return false;
        }
        // Repeated failures with the 10 ms buffer: let the device pick its own size.
        if failures >= 3 {
            self.fixed = false;
        }
        // The device may have been unplugged: look again, falling back to the default.
        if let Ok(device) = pick(self.wanted.as_deref()) {
            self.device = device;
        }
        self.queue.lock().unwrap().clear();
        match self.build() {
            Ok(()) => {
                tracing::info!(
                    "audio output restarted on {}",
                    self.device.name().unwrap_or_default()
                );
                true
            }
            Err(e) => {
                tracing::warn!("audio output: {e:#}");
                self.broken.store(true, Ordering::Relaxed);
                false
            }
        }
    }

    /// One Opus packet; an empty one conceals a lost 5 ms packet.
    pub fn push(&mut self, packet: &[u8]) {
        let lost = packet.is_empty();
        let out = if lost {
            &mut self.pcm[..240 * CHANNELS]
        } else {
            &mut self.pcm[..]
        };
        // Decode even while the output is down, so Opus state stays in step.
        let Ok(n) = self.dec.decode_float(packet, out, lost) else {
            return;
        };
        let now = Instant::now();
        // Concealed packets arrive with the next real one, not on their own clock.
        let ms = n as f64 * 1000.0 / RATE as f64;
        if lost {
            self.playout.concealed(ms);
        } else {
            self.playout.arrived(now, ms);
        }
        if now.duration_since(self.last_update) >= Duration::from_millis(250) {
            self.last_update = now;
            let before = self.playout.target_ms;
            let ms = self
                .playout
                .update(now, self.underruns.load(Ordering::Relaxed));
            if ms != before {
                tracing::debug!("audio playout delay {before} → {ms} ms");
            }
            self.target.store(samples(ms), Ordering::Relaxed);
        }
        if !self.healthy() {
            return;
        }
        let mut q = self.queue.lock().unwrap();
        q.extend(&self.pcm[..n * CHANNELS]);
        let target = self.target.load(Ordering::Relaxed);
        if q.len() > target + samples(SLACK_MS) {
            let excess = q.len() - target;
            q.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_packets_keep_the_delay_low() {
        let start = Instant::now();
        let mut p = Playout::new(start);
        for i in 0..400 {
            p.arrived(start + Duration::from_millis(5 * i), 5.0);
        }
        assert_eq!(p.update(start + Duration::from_secs(2), 0), 20);
    }

    #[test]
    fn jitter_and_underruns_raise_it_and_calm_brings_it_back() {
        let start = Instant::now();
        let mut p = Playout::new(start);
        // Wi-Fi: packets bunched up after 40 ms stalls.
        let mut t = start;
        for i in 0..400 {
            t += Duration::from_millis(if i % 8 == 0 { 40 } else { 0 });
            p.arrived(t, 5.0);
        }
        let jittery = p.update(t, 0);
        assert!(jittery > 40, "{jittery} ms");
        // An underrun raises the floor by 20 ms past the current target.
        let raised = p.update(t, 1);
        assert!(raised >= jittery + 19, "{raised} ms after an underrun");
        assert!(p.update(t, 50) <= 200, "never above 200 ms");
        // Then 60 calm seconds of steady packets.
        for i in 0..12_000 {
            p.arrived(t + Duration::from_millis(5 * i), 5.0);
            if i % 50 == 0 {
                p.update(t + Duration::from_millis(5 * i), 50);
            }
        }
        let calm = p.update(t + Duration::from_secs(60), 50);
        assert!(calm < raised, "came back down: {calm} ms");
    }
}
