//! Bounded black-bar sampling over a selected range of a local video.
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::command::{DEMUXERS, PROTOCOLS, file_url, precise_seconds};
use crate::process::{Deadline, supervise};
use crate::{Media, Tools};

const SAMPLES: u64 = 10;
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CropInsets {
    pub top: u32,
    pub left: u32,
    pub right: u32,
    pub bottom: u32,
}

impl CropInsets {
    pub fn dimensions(self, (width, height): (u32, u32)) -> Result<(u32, u32)> {
        let width = width.saturating_sub(self.left.saturating_add(self.right));
        let height = height.saturating_sub(self.top.saturating_add(self.bottom));
        ensure!(
            width >= 2 && height >= 2,
            "Crop must leave at least 2 × 2 pixels"
        );
        Ok((width, height))
    }

    pub(crate) fn filter(self, source: (u32, u32)) -> Result<Option<String>> {
        let (w, h) = self.dimensions(source)?;
        Ok((self != Self::default())
            .then(|| format!("crop=w={w}:h={h}:x={}:y={}:exact=1", self.left, self.top)))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CropMode {
    Automatic,
    Conservative,
    #[default]
    None,
    Custom(CropInsets),
}

impl CropMode {
    pub fn detects(self) -> bool {
        matches!(self, Self::Automatic | Self::Conservative)
    }

    pub fn insets(self, detected: Option<&CropReport>) -> Result<CropInsets> {
        Ok(match self {
            Self::Automatic => {
                detected
                    .context("Waiting for automatic crop analysis")?
                    .automatic
            }
            Self::Conservative => {
                detected
                    .context("Waiting for conservative crop analysis")?
                    .conservative
            }
            Self::None => CropInsets::default(),
            Self::Custom(insets) => insets,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CropReport {
    pub automatic: CropInsets,
    pub conservative: CropInsets,
    pub sampled: usize,
    pub usable: usize,
}

impl CropReport {
    fn from_samples(sampled: usize, picture: &[CropInsets]) -> Self {
        let edges = |f: fn(&CropInsets) -> u32| {
            let mut edge: Vec<_> = picture.iter().map(f).collect();
            edge.sort_unstable();
            // Median measured insets keep the typical framing. On a tie, keep more picture.
            if edge.is_empty() {
                (0, 0)
            } else {
                (edge[(edge.len() - 1) / 2], edge[0])
            }
        };
        let (top, min_top) = edges(|i| i.top);
        let (left, min_left) = edges(|i| i.left);
        let (right, min_right) = edges(|i| i.right);
        let (bottom, min_bottom) = edges(|i| i.bottom);
        Self {
            automatic: CropInsets {
                top,
                left,
                right,
                bottom,
            },
            conservative: CropInsets {
                top: min_top,
                left: min_left,
                right: min_right,
                bottom: min_bottom,
            },
            sampled,
            usable: picture.len(),
        }
    }
}

/// Seek to one midpoint per equal temporal band, rather than decoding the whole clip.
/// Externally supplied paths are local and passed as bytes, as for a normal encode.
pub fn detect_crop(
    tools: &Tools,
    source: &Path,
    media: &Media,
    range: Range<u64>,
    control: &JobControl,
) -> Result<CropReport> {
    let dimensions = media
        .dimensions
        .context("The source dimensions are unavailable")?;
    let mut usable = Vec::new();
    let mut sampled = 0;
    let mut previous = None;
    let length = range
        .end
        .checked_sub(range.start)
        .filter(|&len| len > 0)
        .context("Crop detection needs a non-empty time range")?;
    for n in 0..SAMPLES {
        let offset = if n == 0 {
            0
        } else {
            (u128::from(length) * u128::from(n * 2 + 1) / u128::from(2 * SAMPLES)) as u64
        };
        let at = range.start + offset;
        if previous == Some(at) {
            continue;
        }
        previous = Some(at);
        let mut command = one_frame(
            tools,
            source,
            at.checked_mul(1000).context("Crop seek is too large")?,
        )?;
        command.args([
            "-vf",
            "cropdetect=round=2:skip=0:reset=1,metadata=mode=print:file=-:direct=1",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]);
        let mut bounds = FrameBounds::default();
        let capture = supervise(
            &mut command,
            control,
            Deadline::Wall(SAMPLE_TIMEOUT),
            true,
            |line| {
                bounds.read(line);
                false
            },
        )?;
        ensure!(
            capture.status.success(),
            "Could not analyze black bars. {}",
            capture.stderr
        );
        if bounds.frame {
            sampled += 1;
            if let Some(insets) = bounds.picture(dimensions) {
                usable.push(insets);
            }
        }
    }
    ensure!(
        sampled > 0,
        "Could not decode a frame in the selected range"
    );
    Ok(CropReport::from_samples(sampled, &usable))
}

fn one_frame(tools: &Tools, source: &Path, at_us: u64) -> Result<Command> {
    let mut command = Command::new(
        tools
            .ffmpeg
            .as_ref()
            .context("Install ffmpeg to read video frames")?,
    );
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-xerror",
            "-protocol_whitelist",
            PROTOCOLS,
            "-format_whitelist",
            DEMUXERS,
            "-threads",
            "2",
            "-filter_threads",
            "1",
            "-ss",
            &precise_seconds(at_us),
            "-i",
        ])
        .arg(file_url(source))
        .args(["-map", "0:V:0", "-an", "-sn", "-dn"]);
    Ok(command)
}

#[derive(Default)]
struct FrameBounds {
    frame: bool,
    another: bool,
    edges: [Option<u32>; 4],
}

impl FrameBounds {
    fn read(&mut self, line: &str) {
        // FFmpeg may run a filter on another frame before stopping the pipe. Only use the first.
        if line.starts_with("frame:") {
            self.another = self.frame;
            self.frame = true;
        }
        if !self.frame || self.another {
            return;
        }
        if let Some((key, value)) = line
            .strip_prefix("lavfi.cropdetect.")
            .and_then(|line| line.split_once('='))
        {
            let i = match key {
                "x1" => 0,
                "x2" => 1,
                "y1" => 2,
                "y2" => 3,
                _ => return,
            };
            self.edges[i] = value.parse().ok();
        }
    }

    fn picture(self, (w, h): (u32, u32)) -> Option<CropInsets> {
        let [Some(x1), Some(x2), Some(y1), Some(y2)] = self.edges else {
            return None;
        };
        if x1 > x2 || y1 > y2 || x2 >= w || y2 >= h {
            return None;
        }
        let area = u64::from(x2 - x1 + 1) * u64::from(y2 - y1 + 1);
        // Ignore fades to black and tiny bright specks. They don't identify a picture boundary.
        if area < (u64::from(w) * u64::from(h)).div_ceil(16) {
            return None;
        }
        Some(CropInsets {
            top: y1,
            left: x1,
            right: w - x2 - 1,
            bottom: h - y2 - 1,
        })
    }
}

/// An oriented frame for the crop overlay, dropped with its private temp directory.
pub struct CropPreview {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl CropPreview {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

pub fn crop_preview(
    tools: &Tools,
    source: &Path,
    at: u64,
    control: &JobControl,
) -> Result<CropPreview> {
    frame_preview(
        tools,
        source,
        at.checked_mul(1000).context("Preview seek is too large")?,
        (480, 270),
        control,
    )
}

pub fn frame_preview(
    tools: &Tools,
    source: &Path,
    at_us: u64,
    size: (u16, u16),
    control: &JobControl,
) -> Result<CropPreview> {
    let (w, h) = size;
    ensure!(
        (2..=512).contains(&w) && (2..=512).contains(&h),
        "Invalid preview bounds"
    );
    let filter = format!(
        "scale=w='min({w},iw)':h='min({h},ih)':force_original_aspect_ratio=decrease:reset_sar=1"
    );
    let directory = tempfile::Builder::new().prefix("xx-frame-").tempdir()?;
    let path = directory.path().join("frame.png");
    let mut cmd = one_frame(tools, source, at_us)?;
    cmd.current_dir(directory.path()).args([
        "-vf",
        &filter,
        "-frames:v",
        "1",
        "-c:v",
        "png",
        "-threads",
        "1",
        "-f",
        "image2",
        "-update",
        "1",
        "file:./frame.png",
    ]);
    let capture = supervise(
        &mut cmd,
        control,
        Deadline::Wall(SAMPLE_TIMEOUT),
        true,
        |_| false,
    )?;
    ensure!(
        capture.status.success() && path.is_file(),
        "Could not preview the video frame. {}",
        capture.stderr
    );
    Ok(CropPreview {
        _directory: directory,
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conservative_keeps_the_union_and_automatic_chooses_the_typical_crop() {
        let bars = CropInsets {
            top: 30,
            bottom: 30,
            ..CropInsets::default()
        };
        let mut frames = vec![bars; 8];
        frames.push(CropInsets::default());
        let report = CropReport::from_samples(10, &frames);
        assert_eq!(report.automatic, bars);
        assert_eq!(report.conservative, CropInsets::default());
        assert_eq!(report.usable, 9);
        assert_eq!(report.sampled, 10);
    }

    #[test]
    fn wholly_dark_frames_and_the_following_frame_do_not_supply_a_crop() {
        let mut bounds = FrameBounds::default();
        for line in [
            "frame:0",
            "lavfi.cropdetect.x1=310",
            "lavfi.cropdetect.x2=10",
            "lavfi.cropdetect.y1=240",
            "lavfi.cropdetect.y2=0",
            "frame:1",
            "lavfi.cropdetect.x1=0",
            "lavfi.cropdetect.x2=319",
            "lavfi.cropdetect.y1=30",
            "lavfi.cropdetect.y2=209",
        ] {
            bounds.read(line);
        }
        assert!(bounds.frame);
        assert_eq!(bounds.picture((320, 240)), None);
        assert!(
            CropInsets {
                left: u32::MAX,
                right: 1,
                ..CropInsets::default()
            }
            .dimensions((320, 240))
            .is_err()
        );
    }
}
