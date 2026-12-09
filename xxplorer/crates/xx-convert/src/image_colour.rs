//! Colour controls for the image writer. Profiles are constructed headlessly;
//! pixel transforms run out of process via libvips/LittleCMS, never on the UI thread.
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, MatrixCoefficients, ToneReprCurve,
    TransferCharacteristics,
};
use serde::{Deserialize, Serialize};
use xx_ops::JobControl;

use crate::{
    ImageJob, Tools,
    image_geometry::generated_vips_command,
    process::{Deadline, supervise, supervise_io},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ColourProfile {
    Srgb,
    #[default]
    Embedded,
    DisplayP3,
    AdobeRgb,
    ProPhoto,
}

impl ColourProfile {
    pub const ALL: [Self; 5] = [
        Self::Srgb,
        Self::Embedded,
        Self::DisplayP3,
        Self::AdobeRgb,
        Self::ProPhoto,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Srgb => "Convert to sRGB",
            Self::Embedded => "Keep embedded profile",
            Self::DisplayP3 => "Convert to Display P3",
            Self::AdobeRgb => "Convert to Adobe RGB (1998)",
            Self::ProPhoto => "Convert to ProPhoto RGB",
        }
    }

    fn profile(self) -> Option<ColorProfile> {
        let mut profile = match self {
            Self::Embedded => return None,
            Self::Srgb => ColorProfile::new_srgb(),
            Self::DisplayP3 => ColorProfile::new_display_p3(),
            Self::AdobeRgb => ColorProfile::new_adobe_rgb(),
            Self::ProPhoto => {
                let mut profile = ColorProfile::new_pro_photo_rgb();
                // ROMM RGB: the first 1/32 of encoded values has a linear toe.
                let curve = ToneReprCurve::Parametric(vec![1.8, 1., 0., 1. / 16., 1. / 32.]);
                profile.red_trc = Some(curve.clone());
                profile.green_trc = Some(curve.clone());
                profile.blue_trc = Some(curve);
                profile
            }
        };
        // The ICC is the authoritative target, not a second (potentially
        // contradictory) CICP transport description attached to this profile.
        profile.cicp = None;
        Some(profile)
    }

    pub fn icc(self) -> Result<Option<Vec<u8>>> {
        self.profile().map(profile_packet).transpose()
    }
}

fn profile_packet(profile: ColorProfile) -> Result<Vec<u8>> {
    let mut bytes = profile.encode()?;
    // ICC profile size includes its final alignment padding. PNG writers
    // reject packets whose declared size isn't a multiple of four.
    let aligned = bytes.len().next_multiple_of(4);
    bytes.resize(aligned, 0);
    bytes[..4].copy_from_slice(&u32::try_from(aligned)?.to_be_bytes());
    // The profile generator timestamps each serialization. User data never
    // determines this date, and Fit and the actual export use identical bytes.
    bytes[24..36].copy_from_slice(&[7, 208, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0]);
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum RenderingIntent {
    #[default]
    Perceptual,
    Relative,
    RelativeWithBlackPoint,
}

impl RenderingIntent {
    pub const ALL: [Self; 3] = [
        Self::Perceptual,
        Self::Relative,
        Self::RelativeWithBlackPoint,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Perceptual => "Perceptual",
            Self::Relative => "Relative colorimetric",
            Self::RelativeWithBlackPoint => "Relative + black point compensation",
        }
    }

    fn arguments(self) -> impl Iterator<Item = &'static str> {
        let intent = match self {
            Self::Perceptual => "--intent=perceptual",
            _ => "--intent=relative",
        };
        std::iter::once(intent)
            .chain((self == Self::RelativeWithBlackPoint).then_some("--black-point-compensation"))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum GainMapMode {
    Auto,
    Keep,
    ToneMap,
    #[default]
    Drop,
}

impl GainMapMode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Keep, Self::ToneMap, Self::Drop];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Keep => "Keep HDR gain map",
            Self::ToneMap => "Tone-map to SDR",
            Self::Drop => "Drop (base image only)",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Matte(pub [u8; 3]);

impl Default for Matte {
    fn default() -> Self {
        Self([255; 3])
    }
}

impl std::fmt::Display for Matte {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02X}{g:02X}{b:02X}")
    }
}

