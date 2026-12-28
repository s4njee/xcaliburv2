//! External, supervised media encodes. Settings are independent of selection and UI.
// The parts that run encoders are unused on Windows until those can be run there.
#![cfg_attr(windows, allow(dead_code, unused_imports))]

mod apple;
mod audio;
mod command;
mod crop;
mod dimensions;
mod encoder;
mod estimate;
mod extra;
mod filters;
mod folder;
mod handbrake;
mod image_batch_estimate;
mod image_colour;
mod image_format;
mod image_gain;
mod image_geometry;
mod image_metadata;
mod metadata;
mod mp4_colour;
mod naming;
mod platform;
mod presets;
mod preview;
#[cfg_attr(windows, path = "process_windows.rs")]
mod process;
mod queue;
mod range;
mod rate;
mod run;
mod subtitles;
mod tools;
mod video_presets;
mod whole;

pub use audio::{
    AudioCodec, AudioPassthrough, AudioTemplate, AudioTrack, CopyAudio, Mixdown, PresetAudio,
    SAMPLE_RATES, TemplateTrack, supports_audio_copy,
};
pub use crop::{
    CropInsets, CropMode, CropPreview, CropReport, crop_preview, detect_crop, frame_preview,
};
pub use dimensions::{
    Anamorphic, PixelAspect, RESOLUTION_LIMITS, Rotation, VideoFrameSize, VideoGeometry, VideoSize,
};
pub use encoder::{EncoderOptions, Level, Profile, Tune, output_fps};
pub use estimate::{
    SizeBasis, VideoEstimate, VideoSourceSize, estimate_video, measure_video_source,
};
pub use extra::validate_video_extras;
pub use filters::{
    ColorSpace, Deinterlace, DeinterlaceMode, Denoise, Detelecine, InterlaceDetection, Strength,
    ToneMap, VideoColor, VideoFilters,
};
pub use handbrake::{HandBrakeImport, ImportedPreset, read_handbrake_presets};
pub use image_batch_estimate::{BatchImage, ImageBatchEstimate, estimate_image_batch};
pub use image_colour::{ColourProfile, GainMapMode, ImageColour, Matte, RenderingIntent};
pub use image_format::{BitDepth, Chroma, ImageEncoding};
pub use image_gain::{GainCarrier, GainSource, gain_map_carrier, probe_gain_source};
pub use image_geometry::{
    BoxMode, CropRatio, CropRect, ImageCrop, ImageCropPreview, ImageGeometry, ImageHeader,
    ImagePlan, ImageResize, ImageViewport, PixelRect, Resample, Sharpen, image_crop_preview,
    probe_image,
};
pub use image_metadata::ImageMetadata;
pub use metadata::{Chapter, ChapterMode, VideoFacts, VideoMetadata};
pub use naming::NamePlanRequest;
pub use presets::{Preset, Presets};
pub use preview::{ImagePreview, estimate_image_bytes, preview_image, preview_image_region};
pub use queue::{ConversionQueue, ConversionRequest, QueueId, QueueRecovery, WaitingConversion};
pub use range::{FrameIndex, VideoRange, index_video_frames};
pub use rate::{EncodePass, EncoderSpeed, PassMode};
pub use run::{Progress, Report, execute, execute_with_undo, preview_names};
pub use subtitles::{
    MAX_SUBTITLE_TRACKS, SidecarKind, SubtitleSource, SubtitleStream, SubtitleTrack,
    validate_subtitles,
};
pub use tools::{AVCONVERT, AudioStream, Hardware, Media, Tools, VIDEOTOOLBOX, probe_video};
pub use video_presets::{BuiltinVideoPreset, video_preset, video_presets};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Format {
    WebP,
    Avif,
    Jxl,
    Jpeg,
    Heic,
    Png,
    Tiff,
}

