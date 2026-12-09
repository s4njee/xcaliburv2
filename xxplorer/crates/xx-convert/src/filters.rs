//! Typed FFmpeg filters. No user or probe string is used as a filter expression.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Codec, Container, Media, Tools};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Detelecine {
    #[default]
    Off,
    Default,
    TopFirst,
    BottomFirst,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum InterlaceDetection {
    #[default]
    Off,
    Default,
    LessSensitive,
    /// Threshold values in hundredths, not a user-supplied FFmpeg expression.
    Custom {
        interlaced: u16,
        progressive: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Deinterlace {
    #[default]
    Off,
    Yadif,
    Bwdif,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum DeinterlaceMode {
    #[default]
    Frame,
    SkipSpatial,
    Bob,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Denoise {
    #[default]
    Off,
    NlMeans,
    Hqdn3d,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Strength {
    UltraLight,
    #[default]
    Light,
    Medium,
    Strong,
}

impl Strength {
    pub const ALL: [Self; 4] = [Self::UltraLight, Self::Light, Self::Medium, Self::Strong];

    fn index(self) -> usize {
        match self {
            Self::UltraLight => 0,
            Self::Light => 1,
            Self::Medium => 2,
            Self::Strong => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ColorSpace {
    #[default]
    Off,
    Bt709,
    Bt2020,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum ToneMap {
    #[default]
    Automatic,
    On,
    Off,
}

impl ToneMap {
    pub fn active(self, codec: Codec, container: Container, source: &Media) -> bool {
        codec != Codec::Copy
            && source.hdr.is_some()
            && match self {
                Self::Automatic => !codec.ten_bit() || !codec.accepts(container),
                Self::On => true,
                Self::Off => false,
            }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoFilters {
    pub detelecine: Detelecine,
    pub interlace: InterlaceDetection,
    pub deinterlace: Deinterlace,
    pub deinterlace_mode: DeinterlaceMode,
    pub denoise: Denoise,
    pub denoise_strength: Strength,
    pub chroma_blur: Option<Strength>,
    pub sharpen: Option<Strength>,
    pub deblock: Option<Strength>,
    pub colorspace: ColorSpace,
    pub tone_map: ToneMap,
    pub grayscale: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VideoColor {
    pub primaries: Option<String>,
    pub transfer: Option<String>,
    pub matrix: Option<String>,
    pub range: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ColorTags {
    pub primaries: &'static str,
    pub transfer: &'static str,
    pub matrix: &'static str,
    pub range: &'static str,
}

const BT709: ColorTags = ColorTags {
    primaries: "bt709",
    transfer: "bt709",
    matrix: "bt709",
    range: "tv",
};
const BT2020: ColorTags = ColorTags {
    primaries: "bt2020",
    transfer: "bt2020-10",
    matrix: "bt2020nc",
    range: "tv",
};
const SD_NTSC: ColorTags = ColorTags {
    primaries: "smpte170m",
    transfer: "smpte170m",
    matrix: "smpte170m",
    range: "tv",
};
const SD_PAL: ColorTags = ColorTags {
    primaries: "bt470bg",
    transfer: "bt709",
    matrix: "bt470bg",
    range: "tv",
};

fn allowed(value: Option<&str>, valid: &[&'static str]) -> Option<&'static str> {
    valid.iter().copied().find(|&name| value == Some(name))
}

impl ColorTags {
    fn from_source(media: &Media) -> Self {
        let video = &media.color;
        let hd = media
            .dimensions
            .is_some_and(|(w, h)| w.min(h) > 576 || w.max(h) > 1024);
        let fallback = match (
            media.hdr,
            video.matrix.as_deref(),
            video.primaries.as_deref(),
            hd,
        ) {
            (Some(_), ..) | (_, Some("bt2020nc" | "bt2020c"), ..) | (_, _, Some("bt2020"), _) => {
                BT2020
            }
            (_, Some("bt709"), ..) | (_, _, Some("bt709"), _) | (_, _, _, true) => BT709,
            (_, Some("bt470bg"), ..) | (_, _, Some("bt470bg"), _) => SD_PAL,
            _ if media.dimensions.is_some_and(|(w, h)| w.min(h) == 576) => SD_PAL,
            _ => SD_NTSC,
        };
        Self {
            primaries: allowed(
                video.primaries.as_deref(),
                &[
                    "bt709",
                    "bt470m",
                    "bt470bg",
                    "smpte170m",
                    "smpte240m",
                    "bt2020",
                    "smpte431",
                    "smpte432",
                ],
            )
            .unwrap_or(fallback.primaries),
            transfer: match media.hdr {
                Some("HLG") => "arib-std-b67",
                Some("PQ") => "smpte2084",
                _ => allowed(
                    video.transfer.as_deref(),
                    &[
                        "bt709",
                        "gamma22",
                        "gamma28",
                        "smpte170m",
                        "smpte240m",
                        "linear",
                        "iec61966-2-1",
                        "bt2020-10",
                        "bt2020-12",
                    ],
                )
                .unwrap_or(fallback.transfer),
            },
            matrix: allowed(
                video.matrix.as_deref(),
                &[
                    "bt709",
                    "bt470bg",
                    "smpte170m",
                    "smpte240m",
                    "bt2020nc",
                    "bt2020c",
                    "gbr",
                ],
            )
            .unwrap_or(fallback.matrix),
            range: allowed(video.range.as_deref(), &["tv", "pc"]).unwrap_or(
                if video.matrix.as_deref() == Some("gbr") {
                    "pc"
                } else {
                    fallback.range
                },
            ),
        }
    }

    fn zscale_input(self) -> String {
        let range = if self.range == "pc" {
            "full"
        } else {
            "limited"
        };
        format!(
            "pin={}:tin={}:min={}:rin={range}",
            self.primaries, self.transfer, self.matrix
        )
    }
}

impl VideoFilters {
    fn tone_maps(self, codec: Codec, container: Container, source: &Media) -> bool {
        self.tone_map.active(codec, container, source)
    }

    pub fn validate(
        self,
        tools: &Tools,
        codec: Codec,
        container: Container,
        media: &Media,
    ) -> Result<()> {
        if codec == Codec::Copy {
            return Ok(());
        }
        self.validate_options(codec, container, media)?;
        let tone = self.tone_maps(codec, container, media);
        let has = |names: &[&str], setting| -> Result<()> {
            ensure!(
                names.iter().all(|name| tools.filter_available(name)),
                "{setting} is not available in this FFmpeg build"
            );
            Ok(())
        };
        if self.detelecine != Detelecine::Off {
            has(&["fieldmatch", "decimate"], "Detelecine")?;
        }
        if self.interlace != InterlaceDetection::Off {
            has(&["idet"], "Interlace detection")?;
        }
        match self.deinterlace {
            Deinterlace::Yadif => has(&["yadif"], "Yadif")?,
            Deinterlace::Bwdif => has(&["bwdif"], "Bwdif")?,
            Deinterlace::Off => (),
        }
        match self.denoise {
            Denoise::NlMeans => has(&["nlmeans"], "NLMeans")?,
            Denoise::Hqdn3d => has(&["hqdn3d"], "HQDN3D")?,
            Denoise::Off => (),
        }
        if self.chroma_blur.is_some() || self.sharpen.is_some() {
            has(&["unsharp"], "Sharpen or Chroma blur")?;
        }
        if self.deblock.is_some() {
            has(&["deblock"], "Deblock")?;
        }
        if tone {
            has(
                &["zscale", "tonemap", "sidedata"],
                "HDR tone mapping (requires zscale and tonemap)",
            )?;
        } else if self.colorspace != ColorSpace::Off {
            if Self::use_zscale(media) {
                has(&["zscale"], "Colorspace conversion with zscale")?;
            } else {
                has(&["colorspace"], "Colorspace conversion")?;
            }
        }
        if self.grayscale {
            has(&["hue"], "Grayscale")?;
        }
        Ok(())
    }

    pub(crate) fn validate_options(
        self,
        codec: Codec,
        container: Container,
        media: &Media,
    ) -> Result<()> {
        if let InterlaceDetection::Custom {
            interlaced,
            progressive,
        } = self.interlace
        {
            ensure!(
                (1..=1000).contains(&interlaced)
                    && (1..=1000).contains(&progressive)
                    && interlaced < progressive,
                "Interlace thresholds must be 1–1000, with the progressive threshold higher"
            );
        }
        ensure!(
            self.deinterlace != Deinterlace::Bwdif
                || self.deinterlace_mode != DeinterlaceMode::SkipSpatial,
            "Skip spatial check is only available with Yadif"
        );
        ensure!(
            self.detelecine == Detelecine::Off
                || self.deinterlace == Deinterlace::Off
                || self.deinterlace_mode != DeinterlaceMode::Bob,
            "Choose frame deinterlacing or disable Detelecine to use Bob"
        );
        ensure!(
            !self.tone_maps(codec, container, media) || self.colorspace != ColorSpace::Bt2020,
            "Tone mapping outputs BT.709. Choose Off or BT.709 in Colorspace, or disable tone mapping"
        );
        Ok(())
    }

    pub(crate) fn scan(self) -> Vec<String> {
        let mut graph = Vec::new();
        match self.interlace {
            InterlaceDetection::Off => (),
            InterlaceDetection::Default => graph.push("idet".into()),
            InterlaceDetection::LessSensitive => {
                graph.push("idet=intl_thres=1.5:prog_thres=2.0".into())
            }
            InterlaceDetection::Custom {
                interlaced,
                progressive,
            } => graph.push(format!(
                "idet=intl_thres={:.2}:prog_thres={:.2}",
                f64::from(interlaced) / 100.,
                f64::from(progressive) / 100.
            )),
        }
        let telecine = self.detelecine != Detelecine::Off;
        if telecine {
            let order = match self.detelecine {
                Detelecine::TopFirst => "tff",
                Detelecine::BottomFirst => "bff",
                _ => "auto",
            };
            graph.push(format!("fieldmatch=order={order}"));
        }
        if self.deinterlace != Deinterlace::Off {
            let filter = if self.deinterlace == Deinterlace::Bwdif {
                "bwdif"
            } else {
                "yadif"
            };
            let mode = match self.deinterlace_mode {
                DeinterlaceMode::Frame => "send_frame",
                DeinterlaceMode::SkipSpatial => "send_frame_nospatial",
                DeinterlaceMode::Bob => "send_field",
            };
            let which = if telecine || self.interlace != InterlaceDetection::Off {
                "interlaced"
            } else {
                "all"
            };
            graph.push(format!("{filter}=mode={mode}:parity=auto:deint={which}"));
        }
        if telecine {
            graph.push("decimate=mixed=1".into());
        }
        graph
    }

    fn use_zscale(media: &Media) -> bool {
        media.hdr.is_some() || matches!(media.color.matrix.as_deref(), Some("bt2020c" | "gbr"))
    }

    pub(crate) fn picture(
        self,
        codec: Codec,
        container: Container,
        media: &Media,
    ) -> (Vec<String>, Option<ColorTags>) {
        let mut graph = Vec::new();
        if let Some(strength) = self.deblock {
            let (kind, alpha, rest) = [
                ("weak", "0.04", "0.02"),
                ("weak", "0.07", "0.035"),
                ("strong", "0.098", "0.05"),
                ("strong", "0.16", "0.08"),
            ][strength.index()];
            graph.push(format!(
                "deblock=filter={kind}:block=8:alpha={alpha}:beta={rest}:gamma={rest}:delta={rest}"
            ));
        }
        let strength = self.denoise_strength.index();
        match self.denoise {
            Denoise::Off => (),
            Denoise::NlMeans => graph.push(format!("nlmeans=s={}:p=7:r=9", [1, 2, 4, 7][strength])),
            Denoise::Hqdn3d => graph.push(format!(
                "hqdn3d={}",
                ["1.5:1.2:2:1.5", "3:2.2:4.5:3.2", "4:3:6:4.5", "6:4.5:9:6.5"][strength]
            )),
        }
        if self.sharpen.is_some() || self.chroma_blur.is_some() {
            let luma = self
                .sharpen
                .map_or("0", |s| ["0.2", "0.4", "0.65", "1.0"][s.index()]);
            let chroma = self
                .chroma_blur
                .map_or("0", |s| ["-0.2", "-0.35", "-0.6", "-0.9"][s.index()]);
            graph.push(format!("unsharp=lx=5:ly=5:la={luma}:cx=5:cy=5:ca={chroma}"));
        }
        let source = ColorTags::from_source(media);
        let tone = self.tone_maps(codec, container, media);
        let mut tags = match self.colorspace {
            ColorSpace::Off => None,
            ColorSpace::Bt709 => Some(BT709),
            ColorSpace::Bt2020 => Some(BT2020),
        };
        if tone {
            let depth = if codec.ten_bit() {
                "yuv420p10le"
            } else {
                "yuv420p"
            };
            graph.extend([
                format!("zscale=transfer=linear:npl=100:{}", source.zscale_input()),
                "format=gbrpf32le".into(),
                "zscale=primaries=bt709".into(),
                "tonemap=tonemap=mobius:param=0.3:desat=2".into(),
                "zscale=transfer=bt709:matrix=bt709:range=limited:dither=error_diffusion".into(),
                format!("format={depth}"),
            ]);
            for kind in [
                "MASTERING_DISPLAY_METADATA",
                "CONTENT_LIGHT_LEVEL",
                "DYNAMIC_HDR_PLUS",
                "DOVI_RPU_BUFFER",
                "DOVI_METADATA",
            ] {
                graph.push(format!("sidedata=mode=delete:type={kind}"));
            }
            tags = Some(BT709);
        } else if let Some(out) = tags.as_mut() {
            if Self::use_zscale(media) {
                if media.hdr.is_some() {
                    out.transfer = source.transfer;
                }
                graph.push(format!("zscale={}:primaries={}:transfer={}:matrix={}:range=limited:dither=error_diffusion", source.zscale_input(), out.primaries, out.transfer, out.matrix));
            } else {
                let target = if self.colorspace == ColorSpace::Bt2020 {
                    "bt2020"
                } else {
                    "bt709"
                };
                let trc = if source.transfer == "iec61966-2-1" {
                    "srgb"
                } else {
                    source.transfer
                };
                graph.push(format!("colorspace=all={target}:range=tv:ispace={}:iprimaries={}:itrc={trc}:irange={}:dither=fsb", source.matrix, source.primaries, source.range));
            }
        } else if media.hdr.is_some() {
            // Encoder and muxer see the same HDR signaling, including after a hardware upload.
            tags = Some(source);
        }
        if self.grayscale {
            graph.push("hue=s=0".into());
        }
        (graph, tags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_filters_feed_matching_before_deinterlacing_and_decimation() {
        let filters = VideoFilters {
            detelecine: Detelecine::BottomFirst,
            interlace: InterlaceDetection::Custom {
                interlaced: 125,
                progressive: 180,
            },
            deinterlace: Deinterlace::Yadif,
            deinterlace_mode: DeinterlaceMode::SkipSpatial,
            ..VideoFilters::default()
        };
        assert_eq!(
            filters.scan(),
            [
                "idet=intl_thres=1.25:prog_thres=1.80",
                "fieldmatch=order=bff",
                "yadif=mode=send_frame_nospatial:parity=auto:deint=interlaced",
                "decimate=mixed=1"
            ]
        );
        let source = Media::default();
        let valid = |f: VideoFilters| {
            f.validate_options(Codec::H264, Container::Mp4, &source)
                .is_ok()
        };
        assert!(valid(filters));
        assert!(!valid(VideoFilters {
            deinterlace: Deinterlace::Bwdif,
            ..filters
        }));
        assert!(!valid(VideoFilters {
            deinterlace_mode: DeinterlaceMode::Bob,
            ..filters
        }));
        assert!(!valid(VideoFilters {
            interlace: InterlaceDetection::Custom {
                interlaced: 150,
                progressive: 100
            },
            ..filters
        }));
        assert_eq!(
            VideoFilters {
                detelecine: Detelecine::TopFirst,
                interlace: InterlaceDetection::LessSensitive,
                ..VideoFilters::default()
            }
            .scan(),
            [
                "idet=intl_thres=1.5:prog_thres=2.0",
                "fieldmatch=order=tff",
                "decimate=mixed=1"
            ]
        );
        assert_eq!(
            VideoFilters {
                deinterlace: Deinterlace::Bwdif,
                deinterlace_mode: DeinterlaceMode::Bob,
                ..VideoFilters::default()
            }
            .scan(),
            ["bwdif=mode=send_field:parity=auto:deint=all"]
        );
    }

    #[test]
    fn every_picture_filter_and_strength_changes_the_graph() {
        fn graph(filters: VideoFilters) -> Vec<String> {
            filters
                .picture(Codec::H264, Container::Mp4, &Media::default())
                .0
        }
        let base = VideoFilters::default();
        assert!(graph(base).is_empty());
        assert_eq!(
            graph(VideoFilters {
                grayscale: true,
                ..base
            }),
            ["hue=s=0"]
        );
        assert!(
            graph(VideoFilters {
                colorspace: ColorSpace::Bt2020,
                ..base
            })[0]
                .starts_with("colorspace=all=bt2020")
        );
        assert!(
            graph(VideoFilters {
                colorspace: ColorSpace::Bt709,
                ..base
            })[0]
                .starts_with("colorspace=all=bt709")
        );
        for (n, strength) in Strength::ALL.into_iter().enumerate() {
            assert_eq!(
                graph(VideoFilters {
                    denoise: Denoise::NlMeans,
                    denoise_strength: strength,
                    ..base
                }),
                [format!("nlmeans=s={}:p=7:r=9", [1, 2, 4, 7][n])]
            );
            assert!(
                graph(VideoFilters {
                    denoise: Denoise::Hqdn3d,
                    denoise_strength: strength,
                    ..base
                })[0]
                    .starts_with(&format!("hqdn3d={}", ["1.5:", "3:", "4:", "6:"][n]))
            );
            assert!(
                graph(VideoFilters {
                    sharpen: Some(strength),
                    ..base
                })[0]
                    .contains(&format!(
                        "la={}:cx=5:cy=5:ca=0",
                        ["0.2", "0.4", "0.65", "1.0"][n]
                    ))
            );
            assert!(
                graph(VideoFilters {
                    chroma_blur: Some(strength),
                    ..base
                })[0]
                    .ends_with(&format!("ca={}", ["-0.2", "-0.35", "-0.6", "-0.9"][n]))
            );
            assert!(
                graph(VideoFilters {
                    deblock: Some(strength),
                    ..base
                })[0]
                    .contains(&format!(
                        "alpha={}:beta=",
                        ["0.04", "0.07", "0.098", "0.16"][n]
                    ))
            );
        }
    }

    #[test]
    fn hdr_mapping_default_follows_encoder_bit_depth_and_preserves_hlg_on_request() {
        let media = Media {
            hdr: Some("HLG"),
            ..Media::default()
        };
        let f = VideoFilters::default();
        let (graph, tags) = f.picture(Codec::H264, Container::Mp4, &media);
        assert!(graph[0].contains("tin=arib-std-b67"));
        assert!(
            graph
                .iter()
                .any(|f| f.starts_with("tonemap=tonemap=mobius"))
        );
        assert!(
            graph
                .iter()
                .any(|f| f.ends_with("MASTERING_DISPLAY_METADATA"))
        );
        assert_eq!(tags, Some(BT709));
        let (graph, tags) = f.picture(Codec::Hevc10, Container::Mkv, &media);
        assert!(graph.is_empty());
        assert_eq!(tags.unwrap().transfer, "arib-std-b67");
        let f = VideoFilters {
            tone_map: ToneMap::On,
            ..f
        };
        assert!(
            f.picture(Codec::Hevc10, Container::Mkv, &media)
                .0
                .contains(&"format=yuv420p10le".to_owned())
        );
        assert!(
            f.picture(Codec::H264, Container::Mp4, &Media::default())
                .0
                .is_empty()
        );
    }
}
