//! Read-only source measurements and private sample encodes for the Video tab.
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use xx_ops::JobControl;

use crate::audio::PlannedTrack;
use crate::command::{self, DEMUXERS, file_url};
use crate::process::{Deadline, supervise};
use crate::{Codec, EncodePass, Media, PassMode, Rate, Tools, VideoJob, VideoRange, range, run};

const WINDOW_US: u64 = 2_000_000;
const CALIBRATION_US: u64 = 12_000_000;
const SAMPLE_LIMIT: u64 = 96 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizeBasis {
    TargetBitrate,
    CopiedStreams,
    WholeEncode,
    ThreeSamples,
    CalibratedSamples,
}

#[derive(Clone, Copy, Debug)]
pub struct VideoEstimate {
    pub bytes: u64,
    pub duration_us: u64,
    pub basis: SizeBasis,
}

#[derive(Debug)]
pub struct VideoSourceSize {
    pub bytes: u64,
    pub whole_file: bool,
    pub duration_us: Option<u64>,
    primary_video: Option<u64>,
    audio: Vec<u64>,
    range: VideoRange,
    source: fs::Metadata,
}

fn selected_duration(range: VideoRange, media: &Media) -> Option<u64> {
    let end = range
        .end_us
        .or_else(|| media.duration_ms?.checked_mul(1000))?;
    end.checked_sub(range.start_us).filter(|&n| n > 0)
}

#[derive(Default)]
struct PacketTally {
    bytes: u64,
    untimed: bool,
}

fn fields(line: &str) -> impl Iterator<Item = (&str, &str)> {
    line.split('|').skip(1).filter_map(|v| v.split_once('='))
}

fn packet(line: &str, origin: i64, selection: VideoRange, stats: &mut HashMap<u32, PacketTally>) {
    let (mut stream, mut pts, mut size) = (None, None, None);
    for (key, value) in fields(line) {
        match key {
            "stream_index" => stream = value.parse().ok(),
            "pts_time" => pts = range::signed_micros(value),
            "size" => size = value.parse::<u64>().ok(),
            _ => (),
        }
    }
    let Some(stream) = stream else { return };
    let tally = stats.entry(stream).or_default();
    let include = if selection == VideoRange::default() {
        true
    } else if let Some(at) = pts.and_then(|at| at.checked_sub(origin)) {
        at >= selection.start_us as i64 && selection.end_us.is_none_or(|end| at < end as i64)
    } else {
        tally.untimed = true;
        false
    };
    if include {
        if let Some(size) = size {
            tally.bytes = tally.bytes.saturating_add(size);
        } else {
            tally.untimed = true;
        }
    }
}

