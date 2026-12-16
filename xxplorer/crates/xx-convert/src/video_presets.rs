//! The Blackbird video preset categories and their source-independent defaults.
use crate::{
    AudioCodec, Codec, Container, Fps, PassMode, PresetAudio, Rate, Tools, VideoJob, VideoMetadata,
};

pub struct BuiltinVideoPreset {
    pub id: String,
    pub label: String,
    pub group: String,
    pub settings: VideoJob,
}

// Preserve the original four indices in recent-preset files and menu IDs.
// Display order follows the board, not the order in which presets shipped.
const SOFTWARE: [(usize, &str, &str); 7] = [
    (0, "General", "Fast 1080p30"),
    (4, "General", "HQ 1080p30 Surround"),
    (5, "General", "Super HQ 2160p60 4K HEVC Surround"),
    (6, "Web", "Discord Small 2 Minutes 360p30"),
    (1, "Web", "Creator 1080p60"),
    (2, "Matroska", "H.265 MKV 2160p60"),
    (3, "Matroska", "AV1 MKV 2160p60"),
];

pub fn video_preset(index: usize) -> VideoJob {
    let mut job = VideoJob {
        metadata: Some(VideoMetadata {
            keep_date: true,
            keep_camera: true,
            ..VideoMetadata::default()
        }),
        ..VideoJob::default()
    };
    match index {
        1 => {
            job.rate = Rate::Quality(19);
            job.fps = Fps::Peak(60);
            job.metadata = None;
        }
        2 | 3 => {
            job.codec = if index == 2 {
                Codec::Hevc10
            } else {
                Codec::Av1
            };
            job.container = Container::Mkv;
            job.faststart = false;
            job.height = Some(2160);
            job.fps = Fps::Peak(60);
            job.rate = Rate::Quality(if index == 2 { 22 } else { 28 });
            if index == 3 {
                job.audio_codec = AudioCodec::Opus;
            }
        }
        4 | 5 => {
            job.fps = Fps::Peak(if index == 4 { 30 } else { 60 });
            job.rate = Rate::Quality(if index == 4 { 18 } else { 20 });
            job.effort = 6;
            job.preset_audio = PresetAudio::StereoAndSurround;
            job.audio_kbps = Some(160);
            if index == 5 {
                job.codec = Codec::Hevc10;
                job.height = Some(2160);
            }
        }
        6 => {
            job.height = Some(360);
            job.fps = Fps::Peak(30);
            job.rate = Rate::Bitrate(350);
            job.passes = PassMode::Turbo;
            job.audio_kbps = Some(64);
            job.preset_audio = PresetAudio::FirstStereo;
            job.metadata = None;
        }
        _ => {
            job.fps = Fps::Peak(30);
            job.effort = 3;
        }
    }
    job
}

pub fn video_presets(tools: &Tools) -> Vec<BuiltinVideoPreset> {
    let mut entries: Vec<_> = SOFTWARE
        .into_iter()
        .map(|(index, group, label)| BuiltinVideoPreset {
            id: format!("builtin:{index}"),
            label: label.to_owned(),
            group: group.to_owned(),
            settings: video_preset(index),
        })
        .collect();
    let mut devices = Vec::new();
    for gpu in &tools.hardware {
        if !devices.contains(&(&gpu.label, &gpu.device)) {
            devices.push((&gpu.label, &gpu.device));
        }
    }
    for &(label, device) in &devices {
        let group = if devices.iter().filter(|(name, _)| *name == label).count() > 1 {
            let node = device.rsplit('/').next().unwrap_or(device);
            format!("Hardware · {label} · {node}")
        } else {
            format!("Hardware · {label}")
        };
        for gpu in tools
            .hardware
            .iter()
            .filter(|gpu| &gpu.device == device && &gpu.label == label)
        {
            let (format, height) = match gpu.codec {
                Codec::VaapiH264 | Codec::NvencH264 | Codec::VtH264 => ("H.264", Some(1080)),
                Codec::VaapiHevc | Codec::NvencHevc | Codec::VtHevc => ("H.265", Some(2160)),
                Codec::VaapiHevc10 | Codec::VtHevc10 => ("H.265 10-bit", Some(2160)),
                Codec::VaapiAv1 | Codec::NvencAv1 => ("AV1", Some(2160)),
                Codec::VaapiAv1Ten => ("AV1 10-bit", Some(2160)),
                // ProRes is for editing: same size and frame rate as the source.
                Codec::VtProRes => ("ProRes 422", None),
                _ => continue,
            };
            // avconvert keeps the source's frame rate (MAC-Z5).
            let fps = if device == crate::tools::AVCONVERT || height.is_none() {
                Fps::Source
            } else {
                Fps::Peak(60)
            };
            let depth = if gpu.codec.ten_bit() { 10 } else { 8 };
            entries.push(BuiltinVideoPreset {
                id: format!("hardware:{}:{depth}:{device}", gpu.codec.encoder()),
                label: match (height, fps) {
                    (Some(height), Fps::Peak(rate)) => {
                        format!("{format} hardware · {height}p{rate}")
                    }
                    (Some(height), _) => format!("{format} hardware · {height}p"),
                    (None, _) => format!("{format} hardware · source size"),
                },
                group: group.clone(),
                settings: VideoJob {
                    codec: gpu.codec,
                    container: if gpu.codec == Codec::VtProRes {
                        crate::Container::Mov
                    } else {
                        crate::Container::Mp4
                    },
                    device: Some(device.clone()),
                    height,
                    fps,
                    rate: Rate::Quality(gpu.codec.quality_default()),
                    ..VideoJob::default()
                },
            });
        }
    }
    entries
}

