//! Rate-control choices shared by the engine and the video sheet.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Codec, Rate, VideoJob};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum PassMode {
    #[default]
    Single,
    TwoPass,
    Turbo,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EncodePass {
    #[default]
    Single,
    Analysis,
    Final,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncoderSpeed {
    X26x(&'static str),
    Svt(u8),
    Vp9(u8),
    Nvenc(u8),
}

impl EncoderSpeed {
    pub fn label(self) -> String {
        match self {
            Self::X26x(name) => name.into(),
            Self::Svt(n) => format!("Preset {n}"),
            Self::Vp9(n) => format!("CPU {n}"),
            Self::Nvenc(n) => format!("P{n}"),
        }
    }
}

impl EncodePass {
    pub fn number(self) -> Option<u8> {
        match self {
            Self::Single => None,
            Self::Analysis => Some(1),
            Self::Final => Some(2),
        }
    }
}

impl Codec {
    pub fn encoder_speed(self, effort: u8) -> Option<EncoderSpeed> {
        let speed = usize::from(effort.min(9));
        Some(match self {
            Self::H264 | Self::Hevc | Self::Hevc10 => EncoderSpeed::X26x(
                [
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
                ][speed],
            ),
            Self::Av1 | Self::Av1Ten => EncoderSpeed::Svt((12 - (speed * 10 + 4) / 9) as u8),
            Self::Vp9 => EncoderSpeed::Vp9((5 - (speed * 5 + 4) / 9) as u8),
            Self::NvencH264 | Self::NvencHevc | Self::NvencAv1 => {
                EncoderSpeed::Nvenc((1 + (speed * 6 + 4) / 9) as u8)
            }
            _ => return None,
        })
    }

    pub fn supports_two_pass(self) -> bool {
        matches!(
            self,
            Self::H264 | Self::Hevc | Self::Hevc10 | Self::Av1 | Self::Av1Ten | Self::Vp9
        )
    }

    pub fn supports_turbo_first_pass(self) -> bool {
        // SVT's analysis preset is chosen by the encoder, not by FFmpeg's speed knob.
        matches!(self, Self::H264 | Self::Hevc | Self::Hevc10 | Self::Vp9)
    }

    pub fn quality_label(self) -> &'static str {
        match self {
            Self::H264 | Self::Hevc | Self::Hevc10 => "RF",
            Self::Av1 | Self::Av1Ten => "CRF",
            _ => "CQ",
        }
    }

    pub fn quality_default(self) -> u8 {
        match self {
            Self::H264 | Self::VaapiH264 | Self::NvencH264 | Self::VtH264 => 22,
            Self::Av1 | Self::Av1Ten | Self::Vp9 => 30,
            _ => 25,
        }
    }

    pub fn quality_guidance(self) -> &'static str {
        match self {
            Self::H264 => {
                "Try RF 18–22 for 1080p or 20–24 for 2160p. RF 0 encodes losslessly after filters."
            }
            Self::Hevc | Self::Hevc10 => "Try RF 20–25 for 1080p or 22–28 for 2160p.",
            Self::Av1 | Self::Av1Ten => "Try CRF 24–32 for 1080p or 26–34 for 2160p.",
            Self::Vp9 => "Try CQ 25–32 for 1080p or 28–35 for 2160p.",
            Self::VtH264 | Self::VtHevc | Self::VtHevc10 => {
                "VideoToolbox maps this onto its own quality scale. Lower values keep more detail."
            }
            Self::VtProRes => "ProRes has a fixed quality; this setting doesn't change it.",
            _ => {
                "The hardware encoder uses a constant quantizer. Lower values generally keep more detail."
            }
        }
    }

    pub(crate) fn pass_log(self) -> &'static str {
        match self {
            Self::Hevc | Self::Hevc10 => "x265-pass.log",
            _ => "encode-pass-0.log",
        }
    }
}

impl VideoJob {
    pub fn validate_rate(&self) -> Result<()> {
        if self.codec != Codec::Copy {
            match self.rate {
                Rate::Quality(quality) => ensure!(quality <= 51, "Quality must be 0–51"),
                Rate::Bitrate(k) => ensure!(
                    (1..=1_000_000).contains(&k),
                    "Average bitrate must be 1–1,000,000 kb/s"
                ),
            }
        }
        if self.passes != PassMode::Single {
            ensure!(
                matches!(self.rate, Rate::Bitrate(_)),
                "Multi-pass requires Average bitrate"
            );
            ensure!(
                self.codec.supports_two_pass(),
                "{} does not support two full passes",
                self.codec.label()
            );
            ensure!(
                self.passes != PassMode::Turbo || self.codec.supports_turbo_first_pass(),
                "{} does not offer a selectable turbo first pass",
                self.codec.label()
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_effort_stops_map_to_each_backend_in_order() {
        let labels = |codec: Codec| {
            std::array::from_fn::<_, 10, _>(|i| codec.encoder_speed(i as u8).unwrap().label())
        };
        for codec in [Codec::H264, Codec::Hevc, Codec::Hevc10] {
            assert_eq!(
                labels(codec),
                [
                    "ultrafast",
                    "superfast",
                    "veryfast",
                    "faster",
                    "fast",
                    "medium",
                    "slow",
                    "slower",
                    "veryslow",
                    "placebo"
                ]
            );
        }
        for codec in [Codec::Av1, Codec::Av1Ten] {
            assert_eq!(
                labels(codec),
                [
                    "Preset 12",
                    "Preset 11",
                    "Preset 10",
                    "Preset 9",
                    "Preset 8",
                    "Preset 6",
                    "Preset 5",
                    "Preset 4",
                    "Preset 3",
                    "Preset 2"
                ]
            );
        }
        assert_eq!(
            labels(Codec::Vp9),
            [
                "CPU 5", "CPU 4", "CPU 4", "CPU 3", "CPU 3", "CPU 2", "CPU 2", "CPU 1", "CPU 1",
                "CPU 0"
            ]
        );
        assert_eq!(
            labels(Codec::NvencH264),
            ["P1", "P2", "P2", "P3", "P4", "P4", "P5", "P6", "P6", "P7"]
        );
        assert!(
            Codec::VAAPI
                .into_iter()
                .chain([Codec::Copy])
                .all(|codec| codec.encoder_speed(5).is_none())
        );
    }
}