/// For a cut, sum the actual video and audio packet bytes whose presentation timestamps
/// start in [start, end). Container headers, indexes, attachments and cover art have no
/// timeline and are not prorated. For a whole file, report the actual on-disk length.
pub fn measure_video_source(
    tools: &Tools,
    path: &Path,
    media: &Media,
    selection: VideoRange,
    include_stream_sizes: bool,
    control: &JobControl,
) -> Result<VideoSourceSize> {
    let selection = selection.validate()?;
    let path = std::path::absolute(path)?;
    let before = fs::metadata(&path)?;
    ensure!(
        before.is_file(),
        "Size measurement requires a regular video file"
    );
    let whole_file = selection == VideoRange::default();
    let duration_us = selected_duration(selection, media);
    if whole_file && !include_stream_sizes {
        return Ok(VideoSourceSize {
            bytes: before.len(),
            whole_file,
            duration_us,
            primary_video: None,
            audio: vec![],
            range: selection,
            source: before,
        });
    }
    let ffprobe = tools
        .ffprobe
        .as_ref()
        .context("Install ffprobe to measure media size")?;
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        DEMUXERS,
        "-show_entries",
        "stream=index,codec_type:stream_disposition=attached_pic:packet=stream_index,pts_time,size",
        "-show_packets",
        "-show_streams",
        "-of",
        "compact=p=1:nk=0",
    ])
    .arg(file_url(&path));
    // Stream rows come after packet rows. This retains one small counter per stream,
    // not a timestamp or payload for every packet in a potentially very long video.
    let mut stats = HashMap::new();
    let mut streams = BTreeMap::new();
    let result = supervise(
        &mut cmd,
        control,
        Deadline::Wall(Duration::from_secs(45)),
        true,
        |line| {
            if line.starts_with("packet|") {
                packet(line, media.start_time_us, selection, &mut stats);
            } else if line.starts_with("stream|") {
                let mut index = None;
                let mut video = None;
                let mut cover = false;
                for (key, value) in fields(line) {
                    if key.starts_with("tag:") {
                        break;
                    }
                    match key {
                        "index" => index = value.parse::<u32>().ok(),
                        "codec_type" if value == "video" => video = Some(true),
                        "codec_type" if value == "audio" => video = Some(false),
                        "disposition:attached_pic" => cover = value == "1",
                        _ => (),
                    }
                }
                if let (Some(index), Some(video), false) = (index, video, cover) {
                    streams.insert(index, video);
                }
            }
            false
        },
    )?;
    ensure!(
        result.status.success() && result.stderr.is_empty(),
        "Could not measure source packets. {}",
        result.stderr
    );
    ensure!(
        run::same_source(&before, &fs::metadata(&path)?),
        "The source changed during size measurement"
    );
    let mut bytes = 0u64;
    let mut primary_video = None;
    let mut audio = Vec::new();
    for (index, video) in streams {
        let tally = stats.remove(&index).unwrap_or_default();
        ensure!(
            !tally.untimed,
            "This source does not timestamp every video or audio packet"
        );
        bytes = bytes.saturating_add(tally.bytes);
        if video {
            primary_video.get_or_insert(tally.bytes);
        } else {
            audio.push(tally.bytes);
        }
    }
    Ok(VideoSourceSize {
        bytes: if whole_file { before.len() } else { bytes },
        whole_file,
        duration_us,
        primary_video: Some(primary_video.context("Could not find the source video stream")?),
        audio,
        range: selection,
        source: before,
    })
}

impl VideoJob {
    pub fn needs_stream_sizes(&self, tools: &Tools, media: &Media) -> bool {
        self.codec == Codec::Copy
            || (matches!(self.rate, Rate::Bitrate(_))
                && self
                    .audio_plan(tools, &media.audio)
                    .is_ok_and(|rows| rows.iter().any(|track| track.encoder == "copy")))
    }
}

pub(crate) fn bitrate_bytes(duration_us: u64, kbps: u64) -> u64 {
    (u128::from(duration_us) * u128::from(kbps) / 8000).min(u128::from(u64::MAX)) as u64
}

fn audio_bytes(track: &PlannedTrack, duration_us: u64, measured: Option<&VideoSourceSize>) -> u64 {
    if track.encoder == "copy"
        && let Some(bytes) = measured.and_then(|size| size.audio.get(track.settings.source))
    {
        *bytes
    } else {
        bitrate_bytes(duration_us, u64::from(track.estimated_kbps))
    }
}

fn windows(selection: VideoRange, duration_us: u64) -> Vec<(VideoRange, u64)> {
    if duration_us <= 3 * WINDOW_US {
        // The whole cut is cheaper than three overlapping samples and pays the
        // startup keyframe and muxing overhead only once.
        return vec![(selection, duration_us)];
    }
    (0..3)
        .map(|part| {
            let center = ((u128::from(duration_us) * (2 * part + 1)) / 6) as u64;
            let start_us = selection.start_us + center - WINDOW_US / 2;
            (
                VideoRange {
                    start_us,
                    end_us: Some(start_us + WINDOW_US),
                },
                WINDOW_US,
            )
        })
        .collect()
}

struct Sampler<'a> {
    tools: &'a Tools,
    ffmpeg: &'a Path,
    path: &'a Path,
    media: &'a Media,
    job: &'a VideoJob,
    before: fs::Metadata,
    crop: crate::CropInsets,
    control: &'a JobControl,
}

