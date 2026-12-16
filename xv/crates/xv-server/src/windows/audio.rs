use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail, ensure};
use cpal::platform::{WasapiDevice, WasapiHost, WasapiStream};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use ffmpeg_sys_next as ff;
use streetlight_host_core::desktop::Service;
use streetlight_proto::audio::Layout;
use windows::Win32::Media::Audio::{
    IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};

const RATE: i32 = 48_000;
const RECHECK: Duration = Duration::from_millis(500);
const WAIT: Duration = Duration::from_millis(30);
const BLOCK_FRAMES: usize = 2048;
const BACK_51: u64 = 0x3f;
const SIDE_51: u64 = 0x60f;
const SURROUND_71: u64 = 0x63f;

fn default_speakers() -> Option<(u16, u64)> {
    let _apartment = super::capture::Apartment::enter().ok()?;
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let endpoint = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None).ok()?;
        let format = client.GetMixFormat().ok()?;
        if format.is_null() {
            return None;
        }
        let channels = (*format).nChannels;
        // WAVE_FORMAT_EXTENSIBLE appends a speaker mask to WAVEFORMATEX.
        let extended = (*format).wFormatTag == 0xfffe && usize::from((*format).cbSize) >= 22;
        let mask = if extended {
            u64::from((*format.cast::<WAVEFORMATEXTENSIBLE>()).dwChannelMask)
        } else {
            0
        };
        CoTaskMemFree(Some(format.cast()));
        (mask.count_ones() == u32::from(channels)).then_some((channels, mask))
    }
}

pub(super) fn default_channels() -> u8 {
    match default_speakers() {
        Some((6, BACK_51 | SIDE_51)) => 6,
        Some((8, SURROUND_71)) => 8,
        _ => 2,
    }
}

pub(super) fn stream(
    epoch: u64,
    channels: u8,
    service: Weak<Service>,
    running: Arc<AtomicBool>,
) -> Result<()> {
    let layout = Layout::from_channels(channels)
        .ok_or_else(|| anyhow::anyhow!("invalid WASAPI stream layout"))?;
    let host = WasapiHost::new()?;
    let mut active = None;
    let mut recheck = Instant::now();
    let mut report_error = true;
    while running.load(Ordering::Acquire) {
        if !super::user_desktop() {
            active = None;
            recheck = Instant::now();
            thread::park_timeout(WAIT);
            continue;
        }
        if Instant::now() >= recheck {
            recheck = Instant::now() + RECHECK;
            let default = host.default_output_device();
            let current = active.as_ref().and_then(|stream: &Loopback| {
                (!stream.failed.load(Ordering::Acquire)).then_some(&stream.device)
            });
            if default.as_ref() != current {
                // Close the previous endpoint and discard its queued samples
                // before capturing anything from the new default.
                active = None;
                if let Some(device) = default {
                    match Loopback::open(device, layout) {
                        Ok(stream) => {
                            active = Some(stream);
                            report_error = true;
                        }
                        Err(error) if report_error => {
                            tracing::warn!(epoch, %error, "cannot open the default WASAPI loopback");
                            report_error = false;
                        }
                        Err(_) => {}
                    }
                }
            } else if default.is_none() {
                active = None;
            }
        }
        let Some(active) = &active else {
            thread::park_timeout(WAIT);
            continue;
        };
        if let Ok(samples) = active.ready.recv_timeout(WAIT)
            && running.load(Ordering::Acquire)
            && super::user_desktop()
        {
            let Some(service) = service.upgrade() else {
                break;
            };
            for block in samples.chunks(BLOCK_FRAMES * usize::from(channels)) {
                service.pcm(epoch, block);
            }
        }
    }
    Ok(())
}

struct Loopback {
    device: WasapiDevice,
    _stream: WasapiStream,
    failed: Arc<AtomicBool>,
    ready: mpsc::Receiver<Vec<f32>>,
}

impl Loopback {
    fn open(device: WasapiDevice, layout: Layout) -> Result<Self> {
        // CPAL's WASAPI backend uses AUDCLNT_STREAMFLAGS_LOOPBACK when an
        // input stream is built on a render endpoint.
        let mix = device.default_output_config()?;
        let config = mix.config();
        let mask = default_speakers()
            .filter(|(channels, _)| *channels == config.channels)
            .map(|(_, mask)| mask);
        let resample = Resampler::new(config.channels, config.sample_rate.0, mask, layout)?;
        let failed = Arc::new(AtomicBool::new(false));
        let (out, ready) = mpsc::sync_channel(4);
        let stream = match mix.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config, resample, &failed, out),
            SampleFormat::I16 => build::<i16>(&device, &config, resample, &failed, out),
            SampleFormat::I24 => build::<cpal::I24>(&device, &config, resample, &failed, out),
            SampleFormat::I32 => build::<i32>(&device, &config, resample, &failed, out),
            format => bail!("unsupported WASAPI mix format {format}"),
        }?;
        stream.play()?;
        Ok(Self {
            device,
            _stream: stream,
            failed,
            ready,
        })
    }
}