impl std::str::FromStr for Matte {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let hex = text
            .trim()
            .strip_prefix('#')
            .context("Enter a background colour as #RRGGBB")?;
        ensure!(
            hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "Enter a background colour as #RRGGBB"
        );
        Ok(Self([
            u8::from_str_radix(&hex[..2], 16)?,
            u8::from_str_radix(&hex[2..4], 16)?,
            u8::from_str_radix(&hex[4..], 16)?,
        ]))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageColour {
    pub profile: ColourProfile,
    pub intent: RenderingIntent,
    pub gain_map: GainMapMode,
    pub matte: Matte,
    pub grayscale: bool,
    pub auto_levels: bool,
}

impl ImageColour {
    pub const SHARING: Self = Self {
        profile: ColourProfile::Srgb,
        intent: RenderingIntent::Perceptual,
        gain_map: GainMapMode::Auto,
        matte: Matte([255; 3]),
        grayscale: false,
        auto_levels: false,
    };
}

impl ImageJob {
    pub fn colour(&self) -> ImageColour {
        self.colour.unwrap_or_default()
    }
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(crate) enum SampleFormat {
    U8,
    U16,
    #[default]
    Other,
}

#[derive(Default)]
pub(crate) struct ColourHeader {
    pub(crate) primaries: Option<u8>,
    pub(crate) transfer: Option<u8>,
    pub(crate) matrix: Option<u8>,
    pub(crate) icc: bool,
    pub(crate) high_depth: bool,
    pub(crate) bands: u8,
    pub(crate) interpretation: String,
    pub(crate) sample: SampleFormat,
}

impl ColourHeader {
    fn fallback_profile(&self) -> Result<Option<Vec<u8>>> {
        let (Some(mut p), Some(mut t)) = (self.primaries, self.transfer) else {
            return Ok(None);
        };
        if p == 2 {
            p = 1;
        }
        if t == 2 {
            t = 13;
        }
        if p == 1 && t == 13 {
            return Ok(None);
        }
        ensure!(
            !matches!(t, 16 | 18),
            "This HDR base needs tone mapping before ICC conversion. Select Tone-map to SDR where supported."
        );
        let primaries = CicpColorPrimaries::try_from(p)?;
        ensure!(
            matches!(
                primaries,
                CicpColorPrimaries::Bt709
                    | CicpColorPrimaries::Bt601
                    | CicpColorPrimaries::Bt470Bg
                    | CicpColorPrimaries::Bt2020
                    | CicpColorPrimaries::Smpte432
                    | CicpColorPrimaries::Smpte431
            ),
            "Unsupported source colour primaries ({p})"
        );
        let transfer = TransferCharacteristics::try_from(t)?;
        let signal = CicpProfile {
            color_primaries: primaries,
            transfer_characteristics: transfer,
            matrix_coefficients: MatrixCoefficients::Identity,
            full_range: true,
        };
        let mut profile = ColorProfile::new_from_cicp(signal);
        // moxcms 0.8.1's update method returns false even when the profile
        // was set. Validate the actual resulting fields.
        ensure!(
            profile.cicp.is_some() && profile.red_trc.is_some(),
            "Unsupported source transfer function ({t})"
        );
        profile.cicp = None;
        profile.description = match (p, t) {
            (12, 13) => ColorProfile::new_display_p3().description,
            _ => None,
        };
        Ok(Some(profile_packet(profile)?))
    }
}

pub(crate) fn header(
    tools: &Tools,
    stage: &Path,
    input: &str,
    generated: bool,
    control: &JobControl,
    deadline: Instant,
) -> Result<ColourHeader> {
    let vipsheader = tools
        .vipsheader
        .as_ref()
        .context("Install vipsheader to read image colour")?;
    let mut result = ColourHeader::default();
    let mut command = Command::new(vipsheader);
    command
        .current_dir(stage)
        .args(["-a", input])
        .env("VIPS_MAX_COORD", "32768");
    if generated {
        command.env_remove("VIPS_BLOCK_UNTRUSTED");
    } else {
        command.env("VIPS_BLOCK_UNTRUSTED", "1");
    }
    let read = supervise(
        &mut command,
        control,
        Deadline::Wall(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(6)),
        ),
        true,
        |line| {
            if let Some((name, value)) = line.split_once(':') {
                let value = value.trim();
                match name {
                    "cicp-colour-primaries" => result.primaries = value.parse().ok(),
                    "cicp-transfer-characteristics" => result.transfer = value.parse().ok(),
                    "cicp-matrix-coefficients" => result.matrix = value.parse().ok(),
                    "icc-profile-data" => result.icc = true,
                    "format" => {
                        result.high_depth = !matches!(value, "uchar" | "char");
                        result.sample = match value {
                            "uchar" => SampleFormat::U8,
                            "ushort" => SampleFormat::U16,
                            _ => SampleFormat::Other,
                        };
                    }
                    "interpretation" => result.interpretation = value.into(),
                    "bands" => result.bands = value.parse().unwrap_or_default(),
                    _ => (),
                }
            }
            false
        },
    )?;
    ensure!(
        read.status.success() && result.bands > 0,
        "Could not read image colour. {}",
        read.stderr
    );
    Ok(result)
}

fn embedded_profile(
    tools: &Tools,
    stage: &Path,
    input: &str,
    control: &JobControl,
    deadline: Instant,
) -> Result<Vec<u8>> {
    let tool = tools
        .vipsheader
        .as_ref()
        .context("Install vipsheader to read ICC profiles")?;
    let packet = stage.join("colour-original.b64");
    let result = supervise_io(
        Command::new(tool)
            .current_dir(stage)
            .args(["-f", "icc-profile-data", input])
            .env_remove("VIPS_BLOCK_UNTRUSTED"),
        control,
        Deadline::Wall(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(6)),
        ),
        true,
        None,
        Some(File::create(&packet)?),
        |_| false,
    )?;
    ensure!(
        result.status.success(),
        "Could not read embedded ICC profile. {}",
        result.stderr
    );
    const MAX_ICC: u64 = 8 * 1024 * 1024;
    let mut encoded = Vec::new();
    File::open(&packet)?
        .take(MAX_ICC + 1)
        .read_to_end(&mut encoded)?;
    fs::remove_file(packet)?;
    ensure!(
        encoded.len() as u64 <= MAX_ICC,
        "Embedded ICC profile exceeds the size limit"
    );
    Ok(STANDARD.decode(encoded.trim_ascii())?)
}