impl Sampler<'_> {
    fn encode(&self, selection: VideoRange, inspect: bool) -> Result<(u64, u64)> {
        let Self {
            tools,
            ffmpeg,
            path,
            media,
            job,
            before,
            crop,
            control,
        } = self;
        control.check()?;
        let stage = tempfile::Builder::new().prefix("xx-size-").tempdir()?;
        let mut sample = (*job).clone();
        sample.set_range(selection);
        sample.passes = PassMode::Single;
        sample.faststart = false;
        let metadata = sample
            .metadata_options()
            .plan(media, sample.start_ms, sample.end_ms)?;
        metadata.write_chapters(stage.path())?;
        let extras = command::VideoExtras {
            audio: sample.audio_plan(tools, &media.audio)?,
            metadata,
            crop: *crop,
            subtitles: crate::subtitles::prepare(
                tools,
                &sample,
                media,
                path,
                stage.path(),
                control,
            )?,
        };
        let name = OsStr::new("sample");
        let mut argv = command::ffmpeg(&sample, media, path, name, &extras, EncodePass::Single)?;
        let insert = argv.len() - 1;
        argv.splice(
            insert..insert,
            ["-fs".into(), SAMPLE_LIMIT.to_string().into()],
        );
        let mut frames = 0u64;
        let result = supervise(
            Command::new(ffmpeg).args(argv).current_dir(stage.path()),
            control,
            Deadline::Wall(Duration::from_secs(35)),
            true,
            |line| {
                if let Some(count) = line
                    .strip_prefix("frame=")
                    .and_then(|n| n.trim().parse().ok())
                {
                    frames = frames.max(count);
                }
                false
            },
        )?;
        ensure!(
            result.status.success(),
            "Sample encode failed. {}",
            result.stderr
        );
        ensure!(frames > 0, "The sample contains no video frames");
        let output = stage.path().join(name);
        let bytes = output.metadata()?.len();
        ensure!(
            (1..SAMPLE_LIMIT).contains(&bytes),
            "A sample exceeded the size limit"
        );
        ensure!(
            run::same_source(before, &fs::metadata(path)?),
            "The source changed during sampling"
        );
        let key = if inspect {
            first_keyframe(tools, &output, control).unwrap_or(0)
        } else {
            0
        };
        control.check()?;
        Ok((bytes, key))
    }
}

fn first_keyframe(tools: &Tools, path: &Path, control: &JobControl) -> Result<u64> {
    let probe = tools
        .ffprobe
        .as_ref()
        .context("Install ffprobe to inspect samples")?;
    let mut size = None;
    let result = supervise(
        Command::new(probe)
            .args([
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-format_whitelist",
                DEMUXERS,
                "-select_streams",
                "V:0",
                "-read_intervals",
                "%+0.250",
                "-show_entries",
                "packet=size,flags",
                "-of",
                "compact=p=1:nk=0",
            ])
            .arg(file_url(path)),
        control,
        Deadline::Wall(Duration::from_secs(3)),
        true,
        |line| {
            if size.is_none()
                && line.starts_with("packet|")
                && fields(line).any(|(key, flags)| key == "flags" && flags.starts_with('K'))
            {
                size = fields(line).find_map(|(key, value)| {
                    (key == "size").then(|| value.parse::<u64>().ok()).flatten()
                });
            }
            false
        },
    )?;
    ensure!(result.status.success(), "Cannot inspect the sample");
    Ok(size.unwrap_or_default())
}

fn looks_startup_dominated(samples: &[(u64, u64)]) -> bool {
    let min = samples
        .iter()
        .map(|&(bytes, _)| bytes)
        .min()
        .unwrap_or_default();
    // Similar-size samples dominated by their first intra frame are typical of
    // slides and static backgrounds. These overcount repeated startup work.
    samples.len() == 3
        && samples
            .iter()
            .all(|&(bytes, key)| key * 4 >= bytes && bytes * 4 <= min * 5)
}

