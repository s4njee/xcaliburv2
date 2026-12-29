//! Image dimensions, orientation and batch-reusable crop geometry.
use std::ffi::OsString;
use std::fs::{self, remove_file};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::platform::symlink;
use crate::process::{Deadline, supervise};
use crate::{ImageJob, Rotation, Tools};

const MAX_EDGE: u32 = 32768;
type Dimensions = (u32, u32);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ImageResize {
    #[default]
    Keep,
    Longest(u32),
    Box {
        width: u32,
        height: u32,
        mode: BoxMode,
    },
    Percent(u16),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum BoxMode {
    #[default]
    Fit,
    Fill,
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Resample {
    #[default]
    Lanczos3,
    Mitchell,
    CatmullRom,
    Bilinear,
    Nearest,
}

impl Resample {
    pub const ALL: [Self; 5] = [
        Self::Lanczos3,
        Self::Mitchell,
        Self::CatmullRom,
        Self::Bilinear,
        Self::Nearest,
    ];

    fn kernel(self) -> &'static str {
        match self {
            Self::Lanczos3 => "lanczos3",
            Self::Mitchell => "mitchell",
            Self::CatmullRom => "cubic",
            Self::Bilinear => "linear",
            Self::Nearest => "nearest",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Sharpen {
    #[default]
    Off,
    Light,
    Medium,
    Strong,
}

impl Sharpen {
    pub const ALL: [Self; 4] = [Self::Off, Self::Light, Self::Medium, Self::Strong];

    fn slope(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Light => Some("1.2"),
            Self::Medium => Some("2.0"),
            Self::Strong => Some("3.0"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CropRatio {
    Square,
    Portrait,
    Photo,
    Widescreen,
}

impl CropRatio {
    pub const ALL: [Self; 4] = [Self::Square, Self::Portrait, Self::Photo, Self::Widescreen];

    fn terms(self) -> Dimensions {
        match self {
            Self::Square => (1, 1),
            Self::Portrait => (4, 5),
            Self::Photo => (3, 2),
            Self::Widescreen => (16, 9),
        }
    }
}

/// A nonempty normalized rectangle with integer precision finer than one pixel
/// at any supported image size. A batch can reuse a crop on different sizes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl CropRect {
    pub const UNIT: u32 = 1_000_000;
    pub const CENTERED: Self = Self {
        x: Self::UNIT / 8,
        y: Self::UNIT / 8,
        width: Self::UNIT * 3 / 4,
        height: Self::UNIT * 3 / 4,
    };

    pub fn from_pixels(rect: PixelRect, size: Dimensions) -> Self {
        let normalize = |n, base| round_ratio(n, Self::UNIT, base);
        let x = normalize(rect.x, size.0);
        let y = normalize(rect.y, size.1);
        Self {
            x,
            y,
            width: normalize(rect.x + rect.width, size.0) - x,
            height: normalize(rect.y + rect.height, size.1) - y,
        }
    }

    fn pixels(self, size: Dimensions) -> Result<PixelRect> {
        ensure!(
            self.width > 0
                && self.height > 0
                && self.x.saturating_add(self.width) <= Self::UNIT
                && self.y.saturating_add(self.height) <= Self::UNIT,
            "Crop rectangle must fit inside the image"
        );
        let x = round_ratio(self.x, size.0, Self::UNIT).min(size.0 - 1);
        let y = round_ratio(self.y, size.1, Self::UNIT).min(size.1 - 1);
        let right = round_ratio(self.x + self.width, size.0, Self::UNIT).max(x + 1);
        let bottom = round_ratio(self.y + self.height, size.1, Self::UNIT).max(y + 1);
        Ok(PixelRect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ImageCrop {
    #[default]
    None,
    /// The anchor is normalized over the available horizontal/vertical travel.
    Ratio {
        ratio: CropRatio,
        anchor: (u32, u32),
    },
    Free(CropRect),
}

impl ImageCrop {
    pub fn pixels(self, size: Dimensions) -> Result<Option<PixelRect>> {
        ensure!(size.0 > 0 && size.1 > 0, "Image dimensions are missing");
        match self {
            Self::None => Ok(None),
            Self::Free(rect) => rect.pixels(size).map(Some),
            Self::Ratio { ratio, anchor } => {
                ensure!(
                    anchor.0 <= CropRect::UNIT && anchor.1 <= CropRect::UNIT,
                    "Crop anchor is outside the image"
                );
                let (rw, rh) = ratio.terms();
                let multiples = (size.0 / rw).min(size.1 / rh);
                let box_size = if multiples > 0 {
                    (rw * multiples, rh * multiples)
                } else {
                    fit((rw, rh), size, true)
                };
                Ok(Some(PixelRect {
                    x: round_ratio(anchor.0, size.0 - box_size.0, CropRect::UNIT),
                    y: round_ratio(anchor.1, size.1 - box_size.1, CropRect::UNIT),
                    width: box_size.0,
                    height: box_size.1,
                }))
            }
        }
    }

    pub fn place(self, rect: PixelRect, size: Dimensions) -> Self {
        match self {
            Self::None => Self::None,
            Self::Free(_) => Self::Free(CropRect::from_pixels(rect, size)),
            Self::Ratio { ratio, .. } => {
                let anchor = |p, space| {
                    if space == 0 {
                        CropRect::UNIT / 2
                    } else {
                        round_ratio(p, CropRect::UNIT, space)
                    }
                };
                Self::Ratio {
                    ratio,
                    anchor: (
                        anchor(rect.x, size.0 - rect.width),
                        anchor(rect.y, size.1 - rect.height),
                    ),
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub fn size(self) -> Dimensions {
        (self.width, self.height)
    }

    pub fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn offset(self, dx: i32, dy: i32, size: Dimensions) -> Self {
        Self {
            x: self
                .x
                .saturating_add_signed(dx)
                .min(size.0.saturating_sub(self.width)),
            y: self
                .y
                .saturating_add_signed(dy)
                .min(size.1.saturating_sub(self.height)),
            ..self
        }
    }
}

/// Visible output pixels and normalized centre. This never changes the source crop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageViewport {
    pub visible: Dimensions,
    pub center: Dimensions,
}

impl ImageViewport {
    pub const CENTER: Dimensions = (CropRect::UNIT / 2, CropRect::UNIT / 2);

    pub fn region(self, image: Dimensions) -> PixelRect {
        let axis = |total: u32, view: u32, center: u32| {
            let n = view.max(1).min(total);
            let midpoint = round_ratio(center.min(CropRect::UNIT), total, CropRect::UNIT);
            let start = midpoint.saturating_sub(n / 2).min(total - n);
            (start, n)
        };
        let (x, width) = axis(image.0, self.visible.0, self.center.0);
        let (y, height) = axis(image.1, self.visible.1, self.center.1);
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn actual_center(self, image: Dimensions) -> Dimensions {
        let region = self.region(image);
        (
            if region.width == image.0 {
                Self::CENTER.0
            } else {
                round_ratio(region.x + region.width / 2, CropRect::UNIT, image.0)
            },
            if region.height == image.1 {
                Self::CENTER.1
            } else {
                round_ratio(region.y + region.height / 2, CropRect::UNIT, image.1)
            },
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Preparation {
    Full,
    Thumbnail(u32),
    Window(ImageViewport),
}

pub(crate) struct PreparedPixels {
    pub alias: String,
    pub header: ImageHeader,
    pub output: Dimensions,
    pub region: PixelRect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageGeometry {
    pub resize: ImageResize,
    pub kernel: Resample,
    pub never_enlarge: bool,
    pub sharpen: Sharpen,
    pub crop: ImageCrop,
    pub rotation: Rotation,
    pub flip: bool,
    pub apply_orientation: bool,
}

impl Default for ImageGeometry {
    fn default() -> Self {
        Self {
            resize: ImageResize::Keep,
            kernel: Resample::Lanczos3,
            never_enlarge: true,
            sharpen: Sharpen::Off,
            crop: ImageCrop::None,
            rotation: Rotation::None,
            flip: false,
            apply_orientation: true,
        }
    }
}

impl ImageJob {
    pub fn geometry(&self) -> ImageGeometry {
        self.geometry.unwrap_or(ImageGeometry {
            resize: self
                .longest_edge
                .map_or(ImageResize::Keep, ImageResize::Longest),
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageHeader {
    pub dimensions: Dimensions,
    pub orientation: u8,
}

impl ImageHeader {
    pub fn oriented(self, apply: bool) -> Dimensions {
        if apply && (5..=8).contains(&self.orientation) {
            (self.dimensions.1, self.dimensions.0)
        } else {
            self.dimensions
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImagePlan {
    pub source: Dimensions,
    pub crop: Option<PixelRect>,
    /// Centred crop in manually rotated/flipped coordinates, before resizing.
    pub fill_crop: Option<PixelRect>,
    pub output: Dimensions,
}

fn round_ratio(n: u32, num: u32, den: u32) -> u32 {
    ((u64::from(n) * u64::from(num) + u64::from(den) / 2) / u64::from(den)).min(u64::from(u32::MAX))
        as u32
}

fn fit((w, h): Dimensions, (bw, bh): Dimensions, enlarge: bool) -> Dimensions {
    if !enlarge && w <= bw && h <= bh {
        (w, h)
    } else if u64::from(w) * u64::from(bh) >= u64::from(h) * u64::from(bw) {
        (bw, round_ratio(h, bw, w).max(1))
    } else {
        (round_ratio(w, bh, h).max(1), bh)
    }
}

impl ImageGeometry {
    pub fn plan(self, header: ImageHeader) -> Result<ImagePlan> {
        let valid = |n| (1..=MAX_EDGE).contains(&n);
        let source = header.oriented(self.apply_orientation);
        ensure!(
            valid(source.0) && valid(source.1),
            "Source dimensions must be 1–{MAX_EDGE} pixels"
        );
        let crop = self.crop.pixels(source)?;
        let (mut w, mut h) = crop.map_or(source, PixelRect::size);
        if matches!(
            self.rotation,
            Rotation::Clockwise90 | Rotation::Clockwise270
        ) {
            (w, h) = (h, w);
        }
        let size = (w, h);
        let mut fill_crop = None;
        let output = match self.resize {
            ImageResize::Keep => size,
            ImageResize::Longest(edge) => {
                ensure!(valid(edge), "Longest edge must be 1–{MAX_EDGE} pixels");
                fit(size, (edge, edge), !self.never_enlarge)
            }
            ImageResize::Percent(pct) => {
                ensure!((1..=400).contains(&pct), "Scale must be 1–400%");
                let pct = u32::from(if self.never_enlarge {
                    pct.min(100)
                } else {
                    pct
                });
                (
                    round_ratio(w, pct, 100).max(1),
                    round_ratio(h, pct, 100).max(1),
                )
            }
            ImageResize::Box {
                width,
                height,
                mode,
            } => {
                ensure!(
                    valid(width) && valid(height),
                    "Box dimensions must be 1–{MAX_EDGE} pixels"
                );
                match mode {
                    BoxMode::Fit => fit(size, (width, height), !self.never_enlarge),
                    BoxMode::Stretch if self.never_enlarge => (width.min(w), height.min(h)),
                    BoxMode::Stretch => (width, height),
                    BoxMode::Fill => {
                        let target = if self.never_enlarge {
                            fit((width, height), size, false)
                        } else {
                            (width, height)
                        };
                        let (cw, ch) = fit((width, height), size, true);
                        if (cw, ch) != size {
                            fill_crop = Some(PixelRect {
                                x: (w - cw) / 2,
                                y: (h - ch) / 2,
                                width: cw,
                                height: ch,
                            });
                        }
                        target
                    }
                }
            }
        };
        ensure!(
            valid(output.0) && valid(output.1),
            "Output dimensions must be 1–{MAX_EDGE} pixels"
        );
        Ok(ImagePlan {
            source,
            crop,
            fill_crop,
            output,
        })
    }
}

pub(crate) fn vips_command(tools: &Tools, stage: &Path) -> Result<Command> {
    let vips = tools
        .vips
        .as_ref()
        .context("Install libvips to convert images")?;
    let mut command = Command::new(vips);
    command
        .current_dir(stage)
        .env("VIPS_BLOCK_UNTRUSTED", "1")
        .env("VIPS_MAX_COORD", "32768");
    Ok(command)
}

/// Libvips blocks even its native .v loader in untrusted mode. Enable it
/// only for uniformly named, app-generated intermediates in the private stage.
pub(crate) fn generated_vips_command(tools: &Tools, stage: &Path) -> Result<Command> {
    let mut command = vips_command(tools, stage)?;
    command.env_remove("VIPS_BLOCK_UNTRUSTED");
    Ok(command)
}

pub(crate) fn header_in_stage(
    tools: &Tools,
    stage: &Path,
    control: &JobControl,
    timeout: Duration,
) -> Result<ImageHeader> {
    Ok(image_info_in_stage(tools, stage, control, timeout)?.header)
}

pub(crate) struct ImageSourceInfo {
    pub(crate) header: ImageHeader,
    pub(crate) date: Option<jiff::civil::Date>,
}

fn image_info_in_stage(
    tools: &Tools,
    stage: &Path,
    control: &JobControl,
    timeout: Duration,
) -> Result<ImageSourceInfo> {
    let mut command = if let Some(program) = &tools.vipsheader {
        let mut command = Command::new(program);
        command
            .env("VIPS_BLOCK_UNTRUSTED", "1")
            .env("VIPS_MAX_COORD", "32768")
            .args(["-a", "./input[fail-on=truncated]"]);
        command
    } else {
        // The ImageIO helper prints the same names.
        let helper = tools
            .imageio
            .as_ref()
            .context("Install vipsheader, which comes with libvips, to read image dimensions")?;
        let mut command = Command::new(helper);
        command.args(["--probe", "input"]);
        command
    };
    let mut dims = (None, None);
    let mut orientation = 1u8;
    let mut dates = [None; 3];
    let capture = supervise(
        command.current_dir(stage),
        control,
        Deadline::Wall(timeout),
        true,
        |line| {
            if let Some((key, value)) = line.split_once(':') {
                let value = value.trim();
                match key {
                    "width" => dims.0 = value.parse().ok(),
                    "height" => dims.1 = value.parse().ok(),
                    "orientation" => {
                        orientation = value
                            .parse::<u8>()
                            .ok()
                            .filter(|n| (1..=8).contains(n))
                            .unwrap_or(1)
                    }
                    "exif-ifd2-DateTimeOriginal" => dates[0] = exif_date(value),
                    "exif-ifd2-DateTimeDigitized" => dates[1] = exif_date(value),
                    "exif-ifd0-DateTime" => dates[2] = exif_date(value),
                    _ => (),
                }
            }
            false
        },
    )?;
    ensure!(
        capture.status.success(),
        "Could not read image dimensions. {}",
        capture.stderr
    );
    let (Some(w), Some(h)) = dims else {
        anyhow::bail!("Could not read image dimensions")
    };
    Ok(ImageSourceInfo {
        header: ImageHeader {
            dimensions: (w, h),
            orientation,
        },
        date: dates.into_iter().flatten().next(),
    })
}

fn exif_date(value: &str) -> Option<jiff::civil::Date> {
    let stamp = exif::DateTime::from_ascii(value.as_bytes()).ok()?;
    jiff::civil::Date::new(
        stamp.year.try_into().ok()?,
        stamp.month.try_into().ok()?,
        stamp.day.try_into().ok()?,
    )
    .ok()
}

pub fn probe_image(tools: &Tools, source: &Path, control: &JobControl) -> Result<ImageHeader> {
    Ok(probe_image_info(tools, source, control)?.header)
}

pub(crate) fn probe_image_info(
    tools: &Tools,
    source: &Path,
    control: &JobControl,
) -> Result<ImageSourceInfo> {
    let path = std::path::absolute(source)?;
    ensure!(
        fs::metadata(&path)?.is_file(),
        "Image geometry needs a regular file"
    );
    let stage = tempfile::tempdir()?;
    symlink(path, stage.path().join("input"))?;
    image_info_in_stage(tools, stage.path(), control, Duration::from_secs(6))
}

fn inverse_orientation(orientation: u8) -> (Rotation, Option<&'static str>) {
    use Rotation::{Clockwise90, Clockwise180, Clockwise270};
    match orientation {
        2 => (Rotation::None, Some("horizontal")),
        3 => (Clockwise180, None),
        4 => (Rotation::None, Some("vertical")),
        5 => (Clockwise90, Some("horizontal")),
        6 => (Clockwise270, None),
        7 => (Clockwise270, Some("horizontal")),
        8 => (Clockwise90, None),
        _ => (Rotation::None, None),
    }
}

fn angle(rotation: Rotation) -> Option<&'static str> {
    match rotation {
        Rotation::None => None,
        Rotation::Clockwise90 => Some("d90"),
        Rotation::Clockwise180 => Some("d180"),
        Rotation::Clockwise270 => Some("d270"),
    }
}

pub(crate) fn prepare(
    tools: &Tools,
    stage: &Path,
    geometry: ImageGeometry,
    kind: Preparation,
    control: &JobControl,
    deadline: Instant,
) -> Result<PreparedPixels> {
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let header = header_in_stage(
        tools,
        stage,
        control,
        remaining().min(Duration::from_secs(6)),
    )?;
    let plan = geometry.plan(header)?;
    let mut current = "./input[fail-on=truncated]".to_owned();
    let mut index = 0;
    let mut step = |operation: &str, args: &[OsString]| -> Result<()> {
        control.check()?;
        ensure!(!remaining().is_zero(), "Image geometry timed out");
        let next = format!("./geometry-{index}.v");
        let mut command = if index == 0 {
            vips_command(tools, stage)?
        } else {
            generated_vips_command(tools, stage)?
        };
        let result = supervise(
            command.args([operation, &current, &next]).args(args),
            control,
            Deadline::Wall(remaining()),
            true,
            |_| false,
        )?;
        ensure!(
            result.status.success(),
            "Image {operation} failed. {}",
            result.stderr
        );
        if index > 0 {
            remove_file(stage.join(&current))?;
        }
        current = next;
        index += 1;
        Ok(())
    };
    let (output, region) = match kind {
        Preparation::Thumbnail(edge) => {
            let output = fit(plan.output, (edge, edge), false);
            (
                output,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: output.0,
                    height: output.1,
                },
            )
        }
        Preparation::Window(view) => (plan.output, view.region(plan.output)),
        Preparation::Full => (
            plan.output,
            PixelRect {
                x: 0,
                y: 0,
                width: plan.output.0,
                height: plan.output.1,
            },
        ),
    };
    let rect_args =
        |rect: PixelRect| [rect.x, rect.y, rect.width, rect.height].map(|n| n.to_string().into());
    if matches!(kind, Preparation::Window(_))
        && header.orientation == 1
        && plan.crop.is_none()
        && plan.fill_crop.is_none()
        && geometry.rotation == Rotation::None
        && !geometry.flip
        && plan.output == plan.source
    {
        step("extract_area", &rect_args(region))?;
        return Ok(PreparedPixels {
            alias: current,
            header,
            output: plan.output,
            region,
        });
    }
    // Use shrink-on-load for ordinary previews. In particular, opening the
    // crop editor should not materialize a full-resolution camera image.
    if matches!(kind, Preparation::Thumbnail(_))
        && (geometry.apply_orientation || header.orientation == 1)
        && geometry.crop == ImageCrop::None
        && geometry.rotation == Rotation::None
        && !geometry.flip
        && geometry.kernel == Resample::Lanczos3
        && geometry.sharpen == Sharpen::Off
        && !matches!(
            geometry.resize,
            ImageResize::Box {
                mode: BoxMode::Stretch | BoxMode::Fill,
                ..
            }
        )
    {
        step(
            "thumbnail",
            &[
                output.0.to_string().into(),
                format!("--height={}", output.1).into(),
            ],
        )?;
        return Ok(PreparedPixels {
            alias: current,
            header,
            output: plan.output,
            region,
        });
    }
    // autorot strips the orientation marker. Even when disabled, use its inverse
    // to recover raw pixels so an old marker cannot rotate the edited result again.
    step("autorot", &[])?;
    if !geometry.apply_orientation {
        let (rotation, flip) = inverse_orientation(header.orientation);
        if let Some(angle) = angle(rotation) {
            step("rot", &[angle.into()])?
        }
        if let Some(flip) = flip {
            step("flip", &[flip.into()])?
        }
    }
    let mut size = plan.source;
    if let Some(rect) = plan.crop
        && rect.size() != size
    {
        step("extract_area", &rect_args(rect))?;
        size = rect.size();
    }
    if let Some(angle) = angle(geometry.rotation) {
        step("rot", &[angle.into()])?;
        if geometry.rotation != Rotation::Clockwise180 {
            size = (size.1, size.0);
        }
    }
    if geometry.flip {
        step("flip", &["horizontal".into()])?;
    }
    if let Some(rect) = plan.fill_crop {
        step("extract_area", &rect_args(rect))?;
        size = rect.size();
    }
    if size != output {
        let x = f64::from(output.0) / f64::from(size.0);
        let y = f64::from(output.1) / f64::from(size.1);
        step(
            "resize",
            &[
                x.to_string().into(),
                format!("--vscale={y}").into(),
                format!("--kernel={}", geometry.kernel.kernel()).into(),
            ],
        )?;
    }
    if size != plan.output
        && let Some(slope) = geometry.sharpen.slope()
    {
        step(
            "sharpen",
            &["--sigma=0.7".into(), format!("--m2={slope}").into()],
        )?;
    }
    if output != region.size() {
        step("extract_area", &rect_args(region))?;
    }
    Ok(PreparedPixels {
        alias: current,
        header,
        output: plan.output,
        region,
    })
}

pub struct ImageCropPreview {
    stage: tempfile::TempDir,
    pub header: ImageHeader,
}

impl ImageCropPreview {
    pub fn path(&self) -> std::path::PathBuf {
        self.stage.path().join("source.png")
    }
}

/// An original-oriented, lossless display proxy for the crop overlay. The crop position
/// still uses the real source coordinates from the header, not proxy pixels.
pub fn image_crop_preview(
    tools: &Tools,
    source: &Path,
    apply_orientation: bool,
    control: &JobControl,
) -> Result<ImageCropPreview> {
    let path = std::path::absolute(source)?;
    ensure!(
        fs::metadata(&path)?.is_file(),
        "Crop preview needs a regular file"
    );
    let stage = tempfile::tempdir()?;
    symlink(path, stage.path().join("input"))?;
    let deadline = Instant::now() + Duration::from_secs(18);
    let prepared = prepare(
        tools,
        stage.path(),
        ImageGeometry {
            apply_orientation,
            ..Default::default()
        },
        Preparation::Thumbnail(600),
        control,
        deadline,
    )?;
    let capture = supervise(
        generated_vips_command(tools, stage.path())?.args([
            "copy",
            &prepared.alias,
            "./source.png[keep=icc]",
        ]),
        control,
        Deadline::Wall(deadline.saturating_duration_since(Instant::now())),
        true,
        |_| false,
    )?;
    ensure!(
        capture.status.success(),
        "Could not prepare the crop preview. {}",
        capture.stderr
    );
    Ok(ImageCropPreview {
        stage,
        header: prepared.header,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: ImageHeader = ImageHeader {
        dimensions: (400, 200),
        orientation: 1,
    };

    #[test]
    fn viewport_clamps_pan_without_resizing_or_accumulating_rounding() {
        let mut view = ImageViewport {
            visible: (81, 101),
            center: ImageViewport::CENTER,
        };
        let size = (401, 350);
        let initial = view.region(size);
        view.center = view.actual_center(size);
        assert_eq!(view.region(size), initial);
        view.center = (CropRect::UNIT, 0);
        assert_eq!(
            view.region(size),
            PixelRect {
                x: 320,
                y: 0,
                width: 81,
                height: 101
            }
        );
        assert_eq!(view.region((20, 40)).size(), (20, 40));
    }

    #[test]
    fn resize_rounding_and_enlarge_policy_match_the_final_crop_plan() {
        let mut geometry = ImageGeometry {
            resize: ImageResize::Box {
                width: 300,
                height: 300,
                mode: BoxMode::Fill,
            },
            ..Default::default()
        };
        let fill = geometry.plan(HEADER).unwrap();
        assert_eq!(fill.output, (200, 200));
        assert_eq!(
            fill.fill_crop.unwrap(),
            PixelRect {
                x: 100,
                y: 0,
                width: 200,
                height: 200
            }
        );
        geometry.never_enlarge = false;
        assert_eq!(geometry.plan(HEADER).unwrap().output, (300, 300));
        geometry.resize = ImageResize::Percent(33);
        assert_eq!(
            geometry
                .plan(ImageHeader {
                    dimensions: (97, 37),
                    orientation: 6
                })
                .unwrap()
                .output,
            (12, 32)
        );
        geometry.resize = ImageResize::Box {
            width: 200,
            height: 300,
            mode: BoxMode::Stretch,
        };
        geometry.never_enlarge = true;
        assert_eq!(geometry.plan(HEADER).unwrap().output, (200, 200));
        geometry.resize = ImageResize::Longest(1);
        assert_eq!(geometry.plan(HEADER).unwrap().output, (1, 1));
    }

    #[test]
    fn crop_rectangles_are_normalized_for_batches_and_ratio_anchors_can_move() {
        let sample = PixelRect {
            x: 116,
            y: 80,
            width: 343,
            height: 711,
        };
        let normalized = CropRect::from_pixels(sample, (2000, 1800));
        assert_eq!(normalized.pixels((2000, 1800)).unwrap(), sample);
        assert_eq!(normalized.pixels((4000, 3600)).unwrap().x, 232);
        assert!(
            CropRect {
                x: CropRect::UNIT,
                ..normalized
            }
            .pixels((2000, 1800))
            .is_err()
        );
        let size = (120, 80);
        let crop = ImageCrop::Ratio {
            ratio: CropRatio::Square,
            anchor: (500000, 500000),
        };
        let initial = crop.pixels(size).unwrap().unwrap();
        assert_eq!(initial.x, 20);
        let shifted = crop
            .place(initial.offset(10, 10, size), size)
            .pixels(size)
            .unwrap()
            .unwrap();
        assert_eq!(
            shifted,
            PixelRect {
                x: 30,
                y: 0,
                width: 80,
                height: 80
            }
        );
    }
}
