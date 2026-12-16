//! Typed encoder settings. The UI and worker use the same availability and level checks.
use std::{ffi::OsString, fmt};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    Codec, Deinterlace, DeinterlaceMode, EncodePass, Fps, Media, PassMode, Rate, VideoFilters,
    VideoJob,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Tune {
    #[default]
    None,
    Film,
    Animation,
    Grain,
    StillImage,
    Psnr,
    Ssim,
    FastDecode,
    ZeroLatency,
    VisualQuality,
    Screen,
    HighQuality,
    LowLatency,
    UltraLowLatency,
}

impl Tune {
    pub fn label(self) -> &'static str {
        use Tune::*;
        match self {
            None => "None",
            Film => "Film",
            Animation => "Animation",
            Grain => "Grain",
            StillImage => "Still image",
            Psnr => "PSNR",
            Ssim => "SSIM",
            FastDecode => "Fast decode",
            ZeroLatency => "Zero latency",
            VisualQuality => "Visual quality",
            Screen => "Screen content",
            HighQuality => "High quality",
            LowLatency => "Low latency",
            UltraLowLatency => "Ultra-low latency",
        }
    }

    fn native_name(self) -> &'static str {
        use Tune::*;
        match self {
            Film => "film",
            Animation => "animation",
            Grain => "grain",
            StillImage => "stillimage",
            Psnr => "psnr",
            Ssim => "ssim",
            FastDecode => "fastdecode",
            ZeroLatency => "zerolatency",
            Screen => "screen",
            HighQuality => "hq",
            LowLatency => "ll",
            UltraLowLatency => "ull",
            None | VisualQuality => "",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Profile {
    #[default]
    Auto,
    Baseline,
    Main,
    High,
    Main10,
    Vp9Profile0,
}

impl Profile {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Baseline => "Baseline",
            Self::Main => "Main",
            Self::High => "High",
            Self::Main10 => "Main 10",
            Self::Vp9Profile0 => "Profile 0",
        }
    }

    pub(crate) fn ffmpeg(self, codec: Codec) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Baseline if codec == Codec::VaapiH264 => Some("constrained_baseline"),
            Self::Baseline => Some("baseline"),
            Self::Main => Some("main"),
            Self::High => Some("high"),
            Self::Main10 => Some("main10"),
            Self::Vp9Profile0 => Some("0"),
        }
    }
}

/// Decoder level in decimal tenths, e.g. `41` means 4.1. The supported values
/// and their native argument formats are codec-specific.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Level(pub u8);

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.0 / 10, self.0 % 10)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderOptions {
    pub tune: Tune,
    pub profile: Profile,
    pub level: Option<Level>,
}

impl Codec {
    pub fn tunes(self) -> &'static [Tune] {
        use Tune::*;
        match self {
            Self::H264 => &[
                Film,
                Animation,
                Grain,
                StillImage,
                Psnr,
                Ssim,
                FastDecode,
                ZeroLatency,
            ],
            Self::Hevc | Self::Hevc10 => &[Animation, Grain, Psnr, Ssim, FastDecode, ZeroLatency],
            Self::Av1 | Self::Av1Ten => &[VisualQuality, Psnr, Ssim, FastDecode],
            Self::Vp9 => &[Film, Screen, Psnr, Ssim],
            Self::NvencH264 | Self::NvencHevc | Self::NvencAv1 => {
                &[HighQuality, LowLatency, UltraLowLatency]
            }
            _ => &[],
        }
    }

    pub fn adjustable_profiles(self) -> &'static [Profile] {
        match self {
            Self::H264 | Self::VaapiH264 | Self::NvencH264 | Self::VtH264 => {
                &[Profile::Baseline, Profile::Main, Profile::High]
            }
            _ => &[],
        }
    }

    pub fn fixed_profile(self) -> Option<Profile> {
        match self {
            Self::Hevc10 | Self::VaapiHevc10 | Self::VtHevc10 => Some(Profile::Main10),
            Self::Hevc
            | Self::VtHevc
            | Self::VaapiHevc
            | Self::NvencHevc
            | Self::Av1
            | Self::Av1Ten
            | Self::VaapiAv1
            | Self::VaapiAv1Ten
            | Self::NvencAv1 => Some(Profile::Main),
            Self::Vp9 => Some(Profile::Vp9Profile0),
            _ => None,
        }
    }

    pub fn levels(self) -> impl Iterator<Item = Level> {
        self.level_limits().iter().map(|limit| Level(limit.0))
    }

    fn level_limits(self) -> &'static [LevelLimit] {
        match self {
            Self::H264 | Self::VaapiH264 | Self::NvencH264 | Self::VtH264 => AVC,
            Self::Hevc | Self::Hevc10 | Self::VaapiHevc | Self::VaapiHevc10 | Self::NvencHevc => {
                HEVC
            }
            Self::Av1 | Self::Av1Ten | Self::VaapiAv1 | Self::VaapiAv1Ten | Self::NvencAv1 => AV1,
            Self::Vp9 => VP9,
            // FFmpeg's VideoToolbox HEVC and ProRes encoders take no level.
            Self::VtHevc | Self::VtHevc10 | Self::VtProRes | Self::Copy => &[],
        }
    }
}

