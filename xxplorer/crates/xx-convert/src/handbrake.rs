//! Read HandBrake preset exports as data. Only typed settings leave the importer.
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::{
    Anamorphic, AudioCodec, AudioTemplate, AudioTrack, ChapterMode, Codec, ColorSpace, Container,
    CopyAudio, CropInsets, CropMode, Deinterlace, DeinterlaceMode, Denoise, Detelecine,
    EncoderOptions, EncoderSpeed, Fps, InterlaceDetection, Job, Mixdown, PassMode, PixelAspect,
    Presets, Profile, Rate, Rotation, Strength, TemplateTrack, Tune, VideoGeometry, VideoJob,
    VideoMetadata, VideoSize,
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_PRESETS: usize = 512;
const MAX_NAME: usize = 80;

#[derive(Debug)]
pub struct ImportedPreset {
    pub name: String,
    pub video: Option<VideoJob>,
    /// Unsupported fields, invalid values and translations needing review.
    pub notes: Vec<String>,
}

#[derive(Debug)]
pub struct HandBrakeImport {
    pub entries: Vec<ImportedPreset>,
}

impl HandBrakeImport {
    pub fn importable(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.video.is_some())
            .count()
    }

    /// Append under unused names. The caller saves the updated book as one transaction.
    pub fn append_to(&self, book: &mut Presets) -> Result<Vec<String>> {
        let mut added = Vec::new();
        for entry in &self.entries {
            let Some(video) = &entry.video else { continue };
            let mut name = entry.name.clone();
            let mut suffix = 2;
            while book.named.iter().any(|other| other.name == name) {
                let tail = format!(" ({suffix})");
                let head: String = entry.name.chars().take(MAX_NAME - tail.len()).collect();
                name = format!("{}{tail}", head.trim_end());
                suffix += 1;
            }
            book.add(&name, Job::video(video.clone()))?;
            added.push(name);
        }
        Ok(added)
    }
}

pub fn read_handbrake_presets(path: &Path) -> Result<HandBrakeImport> {
    // Opening with NONBLOCK prevents a named pipe from stalling the import.
    let file = File::options()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(path)
        .with_context(|| format!("Could not open {}", path.display()))?;
    ensure!(file.metadata()?.is_file(), "Choose a regular JSON file");
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_BYTES,
        "HandBrake preset file is larger than 2 MiB"
    );
    let root: Value = serde_json::from_slice(&bytes).context("Invalid HandBrake preset JSON")?;
    let mut entries = Vec::new();
    visit(root, &mut entries)?;
    ensure!(!entries.is_empty(), "No HandBrake video presets were found");
    Ok(HandBrakeImport { entries })
}

fn visit(value: Value, entries: &mut Vec<ImportedPreset>) -> Result<()> {
    match value {
        Value::Array(children) => {
            for child in children {
                visit(child, entries)?;
            }
        }
        Value::Object(mut fields) => {
            if let Some(list) = fields.remove("PresetList") {
                return visit(list, entries);
            }
            if fields.get("Folder").and_then(Value::as_bool) == Some(true)
                || (!fields.contains_key("VideoEncoder")
                    && fields
                        .get("ChildrenArray")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty()))
            {
                let children = fields
                    .remove("ChildrenArray")
                    .context("Preset folder has no list")?;
                return visit(children, entries);
            }
            ensure!(
                entries.len() < MAX_PRESETS,
                "A file may contain at most {MAX_PRESETS} presets"
            );
            let mut f = Fields::new(fields);
            let name = f.take::<String>("PresetName").unwrap_or_default();
            let name = clean(name.trim(), MAX_NAME).trim().to_owned();
            let name = if name.is_empty() {
                format!("HandBrake preset {}", entries.len() + 1)
            } else {
                name
            };
            let video = match convert(&mut f) {
                Ok(video) => Some(video),
                Err(err) => {
                    f.notes.push(format!("Preset skipped: {err}"));
                    None
                }
            };
            let notes = f.finish(&[
                "ChildrenArray",
                "Default",
                "Folder",
                "FolderOpen",
                "PresetDescription",
                "Type",
            ]);
            entries.push(ImportedPreset { name, video, notes });
        }
        _ => bail!("Expected a HandBrake preset object or list"),
    }
    Ok(())
}