impl VideoJob {
    /// Check the source-independent capabilities before offering a preset. The
    /// runner still validates the actual container, streams and source geometry.
    pub fn preset_available(&self, tools: &Tools) -> bool {
        let video = if Codec::SOFTWARE.contains(&self.codec) {
            tools.video_available(self.codec)
        } else {
            tools.hardware.iter().any(|gpu| {
                gpu.codec == self.codec && self.device.as_deref() == Some(gpu.device.as_str())
            })
        };
        let audio = |codec| match codec {
            AudioCodec::Passthrough | AudioCodec::AutoPassthrough => true,
            codec => tools.audio_available(codec, self.container),
        };
        video
            && self.codec.accepts(self.container)
            && (!self.audio
                || match &self.audio_tracks {
                    Some(tracks) => tracks.iter().all(|track| audio(track.codec)),
                    None if self.audio_template.is_some() => {
                        self.audio_template.iter().all(|recipe| {
                            recipe.rows.iter().all(|row| {
                                audio(row.track.codec)
                                    && (row.track.codec != AudioCodec::AutoPassthrough
                                        || audio(self.audio_passthrough.fallback))
                            })
                        })
                    }
                    None => {
                        audio(self.audio_codec)
                            && (self.preset_audio != PresetAudio::StereoAndSurround
                                || audio(AudioCodec::Ac3))
                    }
                })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioStream, Mixdown, VideoSize};

    #[test]
    fn software_order_does_not_reassign_legacy_ids() {
        let presets = video_presets(&Tools::default());
        assert_eq!(presets.len(), 7);
        assert_eq!(
            presets.iter().map(|p| p.group.as_str()).collect::<Vec<_>>(),
            [
                "General", "General", "General", "Web", "Web", "Matroska", "Matroska"
            ]
        );
        for (index, name) in [(0, "Fast"), (1, "Creator"), (2, "H.265"), (3, "AV1")] {
            let p = presets
                .iter()
                .find(|p| p.id == format!("builtin:{index}"))
                .unwrap();
            assert!(p.label.starts_with(name));
        }
        assert!(
            presets
                .iter()
                .all(|p| !p.settings.preset_available(&Tools::default()))
        );
    }

    #[test]
    fn named_audio_recipes_do_not_fabricate_channels_or_assume_tracks() {
        let sources = [
            AudioStream {
                channels: Some(2),
                ..Default::default()
            },
            AudioStream {
                channels: Some(6),
                ..Default::default()
            },
        ];
        let surround = video_preset(4);
        assert!(surround.selected_audio(&[]).is_empty());
        let tracks = surround.selected_audio(&sources);
        assert_eq!(
            tracks
                .iter()
                .map(|row| (row.source, row.codec, row.mixdown))
                .collect::<Vec<_>>(),
            [
                (0, AudioCodec::Auto, Mixdown::Stereo),
                (1, AudioCodec::Auto, Mixdown::Stereo),
                (1, AudioCodec::Ac3, Mixdown::Surround51)
            ]
        );
        let small = video_preset(6);
        assert_eq!(small.geometry().size, VideoSize::Limit(360));
        assert_eq!(small.range().unwrap(), crate::VideoRange::default());
        let tracks = small.selected_audio(&sources);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].bitrate, Some(64));
    }
}
