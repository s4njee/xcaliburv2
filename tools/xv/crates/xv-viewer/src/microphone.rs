//! `--mic` (BL-215): this computer's default input, sent to the server while the server takes it.
//!
//! Streetlight encodes it as Opus and turns it off on the server when control moves or the grant
//! goes. This keeps asking, so the microphone comes back after a reconnect or a new grant.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use streetlight_client_core::Client;

use crate::{Link, LinkState};

const RATE: u32 = 48_000;
const TICK: Duration = Duration::from_millis(20);
const RETRY: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    DefaultInput,
    /// A quiet tone, for tests: no device is opened.
    Tone,
}

/// Something that records for one connection. Dropping it stops the recording.
enum Recording {
    Device {
        _stream: cpal::Stream,
        failed: mpsc::Receiver<String>,
    },
    Tone {
        sent: u64,
        since: Instant,
    },
}

struct Live {
    client: Arc<Client>,
    generation: u64,
    recording: Recording,
}

/// Keeps the microphone on while `link` wants it, until `done`.
pub fn run(link: &Link, source: Source, say: &dyn Fn(String), done: &AtomicBool) {
    let mut live: Option<Live> = None;
    let mut complaint = String::new();
    let mut next_try = Instant::now();
    while !done.load(Ordering::Relaxed) {
        let wanted = link.microphone() == Some(true);
        if let Some(on) = &mut live {
            let why = if !wanted {
                let _ = on.client.set_microphone(false);
                Some("microphone off".into())
            } else if on.generation != link.generation() {
                Some(String::new())
            } else if !on.client.microphone() {
                Some("the server turned the microphone off".into())
            } else {
                on.recording.poll(&on.client).err().map(|error| {
                    let _ = on.client.set_microphone(false);
                    format!("the microphone stopped: {error:#}")
                })
            };
            if let Some(why) = why {
                live = None;
                next_try = Instant::now() + if wanted { RETRY } else { Duration::ZERO };
                if !why.is_empty() {
                    say(why);
                }
            }
        } else if wanted && link.state() == LinkState::Up && Instant::now() >= next_try {
            let generation = link.generation();
            match turn_on(link.client(), source) {
                Ok((client, recording)) => {
                    say("microphone on: the server can hear you".into());
                    complaint.clear();
                    live = Some(Live {
                        client,
                        generation,
                        recording,
                    });
                }
                Err(error) => {
                    next_try = Instant::now() + RETRY;
                    let text = format!("no microphone: {}", explain(&format!("{error:#}")));
                    if text != complaint {
                        say(text.clone());
                        complaint = text;
                    }
                }
            }
        }
        std::thread::sleep(TICK);
    }
    if let Some(on) = live {
        let _ = on.client.set_microphone(false);
    }
}

fn explain(error: &str) -> &str {
    if error.contains("isn't allowed") {
        "the server has not allowed it; there, run xv server allow DEVICE microphone"
    } else {
        error
    }
}

/// The server first, so that nothing is recorded that it does not take.
fn turn_on(client: Arc<Client>, source: Source) -> Result<(Arc<Client>, Recording)> {
    client.set_microphone(true)?;
    let recording = match source {
        Source::Tone => Ok(Recording::Tone {
            sent: 0,
            since: Instant::now(),
        }),
        Source::DefaultInput => record(&client),
    };
    match recording {
        Ok(recording) => Ok((client, recording)),
        Err(error) => {
            let _ = client.set_microphone(false);
            Err(error)
        }
    }
}

impl Recording {
    fn poll(&mut self, client: &Client) -> Result<()> {
        match self {
            Self::Device { failed, .. } => match failed.try_recv() {
                Ok(error) => bail!(error),
                Err(_) => Ok(()),
            },
            Self::Tone { sent, since } => {
                let due = since.elapsed().as_millis() as u64 * u64::from(RATE) / 1000;
                let tone: Vec<f32> = (*sent..due)
                    .map(|n| {
                        let turn = (n % u64::from(RATE)) as f32 / RATE as f32;
                        (turn * 440.0 * std::f32::consts::TAU).sin() * 0.1
                    })
                    .collect();
                *sent = due;
                client.push_microphone(&tone);
                Ok(())
            }
        }
    }
}