fn clean(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(limit)
        .collect()
}

struct Fields {
    values: Map<String, Value>,
    notes: Vec<String>,
}

impl Fields {
    fn new(values: Map<String, Value>) -> Self {
        Self {
            values,
            notes: Vec::new(),
        }
    }
    fn take<T: DeserializeOwned>(&mut self, key: &str) -> Option<T> {
        let value = self.values.remove(key)?;
        match serde_json::from_value(value) {
            Ok(value) => Some(value),
            Err(_) => {
                self.skip(key);
                None
            }
        }
    }
    fn word(&mut self, key: &str) -> Option<String> {
        self.take::<String>(key)
            .map(|word| word.trim().to_ascii_lowercase())
    }
    fn number(&mut self, key: &str) -> Option<f64> {
        let value = self.values.remove(key)?;
        let number = value
            .as_f64()
            .or_else(|| value.as_str()?.parse().ok())
            .filter(|n| n.is_finite());
        if number.is_none() {
            self.skip(key);
        }
        number
    }
    fn skip(&mut self, key: &str) {
        self.notes.push(format!("Skipped {key}"));
    }
    fn finish(mut self, structural: &[&str]) -> Vec<String> {
        let left = self
            .values
            .keys()
            .filter(|key| !structural.contains(&key.as_str()))
            .map(|key| clean(key, MAX_NAME))
            .collect::<Vec<_>>();
        if !left.is_empty() {
            self.notes
                .push(format!("Skipped fields: {}", left.join(", ")));
        }
        self.notes
    }
}

fn convert(f: &mut Fields) -> Result<VideoJob> {
    ensure!(
        f.take::<bool>("PresetDisabled") != Some(true),
        "HandBrake marked this preset disabled"
    );
    let codec = match f.word("VideoEncoder").as_deref() {
        Some("x264" | "libx264") => Codec::H264,
        Some("x265" | "libx265") => Codec::Hevc,
        Some("x265_10bit") => Codec::Hevc10,
        Some("svt_av1" | "svtav1" | "libsvtav1") => Codec::Av1,
        Some("svt_av1_10bit" | "svtav1_10bit") => Codec::Av1Ten,
        Some("vp9" | "libvpx-vp9") => Codec::Vp9,
        Some(codec) => bail!("unsupported VideoEncoder {}", clean(codec, MAX_NAME)),
        None => bail!("missing VideoEncoder"),
    };
    let container = match f.word("FileFormat").as_deref() {
        Some("mp4" | "av_mp4" | "m4v") => Container::Mp4,
        Some("mkv" | "av_mkv") => Container::Mkv,
        Some("webm" | "av_webm") => Container::WebM,
        Some(container) => bail!("unsupported FileFormat {}", clean(container, MAX_NAME)),
        None => bail!("missing FileFormat"),
    };
    ensure!(
        codec.accepts(container),
        "{} cannot be written to {}",
        codec.label(),
        container.label()
    );
    let mut job = VideoJob {
        codec,
        container,
        height: None,
        faststart: false,
        ..Default::default()
    };
    let optimize = f
        .take::<bool>("Optimize")
        .or_else(|| f.take("Mp4HttpOptimize"))
        .unwrap_or_default();
    if container == Container::Mp4 {
        job.faststart = optimize;
    } else if optimize {
        f.skip("Optimize (only applies to MP4)");
    }
    video_settings(f, &mut job);
    job.geometry = Some(geometry(f));
    job.filters = filters(f);
    audio_settings(f, &mut job);
    let metadata = f.take::<bool>("MetadataPassthru").unwrap_or_default();
    if metadata {
        f.notes
            .push("MetadataPassthru transfers only capture date, camera and location".into());
    }
    job.metadata = Some(VideoMetadata {
        keep_date: metadata,
        keep_camera: metadata,
        keep_location: metadata,
        chapters: if f.take::<bool>("ChapterMarkers") == Some(true) {
            ChapterMode::Source
        } else {
            ChapterMode::None
        },
        title: None,
    });
    Ok(job)
}