// Annex A picture size, processing rate and main-tier bitrate limits. AVC
// measures macroblocks. VP9 gives an explicit symmetric maximum edge and AV1
// has independent width/height limits. Edge zero uses the Annex A sqrt(8*size) bound.
// An encoder remains responsible for stream-specific limits (tiles, DPB, etc).
struct LevelLimit(u8, u32, u64, u32, (u32, u32));

const AVC: &[LevelLimit] = &[
    LevelLimit(30, 1_620, 40_500, 10_000, (0, 0)),
    LevelLimit(31, 3_600, 108_000, 14_000, (0, 0)),
    LevelLimit(32, 5_120, 216_000, 20_000, (0, 0)),
    LevelLimit(40, 8_192, 245_760, 20_000, (0, 0)),
    LevelLimit(41, 8_192, 245_760, 50_000, (0, 0)),
    LevelLimit(42, 8_704, 522_240, 50_000, (0, 0)),
    LevelLimit(50, 22_080, 589_824, 135_000, (0, 0)),
    LevelLimit(51, 36_864, 983_040, 240_000, (0, 0)),
    LevelLimit(52, 36_864, 2_073_600, 240_000, (0, 0)),
    LevelLimit(60, 139_264, 4_177_920, 240_000, (0, 0)),
    LevelLimit(61, 139_264, 8_355_840, 480_000, (0, 0)),
    LevelLimit(62, 139_264, 16_711_680, 800_000, (0, 0)),
];
const HEVC: &[LevelLimit] = &[
    LevelLimit(30, 552_960, 16_588_800, 6_000, (0, 0)),
    LevelLimit(31, 983_040, 33_177_600, 10_000, (0, 0)),
    LevelLimit(40, 2_228_224, 66_846_720, 12_000, (0, 0)),
    LevelLimit(41, 2_228_224, 133_693_440, 20_000, (0, 0)),
    LevelLimit(50, 8_912_896, 267_386_880, 25_000, (0, 0)),
    LevelLimit(51, 8_912_896, 534_773_760, 40_000, (0, 0)),
    LevelLimit(52, 8_912_896, 1_069_547_520, 60_000, (0, 0)),
    LevelLimit(60, 35_651_584, 1_069_547_520, 60_000, (0, 0)),
    LevelLimit(61, 35_651_584, 2_139_095_040, 120_000, (0, 0)),
    LevelLimit(62, 35_651_584, 4_278_190_080, 240_000, (0, 0)),
];
const AV1: &[LevelLimit] = &[
    LevelLimit(30, 665_856, 19_975_680, 6_000, (4352, 2448)),
    LevelLimit(31, 1_065_024, 31_950_720, 10_000, (5504, 3096)),
    LevelLimit(40, 2_359_296, 70_778_880, 12_000, (6144, 3456)),
    LevelLimit(41, 2_359_296, 141_557_760, 20_000, (6144, 3456)),
    LevelLimit(50, 8_912_896, 267_386_880, 30_000, (8192, 4352)),
    LevelLimit(51, 8_912_896, 534_773_760, 40_000, (8192, 4352)),
    LevelLimit(52, 8_912_896, 1_069_547_520, 60_000, (8192, 4352)),
    LevelLimit(53, 8_912_896, 1_069_547_520, 60_000, (8192, 4352)),
    LevelLimit(60, 35_651_584, 1_069_547_520, 60_000, (16384, 8704)),
    LevelLimit(61, 35_651_584, 2_139_095_040, 100_000, (16384, 8704)),
    LevelLimit(62, 35_651_584, 4_278_190_080, 160_000, (16384, 8704)),
    LevelLimit(63, 35_651_584, 4_278_190_080, 160_000, (16384, 8704)),
];
const VP9: &[LevelLimit] = &[
    LevelLimit(30, 552_960, 20_736_000, 7_200, (2048, 2048)),
    LevelLimit(31, 983_040, 36_864_000, 12_000, (2752, 2752)),
    LevelLimit(40, 2_228_224, 83_558_400, 18_000, (4160, 4160)),
    LevelLimit(41, 2_228_224, 160_432_128, 30_000, (4160, 4160)),
    LevelLimit(50, 8_912_896, 311_951_360, 60_000, (8384, 8384)),
    LevelLimit(51, 8_912_896, 588_251_136, 120_000, (8384, 8384)),
    LevelLimit(52, 8_912_896, 1_176_502_272, 180_000, (8384, 8384)),
    LevelLimit(60, 35_651_584, 1_176_502_272, 180_000, (16832, 16832)),
    LevelLimit(61, 35_651_584, 2_353_004_544, 240_000, (16832, 16832)),
    LevelLimit(62, 35_651_584, 4_706_009_088, 480_000, (16832, 16832)),
];

