//! A console viewer that keeps HEVC decoder surfaces in DMA-BUF until the HDMI page flip.
mod display;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use streetlight_client_core::{
    Codec, ColorSpace, KeyframeRequester, MediaSink, StreamInfo, VideoFrame, now_us,
};
use streetlight_proto::video_caps::VideoProfile;

use crate::audio::AudioOut;
use crate::decode::pi::{self, Picture, RequestDecoder};
use crate::gamepads::Gamepads;
use crate::menu::{self, Change, SessionMenu};
use crate::{Ended, Link, LinkState, Options, Report};

pub fn decode_profiles() -> &'static [VideoProfile] {
    if pi::available() {
        &[VideoProfile::HevcMain]
    } else {
        &[]
    }
}

pub struct Viewer {
    display: display::Display,
    shared: Arc<Mutex<Mailbox>>,
    opts: Options,
}

impl Viewer {
    pub fn new(opts: Options) -> Result<Self> {
        ensure!(
            !decode_profiles().is_empty(),
            "direct TV playback requires Raspberry Pi's V4L2 Request HEVC decoder"
        );
        Ok(Self {
            display: display::Display::open()?,
            shared: Arc::default(),
            opts,
        })
    }

    pub fn metrics(&self) -> (u32, u32, u32) {
        self.display.metrics()
    }

    pub fn force_view_only(&mut self) {
        self.opts.view_only = true;
    }

    pub fn sinks(&self) -> impl Fn(KeyframeRequester) -> Sink + Send + 'static + use<> {
        let (node, shared, opts) = (
            self.display.node().to_owned(),
            self.shared.clone(),
            self.opts.clone(),
        );
        move |keyframes| Sink {
            node: node.clone(),
            shared: shared.clone(),
            epoch: 0,
            decoder: None,
            audio: None,
            want_audio: opts.audio,
            audio_device: opts.audio_device.clone(),
            audio_buffer_ms: opts.presentation.audio_buffer_ms,
            keyframes,
            last_audio: Instant::now(),
        }
    }

    pub fn run(mut self, link: &Arc<Link>, stop: impl Fn() -> bool) -> Result<Ended> {
        let mut pads = Gamepads::new()
            .inspect_err(|e| tracing::warn!(%e, "controller input unavailable"))
            .ok();
        link.set_frame_rate_prompt_available(pads.is_some());
        let mut menu = SessionMenu::default();
        let shortcut = self.opts.menu_shortcut;
        let started = Instant::now();
        let mut last_report = started;
        let mut displayed = 0u64;
        let mut generation = link.generation();
        let mut client = link.client();
        let mut epoch = stream_epoch(&link.info());
        let result = loop {
            if stop() {
                break Ended::Stopped;
            }
            if let Some(reason) = link.ended() {
                break Ended::Lost(reason);
            }
            if self.opts.frames.is_some_and(|frames| displayed >= frames)
                || self
                    .opts
                    .duration
                    .is_some_and(|duration| started.elapsed() >= duration)
            {
                break Ended::Done;
            }
            if generation != link.generation() {
                if let Some(pads) = pads.as_mut() {
                    pads.forward(&client, &mut menu, false, shortcut);
                    pads.suspend().for_each(drop);
                    menu.reset_input();
                }
                generation = link.generation();
                client = link.client();
                epoch = stream_epoch(&link.info());
            }
            let mut redraw =
                pads.is_some() && menu.sync_rate_prompt(link.lower_frame_rate_pending());
            if let Some(pads) = pads.as_mut() {
                let forward = self.opts.presentation.gamepads
                    && !self.opts.view_only
                    && !self
                        .opts
                        .input_hold
                        .load(std::sync::atomic::Ordering::Relaxed)
                    && matches!(link.state(), LinkState::Up)
                    && client.supports_gamepad_grants()
                    && client.permissions().is_some_and(|p| p.control);
                let now = Instant::now();
                let change = menu.update(pads.poll(now), now, shortcut);
                pads.forward(
                    &client,
                    &mut menu,
                    forward && change != Change::Quit,
                    shortcut,
                );
                match change {
                    Change::Quit => break Ended::Closed,
                    Change::AnswerRate(accept) => {
                        link.answer_lower_frame_rate(accept);
                        redraw = true;
                    }
                    Change::Redraw => redraw = true,
                    // Not offered here.
                    Change::Do(_) | Change::None => {}
                }
            }
            if redraw {
                if menu.open {
                    self.display
                        .show_menu(&menu::image(menu.selected == 1, menu.rate_prompt))?;
                } else {
                    self.display.hide_menu()?;
                }
            }
            let (frame, reports) = {
                let mut mailbox = self.shared.lock().unwrap();
                if mailbox.epoch == epoch {
                    (mailbox.frame.take(), std::mem::take(&mut mailbox.reports))
                } else {
                    (None, Vec::new())
                }
            };
            for report in reports {
                match report {
                    Report::Say(text) => tracing::info!("{text}"),
                    Report::Decoder(name) => tracing::info!(%name, "KMS decoder"),
                    Report::Decoded(us) => client.report_decode(us),
                    Report::DecodeError(error) => {
                        client.report_decode_error();
                        tracing::debug!(%error, "KMS frame decode failed");
                    }
                    Report::Audio {
                        underruns, errors, ..
                    } => client.report_audio_stats(underruns, errors),
                }
            }
            if let Some(frame) = frame.filter(|_| !menu.open) {
                let presented = self.display.present(frame.picture)?;
                client.report_presentation(frame.decoded, frame.capture, presented);
                displayed += 1;
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
            let stats_period = self.opts.stats_every.unwrap_or(Duration::from_secs(5));
            if last_report.elapsed() >= stats_period {
                report_stats(&client, &self.opts, displayed, started.elapsed())?;
                last_report = Instant::now();
            }
        };
        if let Some(pads) = &pads {
            pads.forward(&client, &mut menu, false, shortcut);
        }
        report_stats(&client, &self.opts, displayed, started.elapsed())?;
        Ok(result)
    }
}

