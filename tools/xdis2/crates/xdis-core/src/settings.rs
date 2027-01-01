//! What a title asks for: video, audio and subtitle settings, and the output name template. The
//! defaults are legacy xdis's (`video/mod.rs`), which a documentary's encode runs with.

use serde::{Deserialize, Serialize};

use crate::naming::Template;

/// The most chunks one host may run at once, as legacy's `MAX_LANES`.
pub const MAX_SLOTS: u16 = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub video: Video,
    pub audio: Audio,
    pub subtitles: Subtitles,
    #[serde(skip_serializing_if = "is_default")]
    pub track_names: TrackNames,
    /// A name template (naming.rs). `None`: `<source stem>.av1.mkv`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        self.video.validate()?;
        self.audio.validate()?;
        self.subtitles.validate()?;
        if let Some(t) = &self.output_name {
            Template::parse(t).map_err(|e| format!("output_name: {e}"))?;
        }
        Ok(())
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The titles and flags of audio and OCRed subtitle tracks in the published file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrackNames {
    /// As the source has them.
    #[default]
    Source,
    /// `English 5.1` instead of the disc's codec and bitrate; commentary keeps its own title and
    /// is marked as a comment, and a track titled SDH is marked for the hearing impaired.
    Clean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Schedule {
    /// Split each file into chunks and spread them over every host.
    Chunks,
    /// Keep each file whole, on one host.
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Deinterlace {
    None,
    Qtgmc,
    /// QTGMC for interlaced sources, nothing for progressive ones.
    Auto,
}

/// What becomes of black bars around the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlackBars {
    #[default]
    None,
    /// They go, if they are the same all through the file.
    Auto,
}

/// Whether the grain and noise of old film go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Denoise {
    #[default]
    None,
    Light,
}

/// What becomes of a source's Dolby Vision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DolbyVision {
    /// The joined file has it as profile 10, if the source's can be kept.
    #[default]
    Keep,
    /// Only the HDR10 or HLG picture.
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelFormat {
    Yuv420p,
    Yuv420p10le,
}

