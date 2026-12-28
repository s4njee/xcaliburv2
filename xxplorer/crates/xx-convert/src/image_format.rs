//! Encoder-neutral choices and sample preparation for still image formats.
use std::{fs, path::Path, process::Command, time::Instant};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::{
    Format, ImageJob, Tools,
    image_colour::{self, ColourHeader},
    image_geometry::generated_vips_command,
    process::{Deadline, supervise},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BitDepth {
    #[default]
    Auto,
    Eight,
    Ten,
    Twelve,
    Sixteen,
}

impl BitDepth {
    pub fn bits(self) -> Option<u8> {
        match self {
            Self::Auto => None,
            Self::Eight => Some(8),
            Self::Ten => Some(10),
            Self::Twelve => Some(12),
            Self::Sixteen => Some(16),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Eight => "8-bit",
            Self::Ten => "10-bit",
            Self::Twelve => "12-bit",
            Self::Sixteen => "16-bit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Chroma {
    #[default]
    Auto,
    Cs420,
    Cs422,
    Cs444,
}

impl Chroma {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Cs420, Self::Cs422, Self::Cs444];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Cs420 => "4:2:0 · smallest",
            Self::Cs422 => "4:2:2",
            Self::Cs444 => "4:4:4 · sharpest colour edges",
        }
    }

    pub(crate) fn code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Cs420 => Some("420"),
            Self::Cs422 => Some("422"),
            Self::Cs444 => Some("444"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageEncoding {
    pub depth: BitDepth,
    pub chroma: Chroma,
    pub keep_alpha: bool,
    /// JPEG and JPEG XL default to progressive output; PNG defaults to non-interlaced.
    pub progressive: Option<bool>,
    pub optimize_huffman: bool,
    pub recompress_jpeg: bool,
    pub tiff_deflate: bool,
}

impl Default for ImageEncoding {
    fn default() -> Self {
        Self {
            depth: BitDepth::Auto,
            chroma: Chroma::Auto,
            keep_alpha: true,
            progressive: None,
            optimize_huffman: true,
            recompress_jpeg: true,
            tiff_deflate: true,
        }
    }
}

impl ImageEncoding {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn progressive(self, format: Format) -> bool {
        self.progressive
            .unwrap_or(matches!(format, Format::Jpeg | Format::Jxl))
    }

    pub(crate) fn requires_pixels(self, format: Format) -> bool {
        self.depth != BitDepth::Auto
            || (format.supports_alpha() && !self.keep_alpha)
            || (format == Format::Jpeg && self.chroma == Chroma::Cs422)
    }
}

impl Format {
    pub fn install_hint(self) -> &'static str {
        match self {
            Self::Jxl => "libvips and libjxl",
            Self::Heic => "libvips with libheif and an HEVC encoder",
            Self::Avif => "libvips with libheif and an AV1 encoder",
            _ if cfg!(windows) => "libvips (with vips.exe on the PATH)",
            _ => "libvips (libvips-tools on Debian/Ubuntu)",
        }
    }

    pub fn depths(self) -> &'static [BitDepth] {
        use BitDepth::{Auto, Eight, Sixteen, Ten, Twelve};
        match self {
            Self::Jpeg | Self::WebP => &[Eight],
            Self::Avif => &[Auto, Eight, Ten, Twelve],
            Self::Jxl => &[Auto, Eight, Ten, Sixteen],
            Self::Heic => &[Auto, Eight, Ten],
            Self::Png | Self::Tiff => &[Auto, Eight, Sixteen],
        }
    }

    pub fn selectable_chroma(self) -> bool {
        matches!(self, Self::Jpeg | Self::Avif | Self::Heic)
    }

    pub fn effort_label(self) -> Option<&'static str> {
        match self {
            Self::WebP => Some("Method"),
            Self::Avif => Some("Speed"),
            Self::Jxl => Some("Effort"),
            Self::Heic => Some("Preset"),
            Self::Png => Some("Compression"),
            Self::Jpeg | Self::Tiff => None,
        }
    }

    pub fn effort_value(self, effort: u8) -> String {
        let effort = effort.min(9);
        match self {
            Self::WebP => ((u16::from(effort) * 6 + 4) / 9).to_string(),
            Self::Avif => (9 - effort).to_string(),
            Self::Jxl => (effort + 1).to_string(),
            Self::Png => effort.to_string(),
            Self::Heic => HEVC_PRESETS[usize::from(effort)].into(),
            Self::Jpeg | Self::Tiff => String::new(),
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Self::WebP => "Small files for the web. WebP is 8-bit and uses 4:2:0 in lossy mode.",
            Self::Avif => {
                "Supports high bit depths and transparency. Compatible HDR gain maps are controlled in Colour."
            }
            Self::Jxl => {
                "Lossless JPEG recompression keeps the original JPEG byte for byte. It requires unchanged geometry, colour and all metadata."
            }
            Self::Jpeg => {
                "Broad compatibility, 8-bit only. Transparency is flattened onto the background set in Colour."
            }
            Self::Heic => "Apple’s photo format. Some Windows and Linux apps can’t open it.",
            Self::Png => "Lossless with optional interlacing. Best for screenshots and graphics.",
            Self::Tiff => {
                "Lossless. Intended for print and editing. Photoshop layers cannot be preserved by the available writer."
            }
        }
    }
}