fn build<T: SizedSample>(
    device: &WasapiDevice,
    config: &StreamConfig,
    mut resample: Resampler,
    failed: &Arc<AtomicBool>,
    out: mpsc::SyncSender<Vec<f32>>,
) -> Result<WasapiStream>
where
    f32: FromSample<T>,
{
    let mut pcm = Vec::new();
    let failed_data = failed.clone();
    let failed_stream = failed.clone();
    Ok(device.build_input_stream(
        config,
        move |data: &[T], _| {
            // Preserve whole input frames even when WASAPI sends a large buffer.
            for block in data.chunks(BLOCK_FRAMES * resample.channels) {
                pcm.clear();
                pcm.extend(block.iter().map(|&sample| sample.to_sample::<f32>()));
                match resample.convert(&pcm) {
                    Ok(samples) if !samples.is_empty() => {
                        let _ = out.try_send(samples);
                    }
                    Ok(_) => {}
                    Err(_) => failed_data.store(true, Ordering::Release),
                }
            }
        },
        move |error| {
            tracing::debug!(%error, "WASAPI loopback will reopen the default device");
            failed_stream.store(true, Ordering::Release);
        },
        None,
    )?)
}

struct Resampler {
    channels: usize,
    output_channels: usize,
    context: *mut ff::SwrContext,
}

// This is owned by one CPAL FnMut callback after construction. The FFmpeg
// context has no thread affinity and never receives concurrent calls.
unsafe impl Send for Resampler {}

impl Resampler {
    fn new(
        channels: u16,
        rate: u32,
        source_mask: Option<u64>,
        output_layout: Layout,
    ) -> Result<Self> {
        ensure!(
            (1..=8).contains(&channels) && (8_000..=384_000).contains(&rate),
            "unsupported WASAPI mix layout ({channels} channels, {rate} Hz)"
        );
        let mut this = Self {
            channels: usize::from(channels),
            output_channels: usize::from(output_layout.channels()),
            context: ptr::null_mut(),
        };
        unsafe {
            let mut input = std::mem::zeroed();
            let mut output = std::mem::zeroed();
            if let Some(mask) = source_mask {
                ensure!(
                    ff::av_channel_layout_from_mask(&mut input, mask) == 0,
                    "invalid WASAPI speaker mask"
                );
            } else {
                ff::av_channel_layout_default(&mut input, i32::from(channels));
            }
            let dest_mask = match output_layout {
                Layout::Stereo => 0x3,
                Layout::Surround51 if source_mask == Some(BACK_51) => BACK_51,
                Layout::Surround51 => SIDE_51,
                Layout::Surround71 => SURROUND_71,
            };
            // FFmpeg keeps the interleaved samples in ascending speaker-mask order.
            ff::av_channel_layout_from_mask(&mut output, dest_mask);
            let status = ff::swr_alloc_set_opts2(
                &mut this.context,
                &output,
                ff::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                RATE,
                &input,
                ff::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                rate as i32,
                0,
                ptr::null_mut(),
            );
            ff::av_channel_layout_uninit(&mut input);
            ff::av_channel_layout_uninit(&mut output);
            ensure!(
                status >= 0 && !this.context.is_null(),
                "could not configure WASAPI resampling"
            );
            ensure!(
                ff::swr_init(this.context) >= 0,
                "could not start WASAPI resampling"
            );
        }
        Ok(this)
    }

    fn convert(&mut self, samples: &[f32]) -> Result<Vec<f32>> {
        let frames = (samples.len() / self.channels) as i32;
        unsafe {
            let capacity = ff::swr_get_out_samples(self.context, frames);
            ensure!(
                (0..=RATE).contains(&capacity),
                "invalid WASAPI resampler buffer size"
            );
            let mut output = vec![0.0f32; capacity as usize * self.output_channels];
            let input = samples.as_ptr().cast::<u8>();
            let out = output.as_mut_ptr().cast::<u8>();
            let converted = ff::swr_convert(self.context, &out, capacity, &input, frames);
            ensure!(
                (0..=capacity).contains(&converted),
                "WASAPI resampling failed"
            );
            output.truncate(converted as usize * self.output_channels);
            Ok(output)
        }
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { ff::swr_free(&mut self.context) };
    }
}

#[cfg(test)]
#[test]
fn windows_audio_resamples_to_48khz_stereo() -> Result<()> {
    let mut resampler = Resampler::new(1, 44_100, None, Layout::Stereo)?;
    let mut frames = 0;
    for _ in 0..100 {
        let output = resampler.convert(&[0.25; 441])?;
        assert_eq!(output.len() % 2, 0);
        assert!(
            output
                .chunks_exact(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 0.0001)
        );
        frames += output.len() / 2;
    }
    // The resampler retains a few samples to interpolate into the next block.
    assert!(
        (47_900..=48_000).contains(&frames),
        "produced {frames} frames"
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn windows_surround_resampling_preserves_speaker_slots() -> Result<()> {
    for (layout, mask) in [
        (Layout::Surround51, SIDE_51),
        (Layout::Surround71, SURROUND_71),
    ] {
        let channels = layout.channels() as usize;
        let mut resampler = Resampler::new(layout.channels() as u16, 44_100, Some(mask), layout)?;
        let input: Vec<_> = (0..441)
            .flat_map(|_| (0..channels).map(|i| (i + 1) as f32 / 16.0))
            .collect();
        let output = resampler.convert(&input)?;
        assert!(output.len() > 400 * channels);
        for (i, &sample) in output[100 * channels..101 * channels].iter().enumerate() {
            assert!(
                (sample - (i + 1) as f32 / 16.0).abs() < 0.001,
                "speaker {i}: {sample}"
            );
        }
    }
    Ok(())
}
