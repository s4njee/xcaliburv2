//! Resolve source-relative audio rows before building per-output-stream FFmpeg arguments.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{AudioStream, Container, Tools, VideoJob};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum AudioCodec {
    #[default]
    Auto,
    Aac,
    Opus,
    HeAac,
    Ac3,
    Eac3,
    Flac16,
    Flac24,
    Mp3,
    Vorbis,
    Passthrough,
    AutoPassthrough,
}

impl AudioCodec {
    pub const ALL: [Self; 12] = [
        Self::Auto,
        Self::Aac,
        Self::Opus,
        Self::HeAac,
        Self::Ac3,
        Self::Eac3,
        Self::Flac16,
        Self::Flac24,
        Self::Mp3,
        Self::Vorbis,
        Self::Passthrough,
        Self::AutoPassthrough,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automatic",
            Self::Aac => "AAC",
            Self::Opus => "Opus (libopus)",
            Self::HeAac => "HE-AAC",
            Self::Ac3 => "AC3",
            Self::Eac3 => "E-AC3",
            Self::Flac16 => "FLAC 16-bit",
            Self::Flac24 => "FLAC 24-bit",
            Self::Mp3 => "MP3",
            Self::Vorbis => "Vorbis",
            Self::Passthrough => "Passthru",
            Self::AutoPassthrough => "Auto passthru",
        }
    }

    pub fn encoder(self, container: Container) -> Option<&'static str> {
        Some(match self {
            Self::Opus => "libopus",
            Self::Auto if container == Container::WebM => "libopus",
            Self::Auto | Self::Aac => "aac",
            Self::HeAac => "libfdk_aac",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::Flac16 | Self::Flac24 => "flac",
            Self::Mp3 => "libmp3lame",
            Self::Vorbis => "libvorbis",
            Self::Passthrough | Self::AutoPassthrough => return None,
        })
    }

    pub fn accepts(self, container: Container) -> bool {
        match container {
            Container::Mkv => true,
            Container::Mp4 | Container::Mov => {
                !matches!(self, Self::Vorbis | Self::Flac16 | Self::Flac24)
            }
            Container::WebM => matches!(
                self,
                Self::Auto | Self::Opus | Self::Vorbis | Self::Passthrough | Self::AutoPassthrough
            ),
        }
    }

    pub fn has_bitrate(self) -> bool {
        !matches!(self, Self::Passthrough | Self::Flac16 | Self::Flac24)
    }

    pub(crate) fn rate_supported(self, rate: u32, container: Container) -> bool {
        match self.encoder(container) {
            Some("libopus") => matches!(rate, 8000 | 12000 | 16000 | 24000 | 48000),
            Some("ac3" | "eac3") => matches!(rate, 32000 | 44100 | 48000),
            Some("libmp3lame") => {
                matches!(rate, 8000 | 12000 | 16000 | 24000 | 32000 | 44100 | 48000)
            }
            Some("libfdk_aac") => matches!(rate, 16000 | 24000 | 32000 | 44100 | 48000),
            Some(_) | None => SAMPLE_RATES.contains(&rate),
        }
    }

    pub fn max_bitrate(self, container: Container) -> u16 {
        match self.encoder(container) {
            Some("libopus") => 512,
            Some("libmp3lame") => 320,
            Some("ac3") => 640,
            Some("eac3") => 1024,
            Some("libfdk_aac") => 256,
            _ => 1024,
        }
    }
}

