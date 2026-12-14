//! From a probe and a title's settings to what will be made of the file, or why it cannot be
//! (plan.md G1.3). The rules are legacy `runner.py`'s `plan_episode`, `pick` and `stream_args`.

use serde::{Deserialize, Serialize};

use crate::naming::channels_label;
use crate::probe::{Probe, Stream};
use crate::rate::Rate;
use crate::settings::{AudioMode, Deinterlace, Schedule, Settings, SubtitleMode, TrackNames};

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
    #[serde(flatten)]
    pub action: SubAction,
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
    pub width: u32,
    pub height: u32,
    pub color_args: Vec<String>,
    pub audio: Vec<AudioTrack>,
    pub subtitles: Vec<SubTrack>,
    pub chunks: Vec<Chunk>,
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
    #[error("HDR ({0}) is not supported yet (plan.md G11.1); use legacy `xdis av1`")]
    Hdr(String),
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

fn known(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .filter(|v| !matches!(*v, "unknown" | "unspecified" | "reserved" | ""))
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
    if let Some(t) =
        known(&video.color_transfer).filter(|t| matches!(*t, "smpte2084" | "arib-std-b67"))
    {
        return Err(Refusal::Hdr(t.to_string()));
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
                    Ok(SubTrack {
                        ordinal,
                        codec,
                        title: s.title().map(str::to_string),
                        dispositions,
                        label,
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
        color_args,
        audio,
        subtitles,
        chunks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Subtitles;

    /// The shape of a Vietnam War episode: 1080i AVC, DTS-HD 5.1, two PGS tracks.
    pub(crate) fn vietnam() -> Probe {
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

    fn ken_burns() -> Settings {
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
        let d = decide(&vietnam(), 156_048, &ken_burns()).unwrap();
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

    /// Clean names: text subtitles win over bitmap ones, and the disc's codec names go.
    #[test]
    fn clean_names_and_text_subtitles_as_the_python_runner() {
        let source = |subtitles: &str| {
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
        let mut s = ken_burns();
        s.audio.tracks = None;
        s.track_names = TrackNames::Clean;
        s.subtitles.prefer_text = true;
        s.video.pixel_format = Some(crate::settings::PixelFormat::Yuv420p10le);
        let pgs = r#"{"index":3,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"eng","title":"SDH"}},
 {"index":4,"codec_type":"subtitle","codec_name":"hdmv_pgs_subtitle","tags":{"language":"spa"}}"#;
        let d = decide(&source(pgs), 1000, &s).unwrap();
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
        let d = decide(&source(&mixed), 1000, &s).unwrap();
        assert_eq!(d.subtitles.len(), 1);
        assert_eq!(
            (d.subtitles[0].ordinal, &d.subtitles[0].action),
            (2, &SubAction::Copy)
        );
    }

    #[test]
    fn refusals_say_why() {
        let mut p = vietnam();
        p.streams[0].field_order = Some("progressive".into());
        let mut s = ken_burns();
        s.video.deinterlace = Deinterlace::Qtgmc;
        assert!(matches!(decide(&p, 10, &s), Err(Refusal::FieldOrder(_))));
        let mut s = ken_burns();
        s.video.deinterlace = Deinterlace::None;
        assert!(matches!(
            decide(&vietnam(), 10, &s),
            Err(Refusal::Interlaced(_))
        ));
        let mut p = vietnam();
        p.streams[0].color_transfer = Some("smpte2084".into());
        assert!(matches!(decide(&p, 10, &ken_burns()), Err(Refusal::Hdr(_))));
        let mut p = vietnam();
        p.streams[4].tags.clear();
        assert_eq!(decide(&p, 10, &ken_burns()), Err(Refusal::NoLanguage(1)));
        let mut s = ken_burns();
        s.audio.tracks = Some(vec![5]);
        assert!(
            decide(&vietnam(), 10, &s)
                .unwrap_err()
                .to_string()
                .contains("audio track 5 does not exist")
        );
        let mut p = vietnam();
        p.streams[0].start_time = Some("1.5".into());
        assert!(matches!(
            decide(&p, 10, &ken_burns()),
            Err(Refusal::Start(_))
        ));
    }

    #[test]
    fn files_schedule_is_one_chunk_and_copy_keeps_tracks() {
        let mut s = ken_burns();
        s.video.schedule = Schedule::Files;
        s.audio.mode = AudioMode::Copy;
        s.audio.tracks = None;
        s.subtitles.mode = SubtitleMode::Copy;
        let d = decide(&vietnam(), 1000, &s).unwrap();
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
}
