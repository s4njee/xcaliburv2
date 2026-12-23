//! Real image preview encodes. Originals and destinations are never written.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, TryLockError};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use xx_ops::JobControl;

use crate::image_geometry::{generated_vips_command, vips_command};
use crate::process::{Deadline, supervise};
use crate::{Format, ImageHeader, ImageJob, ImageViewport, PixelRect, Tools, command, run};

const DISPLAY_EDGE: u32 = 720;

pub struct ImagePreview {
    stage: tempfile::TempDir,
    pub sample_bytes: u64,
    pub source: ImageHeader,
    pub output: (u32, u32),
    pub region: PixelRect,
    measured_whole: bool,
}

impl ImagePreview {
    pub fn before(&self) -> PathBuf {
        self.stage.path().join("before.png")
    }
    pub fn after(&self) -> PathBuf {
        self.stage.path().join("after.png")
    }
    pub fn is_whole(&self) -> bool {
        self.measured_whole
    }
}

/// Extrapolate compressed size at the sampled byte density. Round to the
/// nearest byte while keeping multiplication safe even for multi-photo totals.
pub fn estimate_image_bytes(
    sample_bytes: u64,
    sample_pixels: u64,
    output_pixels: u64,
) -> Option<u64> {
    if sample_pixels == 0 || output_pixels == 0 {
        return None;
    }
    let scaled = (u128::from(sample_bytes) * u128::from(output_pixels)
        + u128::from(sample_pixels / 2))
        / u128::from(sample_pixels);
    Some(scaled.max(1).min(u128::from(u64::MAX)) as u64)
}

pub(crate) fn run_step(
    command: &mut Command,
    control: &JobControl,
    deadline: Deadline,
    label: &str,
) -> Result<()> {
    let capture = supervise(command, control, deadline, true, |_| false)?;
    ensure!(capture.status.success(), "{label}. {}", capture.stderr);
    Ok(())
}

pub(crate) fn encode_sample(
    tools: &Tools,
    source: &Path,
    job: &ImageJob,
    stage: &Path,
    encoded: &str,
    viewport: Option<ImageViewport>,
    control: &JobControl,
) -> Result<run::PreparedImage> {
    let mut prepared = run::image_command(tools, job, source, stage, encoded, viewport, control)?;
    run_step(
        prepared.command.current_dir(stage),
        control,
        Deadline::Wall(
            prepared
                .deadline
                .saturating_duration_since(std::time::Instant::now()),
        ),
        "Sample encoding failed",
    )?;
    if let Some(peak) = prepared.gain_headroom {
        crate::image_gain::verify(tools, stage, encoded, peak, control, prepared.deadline)?;
    }
    if job.format == Format::Tiff {
        crate::image_metadata::finish_tiff(tools, stage, encoded, control, prepared.deadline)?;
    }
    Ok(prepared)
}

/// Measure a whole-image encode without rendering display proxies or using a destination.
pub(crate) fn measure_image(
    tools: &Tools,
    source: &Path,
    job: &ImageJob,
    control: &JobControl,
) -> Result<u64> {
    control.check()?;
    let source = std::path::absolute(source)?;
    let before = fs::metadata(&source)?;
    ensure!(
        before.is_file(),
        "Measurement requires a regular image file"
    );
    let stage = tempfile::Builder::new()
        .prefix("xx-image-sample-")
        .tempdir()?;
    let encoded = format!("sample.{}", job.format.extension());
    encode_sample(tools, &source, job, stage.path(), &encoded, None, control)?;
    control.check()?;
    ensure!(
        run::same_source(&before, &fs::metadata(&source)?),
        "The source changed during measurement"
    );
    let bytes = stage.path().join(encoded).metadata()?.len();
    ensure!(bytes > 0, "Sample encoder produced an empty file");
    Ok(bytes)
}

fn display_png(command: &mut Command, input: &str, output: &str, fit: bool) {
    command.args([if fit { "thumbnail" } else { "copy" }, input, output]);
    if fit {
        command.args([
            &DISPLAY_EDGE.to_string(),
            &format!("--height={DISPLAY_EDGE}"),
            "--size",
            "down",
        ]);
    }
}