const HEVC_PRESETS: [&str; 10] = [
    "ultrafast",
    "superfast",
    "veryfast",
    "faster",
    "fast",
    "medium",
    "slow",
    "slower",
    "veryslow",
    "placebo",
];

pub(crate) fn validate(job: &ImageJob, tools: &Tools) -> Result<()> {
    let opts = job.encoding;
    ensure!(
        !job.lossless || job.format.supports_lossless(),
        "{} does not have a lossless pixel encoder",
        job.format.label()
    );
    ensure!(
        opts.depth == BitDepth::Auto || job.format.depths().contains(&opts.depth),
        "{} does not support the requested bit depth",
        job.format.label()
    );
    ensure!(
        opts.chroma == Chroma::Auto || (!job.lossless && job.format.selectable_chroma()),
        "Chroma subsampling is available for lossy JPEG, AVIF and HEIC"
    );
    ensure!(
        job.format != Format::Jpeg || opts.chroma != Chroma::Cs422 || tools.jpeg_422_available(),
        "Install ImageMagick to write 4:2:2 JPEG"
    );
    Ok(())
}

pub(crate) fn uses_magick(job: &ImageJob) -> bool {
    job.format == Format::Jpeg && job.encoding.chroma == Chroma::Cs422
}

pub(crate) fn jpeg_422(tools: &Tools, job: &ImageJob, output: &str) -> Result<Command> {
    let program = tools
        .magick
        .as_ref()
        .context("Install ImageMagick to write 4:2:2 JPEG")?;
    let mut command = Command::new(program);
    let progressive = if job.encoding.progressive(Format::Jpeg) {
        "Plane"
    } else {
        "None"
    };
    let optimize = job.encoding.optimize_huffman;
    command.args([
        "PNG:./encoder-pixels.png",
        "-sampling-factor",
        "2x1,1x1,1x1",
        "-interlace",
        progressive,
        "-define",
        &format!("jpeg:optimize-coding={optimize}"),
        "-quality",
        &job.quality.to_string(),
        &format!("JPEG:./{output}"),
    ]);
    Ok(command)
}

pub(crate) fn jpeg_xl_args(
    job: &ImageJob,
    input: &str,
    output: &str,
    recompress: bool,
) -> Vec<String> {
    let mut args = vec![
        input.into(),
        output.into(),
        format!("--effort={}", job.format.effort_value(job.effort)),
    ];
    if job.encoding.progressive(Format::Jxl) {
        args.push("--progressive".into());
    }
    if recompress {
        args.extend(["--lossless_jpeg=1".into(), "--distance=0".into()]);
    } else {
        if let Some(bits) = job.encoding.depth.bits() {
            args.push(format!("--override_bitdepth={bits}"));
        }
        args.push(if job.lossless {
            "--distance=0".into()
        } else {
            format!("--quality={}", job.quality)
        });
    }
    args
}

pub(crate) fn may_recompress(job: &ImageJob) -> bool {
    job.format == Format::Jxl
        && job.lossless
        && job.encoding.recompress_jpeg
        && job.encoding.depth == BitDepth::Auto
        && job.longest_edge.is_none()
        && job
            .geometry
            .is_none_or(|g| g == crate::ImageGeometry::default())
        && job.metadata() == crate::ImageMetadata::ALL
        && job.colour().profile == crate::ColourProfile::Embedded
        && !job.colour().grayscale
        && !job.colour().auto_levels
}

pub(crate) fn stage_png(job: &ImageJob) -> ImageJob {
    let mut png = job.clone();
    png.format = Format::Png;
    png.effort = 1;
    png.encoding = ImageEncoding::default();
    png
}