pub fn output_fps(fps: Fps, filters: VideoFilters, media: &Media) -> Option<f64> {
    match fps {
        Fps::Constant(n) | Fps::Peak(n) => Some(f64::from(n)),
        Fps::Source => media.frame_rate.map(|source| {
            if filters.deinterlace != Deinterlace::Off
                && filters.deinterlace_mode == DeinterlaceMode::Bob
            {
                source * 2.
            } else {
                source
            }
        }),
    }
}

impl EncoderOptions {
    pub fn profile_allowed(codec: Codec, rate: Rate, profile: Profile) -> bool {
        profile == Profile::Auto
            || codec.fixed_profile() == Some(profile)
            || (codec.adjustable_profiles().contains(&profile)
                && !(codec == Codec::H264 && rate == Rate::Quality(0)))
    }

    pub fn validate(self, codec: Codec, rate: Rate) -> Result<()> {
        ensure!(
            self.tune == Tune::None || codec.tunes().contains(&self.tune),
            "{} does not offer the {} tune",
            codec.label(),
            self.tune.label()
        );
        ensure!(
            Self::profile_allowed(codec, rate, self.profile),
            "{} does not support {} with this quality setting",
            codec.label(),
            self.profile.label()
        );
        if let Some(level) = self.level {
            ensure!(
                codec.levels().any(|candidate| candidate == level),
                "{} does not offer level {level}",
                codec.label()
            );
            ensure!(
                codec != Codec::H264 || rate != Rate::Quality(0),
                "Use Auto level for lossless x264"
            );
        }
        Ok(())
    }