pub const SAMPLE_RATES: [u32; 9] = [
    8000, 12000, 16000, 24000, 32000, 44100, 48000, 96000, 192000,
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Mixdown {
    #[default]
    Source,
    Mono,
    Stereo,
    Dolby,
    DolbyProLogic,
    Surround51,
}

impl Mixdown {
    pub const ALL: [Self; 6] = [
        Self::Source,
        Self::Mono,
        Self::Stereo,
        Self::Dolby,
        Self::DolbyProLogic,
        Self::Surround51,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Source => "Same as source",
            Self::Mono => "Mono",
            Self::Stereo => "Stereo",
            Self::Dolby => "Dolby Surround",
            Self::DolbyProLogic => "Dolby Pro Logic II",
            Self::Surround51 => "5.1 channels",
        }
    }

    pub(crate) fn channels(self, original: Option<u32>) -> Option<u32> {
        match self {
            Self::Source => original,
            Self::Mono => Some(1),
            Self::Stereo | Self::Dolby | Self::DolbyProLogic => Some(2),
            Self::Surround51 => Some(6),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioTrack {
    /// Zero-based ordinal among input audio streams, independent of video or subtitle indices.
    pub source: usize,
    pub codec: AudioCodec,
    pub bitrate: Option<u16>,
    pub mixdown: Mixdown,
    pub sample_rate: Option<u32>,
    pub gain_db: i8,
    /// Compressor ratio measured in tenths (15 is 1.5:1), with zero disabling it.
    pub drc: u8,
}

/// Source-relative audio recipes used by built-in video presets. An edited list
/// of explicit tracks always takes precedence over the recipe.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum PresetAudio {
    #[default]
    Default,
    FirstStereo,
    StereoAndSurround,
}

impl PresetAudio {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

/// Source-independent rows, expanded against each clip rather than saving
/// stream numbers from the clip open when a preset was imported.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AudioTemplate {
    pub all_sources: bool,
    pub secondary_first_only: bool,
    pub rows: Vec<TemplateTrack>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TemplateTrack {
    pub track: AudioTrack,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_codec: Option<CopyAudio>,
}

impl AudioTemplate {
    fn resolve(
        &self,
        streams: &[AudioStream],
        container: Container,
        passthrough: &AudioPassthrough,
    ) -> Vec<AudioTrack> {
        let sources = if self.all_sources {
            streams.len()
        } else {
            streams.len().min(1)
        };
        streams
            .iter()
            .take(sources)
            .enumerate()
            .flat_map(|(source, input)| {
                let limit = if source > 0 && self.secondary_first_only {
                    1
                } else {
                    self.rows.len()
                };
                self.rows.iter().take(limit).map(move |row| {
                    let mut track = row.track.clone();
                    track.source = source;
                    let can_copy = input.codec.as_deref().is_some_and(|codec| {
                        supports_audio_copy(container, codec)
                            && if let Some(specific) = row.copy_codec {
                                specific.ffprobe() == codec
                            } else {
                                track.codec == AudioCodec::AutoPassthrough
                                    && passthrough
                                        .allowed
                                        .iter()
                                        .any(|allowed| allowed.ffprobe() == codec)
                            }
                    });
                    if can_copy {
                        track = AudioTrack {
                            source,
                            codec: AudioCodec::Passthrough,
                            ..AudioTrack::default()
                        };
                    } else if track.codec == AudioCodec::AutoPassthrough {
                        track.codec = passthrough.fallback;
                    }
                    track
                })
            })
            .take(65)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CopyAudio {
    Aac,
    Ac3,
    Eac3,
    Dts,
    TrueHd,
    Flac,
    Opus,
}

impl CopyAudio {
    pub const ALL: [Self; 7] = [
        Self::Aac,
        Self::Ac3,
        Self::Eac3,
        Self::Dts,
        Self::TrueHd,
        Self::Flac,
        Self::Opus,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Aac => "AAC",
            Self::Ac3 => "AC3",
            Self::Eac3 => "E-AC3",
            Self::Dts => "DTS",
            Self::TrueHd => "TrueHD",
            Self::Flac => "FLAC",
            Self::Opus => "Opus",
        }
    }
    fn ffprobe(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::Dts => "dts",
            Self::TrueHd => "truehd",
            Self::Flac => "flac",
            Self::Opus => "opus",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioPassthrough {
    pub allowed: Vec<CopyAudio>,
    pub fallback: AudioCodec,
}

impl Default for AudioPassthrough {
    fn default() -> Self {
        Self {
            allowed: vec![
                CopyAudio::Aac,
                CopyAudio::Ac3,
                CopyAudio::Eac3,
                CopyAudio::Flac,
                CopyAudio::Opus,
            ],
            fallback: AudioCodec::Auto,
        }
    }
}

pub fn supports_audio_copy(container: Container, codec: &str) -> bool {
    match container {
        Container::Mp4 => matches!(codec, "aac" | "opus" | "mp3" | "ac3" | "eac3" | "alac"),
        Container::Mov => matches!(
            codec,
            "aac" | "mp3" | "ac3" | "eac3" | "alac" | "pcm_s16le" | "pcm_s24le" | "pcm_f32le"
        ),
        Container::Mkv => {
            CopyAudio::ALL.iter().any(|c| c.ffprobe() == codec)
                || matches!(codec, "mp3" | "vorbis" | "alac" | "pcm_s16le" | "pcm_s24le")
        }
        Container::WebM => matches!(codec, "opus" | "vorbis"),
    }
}

#[derive(Debug)]
pub(crate) struct PlannedTrack {
    pub settings: AudioTrack,
    pub encoder: &'static str,
    pub multichannel_opus: bool,
    pub language: Option<String>,
    pub estimated_kbps: u32,
}

/// Retain the historical "all audio tracks share these settings" behaviour for old presets.
/// Explicit rows can reorder, omit or duplicate source tracks.
impl VideoJob {
    pub fn selected_audio(&self, streams: &[AudioStream]) -> Vec<AudioTrack> {
        if !self.audio {
            return Vec::new();
        }
        self.audio_tracks.clone().unwrap_or_else(|| {
            if let Some(template) = &self.audio_template {
                return template.resolve(streams, self.container, &self.audio_passthrough);
            }
            let default = |source| AudioTrack {
                source,
                codec: self.audio_codec,
                bitrate: self.audio_kbps,
                ..AudioTrack::default()
            };
            match self.preset_audio {
                PresetAudio::Default => (0..streams.len()).map(default).collect(),
                _ if streams.is_empty() => Vec::new(),
                PresetAudio::FirstStereo => vec![AudioTrack {
                    mixdown: Mixdown::Stereo,
                    ..default(0)
                }],
                PresetAudio::StereoAndSurround => {
                    let mut tracks = Vec::new();
                    for (source, stream) in streams.iter().enumerate() {
                        tracks.push(AudioTrack {
                            mixdown: Mixdown::Stereo,
                            ..default(source)
                        });
                        if stream.channels.is_some_and(|channels| channels >= 6) {
                            tracks.push(AudioTrack {
                                source,
                                codec: AudioCodec::Ac3,
                                bitrate: Some(448),
                                mixdown: Mixdown::Surround51,
                                ..AudioTrack::default()
                            });
                        }
                    }
                    tracks
                }
            }
        })
    }

    pub fn validate_audio(&self, tools: &Tools, streams: &[AudioStream]) -> Result<()> {
        self.audio_plan(tools, streams).map(|_| ())
    }

    pub(crate) fn audio_plan(
        &self,
        tools: &Tools,
        streams: &[AudioStream],
    ) -> Result<Vec<PlannedTrack>> {
        let tracks = self.selected_audio(streams);
        ensure!(
            tracks.len() <= 64,
            "At most 64 output audio tracks are supported"
        );
        tracks
            .into_iter()
            .enumerate()
            .map(|(i, track)| {
                self.plan_track(track, tools, streams)
                    .with_context(|| format!("Audio track {}", i + 1))
            })
            .collect()
    }

    fn plan_track(
        &self,
        mut track: AudioTrack,
        tools: &Tools,
        streams: &[AudioStream],
    ) -> Result<PlannedTrack> {
        let input = streams
            .get(track.source)
            .context("The selected source track does not exist")?;
        let source_codec = input.codec.as_deref().unwrap_or_default();
        let can_copy = supports_audio_copy(self.container, source_codec);
        let edits = track.bitrate.is_some()
            || track.mixdown != Mixdown::Source
            || track.sample_rate.is_some()
            || track.gain_db != 0
            || track.drc != 0;
        let copy = match track.codec {
            AudioCodec::Passthrough => {
                ensure!(
                    can_copy,
                    "This source codec can't pass through to {}",
                    self.container.label()
                );
                ensure!(!edits, "Passthru does not support audio processing");
                true
            }
            AudioCodec::AutoPassthrough => {
                can_copy
                    && !edits
                    && self
                        .audio_passthrough
                        .allowed
                        .iter()
                        .any(|c| c.ffprobe() == source_codec)
            }
            _ => false,
        };
        if copy {
            return Ok(PlannedTrack {
                settings: track,
                encoder: "copy",
                multichannel_opus: false,
                language: input.language.clone(),
                estimated_kbps: input.bitrate_kbps.unwrap_or(512),
            });
        }
        if track.codec == AudioCodec::AutoPassthrough {
            track.codec = self.audio_passthrough.fallback;
        }
        let encoder = track
            .codec
            .encoder(self.container)
            .context("Choose an encoder for the passthru fallback")?;
        ensure!(
            track.codec.accepts(self.container),
            "{} is incompatible with {}",
            track.codec.label(),
            self.container.label()
        );
        ensure!(
            tools.audio_available(track.codec, self.container),
            "FFmpeg does not provide {encoder}"
        );
        if let Some(kbps) = track.bitrate {
            ensure!(
                track.codec.has_bitrate(),
                "Lossless audio does not take a target bitrate"
            );
            let max = track.codec.max_bitrate(self.container);
            ensure!(
                (16..=max).contains(&kbps),
                "Audio bitrate must be 16–{max} kb/s"
            );
        }
        if let Some(rate) = track.sample_rate {
            ensure!(
                track.codec.rate_supported(rate, self.container),
                "{} does not support {rate} Hz",
                track.codec.label()
            );
        }
        ensure!(
            (-24..=24).contains(&track.gain_db),
            "Audio gain must be −24 to +24 dB"
        );
        ensure!(
            track.drc == 0 || (15..=30).contains(&track.drc),
            "Compression ratio must be 1.5–3.0 or off"
        );
        let channels = track.mixdown.channels(input.channels).unwrap_or(2);
        let channel_limit = match encoder {
            "libmp3lame" => 2,
            "ac3" | "eac3" | "libfdk_aac" => 6,
            _ => 8,
        };
        ensure!(
            channels <= channel_limit,
            "{} supports at most {channel_limit} channels. Choose a mixdown",
            track.codec.label()
        );
        let estimated_kbps = track.bitrate.map(u32::from).unwrap_or_else(|| {
            if encoder == "flac" {
                channels.saturating_mul(track.sample_rate.or(input.sample_rate).unwrap_or(48_000))
                    / 1000
                    * 24
            } else {
                128 * channels
            }
        });
        Ok(PlannedTrack {
            settings: track,
            encoder,
            multichannel_opus: encoder == "libopus" && channels > 2,
            language: input.language.clone(),
            estimated_kbps,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_passthrough_only_copies_allowed_and_compatible_audio_without_processing() {
        let tools = Tools::test_audio(["libopus", "aac"]);
        let streams = [
            AudioStream {
                codec: Some("aac".into()),
                ..AudioStream::default()
            },
            AudioStream {
                codec: Some("dts".into()),
                ..AudioStream::default()
            },
        ];
        let track = |source| AudioTrack {
            source,
            codec: AudioCodec::AutoPassthrough,
            ..AudioTrack::default()
        };
        let mut job = VideoJob {
            container: Container::Mkv,
            audio_tracks: Some(vec![
                track(0),
                track(1),
                AudioTrack {
                    gain_db: 3,
                    ..track(0)
                },
            ]),
            audio_passthrough: AudioPassthrough {
                fallback: AudioCodec::Opus,
                ..AudioPassthrough::default()
            },
            ..VideoJob::default()
        };
        let encoders = |job: &VideoJob| {
            job.audio_plan(&tools, &streams)
                .unwrap()
                .into_iter()
                .map(|track| track.encoder)
                .collect::<Vec<_>>()
        };
        assert_eq!(encoders(&job), ["copy", "libopus", "libopus"]);
        job.audio_passthrough.allowed.push(CopyAudio::Dts);
        assert_eq!(encoders(&job), ["copy", "copy", "libopus"]);
        job.container = Container::WebM;
        assert_eq!(encoders(&job), ["libopus", "libopus", "libopus"]);
        job.audio = false;
        assert!(encoders(&job).is_empty());
    }
}