/// Perform requested alpha/depth changes on generated pixels before saving.
/// Keep the ICC and other original packets on the libvips image header.
pub(crate) fn apply(
    tools: &Tools,
    stage: &Path,
    input: &str,
    job: &ImageJob,
    control: &JobControl,
    deadline: Instant,
) -> Result<Option<&'static str>> {
    let needs_flatten = !job.encoding.keep_alpha && job.format.supports_alpha() || uses_magick(job);
    let depth = job
        .encoding
        .depth
        .bits()
        .or_else(|| uses_magick(job).then_some(8));
    if !needs_flatten && depth.is_none() {
        return Ok(None);
    }
    let facts = image_colour::header(tools, stage, input, true, control, deadline)?;
    let step = |args: &[&str]| -> Result<()> {
        let result = supervise(
            generated_vips_command(tools, stage)?.args(args),
            control,
            Deadline::Wall(deadline.saturating_duration_since(Instant::now())),
            true,
            |_| false,
        )?;
        ensure!(
            result.status.success(),
            "Image {} failed. {}",
            args[0],
            result.stderr
        );
        Ok(())
    };
    let mut adjusted = None;
    let mut high = facts.high_depth;
    if let Some(bits) = depth {
        let output_high = bits > 8;
        if high != output_high || (high && facts.sample != image_colour::SampleFormat::U16) {
            const DEPTH: &str = "./encoder-depth.v";
            const SCALED: &str = "./encoder-scaled.v";
            const CAST: &str = "./encoder-cast.v";
            if facts.sample == image_colour::SampleFormat::Other {
                // Let libvips handle colour-space-specific scaling for HDR/
                // float intermediates instead of treating them as integers.
                let space = facts.output_interpretation(output_high);
                step(&["colourspace", input, DEPTH, space])?;
            } else {
                if output_high {
                    step(&["linear", input, SCALED, "257", "0"])?;
                    step(&["cast", SCALED, CAST, "ushort"])?;
                } else {
                    step(&["linear", input, CAST, "0.003891050584", "0.5", "--uchar"])?;
                }
                step(&[
                    "copy",
                    CAST,
                    DEPTH,
                    &format!(
                        "--interpretation={}",
                        facts.output_interpretation(output_high)
                    ),
                ])?;
                if output_high {
                    fs::remove_file(stage.join(SCALED))?;
                }
                fs::remove_file(stage.join(CAST))?;
            }
            adjusted = Some(DEPTH);
            high = output_high;
        }
    }
    if needs_flatten && facts.has_alpha() {
        const FLAT: &str = "./encoder-flat.v";
        let max = if high { 65535 } else { 255 };
        let background = if uses_magick(job) {
            job.colour().matte.0
        } else {
            [255; 3]
        };
        let values = if facts.grayscale() && !uses_magick(job) {
            max.to_string()
        } else {
            background
                .map(|value| (u32::from(value) * max / 255).to_string())
                .join(" ")
        };
        // A colour matte needs RGB channels even when its opaque source is gray.
        if facts.grayscale() && uses_magick(job) {
            const RGB: &str = "./encoder-rgb.v";
            step(&["colourspace", adjusted.unwrap_or(input), RGB, "srgb"])?;
            step(&[
                "flatten",
                RGB,
                FLAT,
                &format!("--background={values}"),
                "--max-alpha=255",
            ])?;
            fs::remove_file(stage.join(RGB))?;
        } else {
            step(&[
                "flatten",
                adjusted.unwrap_or(input),
                FLAT,
                &format!("--background={values}"),
                &format!("--max-alpha={max}"),
            ])?;
        }
        adjusted = Some(FLAT);
    }
    Ok(adjusted)
}

impl ColourHeader {
    fn grayscale(&self) -> bool {
        matches!(self.interpretation.as_str(), "b-w" | "grey16")
    }

    fn has_alpha(&self) -> bool {
        match self.interpretation.as_str() {
            "b-w" | "grey16" => self.bands == 2,
            "cmyk" => self.bands == 5,
            "srgb" | "rgb" | "rgb16" | "scrgb" => self.bands == 4,
            _ => false,
        }
    }

    fn output_interpretation(&self, high: bool) -> &str {
        match (self.interpretation.as_str(), high) {
            ("b-w" | "grey16", true) => "grey16",
            ("b-w" | "grey16", false) => "b-w",
            ("cmyk", _) => "cmyk",
            (_, true) => "rgb16",
            (_, false) => "srgb",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jxl_progression_depth_and_direct_recompression_are_independent() {
        let archive = crate::image_preset(4);
        assert!(may_recompress(&archive));
        assert_eq!(
            jpeg_xl_args(&archive, "./input", "out.jxl", true),
            [
                "./input",
                "out.jxl",
                "--effort=7",
                "--progressive",
                "--lossless_jpeg=1",
                "--distance=0"
            ]
        );
        let mut changed = archive;
        changed.encoding.depth = BitDepth::Ten;
        changed.encoding.progressive = Some(false);
        assert!(!may_recompress(&changed));
        assert_eq!(
            jpeg_xl_args(&changed, "./pixels.png", "out.jxl", false),
            [
                "./pixels.png",
                "out.jxl",
                "--effort=7",
                "--override_bitdepth=10",
                "--distance=0"
            ]
        );
        changed.encoding.depth = BitDepth::Auto;
        changed.metadata = Some(crate::ImageMetadata::SHARING);
        assert!(!may_recompress(&changed));
    }
}
