//! From a probe and a title's settings to what will be made of the file, or why it cannot be
//! (plan.md G1.3). The rules are legacy `runner.py`'s `plan_episode`, `pick` and `stream_args`.

use serde::{Deserialize, Serialize};

use crate::naming::channels_label;
use crate::probe::{Probe, SideData, Stream};
use crate::rate::Rate;
use crate::settings::{
    AudioMode, Deinterlace, DolbyVision, Schedule, Settings, SubtitleMode, SubtitleStyle,
    TrackNames,
};

/// Subtitle codecs that are already text: copied, never OCRed.
pub const TEXT_SUBTITLES: &[&str] = &["subrip", "ass", "ssa", "webvtt", "mov_text", "text"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub index: u32,
    pub start: u64,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum AudioAction {
    Copy,
    Opus {
        kbps: u16,
        /// `aresample=out_chlayout=5.1`: a DTS layout may switch near a disc boundary.
        remix_51: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    /// Zero-based within the source's audio tracks.
    pub ordinal: u32,
    pub codec: String,
    pub channels: u32,
    /// The published track's names. `None`: the source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<AudioLabel>,
    #[serde(flatten)]
    pub action: AudioAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioLabel {
    pub language: Option<String>,
    pub title: String,
    pub comment: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum SubAction {
    Copy,
    /// PGS to text with Tesseract, in this ISO 639 language.
    Ocr {
        language: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubTrack {
    /// Zero-based within the source's subtitle tracks.
    pub ordinal: u32,
    pub codec: String,
    pub title: Option<String>,
    /// `forced+default+hearing_impaired`, or empty.
    pub dispositions: String,
    /// The published title of an OCRed track. `None`: the source's, marked as OCR.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// It is made into ASS with a look of its own, or its pictures are moved for a crop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<SubLook>,
    /// Lines that the user has put right. They are added when the track is about to be read, and
    /// are never part of a job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<Correction>,
    #[serde(flatten)]
    pub action: SubAction,
}

/// The right text of one subtitle, by its time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Correction {
    pub start_ms: i64,
    pub end_ms: i64,
    /// Nothing: there is no such line.
    pub text: String,
}

/// What the new track keeps of the one that it is made from, which FFmpeg would lose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubLook {
    pub language: Option<String>,
    /// Like `dispositions`, with every flag.
    pub flags: String,
}

impl SubTrack {
    /// It is copied as pictures, whose places are pixels of the whole picture.
    pub fn is_pgs(&self) -> bool {
        self.action == SubAction::Copy && self.codec == "hdmv_pgs_subtitle"
    }

    /// It is made into ASS.
    pub fn is_styled(&self) -> bool {
        self.look.is_some() && !self.is_pgs()
    }
}

/// The part of the picture that is encoded, in the source's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Crop {
    pub width: u32,
    pub height: u32,
    pub left: u32,
    pub top: u32,
}

impl Decision {
    /// The size of the part of the source that is encoded.
    pub fn part(&self) -> (u32, u32) {
        match &self.crop {
            Some(crop) => (crop.width, crop.height),
            None => (self.width, self.height),
        }
    }

    /// What people call it: `1080` for a film of 1920 by 800 too.
    pub fn shown_height(&self, height: Option<u16>) -> u32 {
        height.map_or(self.height, |height| self.height.min(height.into()))
    }

    /// The size of the made picture. `height` is `video.height`, which counts for the whole
    /// picture of the source.
    pub fn picture(&self, height: Option<u16>) -> (u32, u32) {
        let (width, part) = self.part();
        match height.map(u32::from) {
            Some(height) if height < self.height => {
                let even = |n: u32| {
                    let twice = u64::from(self.height) * 2;
                    let half = (u64::from(n) * u64::from(height) + twice / 2) / twice;
                    u32::try_from(half * 2).unwrap_or(n).max(2)
                };
                (even(width), even(part))
            }
            _ => (width, part),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// The video stream's absolute index in the source.
    pub video_index: u32,
    pub field_order: String,
    pub qtgmc: bool,
    /// The source's own timestamps mislead BestSource: give its frames the stream's rate
    /// (`probe::Timing` in xdis-pipeline).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub assume_rate: bool,
    /// Of the output: twice the source's with QTGMC.
    pub rate: Rate,
    pub frames: u64,
    pub pix_fmt: String,
    /// The source's, before a crop.
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    /// The text of the profile's own script (G21.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    pub color_args: Vec<String>,
    /// The frames get the source's range and matrix before the encoder: without them FFmpeg
    /// would convert the colours (G21.8). Not in jobs that were added before, so that all chunks
    /// of a job have the same colours.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tag_frames: bool,
    /// A PQ or HLG source: what the encoder is told and every result is checked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<Hdr>,
    /// Dolby Vision that goes into the joined file. Chunks never have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dovi: Option<Dovi>,
    /// What the source has that the output will not, said by `plan`: Dolby Vision enhancement
    /// layers and RPUs that are not kept, HDR10+ dynamic metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped: Vec<String>,
    pub audio: Vec<AudioTrack>,
    pub subtitles: Vec<SubTrack>,
    pub chunks: Vec<Chunk>,
}

/// PQ and HLG (plan.md G11.1). The picture is encoded as it is, in 10 bits, with its colour tags
/// and its static metadata; FFmpeg puts the metadata in the Matroska header and in the AV1 stream
/// of every chunk, and the joined file keeps the first chunk's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hdr {
    /// `smpte2084` (PQ: HDR10) or `arib-std-b67` (HLG).
    pub transfer: String,
    /// SMPTE ST 2086 in its own units: green, blue, red and white point as x, y in 1/50000, then
    /// the largest and smallest luminance in 1/10000 cd/m².
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mastering: Option<[u32; 10]>,
    /// MaxCLL and MaxFALL in cd/m². `None` when the source has none, or says 0, 0: unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<[u16; 2]>,
}

/// The source's Dolby Vision (G21.6): HEVC with a base layer that other players show too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dovi {
    /// 7 or 8.
    pub profile: u8,
    /// What the base layer is: 1 and 6 HDR10, 4 HLG.
    pub compat: u8,
}

impl Dovi {
    /// The same of the output, which is profile 10 without an enhancement layer.
    pub fn compat_made(&self) -> u8 {
        if self.compat == 4 { 4 } else { 1 }
    }

    /// The output's profile, `10.1` or `10.4`.
    pub fn made(&self) -> String {
        format!("10.{}", self.compat_made())
    }

    /// The configuration record of a result against the plan.
    pub fn check(&self, record: Option<&SideData>) -> Option<String> {
        let Some(record) = record else {
            return Some("no Dolby Vision configuration".into());
        };
        let wanted = [
            ("dv_profile", 10),
            ("dv_bl_signal_compatibility_id", self.compat_made().into()),
            ("rpu_present_flag", 1),
            ("el_present_flag", 0),
            ("bl_present_flag", 1),
        ];
        wanted
            .iter()
            .any(|(field, want)| record.int(field) != Some(*want))
            .then(|| {
                format!(
                    "Dolby Vision {:?}, not profile {}",
                    record.fields,
                    self.made()
                )
            })
    }
}

const MASTERING_FIELDS: [&str; 10] = [
    "green_x",
    "green_y",
    "blue_x",
    "blue_y",
    "red_x",
    "red_y",
    "white_point_x",
    "white_point_y",
    "max_luminance",
    "min_luminance",
];

fn mastering_scale(i: usize) -> f64 {
    if i < 8 { 50_000.0 } else { 10_000.0 }
}

impl Hdr {
    pub fn name(&self) -> &'static str {
        if self.transfer == "arib-std-b67" {
            "HLG"
        } else {
            "HDR10"
        }
    }

    /// FFmpeg's `-mastering_display`: `G(x,y)B(x,y)R(x,y)WP(x,y)L(max,min)`.
    pub fn mastering_display(&self) -> Option<String> {
        let [gx, gy, bx, by, rx, ry, wx, wy, max, min] = self.mastering?;
        Some(format!(
            "G({gx},{gy})B({bx},{by})R({rx},{ry})WP({wx},{wy})L({max},{min})"
        ))
    }

    /// FFmpeg's `-content_light`: `MaxCLL,MaxFALL`.
    pub fn content_light(&self) -> Option<String> {
        self.light.map(|[cll, fall]| format!("{cll},{fall}"))
    }

    /// A mastering display record in ST 2086 units, if it is complete and says something.
    pub fn read_mastering(data: &SideData) -> Option<[u32; 10]> {
        let mut out = [0u32; 10];
        for (i, name) in MASTERING_FIELDS.into_iter().enumerate() {
            let v = (data.ratio(name)? * mastering_scale(i)).round();
            if !(0.0..=f64::from(u32::MAX)).contains(&v) {
                return None;
            }
            out[i] = v as u32;
        }
        (out[..8].iter().any(|&v| v > 0) && out[8] > 0).then_some(out)
    }

    /// Light levels, unless unknown.
    pub fn read_light(data: &SideData) -> Option<[u16; 2]> {
        let cll = u16::try_from(data.int("max_content")?).ok()?;
        let fall = u16::try_from(data.int("max_average")?).ok()?;
        (cll > 0 || fall > 0).then_some([cll, fall])
    }

    /// The metadata of a result against the plan. An AV1 stream stores the chromaticities in
    /// 1/65536 and the luminance in binary fixed point: only that rounding is allowed.
    pub fn check(&self, mastering: Option<&SideData>, light: Option<&SideData>) -> Vec<String> {
        let mut problems = Vec::new();
        match (self.mastering, mastering) {
            (None, _) => {}
            (Some(_), None) => problems.push("no mastering display metadata".into()),
            (Some(want), Some(got)) => {
                let close = MASTERING_FIELDS.into_iter().enumerate().all(|(i, name)| {
                    let tolerance = match i {
                        8 => 40.0,
                        9 => 1.0,
                        _ => 2.0,
                    };
                    got.ratio(name).is_some_and(|v| {
                        (v * mastering_scale(i) - f64::from(want[i])).abs() <= tolerance
                    })
                });
                if !close {
                    problems.push(format!(
                        "mastering display {:?}, not {}",
                        got.fields,
                        self.mastering_display().unwrap_or_default()
                    ));
                }
            }
        }
        let got = light.and_then(Self::read_light);
        if got != self.light {
            problems.push(format!("light levels {got:?}, not {:?}", self.light));
        }
        problems
    }
}

impl Decision {
    pub fn channels(&self) -> Option<u32> {
        self.audio.first().map(|a| a.channels)
    }

    pub fn needs_ocr(&self) -> bool {
        self.subtitles
            .iter()
            .any(|s| matches!(s.action, SubAction::Ocr { .. }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("expected exactly one video stream, found {0}")]
    VideoStreams(usize),
    #[error("the video has no usable frame rate")]
    NoRate,
    #[error("the frame count could not be read")]
    NoFrames,
    #[error("QTGMC needs a known interlaced field order, and this video is {0:?}")]
    FieldOrder(String),
    #[error("the video is interlaced ({0}); set video.deinterlace = \"qtgmc\" or \"auto\"")]
    Interlaced(String),
    #[error("HDR ({0}) needs 10-bit output, not {1}")]
    HdrDepth(String, String),
    #[error(
        "Dolby Vision {0} has no HDR10, HLG or SDR base layer to encode; use a source with one"
    )]
    DolbyVision(String),
    #[error("expected 8- or 10-bit 4:2:0 video, not {0}")]
    PixelFormat(String),
    #[error("the video starts at {0} s; a zero-start timeline is required")]
    Start(String),
    #[error("{kind} track {ordinal} does not exist (the source has {count})")]
    NoTrack {
        kind: &'static str,
        ordinal: u32,
        count: usize,
    },
    #[error("subtitle track {0} is {1}, which Tesseract cannot read; copy it or leave it out")]
    NoOcr(u32, String),
    #[error("subtitle track {0} has no language tag, which Tesseract needs")]
    NoLanguage(u32),
}

const INTERLACED: &[&str] = &["tt", "bb", "tb", "bt"];

pub fn is_interlaced(field_order: Option<&str>) -> bool {
    field_order.is_some_and(|order| INTERLACED.contains(&order))
}

/// The English name of a language tag, or the tag itself.
fn language_name(code: &str) -> &str {
    match code {
        "eng" | "en" => "English",
        "spa" | "es" => "Spanish",
        "fre" | "fra" | "fr" => "French",
        "ger" | "deu" | "de" => "German",
        "ita" | "it" => "Italian",
        "jpn" | "ja" => "Japanese",
        "por" | "pt" => "Portuguese",
        "vie" | "vi" => "Vietnamese",
        other => other,
    }
}

fn audio_label(track: &Stream, channels: u32) -> AudioLabel {
    let title = track.title().unwrap_or_default();
    let comment = track.disposition("comment") || title.to_ascii_lowercase().contains("commentary");
    let title = if comment {
        // The disc's title ends with the codec that this track no longer has.
        match title.split(" (Dolby Digital").next().unwrap_or_default() {
            "" => "Commentary".to_string(),
            title => title.to_string(),
        }
    } else {
        let layout = channels_label(channels);
        match track.language() {
            Some(language) => format!("{} {layout}", language_name(language)),
            None => layout,
        }
    };
    AudioLabel {
        language: track.language().map(str::to_string),
        title,
        comment,
    }
}

fn ocr_label(title: Option<&str>, language: &str) -> String {
    let name = language_name(language);
    let title = match title.filter(|t| !t.is_empty()) {
        None => name.to_string(),
        Some(t) if t.eq_ignore_ascii_case("sdh") => format!("{name} SDH"),
        Some(t) => t.to_string(),
    };
    format!("{title} (Tesseract OCR)")
}

fn pick<'a>(
    streams: &[&'a Stream],
    wanted: &Option<Vec<u32>>,
    kind: &'static str,
) -> Result<Vec<(u32, &'a Stream)>, Refusal> {
    match wanted {
        None => Ok(streams
            .iter()
            .enumerate()
            .map(|(i, s)| (i as u32, *s))
            .collect()),
        Some(list) => list
            .iter()
            .map(|&i| {
                streams
                    .get(i as usize)
                    .map(|s| (i, *s))
                    .ok_or(Refusal::NoTrack {
                        kind,
                        ordinal: i,
                        count: streams.len(),
                    })
            })
            .collect(),
    }
}

/// Whether FFmpeg would convert frames without colour tags, as Y4M's are, to give the output these:
/// it reads them as limited range and BT.601.
fn converted(color_args: &[String]) -> bool {
    color_args.chunks(2).any(|pair| match pair {
        [flag, value] if flag == "-color_range" => value != "tv",
        [flag, value] if flag == "-colorspace" => {
            !matches!(value.as_str(), "smpte170m" | "bt470bg")
        }
        _ => false,
    })
}

fn known(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .filter(|v| !matches!(*v, "unknown" | "unspecified" | "reserved" | ""))
}

/// Whether Roboto has the letters of a language, by its ISO 639 code: it has Latin, Greek and
/// Cyrillic ones.
fn roboto_writes(language: Option<&str>) -> bool {
    const OTHERS: &[&str] = &[
        "am", "amh", "ar", "ara", "arm", "hye", "hy", "bn", "ben", "bur", "mya", "my", "chi",
        "zho", "zh", "fa", "fas", "per", "geo", "kat", "ka", "gu", "guj", "he", "heb", "hi", "hin",
        "ja", "jpn", "km", "khm", "kn", "kan", "ko", "kor", "lo", "lao", "mal", "ml", "mar", "mr",
        "nep", "ne", "pa", "pan", "sin", "si", "ta", "tam", "te", "tel", "th", "tha", "tib", "bod",
        "bo", "ur", "urd", "yid", "yi",
    ];
    language.is_none_or(|code| {
        let code = code
            .split('-')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        !OTHERS.contains(&code.as_str())
    })
}

/// `packets` is the video stream's packet count from `ffprobe -count_packets`.
pub fn decide(probe: &Probe, packets: u64, settings: &Settings) -> Result<Decision, Refusal> {
    let videos: Vec<&Stream> = probe
        .of("video")
        .into_iter()
        .filter(|s| !s.disposition("attached_pic"))
        .collect();
    let [video] = videos[..] else {
        return Err(Refusal::VideoStreams(videos.len()));
    };
    let order = video
        .field_order
        .clone()
        .unwrap_or_else(|| "unknown".into());
    let interlaced = is_interlaced(Some(&order));
    let qtgmc = match settings.video.deinterlace {
        Deinterlace::Auto => interlaced,
        Deinterlace::Qtgmc => true,
        Deinterlace::None => false,
    };
    if qtgmc && !interlaced {
        return Err(Refusal::FieldOrder(order));
    }
    if !qtgmc && !matches!(order.as_str(), "progressive" | "unknown") {
        return Err(Refusal::Interlaced(order));
    }
    let source_format = video.pix_fmt.clone().unwrap_or_default();
    if !qtgmc && !matches!(source_format.as_str(), "yuv420p" | "yuv420p10le") {
        return Err(Refusal::PixelFormat(source_format));
    }
    let pix_fmt = match settings.video.pixel_format {
        Some(format) => format.name().to_string(),
        None if qtgmc => "yuv420p10le".to_string(),
        None => source_format,
    };
    let keep = settings.video.dolby_vision == DolbyVision::Keep && !qtgmc;
    let (hdr, dovi, dropped) = hdr(probe, video, keep)?;
    if let Some(h) = &hdr
        && pix_fmt != "yuv420p10le"
    {
        return Err(Refusal::HdrDepth(h.transfer.clone(), pix_fmt));
    }
    let start = video.start_time.clone().unwrap_or_else(|| "0".into());
    if start.parse::<f64>().map_or(true, |s| s.abs() > 0.005) {
        return Err(Refusal::Start(start));
    }
    let source_rate = video
        .avg_frame_rate
        .as_deref()
        .and_then(Rate::parse)
        .ok_or(Refusal::NoRate)?;
    if packets == 0 {
        return Err(Refusal::NoFrames);
    }
    let (rate, frames) = if qtgmc {
        (source_rate.doubled(), packets * 2)
    } else {
        (source_rate, packets)
    };

    let mut color_args = Vec::new();
    for (value, flag) in [
        (&video.color_range, "-color_range"),
        (&video.color_space, "-colorspace"),
        (&video.color_primaries, "-color_primaries"),
        (&video.color_transfer, "-color_trc"),
    ] {
        if let Some(v) = known(value) {
            color_args.extend([flag.to_string(), v.to_string()]);
        }
    }

    let clean = settings.track_names == TrackNames::Clean;
    let audio = match settings.audio.mode {
        AudioMode::None => Vec::new(),
        mode => pick(&probe.of("audio"), &settings.audio.tracks, "audio")?
            .into_iter()
            .map(|(ordinal, s)| {
                let channels = s.channels.unwrap_or(2);
                let action = match mode {
                    AudioMode::Copy => AudioAction::Copy,
                    _ => AudioAction::Opus {
                        kbps: match channels {
                            1 => settings.audio.mono_kbps,
                            2 => settings.audio.stereo_kbps,
                            _ => settings.audio.surround_kbps,
                        },
                        remix_51: matches!(s.channel_layout.as_deref(), Some("5.1" | "5.1(side)")),
                    },
                };
                AudioTrack {
                    ordinal,
                    codec: s.codec_name.clone().unwrap_or_default(),
                    channels,
                    label: clean.then(|| audio_label(s, channels)),
                    action,
                }
            })
            .collect(),
    };

    let subtitles = match settings.subtitles.mode {
        SubtitleMode::None => Vec::new(),
        mode => {
            let text = |s: &Stream| {
                s.codec_name
                    .as_deref()
                    .is_some_and(|codec| TEXT_SUBTITLES.contains(&codec))
            };
            let mut tracks = pick(
                &probe.of("subtitle"),
                &settings.subtitles.tracks,
                "subtitle",
            )?;
            if settings.subtitles.prefer_text && tracks.iter().any(|(_, s)| text(s)) {
                tracks.retain(|(_, s)| text(s));
            }
            tracks
                .into_iter()
                .map(|(ordinal, s)| {
                    let codec = s.codec_name.clone().unwrap_or_default();
                    let action = if mode == SubtitleMode::Copy || text(s) {
                        SubAction::Copy
                    } else if codec != "hdmv_pgs_subtitle" {
                        return Err(Refusal::NoOcr(ordinal, codec));
                    } else {
                        let language = s
                            .language()
                            .filter(|l| {
                                (2..=3).contains(&l.len())
                                    && l.bytes().all(|b| b.is_ascii_alphabetic())
                            })
                            .ok_or(Refusal::NoLanguage(ordinal))?;
                        SubAction::Ocr {
                            language: language.to_string(),
                        }
                    };
                    let sdh = clean
                        && s.title()
                            .is_some_and(|t| t.to_ascii_lowercase().contains("sdh"));
                    let dispositions = ["forced", "default", "hearing_impaired"]
                        .into_iter()
                        .filter(|d| s.disposition(d) || (sdh && *d == "hearing_impaired"))
                        .collect::<Vec<_>>()
                        .join("+");
                    let label = match &action {
                        SubAction::Ocr { language } if clean => {
                            Some(ocr_label(s.title(), language))
                        }
                        _ => None,
                    };
                    let is_text = matches!(action, SubAction::Ocr { .. }) || text(s);
                    let look = (settings.subtitles.style == SubtitleStyle::Roboto
                        && is_text
                        && codec != "ass"
                        && codec != "ssa"
                        && roboto_writes(s.language()))
                    .then(|| sub_look(s));
                    Ok(SubTrack {
                        ordinal,
                        codec,
                        title: s.title().map(str::to_string),
                        dispositions,
                        label,
                        look,
                        corrections: Vec::new(),
                        action,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };

    let step = match settings.video.schedule {
        Schedule::Files => frames,
        Schedule::Chunks => rate.frames_in(u32::from(settings.video.chunk_seconds)),
    };
    let chunks = (0..frames)
        .step_by(step as usize)
        .enumerate()
        .map(|(i, start)| Chunk {
            index: i as u32,
            start,
            count: step.min(frames - start),
        })
        .collect();

    Ok(Decision {
        video_index: video.index,
        field_order: order,
        qtgmc,
        assume_rate: false,
        rate,
        frames,
        pix_fmt,
        width: video.width.unwrap_or(0),
        height: video.height.unwrap_or(0),
        crop: None,
        script: None,
        tag_frames: hdr.is_none() && converted(&color_args),
        color_args,
        hdr,
        dovi,
        dropped,
        audio,
        subtitles,
        chunks,
    })
}

/// What a track that is made anew takes over from the source's.
pub fn sub_look(stream: &Stream) -> SubLook {
    SubLook {
        language: stream.language().map(str::to_owned),
        flags: stream
            .disposition
            .iter()
            .filter(|(_, on)| **on != 0)
            .map(|(flag, _)| flag.as_str())
            .collect::<Vec<_>>()
            .join("+"),
    }
}

/// What the output keeps of HDR and of Dolby Vision, and the names of what it drops.
type Kept = (Option<Hdr>, Option<Dovi>, Vec<String>);

/// The HDR the output keeps, its Dolby Vision, and the dynamic metadata it drops. The frame source
/// (BestSource through `vspipe`) passes pictures only: the base layer is encoded, as HDR10, HLG or
/// SDR. Dolby Vision RPUs go around the encoder to the mux, if `keep`; HDR10+ records are lost.
fn hdr(probe: &Probe, video: &Stream, keep: bool) -> Result<Kept, Refusal> {
    let mut dropped = Vec::new();
    let mut dovi = None;
    let transfer =
        known(&video.color_transfer).filter(|t| matches!(*t, "smpte2084" | "arib-std-b67"));
    if let Some(dv) = video.side_data(SideData::DOVI_CONFIG) {
        let profile = dv.int("dv_profile").unwrap_or(-1);
        let compat = dv.int("dv_bl_signal_compatibility_id").unwrap_or(0);
        let name = format!("profile {profile}.{compat}");
        // 1 and 6: HDR10; 2: SDR; 4: HLG. 0 (profile 5): IPT, which looks wrong undecoded.
        if !matches!(compat, 1 | 2 | 4 | 6) {
            return Err(Refusal::DolbyVision(name));
        }
        let base = match compat {
            1 | 6 => Some("smpte2084"),
            4 => Some("arib-std-b67"),
            _ => None,
        };
        let usable = video.codec_name.as_deref() == Some("hevc")
            && dv.int("rpu_present_flag") == Some(1)
            && base.is_some()
            && transfer == base;
        dovi = match (profile, compat) {
            (7, 1 | 6) | (8, 1 | 4) if keep && usable => Some(Dovi {
                profile: profile as u8,
                compat: compat as u8,
            }),
            _ => None,
        };
        let layer = dv.int("el_present_flag") == Some(1);
        let what = match (dovi.is_some(), layer) {
            (true, false) => None,
            (true, true) => Some("enhancement layer"),
            (false, true) => Some("RPU and enhancement layer"),
            (false, false) => Some("RPU"),
        };
        dropped.extend(what.map(|what| format!("Dolby Vision {name} {what}")));
    } else if probe.frame_side_data(SideData::DOVI_RPU).is_some()
        || probe.frame_side_data(SideData::DOVI).is_some()
    {
        dropped.push("Dolby Vision RPU".into());
    }
    if probe.frame_side_data(SideData::HDR10_PLUS).is_some() {
        dropped.push("HDR10+ dynamic metadata".into());
    }
    let Some(transfer) = transfer else {
        return Ok((None, None, dropped));
    };
    // Matroska's own record first, then the first pictures' SEI.
    let record = |kind| {
        video
            .side_data(kind)
            .or_else(|| probe.frame_side_data(kind))
    };
    let hdr = Hdr {
        transfer: transfer.to_string(),
        mastering: record(SideData::MASTERING).and_then(Hdr::read_mastering),
        light: record(SideData::LIGHT).and_then(Hdr::read_light),
    };
    Ok((Some(hdr), dovi, dropped))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::settings::Subtitles;

    /// The shape of an episode of a documentary: 1080i AVC, DTS-HD 5.1, two PGS tracks.
    pub(crate) fn interlaced() -> Probe {
        Probe::parse(
            br#"{"streams":[
 {"index":0,"codec_type":"video","codec_name":"h264","avg_frame_rate":"30000/1001","field_order":"tt",
  "pix_fmt":"yuv420p","width":1920,"height":1080,"start_time":"0.000000","color_range":"tv",
  "color_space":"bt709","color_primaries":"bt709","color_transfer":"bt709"},
 {"index":1,"codec_type":"audio","codec_name":"dts","channels":6,"channel_layout":"5.1(side)","tags":{"language":"eng"}},
 {"index":2,"codec_type":"audio","codec_name":"ac3","channels":2,"tags":{"language":"eng"}},
 {"index":3,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"eng","title":"SDH"},"disposition":{"hearing_impaired":1}},
 {"index":4,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"spa"}}
],"chapters":[]}"#,
        )
        .unwrap()
    }

    fn text_subtitles() -> Settings {
        let mut s = Settings::default();
        s.audio.tracks = Some(vec![0]);
        s.subtitles = Subtitles {
            mode: SubtitleMode::Tesseract,
            ..Subtitles::default()
        };
        s
    }

    #[test]
    fn an_interlaced_episode_gets_qtgmc_and_100_second_chunks() {
        let d = decide(&interlaced(), 156_048, &text_subtitles()).unwrap();
        assert!(d.qtgmc);
        assert_eq!(
            d.rate,
            Rate {
                num: 60000,
                den: 1001
            }
        );
        assert_eq!(d.frames, 312_096);
        assert_eq!(d.pix_fmt, "yuv420p10le");
        assert_eq!(d.chunks.len(), 53);
        assert_eq!(
            d.chunks[14],
            Chunk {
                index: 14,
                start: 83_916,
                count: 5994
            }
        );
        let last = d.chunks.last().unwrap();
        assert_eq!(last.start + last.count, d.frames);
        assert_eq!(d.color_args[..2], ["-color_range", "tv"]);
        assert_eq!(
            d.audio,
            vec![AudioTrack {
                ordinal: 0,
                codec: "dts".into(),
                channels: 6,
                label: None,
                action: AudioAction::Opus {
                    kbps: 512,
                    remix_51: true
                }
            }]
        );
        assert_eq!(d.subtitles.len(), 2);
        assert_eq!(d.subtitles[0].dispositions, "hearing_impaired");
        assert_eq!(
            d.subtitles[1].action,
            SubAction::Ocr {
                language: "spa".into()
            }
        );
    }

    /// A drama: text subtitles win over bitmap ones, and the disc's codec names go.
    #[test]
    fn clean_names_and_text_subtitles_as_the_house_runner() {
        let drama = |subtitles: &str| {
            Probe::parse(
                format!(
                    r#"{{"streams":[
 {{"index":0,"codec_type":"video","codec_name":"vc1","avg_frame_rate":"24000/1001","field_order":"progressive","pix_fmt":"yuv420p"}},
 {{"index":1,"codec_type":"audio","codec_name":"dts","channels":6,"channel_layout":"5.1(side)",
   "tags":{{"language":"eng","title":"DTS-HD Master Audio / 5.1 / 48 kHz"}},"disposition":{{"default":1}}}},
 {{"index":2,"codec_type":"audio","codec_name":"ac3","channels":2,
   "tags":{{"language":"eng","title":"Commentary with the writers (Dolby Digital 2.0)"}}}},
 {subtitles}]}}"#
                )
                .as_bytes(),
            )
            .unwrap()
        };
        let mut s = text_subtitles();
        s.audio.tracks = None;
        s.track_names = TrackNames::Clean;
        s.subtitles.prefer_text = true;
        s.video.pixel_format = Some(crate::settings::PixelFormat::Yuv420p10le);
        let pgs = r#"{"index":3,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"eng","title":"SDH"}},
 {"index":4,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"spa"}}"#;
        let d = decide(&drama(pgs), 1000, &s).unwrap();
        assert_eq!((d.pix_fmt.as_str(), d.qtgmc), ("yuv420p10le", false));
        let names: Vec<_> = d
            .audio
            .iter()
            .map(|a| {
                a.label
                    .as_ref()
                    .map(|l| (l.title.as_str(), l.comment))
                    .unwrap()
            })
            .collect();
        assert_eq!(
            names,
            [
                ("English 5.1", false),
                ("Commentary with the writers", true)
            ]
        );
        let subs: Vec<_> = d
            .subtitles
            .iter()
            .map(|t| (t.label.as_deref().unwrap(), t.dispositions.as_str()))
            .collect();
        assert_eq!(
            subs,
            [
                ("English SDH (Tesseract OCR)", "hearing_impaired"),
                ("Spanish (Tesseract OCR)", "")
            ]
        );
        let mixed = format!(
            r#"{pgs},{{"index":5,"codec_type":"subtitle","codec_name":"subrip","tags":{{"language":"ara"}}}}"#
        );
        let d = decide(&drama(&mixed), 1000, &s).unwrap();
        assert_eq!(d.subtitles.len(), 1);
        assert_eq!(
            (d.subtitles[0].ordinal, &d.subtitles[0].action),
            (2, &SubAction::Copy)
        );
    }

    #[test]
    fn refusals_say_why() {
        let mut p = interlaced();
        p.streams[0].field_order = Some("progressive".into());
        let mut s = text_subtitles();
        s.video.deinterlace = Deinterlace::Qtgmc;
        assert!(matches!(decide(&p, 10, &s), Err(Refusal::FieldOrder(_))));
        let mut s = text_subtitles();
        s.video.deinterlace = Deinterlace::None;
        assert!(matches!(
            decide(&interlaced(), 10, &s),
            Err(Refusal::Interlaced(_))
        ));
        let mut p = interlaced();
        p.streams[0].color_transfer = Some("smpte2084".into());
        let mut s = text_subtitles();
        s.video.deinterlace = Deinterlace::None;
        p.streams[0].field_order = Some("progressive".into());
        assert_eq!(
            decide(&p, 10, &s).unwrap_err().to_string(),
            "HDR (smpte2084) needs 10-bit output, not yuv420p"
        );
        let mut p = interlaced();
        p.streams[4].tags.clear();
        assert_eq!(
            decide(&p, 10, &text_subtitles()),
            Err(Refusal::NoLanguage(1))
        );
        let mut s = text_subtitles();
        s.audio.tracks = Some(vec![5]);
        assert!(
            decide(&interlaced(), 10, &s)
                .unwrap_err()
                .to_string()
                .contains("audio track 5 does not exist")
        );
        let mut p = interlaced();
        p.streams[0].start_time = Some("1.5".into());
        assert!(matches!(
            decide(&p, 10, &text_subtitles()),
            Err(Refusal::Start(_))
        ));
    }

    /// A UHD remux: HEVC with Dolby Vision 7.6 and an HDR10 base layer, whose
    /// mastering display and light levels are in its pictures only.
    fn dolby_vision(config: &str) -> Probe {
        Probe::parse(
            format!(
                r#"{{"streams":[
 {{"index":0,"codec_type":"video","codec_name":"hevc","avg_frame_rate":"24000/1001","field_order":"progressive",
  "pix_fmt":"yuv420p10le","width":3840,"height":2160,"start_time":"0.000000","color_range":"tv",
  "color_space":"bt2020nc","color_primaries":"bt2020","color_transfer":"smpte2084",
  "side_data_list":[{config}]}},
 {{"index":1,"codec_type":"audio","codec_name":"dts","channels":6,"tags":{{"language":"eng"}}}}],
 "frames":[{{"side_data_list":[
  {{"side_data_type":"Mastering display metadata","red_x":"34000/50000","red_y":"16000/50000",
   "green_x":"13250/50000","green_y":"34500/50000","blue_x":"7500/50000","blue_y":"3000/50000",
   "white_point_x":"15635/50000","white_point_y":"16450/50000",
   "min_luminance":"1/10000","max_luminance":"10000000/10000"}},
  {{"side_data_type":"Content light level metadata","max_content":756,"max_average":97}},
  {{"side_data_type":"Dolby Vision RPU Data"}}]}}]}}"#
            )
            .as_bytes(),
        )
        .unwrap()
    }

    const PROFILE_7: &str = r#"{"side_data_type":"DOVI configuration record","dv_profile":7,
        "rpu_present_flag":1,"el_present_flag":1,"bl_present_flag":1,"dv_bl_signal_compatibility_id":6}"#;

    /// FFmpeg's guess for frames without tags is limited BT.601: only other colours need theirs on
    /// the frames, and all other files keep the chunks they have.
    #[test]
    fn frames_are_tagged_when_their_colours_would_change() {
        let decided = |range: &str, matrix: &str| {
            let mut probe = interlaced();
            let video = probe
                .streams
                .iter_mut()
                .find(|s| s.codec_type == "video")
                .unwrap();
            video.color_range = Some(range.into());
            video.color_space = Some(matrix.into());
            decide(&probe, 156_048, &text_subtitles())
                .unwrap()
                .tag_frames
        };
        for (range, matrix, tagged) in [
            ("tv", "bt709", true),
            ("unknown", "bt709", true),
            ("tv", "bt2020nc", true),
            ("tv", "smpte240m", true),
            ("pc", "unknown", true),
            ("pc", "smpte170m", true),
            ("tv", "unknown", false),
            ("tv", "smpte170m", false),
            ("tv", "bt470bg", false),
            ("unknown", "unknown", false),
        ] {
            assert_eq!(decided(range, matrix), tagged, "{range} {matrix}");
        }
    }

    #[test]
    fn hdr10_and_dolby_vision_keep_their_metadata() {
        let mut s = Settings::default();
        s.subtitles.mode = SubtitleMode::None;
        let d = decide(&dolby_vision(PROFILE_7), 1000, &s).unwrap();
        let hdr = d.hdr.as_ref().unwrap();
        assert_eq!((hdr.name(), d.pix_fmt.as_str()), ("HDR10", "yuv420p10le"));
        assert_eq!(
            hdr.mastering_display().unwrap(),
            "G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)"
        );
        assert_eq!(hdr.content_light().unwrap(), "756,97");
        let dovi = d.dovi.unwrap();
        assert_eq!(
            (dovi.profile, dovi.compat, dovi.made()),
            (7, 6, "10.1".into())
        );
        assert_eq!(d.dropped, ["Dolby Vision profile 7.6 enhancement layer"]);
        assert_eq!(
            d.color_args,
            [
                "-color_range",
                "tv",
                "-colorspace",
                "bt2020nc",
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084"
            ]
        );

        // Profile 5 has no base layer a player could show without the RPU.
        let p5 = PROFILE_7
            .replace("\"dv_profile\":7", "\"dv_profile\":5")
            .replace(
                "\"dv_bl_signal_compatibility_id\":6",
                "\"dv_bl_signal_compatibility_id\":0",
            );
        assert_eq!(
            decide(&dolby_vision(&p5), 1000, &s),
            Err(Refusal::DolbyVision("profile 5.0".into()))
        );

        // HDR stays 10-bit.
        let mut eight = s.clone();
        eight.video.pixel_format = Some(crate::settings::PixelFormat::Yuv420p);
        assert!(matches!(
            decide(&dolby_vision(PROFILE_7), 1000, &eight),
            Err(Refusal::HdrDepth(..))
        ));
    }

    #[test]
    fn dolby_vision_is_kept_where_it_can_be() {
        let of = |profile: u8, compat: u8, change: &dyn Fn(&mut Probe, &mut Settings)| {
            let config = PROFILE_7
                .replace("_profile\":7", &format!("_profile\":{profile}"))
                .replace("_id\":6", &format!("_id\":{compat}"))
                .replace("el_present_flag\":1", "el_present_flag\":0");
            let mut probe = dolby_vision(&config);
            let mut settings = Settings::default();
            change(&mut probe, &mut settings);
            let d = decide(&probe, 1000, &settings).unwrap();
            (d.dovi.map(|dovi| dovi.made()), d.dropped)
        };
        let hlg = |p: &mut Probe| p.streams[0].color_transfer = Some("arib-std-b67".into());
        assert_eq!(of(8, 1, &|_, _| {}), (Some("10.1".into()), vec![]));
        assert_eq!(of(8, 4, &|p, _| hlg(p)), (Some("10.4".into()), vec![]));
        let lost = |name: &str| (None, vec![format!("Dolby Vision profile {name} RPU")]);
        let drop = |_: &mut Probe, s: &mut Settings| s.video.dolby_vision = DolbyVision::Drop;
        assert_eq!(of(8, 1, &drop), lost("8.1"));
        // A base layer that is not what the record says, an SDR one, and another codec.
        assert_eq!(of(8, 1, &|p, _| hlg(p)), lost("8.1"));
        assert_eq!(of(8, 2, &|_, _| {}), lost("8.2"));
        let av1 = |p: &mut Probe, _: &mut Settings| p.streams[0].codec_name = Some("av1".into());
        assert_eq!(of(10, 1, &av1), lost("10.1"));
        // QTGMC makes two frames of one.
        let fields = |p: &mut Probe, _: &mut Settings| p.streams[0].field_order = Some("tt".into());
        assert_eq!(of(8, 1, &fields), lost("8.1"));
    }

    #[test]
    fn a_result_needs_its_dolby_vision_record() {
        let dovi = Dovi {
            profile: 7,
            compat: 6,
        };
        let record = |text: &str| -> SideData { serde_json::from_str(text).unwrap() };
        let good = PROFILE_7
            .replace("_profile\":7", "_profile\":10")
            .replace("_id\":6", "_id\":1")
            .replace("el_present_flag\":1", "el_present_flag\":0");
        assert_eq!(dovi.check(Some(&record(&good))), None);
        assert!(
            dovi.check(Some(&record(PROFILE_7)))
                .unwrap()
                .contains("not profile 10.1")
        );
        assert!(dovi.check(None).is_some());
    }

    #[test]
    fn hlg_and_unknown_light_levels() {
        let mut p = dolby_vision(PROFILE_7);
        p.streams[0].side_data_list.clear();
        p.streams[0].color_transfer = Some("arib-std-b67".into());
        p.frames[0]
            .side_data_list
            .retain(|d| d.side_data_type == SideData::LIGHT);
        p.frames[0].side_data_list[0].fields.extend([
            ("max_content".into(), 0.into()),
            ("max_average".into(), 0.into()),
        ]);
        p.frames.push(crate::probe::Frame {
            side_data_list: vec![SideData {
                side_data_type: SideData::HDR10_PLUS.into(),
                ..SideData::default()
            }],
        });
        let d = decide(&p, 1000, &Settings::default()).unwrap();
        let hdr = d.hdr.unwrap();
        assert_eq!((hdr.name(), hdr.mastering, hdr.light), ("HLG", None, None));
        assert_eq!(d.dropped, ["HDR10+ dynamic metadata"]);
        // SDR has no HDR record.
        assert_eq!(
            decide(&interlaced(), 10, &text_subtitles()).unwrap().hdr,
            None
        );
    }

    #[test]
    fn results_are_checked_to_the_rounding_of_av1() {
        let d = decide(
            &dolby_vision(PROFILE_7),
            1000,
            &Settings {
                subtitles: Subtitles {
                    mode: SubtitleMode::None,
                    ..Subtitles::default()
                },
                ..Settings::default()
            },
        )
        .unwrap();
        let hdr = d.hdr.unwrap();
        let record = |kind: &str, fields: serde_json::Value| SideData {
            side_data_type: kind.into(),
            fields: serde_json::from_value(fields).unwrap(),
        };
        // As ffprobe reads an SVT-AV1 chunk's metadata OBU.
        let av1 = record(
            SideData::MASTERING,
            serde_json::json!({"red_x":"44564/65536","red_y":"20972/65536","green_x":"17367/65536",
                "green_y":"45220/65536","blue_x":"9830/65536","blue_y":"3932/65536",
                "white_point_x":"20493/65536","white_point_y":"21561/65536",
                "min_luminance":"2/16384","max_luminance":"256000/256"}),
        );
        let light = record(
            SideData::LIGHT,
            serde_json::json!({"max_content":756,"max_average":97}),
        );
        assert!(hdr.check(Some(&av1), Some(&light)).is_empty());
        let mut off = av1.clone();
        off.fields.insert("max_luminance".into(), "4000/1".into());
        let problems = hdr.check(Some(&off), None);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].starts_with("mastering display"));
        assert!(problems[1].starts_with("light levels None"));
    }

    #[test]
    fn files_schedule_is_one_chunk_and_copy_keeps_tracks() {
        let mut s = text_subtitles();
        s.video.schedule = Schedule::Files;
        s.audio.mode = AudioMode::Copy;
        s.audio.tracks = None;
        s.subtitles.mode = SubtitleMode::Copy;
        let d = decide(&interlaced(), 1000, &s).unwrap();
        assert_eq!(
            d.chunks,
            vec![Chunk {
                index: 0,
                start: 0,
                count: 2000
            }]
        );
        assert_eq!(d.audio.len(), 2);
        assert!(d.audio.iter().all(|a| a.action == AudioAction::Copy));
        assert!(!d.needs_ocr());
    }

    #[test]
    fn only_languages_that_roboto_can_write_get_its_look() {
        for code in ["eng", "rus", "gre", "vie", "pt-BR"] {
            assert!(roboto_writes(Some(code)), "{code}");
        }
        for code in ["jpn", "ara", "zh-Hans", "THA"] {
            assert!(!roboto_writes(Some(code)), "{code}");
        }
        assert!(roboto_writes(None));
    }
}