    pub fn validate_level(
        self,
        codec: Codec,
        rate: Rate,
        size: (u32, u32),
        fps: Option<f64>,
    ) -> Result<()> {
        let Some(level) = self.level else {
            return Ok(());
        };
        self.validate(codec, rate)?;
        let cap = codec
            .level_limits()
            .iter()
            .find(|cap| cap.0 == level.0)
            .expect("validated level");
        let avc = matches!(
            codec,
            Codec::H264 | Codec::VaapiH264 | Codec::NvencH264 | Codec::VtH264
        );
        let (mut w, mut h) = (u64::from(size.0), u64::from(size.1));
        if avc {
            (w, h) = (w.div_ceil(16), h.div_ceil(16));
        }
        let area = w * h;
        let max_area = u64::from(cap.1);
        let edge_ok = if cap.4.0 == 0 {
            w.saturating_mul(w).max(h.saturating_mul(h)) <= 8 * max_area
        } else {
            w <= cap.4.0.into() && h <= cap.4.1.into()
        };
        ensure!(
            area <= max_area && edge_ok,
            "Level {level} is too low for {} × {}",
            size.0,
            size.1
        );
        if let Some(fps) = fps {
            ensure!(
                area as f64 * fps <= (cap.2 as f64).next_up(),
                "Level {level} is too low for {} × {} at {fps:.2} fps",
                size.0,
                size.1
            );
        }
        if let Rate::Bitrate(kbps) = rate {
            let max = bitrate_limit(cap, avc, self.profile);
            ensure!(
                kbps <= max,
                "Level {level} supports up to {max} kb/s at this profile"
            );
        }
        Ok(())
    }

    pub(crate) fn append_args(
        self,
        job: &VideoJob,
        pass: EncodePass,
        extra: &crate::extra::Extras<'_>,
        args: &mut Vec<OsString>,
    ) {
        use Codec::*;
        let codec = job.codec;
        let mut options = Vec::new();
        let mut add = |name: &str, value: &str| args.extend([name.into(), value.into()]);
        let profile = if self.profile == Profile::Auto {
            codec.fixed_profile().unwrap_or(Profile::Auto)
        } else {
            self.profile
        };
        if let Some(value) = profile.ffmpeg(codec) {
            match codec {
                Av1 | Av1Ten => options.push("profile=0".into()),
                // NVENC AV1 doesn't expose a profile switch. Its 4:2:0 encode implies Main.
                NvencAv1 => (),
                _ => add("-profile:v", value),
            }
            if matches!(codec, VaapiH264 | NvencH264 | VtH264) && profile == Profile::Baseline {
                add("-bf", "0");
            }
        }
        if self.tune != Tune::None {
            match (codec, self.tune) {
                (Av1 | Av1Ten, Tune::VisualQuality) => options.push("tune=0".into()),
                (Av1 | Av1Ten, Tune::Psnr) => options.push("tune=1".into()),
                (Av1 | Av1Ten, Tune::Ssim) => options.push("tune=2".into()),
                (Av1 | Av1Ten, Tune::FastDecode) => options.push("fast-decode=1".into()),
                (Vp9, Tune::Film | Tune::Screen) => add("-tune-content", self.tune.native_name()),
                _ => add("-tune", self.tune.native_name()),
            }
        }
        if let Some(level) = self.level {
            let major = level.0 / 10;
            let minor = level.0 % 10;
            match codec {
                Hevc | Hevc10 => {
                    options.push(format!("level-idc={level}"));
                    options.push("high-tier=0".into());
                }
                Av1 | Av1Ten => options.push(format!("level={}", level.0)),
                VaapiAv1 | VaapiAv1Ten | NvencAv1 => {
                    add("-level:v", &((major - 2) * 4 + minor).to_string())
                }
                VaapiHevc | VaapiHevc10 | NvencHevc => {
                    add("-level:v", &(major * 30 + minor * 3).to_string())
                }
                VaapiH264 | NvencH264 | VtH264 => add("-level:v", &level.0.to_string()),
                _ => add("-level:v", &level.to_string()),
            }
            if codec == H264
                && let Some(cap) = AVC.iter().find(|cap| cap.0 == level.0)
            {
                // x264's level option by itself only labels the stream. Bound VBV
                // when a level is requested rather than letting CRF burst unbounded.
                let max = bitrate_limit(cap, true, profile);
                add("-maxrate:v", &format!("{max}k"));
                add("-bufsize:v", &format!("{max}k"));
            }
        }
        if matches!(codec, Hevc | Hevc10) && pass == EncodePass::Analysis {
            options.push(if job.passes == PassMode::Turbo {
                "slow-firstpass=0".into()
            } else {
                "slow-firstpass=1".into()
            });
        }
        if matches!(codec, H264 | Hevc | Hevc10 | Av1 | Av1Ten) {
            options.extend(extra.0.iter().map(|(key, value)| format!("{key}={value}")));
        } else {
            for &(key, value) in &extra.0 {
                add(&format!("-{key}:v"), value);
            }
        }
        if !options.is_empty() {
            add(
                match codec {
                    H264 => "-x264-params",
                    Hevc | Hevc10 => "-x265-params",
                    _ => "-svtav1-params",
                },
                &options.join(":"),
            );
        }
    }
}