fn video_settings(f: &mut Fields, job: &mut VideoJob) {
    let mode = f.take::<u8>("VideoQualityType");
    let quality = f.number("VideoQualitySlider");
    let bitrate = f.take::<u32>("VideoAvgBitrate");
    match mode {
        Some(1) if bitrate.is_some_and(|kbps| (1..=1_000_000).contains(&kbps)) => {
            job.rate = Rate::Bitrate(bitrate.unwrap());
        }
        Some(2) | None => {
            if let Some(q) = quality {
                if (0. ..=51.).contains(&q) {
                    job.rate = Rate::Quality(q.round() as u8);
                    if q.fract() != 0. {
                        f.notes.push(format!(
                            "VideoQualitySlider rounded from {q} to {}",
                            q.round()
                        ));
                    }
                } else {
                    f.skip("VideoQualitySlider (outside 0–51)");
                }
            }
        }
        _ => f.skip("VideoQualityType or VideoAvgBitrate (not a supported rate)"),
    }
    let multi = f
        .take::<bool>("VideoMultiPass")
        .or_else(|| f.take("VideoTwoPass"))
        .unwrap_or(false);
    let turbo = f
        .take::<bool>("VideoTurboMultiPass")
        .or_else(|| f.take("VideoTurboTwoPass"))
        .unwrap_or(false);
    if multi && matches!(job.rate, Rate::Bitrate(_)) {
        job.passes = if turbo && job.codec.supports_turbo_first_pass() {
            PassMode::Turbo
        } else {
            if turbo {
                f.skip("VideoTurboMultiPass (no equivalent speed switch)");
            }
            PassMode::TwoPass
        };
    } else if multi || turbo {
        f.skip("VideoMultiPass (requires average bitrate)");
    }
    let fps = f.word("VideoFramerate");
    let fps_mode = f.word("VideoFramerateMode");
    if let Some(fps) = fps.filter(|fps| !matches!(fps.as_str(), "auto" | "same as source" | "0")) {
        match (fps.parse::<f64>(), fps_mode.as_deref()) {
            (Ok(rate), Some(mode @ ("pfr" | "cfr"))) if (1. ..=240.).contains(&rate) => {
                if rate.fract() != 0. {
                    f.notes.push(format!(
                        "VideoFramerate rounded from {rate} to {}",
                        rate.round()
                    ));
                }
                job.fps = if mode == "cfr" {
                    Fps::Constant(rate.round() as u16)
                } else {
                    Fps::Peak(rate.round() as u16)
                };
            }
            (Ok(rate), None) if (1. ..=240.).contains(&rate) => {
                job.fps = Fps::Peak(rate.round() as u16)
            }
            _ => f.skip("VideoFramerate / VideoFramerateMode (using source timestamps)"),
        }
    } else if fps_mode.as_deref() == Some("cfr") {
        f.skip("VideoFramerateMode (CFR needs a rate)");
    }
    if let Some(speed) = f.word("VideoPreset").filter(|s| !s.is_empty()) {
        let exact = (0..=9).find(|&i| match job.codec.encoder_speed(i) {
            Some(EncoderSpeed::X26x(name)) => speed == name,
            Some(EncoderSpeed::Svt(n) | EncoderSpeed::Vp9(n)) => speed.parse::<u8>() == Ok(n),
            _ => false,
        });
        if let Some(effort) = exact {
            job.effort = effort;
        } else {
            f.skip("VideoPreset (no equivalent speed step)");
        }
    }
    if let Some(tune) = f
        .word("VideoTune")
        .filter(|t| !matches!(t.as_str(), "" | "none"))
    {
        let translated = match tune.as_str() {
            "film" => Tune::Film,
            "animation" => Tune::Animation,
            "grain" => Tune::Grain,
            "stillimage" => Tune::StillImage,
            "psnr" => Tune::Psnr,
            "ssim" => Tune::Ssim,
            "fastdecode" => Tune::FastDecode,
            "zerolatency" => Tune::ZeroLatency,
            "vq" => Tune::VisualQuality,
            "screen" => Tune::Screen,
            _ => Tune::None,
        };
        if job.codec.tunes().contains(&translated) {
            job.encoder_options.tune = translated;
        } else {
            f.skip("VideoTune");
        }
    }
    if let Some(profile) = f
        .word("VideoProfile")
        .filter(|p| !matches!(p.as_str(), "" | "auto"))
    {
        let translated = match profile.as_str() {
            "baseline" => Some(Profile::Baseline),
            "main" => Some(Profile::Main),
            "high" => Some(Profile::High),
            "main10" | "main 10" => Some(Profile::Main10),
            "0" | "profile0" => Some(Profile::Vp9Profile0),
            _ => None,
        }
        .filter(|p| EncoderOptions::profile_allowed(job.codec, job.rate, *p));
        if let Some(profile) = translated {
            job.encoder_options.profile = profile;
        } else {
            f.skip("VideoProfile");
        }
    }
    if let Some(level) = f
        .word("VideoLevel")
        .filter(|p| !matches!(p.as_str(), "" | "auto"))
    {
        let level = level.parse::<f64>().ok().and_then(|value| {
            job.codec
                .levels()
                .find(|candidate| (f64::from(candidate.0) / 10. - value).abs() < 0.001)
        });
        let prefs = EncoderOptions {
            level,
            ..job.encoder_options
        };
        if level.is_some() && prefs.validate(job.codec, job.rate).is_ok() {
            job.encoder_options = prefs;
        } else {
            f.skip("VideoLevel");
        }
    }
}