fn record(client: &Arc<Client>) -> Result<Recording> {
    let device = cpal::default_host()
        .default_input_device()
        .context("this computer has no microphone")?;
    let config = device
        .default_input_config()
        .context("the microphone cannot be opened")?;
    let format = config.sample_format();
    let config = config.config();
    let (tell, failed) = mpsc::channel();
    let client = Arc::downgrade(client);
    let stream = match format {
        SampleFormat::F32 => open::<f32>(&device, &config, client, tell),
        SampleFormat::I16 => open::<i16>(&device, &config, client, tell),
        SampleFormat::I32 => open::<i32>(&device, &config, client, tell),
        SampleFormat::U16 => open::<u16>(&device, &config, client, tell),
        other => bail!("the microphone records {other}, which xv cannot read"),
    }
    .context("the microphone cannot be opened")?;
    stream.play().context("the microphone cannot be started")?;
    Ok(Recording::Device {
        _stream: stream,
        failed,
    })
}

fn open<T: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    client: Weak<Client>,
    failed: mpsc::Sender<String>,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let mut mono = Mono::new(config.channels, config.sample_rate.0);
    let mut out = Vec::new();
    Ok(device.build_input_stream(
        config,
        move |samples: &[T], _| {
            if let Some(client) = client.upgrade() {
                out.clear();
                mono.convert(samples, &mut out);
                client.push_microphone(&out);
            }
        },
        move |error| {
            let _ = failed.send(error.to_string());
        },
        None,
    )?)
}

/// Any number of channels at any rate, to one at 48 kHz.
struct Mono {
    channels: usize,
    /// Input frames for each output sample.
    step: f64,
    /// Where the next output sample lies, in frames after `last`.
    at: f64,
    last: f32,
}

impl Mono {
    fn new(channels: u16, rate: u32) -> Self {
        Self {
            channels: usize::from(channels).max(1),
            step: f64::from(rate) / f64::from(RATE),
            at: 1.0,
            last: 0.0,
        }
    }

    fn convert<T: Copy>(&mut self, samples: &[T], out: &mut Vec<f32>)
    where
        f32: FromSample<T>,
    {
        for frame in samples.chunks_exact(self.channels) {
            let sum: f32 = frame.iter().map(|&s| f32::from_sample_(s)).sum();
            let next = sum / self.channels as f32;
            while self.at <= 1.0 {
                out.push(self.last + (next - self.last) * self.at as f32);
                self.at += self.step;
            }
            self.at -= 1.0;
            self.last = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_at_48_khz_only_loses_a_channel() {
        let mut out = Vec::new();
        Mono::new(2, 48_000).convert(&[0.5f32, 0.1, 0.2, 0.4, -1.0, 1.0], &mut out);
        for (got, want) in out.iter().zip([0.3, 0.3, 0.0]) {
            assert!((got - want).abs() < 1e-6, "{out:?}");
        }
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn other_rates_keep_their_length_across_pieces() {
        for rate in [16_000u32, 44_100, 96_000] {
            let (mut mono, mut out) = (Mono::new(1, rate), Vec::new());
            let second: Vec<i16> = (0..rate).map(|n| (n * 16_000 / rate) as i16).collect();
            for piece in second.chunks(441) {
                mono.convert(piece, &mut out);
            }
            assert!(out.len().abs_diff(48_000) <= 3, "{rate}: {}", out.len());
            let steps = out.windows(2).all(|pair| pair[1] >= pair[0]);
            assert!(steps, "{rate}: a rising line stays one");
        }
    }
}