impl PixelFormat {
    pub fn name(self) -> &'static str {
        match self {
            PixelFormat::Yuv420p => "yuv420p",
            PixelFormat::Yuv420p10le => "yuv420p10le",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Video {
    pub schedule: Schedule,
    pub deinterlace: Deinterlace,
    #[serde(skip_serializing_if = "is_default")]
    pub crop: BlackBars,
    #[serde(skip_serializing_if = "is_default")]
    pub denoise: Denoise,
    #[serde(skip_serializing_if = "is_default")]
    pub dolby_vision: DolbyVision,
    /// A higher picture is made this high. A crop comes on top: a 4K film without its bars is as
    /// wide as other 1080p films.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
    /// A VapourSynth script of your own, which changes `clip`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    pub crf: u8,
    pub preset: i8,
    pub lp: u8,
    pub chunk_seconds: u16,
    /// The encode's pixel format. `None`: the source's, or 10-bit after QTGMC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<PixelFormat>,
    /// More SVT-AV1 settings, `key=value:key=value`. With these the keyframe interval is the
    /// encoder's own unless they set `keyint`; without them it is 10 seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svt_av1_params: Option<String>,
    /// Write the encoder's settings to the video track as `XDIS_ENCODE_SETTINGS`.
    #[serde(skip_serializing_if = "is_default")]
    pub settings_tag: bool,
}

impl Default for Video {
    fn default() -> Self {
        Video {
            schedule: Schedule::Chunks,
            deinterlace: Deinterlace::Auto,
            crop: BlackBars::None,
            denoise: Denoise::None,
            dolby_vision: DolbyVision::Keep,
            height: None,
            script: None,
            crf: 23,
            preset: 4,
            lp: 3,
            chunk_seconds: 100,
            pixel_format: None,
            svt_av1_params: None,
            settings_tag: false,
        }
    }
}

/// SVT-AV1 settings that have a field of their own here.
/// SVT-AV1's levels of parallelism. They change the speed and the memory, not the made file
/// (backlog.md G15.5).
pub const LP: std::ops::RangeInclusive<u8> = 1..=6;
const OWN_SVT_PARAMS: &[&str] = &["lp", "crf", "preset"];

fn check_svt_params(params: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for pair in params.split(':') {
        let word = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.,+/".contains(&b))
        };
        let Some((key, _)) = pair.split_once('=').filter(|(k, v)| word(k) && word(v)) else {
            return Err(format!(
                "video.svt_av1_params must be key=value:key=value, not {pair:?}"
            ));
        };
        if OWN_SVT_PARAMS.contains(&key) {
            return Err(format!(
                "set video.{key}, not {key} in video.svt_av1_params"
            ));
        }
        if !seen.insert(key) {
            return Err(format!("video.svt_av1_params sets {key} twice"));
        }
    }
    Ok(())
}

impl Video {
    pub fn validate(&self) -> Result<(), String> {
        if self.crf > 63 {
            return Err(format!("video.crf must be 0–63, not {}", self.crf));
        }
        if !(0..=12).contains(&self.preset) {
            return Err(format!("video.preset must be 0–12, not {}", self.preset));
        }
        if !LP.contains(&self.lp) {
            return Err(format!("video.lp must be 1–6, not {}", self.lp));
        }
        if !(5..=600).contains(&self.chunk_seconds) {
            return Err(format!(
                "video.chunk_seconds must be 5–600, not {}",
                self.chunk_seconds
            ));
        }
        if let Some(height) = self.height
            && (!(144..=4320).contains(&height) || height % 2 != 0)
        {
            return Err(format!(
                "video.height must be an even number from 144 to 4320, not {height}"
            ));
        }
        if let Some(params) = &self.svt_av1_params {
            check_svt_params(params)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioMode {
    Opus,
    Copy,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audio {
    pub mode: AudioMode,
    /// Zero-based within the audio tracks. `None`: all of them.
    pub tracks: Option<Vec<u32>>,
    pub mono_kbps: u16,
    pub stereo_kbps: u16,
    pub surround_kbps: u16,
}

impl Default for Audio {
    fn default() -> Self {
        Audio {
            mode: AudioMode::Opus,
            tracks: None,
            mono_kbps: 128,
            stereo_kbps: 256,
            surround_kbps: 512,
        }
    }
}

impl Audio {
    pub fn validate(&self) -> Result<(), String> {
        let rates = [self.mono_kbps, self.stereo_kbps, self.surround_kbps];
        if rates.iter().any(|&k| k < 6)
            || self.mono_kbps > 256
            || self.stereo_kbps > 512
            || self.surround_kbps > 768
        {
            return Err(
                "audio bitrates must be 6–256 (mono), 6–512 (stereo), 6–768 (surround) kb/s".into(),
            );
        }
        check_tracks("audio", &self.tracks, self.mode == AudioMode::None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubtitleMode {
    Copy,
    /// Bitmap subtitles become text through Tesseract; text subtitles are copied.
    Tesseract,
    None,
}

/// How text subtitles look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubtitleStyle {
    /// As the player shows plain text (SRT).
    #[default]
    Plain,
    /// ASS in Roboto Medium, white with a black outline, with the font in the file. Languages
    /// that Roboto has no letters for stay plain.
    Roboto,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Subtitles {
    pub mode: SubtitleMode,
    /// Zero-based within the subtitle tracks. `None`: all of them.
    pub tracks: Option<Vec<u32>>,
    /// With `tesseract`: when the source has text subtitles, keep those and leave out the bitmap
    /// ones. Bitmap subtitles are read only when there is no text.
    #[serde(skip_serializing_if = "is_default")]
    pub prefer_text: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub style: SubtitleStyle,
}

impl Default for Subtitles {
    fn default() -> Self {
        Subtitles {
            mode: SubtitleMode::Copy,
            tracks: None,
            prefer_text: false,
            style: SubtitleStyle::Plain,
        }
    }
}

impl Subtitles {
    pub fn validate(&self) -> Result<(), String> {
        if self.prefer_text && self.mode != SubtitleMode::Tesseract {
            return Err("subtitles.prefer_text needs subtitles.mode = \"tesseract\"".into());
        }
        check_tracks("subtitles", &self.tracks, self.mode == SubtitleMode::None)
    }
}

fn check_tracks(kind: &str, tracks: &Option<Vec<u32>>, none: bool) -> Result<(), String> {
    let Some(tracks) = tracks else { return Ok(()) };
    if none {
        return Err(format!(
            "{kind}.tracks cannot be used with {kind}.mode = \"none\""
        ));
    }
    let mut seen = tracks.clone();
    seen.sort_unstable();
    seen.dedup();
    if tracks.is_empty() || seen.len() != tracks.len() {
        return Err(format!(
            "{kind}.tracks must be nonempty and may not repeat a track"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_legacys() {
        let s = Settings::default();
        assert_eq!(
            (
                s.video.crf,
                s.video.preset,
                s.video.lp,
                s.video.chunk_seconds
            ),
            (23, 4, 3, 100)
        );
        assert_eq!(s.audio.surround_kbps, 512);
        s.validate().unwrap();
    }

    #[test]
    fn rejects_out_of_range_values() {
        let mut s = Settings::default();
        s.video.crf = 64;
        assert!(s.validate().unwrap_err().contains("crf"));
        let mut s = Settings::default();
        s.audio.tracks = Some(vec![0, 0]);
        assert!(s.validate().unwrap_err().contains("repeat"));
        let s = Settings {
            subtitles: Subtitles {
                mode: SubtitleMode::None,
                tracks: Some(vec![1]),
                prefer_text: false,
                style: SubtitleStyle::Plain,
            },
            ..Settings::default()
        };
        assert!(s.validate().is_err());
        for bad in ["", "tune", "tune=", "lp=4", "tune=0:tune=1", "tune=0 -y"] {
            let mut s = Settings::default();
            s.video.svt_av1_params = Some(bad.into());
            assert!(s.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn new_settings_stay_out_of_older_specs() {
        // Frozen specs and legacy receipts are compared by these words.
        assert_eq!(
            serde_json::to_value(Settings::default()).unwrap(),
            serde_json::json!({
                "video": {"schedule": "chunks", "deinterlace": "auto", "crf": 23, "preset": 4, "lp": 3, "chunk_seconds": 100},
                "audio": {"mode": "opus", "tracks": null, "mono_kbps": 128, "stereo_kbps": 256, "surround_kbps": 512},
                "subtitles": {"mode": "copy", "tracks": null},
            })
        );
        let mut s = Settings::default();
        s.video.pixel_format = Some(PixelFormat::Yuv420p10le);
        s.video.svt_av1_params = Some("tune=0:ac-bias=4:film-grain=10".into());
        s.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&s.video).unwrap()["pixel_format"],
            "yuv420p10le"
        );
    }
}