/// The GPUI image cache consumes decoded RGB, not ICC-tagged display pixels.
/// Normalize the already bounded proxy, leaving the encode and its size alone.
pub(crate) fn display_proxy(
    tools: &Tools,
    stage: &Path,
    sources: (&str, bool, &str),
    control: &JobControl,
) -> Result<()> {
    let (raw, generated, proxy) = sources;
    let end = Instant::now() + Duration::from_secs(8);
    let info = header(tools, stage, raw, generated, control, end)?;
    if matches!(info.transfer, Some(16 | 18)) {
        return Ok(());
    }
    const ICC: &str = "./display-input.icc";
    const TEMP: &str = "./display-srgb.png";
    let input = if info.icc {
        "srgb"
    } else if let Some(profile) = info.fallback_profile()? {
        fs::write(stage.join(ICC), profile)?;
        ICC
    } else {
        return Ok(());
    };
    ColourSteps::new(tools, stage, control, end).step(&[
        "icc_transform",
        proxy,
        TEMP,
        "srgb",
        "--embedded",
        &format!("--input-profile={input}"),
        "--depth=8",
        "--intent=relative",
    ])?;
    fs::rename(stage.join(TEMP), stage.join(proxy))?;
    Ok(())
}

pub(crate) struct ColourSteps<'a> {
    tools: &'a Tools,
    stage: &'a Path,
    control: &'a JobControl,
    end: Instant,
}

impl<'a> ColourSteps<'a> {
    pub(crate) fn new(
        tools: &'a Tools,
        stage: &'a Path,
        control: &'a JobControl,
        end: Instant,
    ) -> Self {
        Self {
            tools,
            stage,
            control,
            end,
        }
    }

    fn step(&self, arguments: &[&str]) -> Result<()> {
        let mut command = generated_vips_command(self.tools, self.stage)?;
        let output = supervise(
            command.args(arguments),
            self.control,
            Deadline::Wall(self.end.saturating_duration_since(Instant::now())),
            true,
            |_| false,
        )?;
        ensure!(
            output.status.success(),
            "Colour {} failed. {}",
            arguments[0],
            output.stderr
        );
        Ok(())
    }

    fn percentile(&self, path: &str, percent: &str) -> Result<f64> {
        let mut command = generated_vips_command(self.tools, self.stage)?;
        let mut value: Option<u32> = None;
        let result = supervise(
            command.args(["percent", path, percent]),
            self.control,
            Deadline::Wall(self.end.saturating_duration_since(Instant::now())),
            true,
            |line| {
                if let Ok(level) = line.trim().parse() {
                    value = Some(level);
                }
                false
            },
        )?;
        ensure!(
            result.status.success(),
            "Could not measure auto levels. {}",
            result.stderr
        );
        Ok(f64::from(value.context("Auto levels returned no threshold")?) / 2.55)
    }

    pub(crate) fn apply(
        &self,
        input: &str,
        settings: ImageColour,
        prefer_high: bool,
    ) -> Result<Option<&'static str>> {
        let facts = header(self.tools, self.stage, input, true, self.control, self.end)?;
        let adjustments = settings.grayscale || settings.auto_levels;
        let fallback = if facts.icc {
            None
        } else {
            facts.fallback_profile()?
        };
        if settings.profile == ColourProfile::Embedded && !adjustments && fallback.is_none() {
            return Ok(None);
        }