impl Format {
    pub const ALL: [Self; 7] = [
        Self::WebP,
        Self::Avif,
        Self::Jxl,
        Self::Jpeg,
        Self::Heic,
        Self::Png,
        Self::Tiff,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::WebP => "WebP",
            Self::Avif => "AVIF",
            Self::Jxl => "JPEG XL",
            Self::Jpeg => "JPEG",
            Self::Heic => "HEIC",
            Self::Png => "PNG",
            Self::Tiff => "TIFF",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::WebP => "webp",
            Self::Avif => "avif",
            Self::Jxl => "jxl",
            Self::Jpeg => "jpg",
            Self::Heic => "heic",
            Self::Png => "png",
            Self::Tiff => "tiff",
        }
    }

    pub fn saver(self) -> &'static str {
        match self {
            Self::WebP => "webpsave",
            Self::Avif | Self::Heic => "heifsave",
            Self::Jxl => "jxlsave",
            Self::Jpeg => "jpegsave",
            Self::Png => "pngsave",
            Self::Tiff => "tiffsave",
        }
    }

    pub fn supports_lossless(self) -> bool {
        !matches!(self, Self::Jpeg)
    }

    pub fn has_mode_switch(self) -> bool {
        matches!(self, Self::WebP | Self::Avif | Self::Jxl)
    }

    pub fn lossless_only(self) -> bool {
        matches!(self, Self::Png | Self::Tiff)
    }

    pub fn supports_alpha(self) -> bool {
        !matches!(self, Self::Jpeg)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Container {
    Mp4,
    Mkv,
    WebM,
    /// QuickTime. ProRes goes here; MP4 can't carry it.
    Mov,
}

impl Container {
    pub const ALL: [Self; 4] = [Self::Mp4, Self::Mkv, Self::WebM, Self::Mov];

    /// MP4 and MOV share the QuickTime box layout and its stream rules.
    pub fn quicktime(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::WebM => "webm",
            Self::Mov => "mov",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4",
            Self::Mkv => "MKV",
            Self::WebM => "WebM",
            Self::Mov => "MOV",
        }
    }

    pub(crate) fn muxer(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mkv => "matroska",
            Self::WebM => "webm",
            Self::Mov => "mov",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Codec {
    H264,
    Hevc,
    Hevc10,
    Av1,
    Av1Ten,
    Vp9,
    VaapiH264,
    VaapiHevc,
    VaapiHevc10,
    VaapiAv1,
    VaapiAv1Ten,
    NvencH264,
    NvencHevc,
    NvencAv1,
    /// Apple's hardware encoders, through FFmpeg or, without it, `avconvert`.
    VtH264,
    VtHevc,
    VtHevc10,
    VtProRes,
    Copy,
}

impl Codec {
    pub const SOFTWARE: [Self; 7] = [
        Self::H264,
        Self::Hevc,
        Self::Hevc10,
        Self::Av1,
        Self::Av1Ten,
        Self::Vp9,
        Self::Copy,
    ];
    pub const VAAPI: [Self; 5] = [
        Self::VaapiH264,
        Self::VaapiHevc,
        Self::VaapiHevc10,
        Self::VaapiAv1,
        Self::VaapiAv1Ten,
    ];
    pub const NVENC: [Self; 3] = [Self::NvencH264, Self::NvencHevc, Self::NvencAv1];
    pub const VIDEOTOOLBOX: [Self; 4] =
        [Self::VtH264, Self::VtHevc, Self::VtHevc10, Self::VtProRes];

    pub fn encoder(self) -> &'static str {
        match self {
            Self::H264 => "libx264",
            Self::Hevc | Self::Hevc10 => "libx265",
            Self::Av1 | Self::Av1Ten => "libsvtav1",
            Self::Vp9 => "libvpx-vp9",
            Self::VaapiH264 => "h264_vaapi",
            Self::VaapiHevc | Self::VaapiHevc10 => "hevc_vaapi",
            Self::VaapiAv1 | Self::VaapiAv1Ten => "av1_vaapi",
            Self::NvencH264 => "h264_nvenc",
            Self::NvencHevc => "hevc_nvenc",
            Self::NvencAv1 => "av1_nvenc",
            Self::VtH264 => "h264_videotoolbox",
            Self::VtHevc | Self::VtHevc10 => "hevc_videotoolbox",
            Self::VtProRes => "prores_videotoolbox",
            Self::Copy => "copy",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264 (x264)",
            Self::Hevc => "H.265 (x265)",
            Self::Hevc10 => "H.265 10-bit (x265)",
            Self::Av1 => "AV1 (SVT-AV1)",
            Self::Av1Ten => "AV1 10-bit (SVT-AV1)",
            Self::Vp9 => "VP9 (libvpx)",
            Self::VaapiH264 => "H.264 (VAAPI)",
            Self::VaapiHevc => "H.265 (VAAPI)",
            Self::VaapiHevc10 => "H.265 10-bit (VAAPI)",
            Self::VaapiAv1 => "AV1 (VAAPI)",
            Self::VaapiAv1Ten => "AV1 10-bit (VAAPI)",
            Self::NvencH264 => "H.264 (NVENC)",
            Self::NvencHevc => "H.265 (NVENC)",
            Self::NvencAv1 => "AV1 (NVENC)",
            Self::VtH264 => "H.264 (VideoToolbox)",
            Self::VtHevc => "H.265 (VideoToolbox)",
            Self::VtHevc10 => "H.265 10-bit (VideoToolbox)",
            Self::VtProRes => "ProRes 422 (VideoToolbox)",
            Self::Copy => "Passthru (copy stream)",
        }
    }

    pub fn accepts(self, container: Container) -> bool {
        match container {
            Container::WebM => matches!(
                self,
                Self::Av1
                    | Self::Av1Ten
                    | Self::Vp9
                    | Self::VaapiAv1
                    | Self::VaapiAv1Ten
                    | Self::NvencAv1
            ),
            Container::Mp4 => self != Self::VtProRes,
            Container::Mkv | Container::Mov => true,
        }
    }

    pub fn ten_bit(self) -> bool {
        matches!(
            self,
            Self::Hevc10 | Self::Av1Ten | Self::VaapiHevc10 | Self::VaapiAv1Ten | Self::VtHevc10
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Existing {
    Number,
    Overwrite,
    Skip,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// One relative name under each input's folder, if set.
    pub subfolder: Option<String>,
    /// One absolute destination for the entire selection, if set.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "naming::folder_path"
    )]
    pub folder: Option<std::path::PathBuf>,
    /// Stem pattern. The selected encoder's extension is appended automatically.
    pub pattern: String,
    pub existing: Existing,
    pub keep_mtime: bool,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            subfolder: None,
            folder: None,
            pattern: "{name}".into(),
            existing: Existing::Number,
            keep_mtime: true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageJob {
    pub format: Format,
    pub quality: u8,
    pub lossless: bool,
    /// Backend-neutral scale 0 (fastest) through 9 (slowest).
    pub effort: u8,
    #[serde(default, skip_serializing_if = "ImageEncoding::is_default")]
    pub encoding: ImageEncoding,
    pub longest_edge: Option<u32>,
    /// Explicit Size & crop settings. Older presets use longest_edge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<ImageGeometry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<ImageColour>,
    /// Legacy setting. New presets carry an explicit per-category policy.
    #[serde(default)]
    pub keep_metadata: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ImageMetadata>,
    #[serde(default)]
    pub trash_originals: bool,
    pub output: Output,
}

impl Default for ImageJob {
    fn default() -> Self {
        Self {
            format: Format::WebP,
            quality: 80,
            lossless: false,
            effort: 6,
            encoding: ImageEncoding::default(),
            longest_edge: Some(2048),
            geometry: None,
            colour: None,
            keep_metadata: false,
            metadata: None,
            trash_originals: false,
            output: Output {
                subfolder: Some("converted".into()),
                ..Output::default()
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Rate {
    Quality(u8),
    Bitrate(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Fps {
    Source,
    Constant(u16),
    Peak(u16),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VideoJob {
    pub codec: Codec,
    pub container: Container,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    /// Only set when the chosen frame bounds need sub-millisecond precision.
    #[serde(default)]
    pub precise_range: Option<VideoRange>,
    pub rate: Rate,
    #[serde(default)]
    pub passes: PassMode,
    #[serde(default)]
    pub encoder_options: EncoderOptions,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub extra_options: String,
    pub effort: u8,
    pub fps: Fps,
    /// Height-only limit from the original preset format.
    pub height: Option<u32>,
    #[serde(default)]
    pub geometry: Option<VideoGeometry>,
    #[serde(default)]
    pub filters: VideoFilters,
    #[serde(default)]
    pub subtitles: Vec<SubtitleTrack>,
    pub audio: bool,
    #[serde(default)]
    pub audio_codec: AudioCodec,
    /// Optional target bitrate per output audio stream, in kb/s.
    #[serde(default)]
    pub audio_kbps: Option<u16>,
    #[serde(default, skip_serializing_if = "PresetAudio::is_default")]
    pub preset_audio: PresetAudio,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_template: Option<AudioTemplate>,
    #[serde(default)]
    pub audio_tracks: Option<Vec<AudioTrack>>,
    #[serde(default)]
    pub audio_passthrough: AudioPassthrough,
    pub keep_metadata: bool,
    #[serde(default)]
    pub metadata: Option<VideoMetadata>,
    pub faststart: bool,
    /// Render node for VAAPI, GPU index for NVENC.
    pub device: Option<String>,
    pub output: Output,
}

impl Default for VideoJob {
    fn default() -> Self {
        Self {
            codec: Codec::H264,
            container: Container::Mp4,
            start_ms: 0,
            end_ms: None,
            precise_range: None,
            rate: Rate::Quality(22),
            passes: PassMode::Single,
            encoder_options: EncoderOptions::default(),
            extra_options: String::new(),
            effort: 5,
            fps: Fps::Source,
            height: Some(1080),
            geometry: None,
            filters: VideoFilters::default(),
            subtitles: Vec::new(),
            audio: true,
            audio_codec: AudioCodec::Auto,
            audio_kbps: None,
            preset_audio: PresetAudio::Default,
            audio_template: None,
            audio_tracks: None,
            audio_passthrough: AudioPassthrough::default(),
            keep_metadata: false,
            metadata: None,
            faststart: true,
            device: None,
            output: Output {
                pattern: "{name} converted".into(),
                ..Output::default()
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Job {
    Image(ImageJob),
    Video(Box<VideoJob>),
}

impl Job {
    pub fn video(job: VideoJob) -> Self {
        Self::Video(Box::new(job))
    }

    pub fn output(&self) -> &Output {
        match self {
            Self::Image(job) => &job.output,
            Self::Video(job) => &job.output,
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            Self::Image(job) => job.format.extension(),
            Self::Video(job) => job.container.extension(),
        }
    }
}

pub const IMAGE_PRESETS: [&str; 6] = [
    "Web · WebP q80, 2048 px",
    "Web · AVIF q60, 2048 px",
    "Email · JPEG q75, 1600 px",
    "Share · JPEG q90, full size",
    "Archive · JPEG XL lossless",
    "Print · TIFF 16-bit Adobe RGB",
];

pub fn image_preset(index: usize) -> ImageJob {
    let mut job = ImageJob {
        metadata: Some(ImageMetadata::SHARING),
        colour: Some(ImageColour::SHARING),
        ..ImageJob::default()
    };
    match index {
        1 => {
            job.format = Format::Avif;
            job.quality = 60;
        }
        2 => {
            job.format = Format::Jpeg;
            job.quality = 75;
            job.longest_edge = Some(1600);
        }
        3 => {
            job.format = Format::Jpeg;
            job.quality = 90;
            job.longest_edge = None;
        }
        4 => {
            job.format = Format::Jxl;
            job.lossless = true;
            job.longest_edge = None;
            job.keep_metadata = true;
            job.metadata = None;
            job.colour = None;
        }
        5 => {
            job.format = Format::Tiff;
            job.lossless = true;
            job.longest_edge = None;
            job.encoding.depth = BitDepth::Sixteen;
            job.metadata = Some(ImageMetadata::ALL);
            job.colour = Some(ImageColour {
                profile: ColourProfile::AdobeRgb,
                ..ImageColour::SHARING
            });
        }
        _ => {}
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_settings_round_trip_through_toml() {
        #[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
        struct Settings {
            job: Job,
        }
        let custom = VideoJob {
            height: None,
            filters: VideoFilters {
                tone_map: ToneMap::Off,
                interlace: InterlaceDetection::Custom {
                    interlaced: 125,
                    progressive: 170,
                },
                colorspace: ColorSpace::Bt2020,
                ..VideoFilters::default()
            },
            geometry: Some(VideoGeometry {
                size: VideoSize::Custom {
                    width: 1024,
                    height: 576,
                    keep_aspect: false,
                },
                anamorphic: Anamorphic::Custom(PixelAspect::new(4, 3).unwrap()),
                rotation: Rotation::Clockwise90,
                flip: true,
                crop: CropMode::Custom(CropInsets {
                    top: 12,
                    ..CropInsets::default()
                }),
                never_upscale: false,
            }),
            ..video_preset(0)
        };
        for job in [
            Job::Image(image_preset(4)),
            Job::video(video_preset(2)),
            Job::video(custom),
        ] {
            let settings = Settings { job };
            assert_eq!(
                toml::from_str::<Settings>(&toml::to_string(&settings).unwrap()).unwrap(),
                settings
            );
        }
    }
}
