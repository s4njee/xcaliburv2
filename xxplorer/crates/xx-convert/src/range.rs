//! Work in FFmpeg's input-relative timestamps, not rounded average frame rates.
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::command::{DEMUXERS, file_url};
use crate::process::{Deadline, supervise};
use crate::{Media, Tools, VideoJob};

const MAX_FRAMES: usize = 1_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct VideoRange {
    pub start_us: u64,
    /// Exclusive end in the source timeline. None means until the end of the file.
    pub end_us: Option<u64>,
}

impl VideoRange {
    pub fn from_ms(start: u64, end: Option<u64>) -> Result<Self> {
        let micros = |millis: u64| millis.checked_mul(1000).context("The time is too large");
        Self {
            start_us: micros(start)?,
            end_us: end.map(micros).transpose()?,
        }
        .validate()
    }

    pub fn millis(self) -> (u64, Option<u64>) {
        let rounded = |n: u64| n / 1000 + u64::from(n % 1000 >= 500);
        (rounded(self.start_us), self.end_us.map(rounded))
    }

    pub fn validate(self) -> Result<Self> {
        ensure!(
            self.end_us.is_none_or(|end| end > self.start_us),
            "End must be after Start"
        );
        ensure!(
            self.start_us <= i64::MAX as u64
                && self.end_us.is_none_or(|end| end <= i64::MAX as u64),
            "The time is too large"
        );
        Ok(self)
    }
}

impl VideoJob {
    pub fn range(&self) -> Result<VideoRange> {
        if let Some(precise) = self.precise_range {
            ensure!(
                precise.millis() == (self.start_ms, self.end_ms),
                "Precise video range does not match the job's timestamps"
            );
            precise.validate()
        } else {
            VideoRange::from_ms(self.start_ms, self.end_ms)
        }
    }

    pub fn set_range(&mut self, range: VideoRange) {
        (self.start_ms, self.end_ms) = range.millis();
        self.precise_range = (!range.start_us.is_multiple_of(1000)
            || range.end_us.is_some_and(|n| !n.is_multiple_of(1000)))
        .then_some(range);
    }
}

/// The presentation timestamp of each successive decoded frame, in source order.
#[derive(Debug)]
pub struct FrameIndex(Vec<u64>);

impl FrameIndex {
    pub fn count(&self) -> usize {
        self.0.len()
    }

    pub fn timestamp(&self, one_based: usize) -> Option<u64> {
        self.0.get(one_based.checked_sub(1)?).copied()
    }

    /// The closest one-based frame number, favouring the earlier frame when tied.
    pub fn nearest(&self, at_us: u64) -> usize {
        let after = self.0.partition_point(|&n| n < at_us);
        if after == 0 {
            return 1;
        }
        if after == self.0.len() || at_us - self.0[after - 1] <= self.0[after] - at_us {
            return after;
        }
        after + 1
    }

    pub fn range(&self, first: usize, last: usize) -> Result<VideoRange> {
        ensure!(first <= last, "End frame must not precede Start frame");
        ensure!(
            last <= self.count(),
            "Frame numbers must be 1–{}",
            self.count()
        );
        let start_us = self
            .timestamp(first)
            .context("Start frame must be at least 1")?;
        VideoRange {
            start_us,
            end_us: self.timestamp(last + 1),
        }
        .validate()
    }
}

/// Per-frame metadata is streamed, bounded, and cancelled when the editor closes. We
/// deliberately avoid using average FPS for VFR or rounding NTSC to milliseconds.
pub fn index_video_frames(
    tools: &Tools,
    path: &Path,
    media: &Media,
    control: &JobControl,
) -> Result<FrameIndex> {
    let ffprobe = tools
        .ffprobe
        .as_ref()
        .context("Install ffprobe to select frames")?;
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-threads",
        "2",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        DEMUXERS,
        "-select_streams",
        "V:0",
        "-show_entries",
        "frame=best_effort_timestamp_time",
        "-of",
        "compact=p=1:nk=0",
    ])
    .arg(file_url(path));
    let mut frames = Vec::new();
    let mut invalid = false;
    let mut overflow = false;
    let mut diagnostic = false;
    let capture = supervise(
        &mut cmd,
        control,
        Deadline::Wall(Duration::from_secs(90)),
        true,
        |line| {
            if let Some(row) = line.strip_prefix("frame|") {
                let time = row
                    .split('|')
                    .find_map(|part| part.strip_prefix("best_effort_timestamp_time="))
                    .and_then(signed_micros);
                if frames.len() >= MAX_FRAMES {
                    overflow = true;
                } else if let Some(at) = time
                    .and_then(|t| t.checked_sub(media.start_time_us))
                    .and_then(|t| u64::try_from(t).ok())
                    && frames.last().is_none_or(|&prev| prev < at)
                {
                    frames.push(at);
                } else {
                    invalid = true;
                }
            } else if line == "frame" {
                diagnostic = true;
            }
            false
        },
    )?;
    ensure!(
        capture.status.success(),
        "Could not read the video frames. {}",
        capture.stderr
    );
    ensure!(
        !overflow,
        "Frame selection indexes up to {MAX_FRAMES} frames. Use Time for this video"
    );
    ensure!(
        !invalid && !diagnostic && !frames.is_empty(),
        "This video does not have distinct frame timestamps. Use Time to select a range"
    );
    Ok(FrameIndex(frames))
}

/// FFprobe emits decimal seconds to six places, possibly negative for format start time.
pub(crate) fn signed_micros(input: &str) -> Option<i64> {
    let (negative, value) = input
        .strip_prefix('-')
        .map_or((false, input), |n| (true, n));
    let (whole, fraction) = value.split_once('.').unwrap_or((value, "0"));
    if whole.is_empty()
        || fraction.is_empty()
        || fraction.len() > 6
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let us = whole
        .parse::<i64>()
        .ok()?
        .checked_mul(1_000_000)?
        .checked_add(fraction.parse::<i64>().ok()? * 10_i64.pow(6 - fraction.len() as u32))?;
    Some(if negative { -us } else { us })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_ranges_are_inclusive_in_the_ui_and_exclusive_at_the_next_real_timestamp() {
        let frames = FrameIndex(vec![0, 33_367, 66_733, 125_000, 250_000]);
        assert_eq!(frames.count(), 5);
        assert_eq!(
            frames.range(2, 4).unwrap(),
            VideoRange {
                start_us: 33_367,
                end_us: Some(250_000)
            }
        );
        assert_eq!(
            frames.range(5, 5).unwrap(),
            VideoRange {
                start_us: 250_000,
                end_us: None
            }
        );
        assert_eq!(frames.nearest(200_000), 5);
        assert_eq!(frames.nearest(50_050), 2);
        assert!(frames.range(0, 1).is_err());
        assert!(frames.range(4, 3).is_err());
        assert_eq!(signed_micros("-0.125"), Some(-125_000));
        assert_eq!(signed_micros("12.333334"), Some(12_333_334));
        assert_eq!(signed_micros("2.0000001"), None);
    }
}