fn geometry(f: &mut Fields) -> VideoGeometry {
    let width = f.take::<u32>("PictureWidth").unwrap_or_default();
    let height = f.take::<u32>("PictureHeight").unwrap_or_default();
    let forced_width = f.take::<u32>("PictureForceWidth").unwrap_or_default();
    let forced_height = f.take::<u32>("PictureForceHeight").unwrap_or_default();
    let allow_upscale = f.take::<bool>("PictureAllowUpscaling").unwrap_or(false);
    let keep_aspect = f.take::<bool>("PictureKeepRatio").unwrap_or(true);
    let use_size = f.take::<u8>("UsesPictureSettings") != Some(0);
    let size = match (forced_width, forced_height, width, height) {
        (w @ 2..=8192, h @ 2..=8192, _, _) => VideoSize::Custom {
            width: w,
            height: h,
            keep_aspect,
        },
        (0, 0, 0, 0) => VideoSize::Source,
        (0, 0, w @ 2..=8192, h @ 2..=8192) if use_size => VideoSize::Custom {
            width: w,
            height: h,
            keep_aspect,
        },
        (0, 0, _, _) if !use_size => VideoSize::Source,
        _ => {
            f.skip("PictureWidth / PictureHeight / forced dimensions (needs a complete size)");
            VideoSize::Source
        }
    };
    let anamorphic = match f.word("PicturePAR").as_deref() {
        Some("auto" | "loose" | "strict") => Anamorphic::Automatic,
        Some("custom") => {
            let sar = f
                .take::<u16>("PicturePARWidth")
                .zip(f.take::<u16>("PicturePARHeight"))
                .and_then(|(w, h)| PixelAspect::new(w, h));
            sar.map_or_else(
                || {
                    f.skip("PicturePAR (incomplete pixel aspect)");
                    Anamorphic::Off
                },
                Anamorphic::Custom,
            )
        }
        Some("none" | "off") | None => Anamorphic::Off,
        _ => {
            f.skip("PicturePAR");
            Anamorphic::Off
        }
    };
    if anamorphic != Anamorphic::Automatic && !matches!(anamorphic, Anamorphic::Custom(_)) {
        f.values.remove("PicturePARWidth");
        f.values.remove("PicturePARHeight");
    }
    let mut crop = CropInsets::default();
    for (key, edge) in [
        ("PictureTopCrop", &mut crop.top),
        ("PictureBottomCrop", &mut crop.bottom),
        ("PictureLeftCrop", &mut crop.left),
        ("PictureRightCrop", &mut crop.right),
    ] {
        *edge = f.take::<u32>(key).unwrap_or_default();
    }
    let legacy_auto = f.take::<bool>("PictureAutoCrop");
    let crop = match f.take::<u8>("PictureCropMode") {
        Some(0) => CropMode::Automatic,
        Some(1) => CropMode::Conservative,
        Some(2) => CropMode::None,
        Some(3) => CropMode::Custom(crop),
        None if legacy_auto == Some(true) => CropMode::Automatic,
        None if legacy_auto == Some(false) && crop != CropInsets::default() => {
            CropMode::Custom(crop)
        }
        None => CropMode::None,
        _ => {
            f.skip("PictureCropMode");
            CropMode::None
        }
    };
    let (rotation, flip) = match f.word("PictureRotate").as_deref() {
        None | Some("" | "off" | "disable=1") => (Rotation::None, false),
        Some(value) => {
            let mut rotation = Rotation::None;
            let mut flip = false;
            for part in value.split(':') {
                match part {
                    "angle=0" | "hflip=0" => {}
                    "angle=90" => rotation = Rotation::Clockwise90,
                    "angle=180" => rotation = Rotation::Clockwise180,
                    "angle=270" => rotation = Rotation::Clockwise270,
                    "hflip=1" => flip = true,
                    _ => f.skip("PictureRotate (unrecognized transform)"),
                }
            }
            if rotation != Rotation::None && (flip || matches!(crop, CropMode::Custom(_))) {
                f.notes.push(
                    "Review combined rotation, flip and crop: transform order can differ".into(),
                );
            }
            (rotation, flip)
        }
    };
    VideoGeometry {
        size,
        anamorphic,
        rotation,
        flip,
        crop,
        never_upscale: matches!(size, VideoSize::Custom { .. })
            && !allow_upscale
            && forced_width == 0,
    }
}