/// Project the size with real settings, or compute it without an encode for ABR/copy.
/// A sample never publishes a destination or uses the user's file naming settings.
pub fn estimate_video(
    tools: &Tools,
    path: &Path,
    media: &Media,
    job: &VideoJob,
    measured: Option<&VideoSourceSize>,
    control: &JobControl,
) -> Result<VideoEstimate> {
    control.check()?;
    let selection = job.range()?;
    let measured = measured
        .filter(|m| {
            m.range == selection
                && m.primary_video.is_some()
                && job.needs_stream_sizes(tools, media)
        })
        .filter(|m| fs::metadata(path).is_ok_and(|live| run::same_source(&m.source, &live)));
    let duration_us =
        selected_duration(selection, media).context("Enter an end time to estimate size")?;
    let audio = job.audio_plan(tools, &media.audio)?;
    let audio_total = || {
        audio.iter().fold(0u64, |sum, row| {
            sum.saturating_add(audio_bytes(row, duration_us, measured))
        })
    };
    let make = |bytes, basis| {
        Ok(VideoEstimate {
            bytes,
            duration_us,
            basis,
        })
    };
    if job.codec == Codec::Copy {
        let bytes = measured
            .and_then(|source| source.primary_video)
            .context("Measure source payload to estimate Passthru")?;
        return make(
            bytes.saturating_add(audio_total()),
            SizeBasis::CopiedStreams,
        );
    }
    job.validate_rate()?;
    if let Rate::Bitrate(kbps) = job.rate {
        return make(
            bitrate_bytes(duration_us, u64::from(kbps)).saturating_add(audio_total()),
            SizeBasis::TargetBitrate,
        );
    }
    static SAMPLING: Mutex<()> = Mutex::new(());
    let _slot = loop {
        control.check()?;
        match SAMPLING.try_lock() {
            Ok(slot) => break slot,
            Err(TryLockError::Poisoned(err)) => break err.into_inner(),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(45)),
        }
    };
    let ffmpeg = tools
        .ffmpeg
        .as_ref()
        .context("Install ffmpeg to estimate encoded size")?;
    let path = std::path::absolute(path)?;
    let before = fs::metadata(&path)?;
    ensure!(
        before.is_file(),
        "Size estimation requires a regular video file"
    );
    let sampler = Sampler {
        tools,
        ffmpeg,
        path: &path,
        media,
        job,
        before,
        control,
        crop: run::measure_crop(tools, job, media, &path, control)?,
    };
    let windows = windows(selection, duration_us);
    if windows.len() == 1 {
        return make(sampler.encode(selection, false)?.0, SizeBasis::WholeEncode);
    }
    let samples = windows
        .iter()
        .map(|&(window, _)| sampler.encode(window, true))
        .collect::<Result<Vec<_>>>()?;
    let project = |bytes: u64, time| {
        (u128::from(bytes) * u128::from(duration_us) / u128::from(time)).min(u128::from(u64::MAX))
            as u64
    };
    if looks_startup_dominated(&samples) {
        // Calibrate startup-heavy samples with one longer, bounded encode. It
        // captures steady inter-frame compression and normal GOP spacing without
        // guessing the encoder/driver's keyframe interval.
        let time = duration_us.min(CALIBRATION_US);
        let start_us = selection.start_us + (duration_us - time) / 2;
        let calibration = VideoRange {
            start_us,
            end_us: Some(start_us + time),
        };
        let result = sampler.encode(calibration, false);
        control.check()?;
        ensure!(
            run::same_source(&sampler.before, &fs::metadata(&path)?),
            "The source changed during sampling"
        );
        if let Ok((bytes, _)) = result {
            return make(project(bytes, time), SizeBasis::CalibratedSamples);
        }
    }
    make(
        project(
            samples.iter().map(|&(bytes, _)| bytes).sum(),
            windows.iter().map(|&(_, time)| time).sum(),
        ),
        SizeBasis::ThreeSamples,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_cover_three_separate_bands_and_short_cuts_encode_once() {
        let selection = VideoRange::from_ms(6_000, Some(36_000)).unwrap();
        let samples = windows(selection, 30_000_000);
        assert_eq!(
            samples.iter().map(|(r, _)| r.millis()).collect::<Vec<_>>(),
            [
                (10_000, Some(12_000)),
                (20_000, Some(22_000)),
                (30_000, Some(32_000))
            ]
        );
        assert_eq!(windows(selection, 3_000_000), [(selection, 3_000_000)]);
        assert_eq!(bitrate_bytes(1_500_000, 800), 150_000);
    }

    #[test]
    fn packet_count_uses_presentation_order_and_includes_the_start_not_the_end() {
        let selection = VideoRange::from_ms(100, Some(200)).unwrap();
        let mut stats = HashMap::new();
        for (pts, size) in [
            ("0.700", 99),
            ("0.650", 17),
            ("0.600", 37),
            ("0.599999", 99),
        ] {
            packet(
                &format!("packet|stream_index=0|pts_time={pts}|dts_time=0.500|size={size}"),
                500_000,
                selection,
                &mut stats,
            );
        }
        assert_eq!(stats[&0].bytes, 54);
        assert!(!stats[&0].untimed);
    }
}