fn report_stats(
    client: &streetlight_client_core::Client,
    opts: &Options,
    shown: u64,
    elapsed: Duration,
) -> Result<()> {
    if opts.stats_every.is_none() && opts.stats_json.is_none() {
        return Ok(());
    }
    let stats = client.stats();
    let latency = client.latency_report();
    if opts.stats_every.is_some() && !opts.quiet {
        eprintln!(
            "KMS stats: {} shown, {} decoded, {} lost, {} decode errors",
            shown, stats.frames_decoded, stats.frames_lost, stats.decode_errors
        );
        eprintln!("KMS latency {}", serde_json::to_string(&latency)?);
    }
    if let Some(path) = &opts.stats_json {
        let mut value = serde_json::to_value(stats)?;
        value["frames_shown"] = shown.into();
        value["seconds"] = elapsed.as_secs_f64().into();
        value["latency"] = serde_json::to_value(latency)?;
        std::fs::write(path, serde_json::to_vec_pretty(&value)?)?;
    }
    Ok(())
}

fn stream_epoch(info: &StreamInfo) -> u64 {
    u64::from_le_bytes(info.token[..8].try_into().unwrap())
}

#[derive(Default)]
struct Mailbox {
    epoch: u64,
    frame: Option<Frame>,
    reports: Vec<Report>,
}

struct Frame {
    picture: Picture,
    decoded: u64,
    capture: u32,
}

pub struct Sink {
    node: String,
    shared: Arc<Mutex<Mailbox>>,
    epoch: u64,
    decoder: Option<RequestDecoder>,
    audio: Option<AudioOut>,
    want_audio: bool,
    audio_device: Option<String>,
    audio_buffer_ms: u16,
    keyframes: KeyframeRequester,
    last_audio: Instant,
}

impl MediaSink for Sink {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        ensure!(
            info.codec == Codec::Hevc && info.color == ColorSpace::Sdr709,
            "KMS requires 8-bit HEVC with BT.709 limited range"
        );
        self.decoder = Some(RequestDecoder::new(&self.node)?);
        self.epoch = stream_epoch(info);
        *self.shared.lock().unwrap() = Mailbox {
            epoch: self.epoch,
            reports: vec![Report::Decoder(format!(
                "HEVC V4L2 Request on {}",
                self.node
            ))],
            ..Default::default()
        };
        if self.want_audio && info.audio_channels > 0 {
            self.audio = AudioOut::new(
                Arc::new(AtomicBool::new(false)),
                self.audio_device.clone(),
                self.audio_buffer_ms,
                info.audio_channels,
            )
            .inspect_err(|e| tracing::warn!(%e, "KMS audio unavailable"))
            .ok();
        }
        Ok(())
    }

    fn video(&mut self, frame: VideoFrame) {
        let Some(decoder) = self.decoder.as_mut() else {
            return;
        };
        let start = now_us();
        let result = decoder.decode(&frame.data);
        let mut mailbox = self.shared.lock().unwrap();
        if mailbox.epoch != self.epoch {
            return;
        }
        match result {
            Ok(Some(picture)) => {
                let decoded = now_us();
                mailbox
                    .reports
                    .push(Report::Decoded(decoded.saturating_sub(start) as u32));
                mailbox.frame = Some(Frame {
                    picture,
                    decoded,
                    capture: frame.capture_us,
                });
            }
            Ok(None) => {}
            Err(error) => {
                mailbox
                    .reports
                    .push(Report::DecodeError(format!("{error:#}")));
                self.keyframes.request();
            }
        }
    }

    fn audio(&mut self, packet: &[u8]) {
        if let Some(audio) = self.audio.as_mut() {
            audio.push(packet);
            if self.last_audio.elapsed() >= Duration::from_secs(1) {
                use std::sync::atomic::Ordering;
                let mut mailbox = self.shared.lock().unwrap();
                if mailbox.epoch == self.epoch {
                    mailbox.reports.push(Report::Audio {
                        underruns: audio.underruns.load(Ordering::Relaxed),
                        errors: audio.errors.load(Ordering::Relaxed),
                        delay_ms: audio.delay_ms(),
                    });
                }
                self.last_audio = Instant::now();
            }
        }
    }

    fn audio_lost(&mut self) {
        self.audio(&[]);
    }
}