fn filters(f: &mut Fields) -> crate::VideoFilters {
    let mut filters = crate::VideoFilters {
        grayscale: f.take::<bool>("VideoGrayScale").unwrap_or_default(),
        ..Default::default()
    };
    match f.word("PictureDetelecine").as_deref() {
        Some("default") => filters.detelecine = Detelecine::Default,
        Some("off") | None => {}
        _ => f.skip("PictureDetelecine"),
    }
    match f.word("PictureCombDetectPreset").as_deref() {
        Some("default" | "fast") => filters.interlace = InterlaceDetection::Default,
        Some("less-sensitive") => filters.interlace = InterlaceDetection::LessSensitive,
        Some("off") | None => {}
        _ => f.skip("PictureCombDetectPreset"),
    }
    filters.deinterlace = match f.word("PictureDeinterlaceFilter").as_deref() {
        Some("yadif") => Deinterlace::Yadif,
        Some("bwdif") => Deinterlace::Bwdif,
        Some("off") | None => Deinterlace::Off,
        _ => {
            f.skip("PictureDeinterlaceFilter");
            Deinterlace::Off
        }
    };
    match f.word("PictureDeinterlacePreset").as_deref() {
        Some("bob") if filters.deinterlace != Deinterlace::Off => {
            filters.deinterlace_mode = DeinterlaceMode::Bob
        }
        Some("default" | "off") | None => {}
        _ => f.skip("PictureDeinterlacePreset"),
    }
    filters.denoise = match f.word("PictureDenoiseFilter").as_deref() {
        Some("nlmeans") => Denoise::NlMeans,
        Some("hqdn3d") => Denoise::Hqdn3d,
        Some("off") | None => Denoise::Off,
        _ => {
            f.skip("PictureDenoiseFilter");
            Denoise::Off
        }
    };
    let denoise = strength(f, "PictureDenoisePreset");
    if let Some(strength) = denoise {
        filters.denoise_strength = strength;
    }
    filters.chroma_blur = strength(f, "PictureChromaSmoothPreset");
    filters.deblock = strength(f, "PictureDeblockPreset");
    filters.colorspace = match f.word("PictureColorspacePreset").as_deref() {
        Some("bt709") => ColorSpace::Bt709,
        Some("bt2020") => ColorSpace::Bt2020,
        Some("off") | None => ColorSpace::Off,
        _ => {
            f.skip("PictureColorspacePreset");
            ColorSpace::Off
        }
    };
    if filters != crate::VideoFilters::default() {
        f.notes
            .push("Enabled filters use xxplorer’s FFmpeg equivalents".into());
    }
    filters
}