        const IN_PROFILE: &str = "./colour-input.icc";
        const OUT_PROFILE: &str = "./colour-output.icc";
        let fallback_name = if let Some(bytes) = &fallback {
            fs::write(self.stage.join(IN_PROFILE), bytes)?;
            IN_PROFILE
        } else {
            "srgb"
        };
        if let Some(profile) = settings.profile.icc()? {
            fs::write(self.stage.join(OUT_PROFILE), profile)?;
        } else if facts.icc {
            fs::write(
                self.stage.join(OUT_PROFILE),
                embedded_profile(self.tools, self.stage, input, self.control, self.end)?,
            )?;
        } else if let Some(profile) = fallback {
            fs::write(self.stage.join(OUT_PROFILE), profile)?;
        } else {
            fs::write(
                self.stage.join(OUT_PROFILE),
                profile_packet(ColorProfile::new_srgb())?,
            )?;
        }

        const OUTPUT: &str = "./colour-finished.v";
        let input_option = format!("--input-profile={fallback_name}");
        let depth = if facts.high_depth || prefer_high {
            "--depth=16"
        } else {
            "--depth=8"
        };
        if !adjustments {
            let mut args = vec![
                "icc_transform",
                input,
                OUTPUT,
                OUT_PROFILE,
                "--embedded",
                &input_option,
                depth,
            ];
            for argument in settings.intent.arguments() {
                args.push(argument);
            }
            self.step(&args)?;
            return Ok(Some(OUTPUT));
        }

        const LAB: &str = "./colour-lab.v";
        let mut args = vec![
            "icc_import",
            input,
            LAB,
            "--pcs=lab",
            "--embedded",
            &input_option,
        ];
        for argument in settings.intent.arguments() {
            args.push(argument);
        }
        self.step(&args)?;
        let mut scale = 1.;
        let mut offset = 0.;
        if settings.auto_levels {
            let channel = "./colour-lightness.v";
            let histogram = "./colour-lightness-histogram.v";
            self.step(&["extract_band", LAB, channel, "0"])?;
            // A uchar histogram stays within the loader's coordinate limit.
            // A 65,536-bin ushort histogram does not, even for a small photo.
            self.step(&["linear", channel, histogram, "2.55", "0", "--uchar"])?;
            let lower = self.percentile(histogram, "1")?;
            let upper = self.percentile(histogram, "99")?;
            // Don't amplify quantization or divide by zero on a nearly flat image.
            if upper - lower >= 1. {
                scale = 100. / (upper - lower);
                offset = -lower * scale;
            }
            for path in [channel, histogram] {
                fs::remove_file(self.stage.join(path))?;
            }
        }

        const EDITED: &str = "./colour-adjusted.v";
        let lab = header(self.tools, self.stage, LAB, true, self.control, self.end)?;
        ensure!(
            matches!(lab.bands, 3 | 4),
            "The colour transform did not produce Lab colour"
        );
        let chroma = u8::from(!settings.grayscale);
        let mut multiplier = format!("{scale:.9} {chroma} {chroma}");
        let mut addition = format!("{offset:.9} 0 0");
        if lab.bands == 4 {
            multiplier.push_str(" 1");
            addition.push_str(" 0");
        }
        self.step(&["linear", "--", LAB, EDITED, &multiplier, &addition])?;
        let mut args = vec![
            "icc_export",
            EDITED,
            OUTPUT,
            "--pcs=lab",
            "--output-profile=./colour-output.icc",
            depth,
        ];
        for argument in settings.intent.arguments() {
            args.push(argument);
        }
        self.step(&args)?;
        for path in [LAB, EDITED] {
            fs::remove_file(self.stage.join(path))?;
        }
        Ok(Some(OUTPUT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matte_accepts_only_canonical_rgb_components() {
        assert_eq!(
            "  #1a03fF ".parse::<Matte>().unwrap().to_string(),
            "#1A03FF"
        );
        for value in [
            "#fff",
            "red",
            "111111",
            "#12345-",
            "#123456[icc=x]",
            "#12💜",
        ] {
            assert!(value.parse::<Matte>().is_err(), "{value}");
        }
    }

    #[test]
    fn all_explicit_output_profiles_are_parseable_and_descriptive() {
        for profile in ColourProfile::ALL {
            if let Some(packet) = profile.icc().unwrap() {
                let parsed = ColorProfile::new_from_slice(&packet).unwrap();
                assert!(parsed.description.is_some(), "{profile:?}");
                assert!(parsed.cicp.is_none(), "{profile:?}");
            } else {
                assert_eq!(profile, ColourProfile::Embedded);
            }
        }
    }
}
