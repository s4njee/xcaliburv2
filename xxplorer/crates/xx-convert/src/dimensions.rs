//! Plan the output in display orientation before building either encoder's filter graph.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{CropInsets, CropMode, Media, VideoJob};

pub const RESOLUTION_LIMITS: [u32; 7] = [2160, 1440, 1080, 720, 576, 480, 360];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum VideoSize {
    #[default]
    Source,
    Limit(u32),
    Custom {
        width: u32,
        height: u32,
        keep_aspect: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PixelAspect {
    numerator: u16,
    denominator: u16,
}

impl PixelAspect {
    pub const SQUARE: Self = Self {
        numerator: 1,
        denominator: 1,
    };

    pub fn new(numerator: u16, denominator: u16) -> Option<Self> {
        if numerator == 0 || denominator == 0 {
            return None;
        }
        let g = gcd(u64::from(numerator), u64::from(denominator)) as u16;
        Some(Self {
            numerator: numerator / g,
            denominator: denominator / g,
        })
    }

    pub fn terms(self) -> (u16, u16) {
        (self.numerator, self.denominator)
    }

    pub fn swapped(self) -> Self {
        Self {
            numerator: self.denominator,
            denominator: self.numerator,
        }
    }

    fn ratio(self) -> f64 {
        f64::from(self.numerator) / f64::from(self.denominator)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Anamorphic {
    #[default]
    Off,
    Automatic,
    Custom(PixelAspect),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Clockwise270,
}

impl Rotation {
    pub const ALL: [Self; 4] = [
        Self::None,
        Self::Clockwise90,
        Self::Clockwise180,
        Self::Clockwise270,
    ];

    fn swaps_axes(self) -> bool {
        matches!(self, Self::Clockwise90 | Self::Clockwise270)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoGeometry {
    pub size: VideoSize,
    pub anamorphic: Anamorphic,
    pub rotation: Rotation,
    pub flip: bool,
    pub crop: CropMode,
    pub never_upscale: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VideoFrameSize {
    pub storage: (u32, u32),
    pub pixel_aspect: PixelAspect,
}

impl VideoFrameSize {
    pub fn display(self) -> (u32, u32) {
        let (w, h) = self.storage;
        (
            (f64::from(w) * self.pixel_aspect.ratio()).round().max(1.) as u32,
            h,
        )
    }

    pub fn aspect(self) -> (u64, u64) {
        let (w, h) = self.storage;
        let (a, b) = self.pixel_aspect.terms();
        let (n, d) = (u64::from(w) * u64::from(a), u64::from(h) * u64::from(b));
        let g = gcd(n, d).max(1);
        (n / g, d / g)
    }
}

impl VideoJob {
    pub fn geometry(&self) -> VideoGeometry {
        self.geometry.unwrap_or_else(|| VideoGeometry {
            size: self.height.map_or(VideoSize::Source, VideoSize::Limit),
            ..VideoGeometry::default()
        })
    }
}

impl VideoGeometry {
    pub fn plan(self, media: &Media) -> Result<VideoFrameSize> {
        self.plan_with_crop(media, self.crop.insets(None)?)
    }

    pub fn plan_with_crop(self, media: &Media, crop: CropInsets) -> Result<VideoFrameSize> {
        let (mut w, mut h) = crop.dimensions(
            media
                .dimensions
                .context("The video dimensions are unavailable")?,
        )?;
        let mut source_sar = media.pixel_aspect.unwrap_or(PixelAspect::SQUARE);
        if self.rotation.swaps_axes() {
            (w, h) = (h, w);
            source_sar = source_sar.swapped();
        }
        let pixel_aspect = match self.anamorphic {
            Anamorphic::Off => PixelAspect::SQUARE,
            Anamorphic::Automatic => source_sar,
            Anamorphic::Custom(sar) => PixelAspect::new(sar.numerator, sar.denominator)
                .context("Pixel aspect ratio needs two positive numbers")?,
        };
        let display_ratio = f64::from(w) / f64::from(h) * source_sar.ratio();
        let out_storage_ratio = display_ratio / pixel_aspect.ratio();
        let ((bw, bh), keep_aspect) = match self.size {
            VideoSize::Source => ((w, h), true),
            VideoSize::Limit(limit) => {
                ensure!(
                    (2..=8192).contains(&limit),
                    "Video limit must be 2–8192 pixels"
                );
                let long = (limit * 16).div_ceil(9).next_multiple_of(2);
                let (lw, lh) = if display_ratio < 1. {
                    (limit, long)
                } else {
                    (long, limit)
                };
                ((lw.min(w), lh.min(h)), true)
            }
            VideoSize::Custom {
                width,
                height,
                keep_aspect,
            } => {
                ensure!(
                    (2..=8192).contains(&width) && (2..=8192).contains(&height),
                    "Custom width and height must be 2–8192 pixels"
                );
                let (width, height) = if self.never_upscale {
                    let native_width = (f64::from(h) * out_storage_ratio).floor() as u32;
                    (width.min(native_width.max(2)), height.min(h))
                } else {
                    (width, height)
                };
                ((width, height), keep_aspect)
            }
        };
        // 4:2:0 requires even dimensions. Round the unconstrained edge to the closest
        // even pixel, but never cross either bound or turn a narrow edge into zero.
        let (bw, bh) = (bw & !1, bh & !1);
        let even = |value: f64, limit: u32| {
            (((value / 2.).round() as u32).saturating_mul(2)).clamp(2, limit)
        };
        let storage = if !keep_aspect {
            (bw, bh)
        } else if f64::from(bw) / f64::from(bh) > out_storage_ratio {
            (even(f64::from(bh) * out_storage_ratio, bw), bh)
        } else {
            (bw, even(f64::from(bw) / out_storage_ratio, bh))
        };
        Ok(VideoFrameSize {
            storage,
            pixel_aspect,
        })
    }

    pub(crate) fn orientation_filters(self) -> Vec<String> {
        let mut filters: Vec<String> = match self.rotation {
            Rotation::None => vec![],
            Rotation::Clockwise90 => vec!["transpose=clock".into()],
            Rotation::Clockwise180 => vec!["hflip".into(), "vflip".into()],
            Rotation::Clockwise270 => vec!["transpose=cclock".into()],
        };
        if self.flip {
            filters.push("hflip".into());
        }
        filters
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_limits_bound_landscape_and_portrait_without_enlarging() {
        let geo = VideoGeometry {
            size: VideoSize::Limit(1080),
            ..VideoGeometry::default()
        };
        for (source, expected) in [
            ((3840, 2160), (1920, 1080)),
            ((2160, 3840), (1080, 1920)),
            ((401, 227), (400, 226)),
            ((2048, 1536), (1440, 1080)),
        ] {
            let media = Media {
                dimensions: Some(source),
                ..Media::default()
            };
            assert_eq!(geo.plan(&media).unwrap().storage, expected);
        }
    }

    #[test]
    fn anamorphic_and_rotation_use_display_geometry() {
        let media = Media {
            dimensions: Some((720, 576)),
            pixel_aspect: PixelAspect::new(64, 45),
            ..Media::default()
        };
        let square = VideoGeometry::default().plan(&media).unwrap();
        assert_eq!(square.storage, (720, 406));
        assert_eq!(square.pixel_aspect, PixelAspect::SQUARE);
        let rotated = VideoGeometry {
            anamorphic: Anamorphic::Automatic,
            rotation: Rotation::Clockwise90,
            ..VideoGeometry::default()
        }
        .plan(&media)
        .unwrap();
        assert_eq!(rotated.storage, (576, 720));
        assert_eq!(rotated.pixel_aspect.terms(), (45, 64));
        assert_eq!(rotated.aspect(), (9, 16));
        let custom = VideoGeometry {
            anamorphic: Anamorphic::Custom(PixelAspect::new(2, 1).unwrap()),
            size: VideoSize::Custom {
                width: 1280,
                height: 720,
                keep_aspect: true,
            },
            ..VideoGeometry::default()
        }
        .plan(&media)
        .unwrap();
        assert_eq!(custom.storage, (640, 720));
        assert_eq!(custom.display(), (1280, 720));
    }
}