fn strength(f: &mut Fields, key: &str) -> Option<Strength> {
    match f.word(key).as_deref() {
        Some("ultralight") => Some(Strength::UltraLight),
        Some("light") => Some(Strength::Light),
        Some("medium") => Some(Strength::Medium),
        Some("strong") => Some(Strength::Strong),
        Some("off") | None => None,
        _ => {
            f.skip(key);
            None
        }
    }
}

fn audio_settings(f: &mut Fields, job: &mut VideoJob) {
    let behavior = f.word("AudioTrackSelectionBehavior");
    let second = f.take::<bool>("AudioSecondaryEncoderMode").unwrap_or(false);
    if let Some(langs) = f.take::<Vec<String>>("AudioLanguageList")
        && langs.iter().any(|lang| !lang.eq_ignore_ascii_case("any"))
    {
        f.skip("AudioLanguageList (source audio is selected without a language filter)");
    }
    if let Some(mask) = f.take::<Vec<String>>("AudioCopyMask") {
        job.audio_passthrough.allowed = mask
            .iter()
            .filter_map(|s| {
                let c = copy_codec(&s.to_ascii_lowercase());
                if c.is_none() {
                    f.skip(&format!("AudioCopyMask entry {}", clean(s, MAX_NAME)));
                }
                c
            })
            .collect();
    }
    if let Some(codec) = f.word("AudioEncoderFallback") {
        if let Some(codec) = encoder(&codec).filter(|codec| codec.accepts(job.container)) {
            job.audio_passthrough.fallback = codec;
        } else {
            f.skip("AudioEncoderFallback");
        }
    }
    let list = f.take::<Vec<Value>>("AudioList");
    if behavior.as_deref() == Some("none") || list.as_ref().is_some_and(Vec::is_empty) {
        job.audio = false;
        return;
    }
    let all_sources = match behavior.as_deref() {
        Some("all") => true,
        Some("first") | None => false,
        _ => {
            f.skip("AudioTrackSelectionBehavior");
            false
        }
    };
    if let Some(list) = list {
        let mut rows = Vec::new();
        if list.len() > 64 {
            f.skip("AudioList rows after 64");
        }
        for (i, value) in list.into_iter().take(64).enumerate() {
            let Value::Object(values) = value else {
                f.skip(&format!("AudioList row {}", i + 1));
                continue;
            };
            let mut a = Fields::new(values);
            if let Some(track) = audio_row(&mut a, job) {
                rows.push(track);
            }
            f.notes.extend(
                a.finish(&[])
                    .into_iter()
                    .map(|note| format!("Audio row {}: {note}", i + 1)),
            );
        }
        if rows.is_empty() {
            f.notes
                .push("No audio rows mapped. Audio is disabled in this preset".into());
        }
        job.audio = !rows.is_empty();
        job.audio_template = Some(AudioTemplate {
            all_sources,
            secondary_first_only: second,
            rows,
        });
    } else if behavior.is_some() && !all_sources {
        job.audio_template = Some(AudioTemplate {
            all_sources: false,
            secondary_first_only: false,
            rows: vec![TemplateTrack {
                track: AudioTrack::default(),
                copy_codec: None,
            }],
        });
    }
}