/// Draw `before.png` and `after.png` in `stage`, small enough for the screen.
fn display_images(
    tools: &Tools,
    job: &ImageJob,
    stage: &Path,
    encoded: &str,
    pixels: Option<&crate::image_geometry::PreparedPixels>,
    fit: bool,
    control: &JobControl,
) -> Result<()> {
    let display_deadline = Deadline::Wall(Duration::from_secs(15));
    let mut original = if let Some(pixels) = pixels {
        let mut original = generated_vips_command(tools, stage)?;
        display_png(&mut original, &pixels.alias, "./before.png[keep=icc]", fit);
        original
    } else {
        // Legacy presets use the thumbnail writer directly. Make the matching
        // before view with the same path, without a full native intermediate.
        let mut png = crate::image_format::stage_png(job);
        png.keep_metadata = false;
        png.metadata = None;
        png.colour = None;
        png.longest_edge = Some(job.longest_edge.unwrap_or(DISPLAY_EDGE).min(DISPLAY_EDGE));
        let mut original = vips_command(tools, stage)?;
        original.args(command::vips(&png, "before.png")?);
        original
    };
    run_step(
        &mut original,
        control,
        display_deadline,
        "Original preview failed",
    )?;
    let (original_alias, native) =
        pixels.map_or(("./input", false), |pixels| (pixels.alias.as_str(), true));
    crate::image_colour::display_proxy(
        tools,
        stage,
        (original_alias, native, "./before.png"),
        control,
    )?;

    let after_pixels = if job.format == Format::Jxl {
        let djxl = tools
            .djxl
            .as_ref()
            .context("Install djxl to preview JPEG XL")?;
        run_step(
            Command::new(djxl)
                .current_dir(stage)
                .args([encoded, "rendered.png"]),
            control,
            display_deadline,
            "JPEG XL preview failed",
        )?;
        "./rendered.png"
    } else {
        encoded
    };
    let mut converted = vips_command(tools, stage)?;
    display_png(&mut converted, after_pixels, "./after.png[keep=icc]", fit);
    run_step(
        &mut converted,
        control,
        display_deadline,
        "Converted preview failed",
    )?;
    if job.colour().profile != crate::ColourProfile::Srgb {
        crate::image_colour::display_proxy(
            tools,
            stage,
            (after_pixels, false, "./after.png"),
            control,
        )?;
    }
    Ok(())
}

/// The Fit view encodes the entire image with the production writer. Only the displayed
/// copies are downsampled afterwards, so the measured bytes include kept metadata.
pub fn preview_image(
    tools: &Tools,
    source: &Path,
    job: &ImageJob,
    control: &JobControl,
) -> Result<ImagePreview> {
    preview_image_region(tools, source, job, None, control)
}

/// Encode just the requested visible pixels after applying the same image transforms
/// as the production job. No destination path is used by the preview.
pub fn preview_image_region(
    tools: &Tools,
    source: &Path,
    job: &ImageJob,
    viewport: Option<ImageViewport>,
    control: &JobControl,
) -> Result<ImagePreview> {
    static SAMPLING: Mutex<()> = Mutex::new(());
    let _slot = loop {
        control.check()?;
        match SAMPLING.try_lock() {
            Ok(lock) => break lock,
            Err(TryLockError::Poisoned(error)) => break error.into_inner(),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(35)),
        }
    };
    let source = std::path::absolute(source)?;
    let before = fs::metadata(&source)?;
    ensure!(before.is_file(), "Preview requires a regular image file");
    let stage = tempfile::Builder::new()
        .prefix("xx-image-preview-")
        .tempdir()?;
    let encoded = format!("sample.{}", job.format.extension());
    let prepared = encode_sample(
        tools,
        &source,
        job,
        stage.path(),
        &encoded,
        viewport,
        control,
    )?;
    let pixels = prepared.pixels;
    let sample_bytes = stage.path().join(&encoded).metadata()?.len();
    ensure!(sample_bytes > 0, "Sample encoder produced an empty file");
    let (header, output, region) = match &pixels {
        Some(pixels) => (pixels.header, pixels.output, pixels.region),
        None => {
            if tools.native_images() {
                std::os::unix::fs::symlink(&source, stage.path().join("input"))?;
            }
            let header = crate::image_geometry::header_in_stage(
                tools,
                stage.path(),
                control,
                Duration::from_secs(6),
            )?;
            let output = job.geometry().plan(header)?.output;
            (
                header,
                output,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: output.0,
                    height: output.1,
                },
            )
        }
    };
    let fit = viewport.is_none();
    if tools.native_images() {
        crate::apple::display_images(tools, stage.path(), &encoded, DISPLAY_EDGE, control)?;
    } else {
        display_images(
            tools,
            job,
            stage.path(),
            &encoded,
            pixels.as_ref(),
            fit,
            control,
        )?;
    }
    control.check()?;
    ensure!(
        run::same_source(&before, &fs::metadata(&source)?),
        "The source changed during comparison"
    );
    // Keep only the two on-screen images. Large native pixels and the full
    // compressed sample are not retained by the preview cache.
    for entry in fs::read_dir(stage.path())? {
        let entry = entry?;
        if !matches!(entry.file_name().to_str(), Some("before.png" | "after.png")) {
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(ImagePreview {
        stage,
        sample_bytes,
        source: header,
        output,
        region,
        // Even a viewport covering a small image uses the prepared-pixel path.
        // It needn't match the byte stream of a direct thumbnail or JPEG
        // recompression. Only Fit uses the production command unmodified.
        measured_whole: fit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_use_measured_pixel_density_and_do_not_overflow() {
        assert_eq!(estimate_image_bytes(220, 100, 325), Some(715));
        assert_eq!(estimate_image_bytes(5, 2, 1), Some(3));
        assert_eq!(estimate_image_bytes(100, 0, 1), None);
        assert_eq!(estimate_image_bytes(u64::MAX, 1, u64::MAX), Some(u64::MAX));
    }
}