fn bitrate_limit(cap: &LevelLimit, avc: bool, profile: Profile) -> u32 {
    if avc && profile == Profile::High {
        cap.3 * 5 / 4
    } else {
        cap.3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_level_respects_geometry_frame_rate_and_profile_bitrate() {
        let mut options = EncoderOptions {
            level: Some(Level(41)),
            ..Default::default()
        };
        let qc = Rate::Quality(22);
        assert!(
            options
                .validate_level(Codec::H264, qc, (1920, 1080), Some(30.))
                .is_ok()
        );
        assert!(
            options
                .validate_level(Codec::H264, qc, (1920, 1080), Some(60.))
                .is_err()
        );
        assert!(
            options
                .validate_level(Codec::H264, qc, (3840, 2160), Some(24.))
                .is_err()
        );
        assert!(
            options
                .validate_level(Codec::H264, qc, (9600, 32), Some(24.))
                .is_err()
        );
        assert!(
            options
                .validate_level(Codec::Av1, qc, (1920, 1080), Some(60.))
                .is_ok()
        );
        assert!(
            options
                .validate_level(Codec::Av1, qc, (960, 3584), Some(10.))
                .is_err()
        );
        assert!(
            options
                .validate_level(Codec::H264, Rate::Bitrate(58_000), (1920, 1080), Some(30.))
                .is_err()
        );
        options.profile = Profile::High;
        assert!(
            options
                .validate_level(Codec::H264, Rate::Bitrate(58_000), (1920, 1080), Some(30.))
                .is_ok()
        );
        assert!(options.validate(Codec::Hevc10, qc).is_err());
        assert!(options.validate(Codec::H264, Rate::Quality(0)).is_err());
        options.profile = Profile::Auto;
        options.tune = Tune::Grain;
        assert!(options.validate(Codec::Vp9, qc).is_err());
        assert!(options.validate(Codec::Copy, qc).is_err());
    }

    #[test]
    fn merges_native_options_with_two_pass_analysis_without_overrides() {
        let video = VideoJob {
            codec: Codec::Hevc10,
            encoder_options: EncoderOptions {
                tune: Tune::Grain,
                level: Some(Level(41)),
                ..Default::default()
            },
            passes: PassMode::Turbo,
            extra_options: "no-sao=1:psy-rd=2.0".into(),
            ..Default::default()
        };
        let args = |job: VideoJob, pass| {
            let mut argv = Vec::new();
            let extra = crate::extra::Extras::parse(job.codec, &job.extra_options).unwrap();
            job.encoder_options
                .append_args(&job, pass, &extra, &mut argv);
            argv
        };
        assert_eq!(
            args(video.clone(), EncodePass::Analysis),
            [
                "-profile:v",
                "main10",
                "-tune",
                "grain",
                "-x265-params",
                "level-idc=4.1:high-tier=0:slow-firstpass=0:no-sao=1:psy-rd=2.0",
            ]
        );
        assert_eq!(
            args(video, EncodePass::Final),
            [
                "-profile:v",
                "main10",
                "-tune",
                "grain",
                "-x265-params",
                "level-idc=4.1:high-tier=0:no-sao=1:psy-rd=2.0",
            ]
        );
        let opts = EncoderOptions {
            tune: Tune::FastDecode,
            level: Some(Level(51)),
            ..Default::default()
        };
        assert_eq!(
            args(
                VideoJob {
                    codec: Codec::Av1Ten,
                    encoder_options: opts,
                    ..Default::default()
                },
                EncodePass::Single
            ),
            ["-svtav1-params", "profile=0:fast-decode=1:level=51"]
        );
    }
}