fn audio_row(a: &mut Fields, job: &VideoJob) -> Option<TemplateTrack> {
    let name = a.word("AudioEncoder")?;
    let copy_codec = copy_codec(&name);
    let codec = if name == "copy" || name == "copy:auto" {
        Some(AudioCodec::AutoPassthrough)
    } else if copy_codec.is_some() {
        Some(job.audio_passthrough.fallback)
    } else {
        encoder(&name)
    };
    let Some(codec) = codec.filter(|codec| codec.accepts(job.container)) else {
        a.skip(&format!("AudioEncoder {}", clean(&name, MAX_NAME)));
        return None;
    };
    let encode_codec = if codec == AudioCodec::AutoPassthrough {
        job.audio_passthrough.fallback
    } else {
        codec
    };
    let bitrate = a.take::<u16>("AudioBitrate").and_then(|kbps| {
        if (8..=encode_codec.max_bitrate(job.container)).contains(&kbps)
            && encode_codec.has_bitrate()
        {
            Some(kbps)
        } else {
            if kbps != 0 && encode_codec.has_bitrate() {
                a.skip("AudioBitrate");
            }
            None
        }
    });
    let mixdown = match a.word("AudioMixdown").as_deref() {
        Some("mono") => Mixdown::Mono,
        Some("stereo") => Mixdown::Stereo,
        Some("dpl1" | "dolby") => Mixdown::Dolby,
        Some("dpl2") => Mixdown::DolbyProLogic,
        Some("5point1" | "5.1") => Mixdown::Surround51,
        Some("none" | "auto") | None => Mixdown::Source,
        _ => {
            a.skip("AudioMixdown");
            Mixdown::Source
        }
    };
    let sample_rate = a.values.get("AudioSamplerate").cloned();
    let sample_rate = if sample_rate
        .as_ref()
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("auto"))
    {
        a.values.remove("AudioSamplerate");
        None
    } else {
        a.number("AudioSamplerate").and_then(|n| {
            let hz = (if n < 1000. { n * 1000. } else { n }).round() as u32;
            if n == 0. {
                None
            } else if encode_codec.rate_supported(hz, job.container) {
                Some(hz)
            } else {
                a.skip("AudioSamplerate");
                None
            }
        })
    };
    let gain_db = match a.number("AudioTrackGainSlider") {
        Some(gain) if (-20. ..=20.).contains(&gain) => gain.round() as i8,
        Some(_) => {
            a.skip("AudioTrackGainSlider");
            0
        }
        None => 0,
    };
    // HandBrake's DRC slider is not a compressor ratio.
    if a.number("AudioTrackDRCSlider").is_some_and(|n| n != 0.) {
        a.skip("AudioTrackDRCSlider (not an FFmpeg compressor ratio)");
    }
    if a.take::<bool>("AudioTrackQualityEnable") == Some(true) {
        a.skip("AudioTrackQualityEnable (audio quality targets are unsupported)");
    }
    Some(TemplateTrack {
        track: AudioTrack {
            codec,
            bitrate,
            mixdown,
            sample_rate,
            gain_db,
            ..AudioTrack::default()
        },
        copy_codec,
    })
}

fn encoder(name: &str) -> Option<AudioCodec> {
    Some(match name {
        "aac" | "av_aac" | "ca_aac" | "fdk_aac" => AudioCodec::Aac,
        "fdk_haac" | "ca_haac" => AudioCodec::HeAac,
        "opus" | "libopus" => AudioCodec::Opus,
        "ac3" => AudioCodec::Ac3,
        "eac3" => AudioCodec::Eac3,
        "flac16" | "flac" => AudioCodec::Flac16,
        "flac24" => AudioCodec::Flac24,
        "mp3" | "lame" => AudioCodec::Mp3,
        "vorbis" => AudioCodec::Vorbis,
        _ => return None,
    })
}

fn copy_codec(name: &str) -> Option<CopyAudio> {
    Some(match name.strip_prefix("copy:")? {
        "aac" => CopyAudio::Aac,
        "ac3" => CopyAudio::Ac3,
        "eac3" => CopyAudio::Eac3,
        "dts" => CopyAudio::Dts,
        "truehd" => CopyAudio::TrueHd,
        "flac" => CopyAudio::Flac,
        "opus" => CopyAudio::Opus,
        _ => return None,
    })
}
