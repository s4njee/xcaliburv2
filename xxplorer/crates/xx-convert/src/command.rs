use std::ffi::{OsStr, OsString};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::{
    Codec, CropInsets, EncodePass, EncoderSpeed, Format, Fps, ImageJob, Media, PassMode, Rate,
    VideoJob,
};

pub(crate) const PROTOCOLS: &str = "file,pipe";
// Limit demuxing to self-contained video containers, not HLS, DASH, concat or image sequences.
// Keep MOV data references disabled (FFmpeg defaults enable_drefs and use_absolute_path to 0).
pub(crate) const DEMUXERS: &str = "mov,matroska,webm,avi,mpeg,mpegts,mpegvideo,ogg,flv,asf,wmv,mxf";

pub(crate) fn file_url(path: &Path) -> OsString {
    let mut arg = OsString::from("file:");
    if !path.is_absolute() {
        arg.push("./");
    }
    arg.push(path);
    arg
}

fn add(args: &mut Vec<OsString>, words: &[&str]) {
    args.extend(words.iter().map(OsString::from));
}

fn vips_target(job: &ImageJob, dest: &str) -> Result<String> {
    ensure!(
        (1..=100).contains(&job.quality) && job.effort <= 9,
        "Invalid image quality or effort"
    );
    ensure!(
        job.longest_edge.is_none_or(|n| (1..=32768).contains(&n)),
        "Longest edge must be 1–32768 pixels"
    );
    let mut keep = "keep=icc".to_owned();
    if job.verbatim_metadata() {
        keep = "keep=all".to_owned();
    } else if let Some(policy) = job.selective_metadata() {
        if policy.any_exif() {
            keep.push_str(":exif");
        }
        if policy.xmp || policy.gps {
            keep.push_str(":xmp");
        }
    }
    let mut options = vec![keep];
    if !job.format.lossless_only() {
        options.push(format!("Q={}", job.quality));
    }
    if job.format.supports_lossless() && !job.format.lossless_only() && job.lossless {
        options.push("lossless".into());
    }
    match job.format {
        Format::WebP => {
            options.push(format!("effort={}", job.format.effort_value(job.effort)));
            if job.lossless && job.encoding.keep_alpha {
                options.push("exact".into());
            }
        }
        Format::Avif | Format::Heic => {
            let (codec, knob) = if job.format == Format::Avif {
                ("av1", "speed")
            } else {
                ("hevc", "preset")
            };
            options.push(format!("compression={codec}"));
            if let Some(bits) = job.encoding.depth.bits() {
                options.push(format!("bitdepth={bits}"));
            }
            let effort = job.format.effort_value(job.effort);
            let mut heif = format!("{knob}={effort}");
            if let Some(chroma) = job.encoding.chroma.code() {
                heif.push_str(&format!(",chroma={chroma}"));
            }
            options.push(format!("options=\"{heif}\""));
        }
        Format::Jxl => options.push(format!("effort={}", job.format.effort_value(job.effort))),
        Format::Jpeg => {
            let [r, g, b] = job.colour().matte.0;
            if job.encoding.progressive(Format::Jpeg) {
                options.push("interlace".into());
            }
            if job.encoding.optimize_huffman {
                options.push("optimize-coding".into());
            }
            options.push(format!("background={r} {g} {b}"));
            match job.encoding.chroma {
                crate::Chroma::Cs420 => options.push("subsample-mode=on".into()),
                crate::Chroma::Cs444 => options.push("subsample-mode=off".into()),
                _ => (),
            }
        }
        Format::Png => {
            options.push(format!(
                "compression={}",
                job.format.effort_value(job.effort)
            ));
            if let Some(bits) = job.encoding.depth.bits() {
                options.push(format!("bitdepth={bits}"));
            }
            if job.encoding.progressive(Format::Png) {
                options.push("interlace".into());
            }
        }
        Format::Tiff => options.push(if job.encoding.tiff_deflate {
            "compression=deflate".into()
        } else {
            "compression=none".into()
        }),
    }
    Ok(format!("./{dest}[{}]", options.join(",")))
}

pub(crate) fn vips_save(job: &ImageJob, alias: &str, dest: &str) -> Result<Vec<OsString>> {
    Ok(vec![
        "copy".into(),
        alias.into(),
        vips_target(job, dest)?.into(),
    ])
}

pub(crate) fn vips(job: &ImageJob, dest: &str) -> Result<Vec<OsString>> {
    let target = vips_target(job, dest)?;
    Ok(vips_legacy_pixels(job, &target))
}

/// Keep shrink-on-load and exact legacy sizing when a native metadata stage
/// needs the same pixels as the direct saver.
pub(crate) fn vips_legacy_pixels(job: &ImageJob, target: &str) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(edge) = job.longest_edge {
        add(
            &mut args,
            &[
                "thumbnail",
                "./input",
                target,
                &edge.to_string(),
                "--height",
                &edge.to_string(),
                "--size",
                "down",
                "--fail-on",
                "truncated",
            ],
        );
    } else {
        add(
            &mut args,
            &["autorot", "./input[fail-on=truncated]", target],
        );
    }
    args
}

pub(crate) fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

pub(crate) fn precise_seconds(us: u64) -> String {
    if us.is_multiple_of(1000) {
        seconds(us / 1000)
    } else {
        format!("{}.{:06}", us / 1_000_000, us % 1_000_000)
    }
}

#[derive(Default)]
pub(crate) struct VideoExtras {
    pub audio: Vec<crate::audio::PlannedTrack>,
    pub metadata: crate::metadata::MuxMetadata,
    pub crop: CropInsets,
    pub subtitles: crate::subtitles::SubtitlePlan,
}

/// The quality slider runs 0–51, lower is better. VideoToolbox's `-q:v` runs
/// 1–100, higher is better.
fn videotoolbox_quality(quality: u8) -> u8 {
    let quality = u32::from(quality.min(51));
    (100 - (quality * 99 + 25) / 51) as u8
}

pub(crate) fn ffmpeg(
    job: &VideoJob,
    media: &Media,
    source: &Path,
    output: &OsStr,
    extras: &VideoExtras,
    pass: EncodePass,
) -> Result<Vec<OsString>> {
    use Codec::*;
    let VideoExtras {
        audio,
        metadata,
        crop,
        subtitles,
    } = extras;
    ensure!(
        job.codec.accepts(job.container),
        "The chosen codec does not support this container"
    );
    ensure!(job.effort <= 9, "Invalid encoder effort");
    job.validate_rate()?;
    job.encoder_options.validate(job.codec, job.rate)?;
    let extra_options = crate::extra::Extras::parse(job.codec, &job.extra_options)?;
    ensure!(
        (pass == EncodePass::Single) == (job.passes == PassMode::Single),
        "Invalid video pass for this job"
    );
    let analysis = pass == EncodePass::Analysis;
    let range = job.range()?;
    let mut args = Vec::new();
    add(
        &mut args,
        &[
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
            "-n",
            "-progress",
            "pipe:1",
            "-protocol_whitelist",
            PROTOCOLS,
            "-format_whitelist",
            DEMUXERS,
        ],
    );
    let vaapi = Codec::VAAPI.contains(&job.codec);
    let nvenc = Codec::NVENC.contains(&job.codec);
    if vaapi {
        add(
            &mut args,
            &[
                "-vaapi_device",
                job.device
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("No working VAAPI device selected"))?,
            ],
        );
    }
    if range.start_us > 0 {
        add(&mut args, &["-ss", &precise_seconds(range.start_us)]);
    }
    add(&mut args, &["-i"]);
    args.push(file_url(source));
    if !analysis && !metadata.chapters.is_empty() {
        let chapters = file_url(Path::new(crate::metadata::CHAPTERS_FILE));
        add(
            &mut args,
            &["-f", "ffmetadata", "-protocol_whitelist", "file", "-i"],
        );
        args.push(chapters);
    }
    let staged_base = if metadata.chapters.is_empty() { 1 } else { 2 };
    for input in subtitles.inputs.iter().filter(|_| !analysis) {
        add(
            &mut args,
            &[
                "-protocol_whitelist",
                "file",
                "-f",
                input.kind.demuxer(),
                "-i",
            ],
        );
        args.push(file_url(Path::new(&input.name)));
    }
    if let Some(end) = range.end_us {
        add(&mut args, &["-t", &precise_seconds(end - range.start_us)]);
    }
    add(&mut args, &["-map", "0:V:0", "-c:v", job.codec.encoder()]);
    if audio.is_empty() || analysis {
        add(&mut args, &["-an"]);
    }
    for (index, track) in audio.iter().filter(|_| !analysis).enumerate() {
        audio_args(&mut args, index, track);
    }
    // Disable implicit copying of source tags, including per-stream QuickTime
    // location data. Only typed fields are allowed to cross into the output.
    add(
        &mut args,
        &[
            "-map_metadata:g",
            "-1",
            "-map_metadata:s",
            "-1",
            "-map_chapters",
            if analysis || metadata.chapters.is_empty() {
                "-1"
            } else {
                "1"
            },
        ],
    );
    for (key, value) in metadata.tags.iter().filter(|_| !analysis) {
        add(&mut args, &["-metadata", &format!("{key}={value}")]);
    }
    for (i, track) in subtitles.tracks.iter().filter(|_| !analysis).enumerate() {
        let input = track.input.map_or(0, |input| input + staged_base);
        add(
            &mut args,
            &[
                "-map",
                &format!("{input}:s:{}", track.ordinal),
                &format!("-c:s:{i}"),
                track.encoder,
                &format!("-disposition:s:{i}"),
                track.disposition,
            ],
        );
        let title_tag = if job.container.quicktime() {
            "handler_name"
        } else {
            "title"
        };
        for (key, value) in [("language", &track.language), (title_tag, &track.title)] {
            if let Some(value) = value {
                add(
                    &mut args,
                    &[&format!("-metadata:s:s:{i}"), &format!("{key}={value}")],
                );
            }
        }
    }
    if job.codec != Copy {
        job.filters
            .validate_options(job.codec, job.container, media)?;
        let depth = match job.codec {
            // VideoToolbox takes semi-planar input; ProRes 422 is 10-bit 4:2:2.
            VtHevc10 => "p010le",
            VtProRes => "p210le",
            codec if codec.ten_bit() => "yuv420p10le",
            _ => "yuv420p",
        };
        // FFmpeg applies the source display matrix before our crop, explicit rotation
        // and flip. Stream copy leaves its display matrix intact.
        let geometry = job.geometry();
        let dims = media
            .dimensions
            .context("The video dimensions are unavailable")?;
        let size = geometry.plan_with_crop(media, *crop)?;
        job.encoder_options.validate_level(
            job.codec,
            job.rate,
            size.storage,
            crate::output_fps(job.fps, job.filters, media),
        )?;
        let (w, h) = size.storage;
        let mut filters = job.filters.scan();
        filters.extend(crop.filter(dims)?);
        filters.extend(geometry.orientation_filters());
        if !vaapi {
            filters.push(format!("scale=w={w}:h={h}"));
        }
        let (picture, color) = job.filters.picture(job.codec, job.container, media);
        if vaapi && !picture.is_empty() {
            let (cw, ch) = crop.dimensions(dims)?;
            if cw % 2 != 0 || ch % 2 != 0 {
                filters.push("scale=w=trunc(iw/2)*2:h=trunc(ih/2)*2".into());
            }
        }
        filters.extend(picture);
        if let Some(alias) = &subtitles.burn {
            // The private alias contains only fixed ASCII and a row number. The original
            // filename never reaches FFmpeg's secondary filtergraph parser.
            filters.push(format!("subtitles=filename=./{alias}"));
        }
        match job.fps {
            Fps::Source => add(&mut args, &["-fps_mode", "passthrough"]),
            Fps::Constant(f) | Fps::Peak(f) => {
                ensure!((1..=240).contains(&f), "Frame rate must be 1–240 fps");
                if matches!(job.fps, Fps::Constant(_)) {
                    add(&mut args, &["-fps_mode", "cfr", "-r", &f.to_string()]);
                } else {
                    // FFmpeg rejects -fpsmax alongside non-CFR modes. Keep at
                    // most one frame per peak-rate slot, then delay only frames
                    // that would be too close. Comparing the raw gap to the
                    // last selected frame instead can turn 36 fps into 18 fps
                    // at a 30 fps cap. Round the slot to tolerate coarse input
                    // clocks (33 ms is a normal 30 fps Matroska timestamp).
                    filters.push(format!(
                        "select='isnan(prev_selected_t)+gt(floor(t*{f}+0.5),floor(prev_selected_t*{f}+0.5))'"
                    ));
                    filters.push("settb=AVTB".into());
                    filters.push(format!(
                        "setpts='if(isnan(PREV_OUTPTS),PTS,max(PTS,PREV_OUTPTS+{}))'",
                        1_000_000 / u32::from(f)
                    ));
                    add(&mut args, &["-fps_mode", "vfr", "-enc_time_base", "filter"]);
                }
            }
        }
        if vaapi {
            filters.push(format!(
                "format={},hwupload",
                if job.codec.ten_bit() {
                    "p010le"
                } else {
                    "nv12"
                }
            ));
            filters.push(format!("scale_vaapi=w={w}:h={h}"));
        } else {
            add(&mut args, &["-pix_fmt", depth]);
        }
        let (numerator, denominator) = size.pixel_aspect.terms();
        filters.push(format!("setsar={numerator}/{denominator}:max=65535"));
        add(&mut args, &["-vf", &filters.join(",")]);
        if let Some(color) = color {
            add(
                &mut args,
                &[
                    "-color_primaries",
                    color.primaries,
                    "-color_trc",
                    color.transfer,
                    "-colorspace",
                    color.matrix,
                    "-color_range",
                    color.range,
                ],
            );
        }
        match job.codec.encoder_speed(job.effort) {
            Some(EncoderSpeed::X26x(name)) => add(&mut args, &["-preset", name]),
            Some(EncoderSpeed::Svt(n)) => add(&mut args, &["-preset", &n.to_string()]),
            Some(EncoderSpeed::Vp9(n)) => add(
                &mut args,
                &[
                    "-deadline",
                    "good",
                    "-cpu-used",
                    &if analysis && job.passes == PassMode::Turbo {
                        5
                    } else {
                        n
                    }
                    .to_string(),
                ],
            ),
            Some(EncoderSpeed::Nvenc(n)) => {
                add(
                    &mut args,
                    &[
                        "-gpu",
                        job.device.as_deref().unwrap_or("0"),
                        "-preset",
                        &format!("p{n}"),
                    ],
                );
            }
            None => {}
        }
        match job.rate {
            Rate::Quality(quality) => {
                let value = quality.to_string();
                if vaapi {
                    add(
                        &mut args,
                        &[
                            "-rc_mode",
                            "CQP",
                            "-global_quality",
                            &quality.max(1).to_string(),
                        ],
                    );
                } else if nvenc {
                    add(&mut args, &["-rc", "constqp", "-qp", &value]);
                } else if job.codec == VtProRes {
                    // ProRes has no rate control; its profile sets the quality.
                } else if Codec::VIDEOTOOLBOX.contains(&job.codec) {
                    add(
                        &mut args,
                        &["-q:v", &videotoolbox_quality(quality).to_string()],
                    );
                } else {
                    add(&mut args, &["-crf", &value]);
                    if job.codec == Vp9 {
                        add(&mut args, &["-b:v", "0"]);
                    }
                }
            }
            Rate::Bitrate(_) if job.codec == VtProRes => {}
            Rate::Bitrate(k) => {
                add(&mut args, &["-b:v", &format!("{k}k")]);
            }
        }
        if job.codec == VtProRes {
            add(&mut args, &["-profile:v", "standard"]);
        }
        if let Some(n) = pass.number() {
            add(&mut args, &["-pass", &n.to_string()]);
            if matches!(job.codec, Hevc | Hevc10) {
                add(&mut args, &["-x265-stats", "./x265-pass.log"]);
            } else {
                add(&mut args, &["-passlogfile", "./encode-pass"]);
            }
            if analysis && job.codec == H264 {
                add(
                    &mut args,
                    &[
                        "-fastfirstpass",
                        if job.passes == PassMode::Turbo {
                            "1"
                        } else {
                            "0"
                        },
                    ],
                );
            }
        }
        job.encoder_options
            .append_args(job, pass, &extra_options, &mut args);
    }
    if analysis {
        add(&mut args, &["-f", "null", "-"]);
        return Ok(args);
    }
    if job.container.quicktime() {
        let flags = match (job.faststart, metadata.use_mdta) {
            (true, true) => "+faststart+use_metadata_tags",
            (true, false) => "+faststart",
            (false, true) => "+use_metadata_tags",
            (false, false) => "",
        };
        if !flags.is_empty() {
            add(&mut args, &["-movflags", flags]);
        }
    }
    add(&mut args, &["-f", job.container.muxer()]);
    args.push(output.to_owned());
    Ok(args)
}

fn audio_args(args: &mut Vec<OsString>, index: usize, track: &crate::audio::PlannedTrack) {
    use crate::{AudioCodec, Mixdown};
    let row = &track.settings;
    add(
        args,
        &[
            "-map",
            &format!("0:a:{}", row.source),
            &format!("-c:a:{index}"),
            track.encoder,
        ],
    );
    if let Some(language) = &track.language {
        add(
            args,
            &[
                &format!("-metadata:s:a:{index}"),
                &format!("language={language}"),
            ],
        );
    }
    if track.encoder == "copy" {
        return;
    }
    let mut option = |flag: &str, value: &str| add(args, &[&format!("-{flag}:a:{index}"), value]);
    if let Some(bitrate) = row.bitrate {
        option("b", &format!("{bitrate}k"));
    }
    if let Some(sample_rate) = row.sample_rate {
        option("ar", &sample_rate.to_string());
    }
    if track.multichannel_opus {
        option("mapping_family", "1");
    }
    if row.codec == AudioCodec::HeAac {
        option("profile", "aac_he");
    }
    if row.codec == AudioCodec::Flac16 {
        option("sample_fmt", "s16");
    }
    if row.codec == AudioCodec::Flac24 {
        option("sample_fmt", "s32");
        option("bits_per_raw_sample", "24");
    }
    let mut filters = Vec::new();
    match row.mixdown {
        Mixdown::Source => {}
        Mixdown::Mono => option("ac", "1"),
        Mixdown::Stereo => option("ac", "2"),
        Mixdown::Surround51 => filters.push("aformat=channel_layouts=5.1".into()),
        Mixdown::Dolby => {
            filters.push("aresample=out_chlayout=stereo:matrix_encoding=dolby".into())
        }
        Mixdown::DolbyProLogic => {
            filters.push("aresample=out_chlayout=stereo:matrix_encoding=dplii".into())
        }
    }
    if row.drc != 0 {
        filters.push(format!(
            "acompressor=threshold=0.125:ratio={}.{}",
            row.drc / 10,
            row.drc % 10
        ));
    }
    if row.gain_db != 0 {
        filters.push(format!("volume={}dB", row.gain_db));
    }
    if !filters.is_empty() {
        option("filter", &filters.join(","));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    #[test]
    fn image_options_map_to_specific_saver_arguments() {
        use crate::{BitDepth, Chroma, ImageEncoding};
        let mut image = ImageJob {
            format: Format::Avif,
            quality: 71,
            effort: 6,
            encoding: ImageEncoding {
                depth: BitDepth::Ten,
                chroma: Chroma::Cs422,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            vips_target(&image, "output.avif").unwrap(),
            r#"./output.avif[keep=icc,Q=71,compression=av1,bitdepth=10,options="speed=3,chroma=422"]"#
        );
        image.format = Format::Heic;
        assert_eq!(
            vips_target(&image, "output.heic").unwrap(),
            r#"./output.heic[keep=icc,Q=71,compression=hevc,bitdepth=10,options="preset=slow,chroma=422"]"#
        );
        image.format = Format::Jpeg;
        image.encoding.depth = BitDepth::Auto;
        image.encoding.chroma = Chroma::Cs444;
        image.encoding.progressive = Some(false);
        image.encoding.optimize_huffman = false;
        assert_eq!(
            vips_target(&image, "output.jpg").unwrap(),
            "./output.jpg[keep=icc,Q=71,background=255 255 255,subsample-mode=off]"
        );
        image.format = Format::Png;
        image.encoding.depth = BitDepth::Sixteen;
        image.encoding.progressive = Some(true);
        assert_eq!(
            vips_target(&image, "output.png").unwrap(),
            "./output.png[keep=icc,compression=6,bitdepth=16,interlace]"
        );
        image.format = Format::Tiff;
        image.encoding.tiff_deflate = false;
        assert_eq!(
            vips_target(&image, "output.tiff").unwrap(),
            "./output.tiff[keep=icc,compression=none]"
        );
    }

    fn media() -> Media {
        Media {
            dimensions: Some((640, 360)),
            ..Media::default()
        }
    }

    #[test]
    fn audio_options_are_scoped_to_the_output_row_and_copy_has_no_filters() {
        use crate::{AudioCodec, AudioStream, AudioTrack, Mixdown, Tools};
        let source = [
            AudioStream {
                codec: Some("aac".into()),
                ..AudioStream::default()
            },
            AudioStream::default(),
        ];
        let job = VideoJob {
            audio_tracks: Some(vec![
                AudioTrack {
                    source: 1,
                    codec: AudioCodec::Opus,
                    bitrate: Some(96),
                    mixdown: Mixdown::DolbyProLogic,
                    sample_rate: Some(24000),
                    gain_db: -6,
                    drc: 15,
                },
                AudioTrack {
                    source: 0,
                    codec: AudioCodec::Passthrough,
                    ..AudioTrack::default()
                },
            ]),
            ..VideoJob::default()
        };
        let audio = job
            .audio_plan(&Tools::test_audio(["libopus"]), &source)
            .unwrap();
        let args = ffmpeg(
            &job,
            &media(),
            Path::new("input"),
            "output.mp4".as_ref(),
            &VideoExtras {
                audio,
                ..VideoExtras::default()
            },
            EncodePass::Single,
        )
        .unwrap();
        for (option, value) in [
            ("-map", "0:a:1"),
            ("-c:a:0", "libopus"),
            ("-b:a:0", "96k"),
            ("-ar:a:0", "24000"),
            (
                "-filter:a:0",
                "aresample=out_chlayout=stereo:matrix_encoding=dplii,acompressor=threshold=0.125:ratio=1.5,volume=-6dB",
            ),
            ("-map", "0:a:0"),
            ("-c:a:1", "copy"),
        ] {
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == option && pair[1] == value),
                "{option} {value}"
            );
        }
        assert!(
            args.iter()
                .all(|arg| arg != "-filter:a:1" && arg != "-ar:a:1")
        );
    }

    #[test]
    fn arguments_keep_filename_bytes_and_prevent_demuxer_and_option_injection() {
        let name = OsString::from_vec(b"-a\n:http:\xff.MOV".to_vec());
        let job = VideoJob {
            start_ms: 250,
            end_ms: Some(1500),
            ..VideoJob::default()
        };
        let args = ffmpeg(
            &job,
            &media(),
            Path::new(&name),
            "encoded.mp4".as_ref(),
            &VideoExtras::default(),
            EncodePass::Single,
        )
        .unwrap();
        assert_eq!(
            args[args.iter().position(|item| item == "-i").unwrap() + 1].as_bytes(),
            b"file:./-a\n:http:\xff.MOV"
        );
        for expected in [
            ["-ss", "0.250"],
            ["-t", "1.250"],
            ["-protocol_whitelist", PROTOCOLS],
            ["-format_whitelist", DEMUXERS],
        ] {
            assert!(
                args.windows(2)
                    .any(|pair| pair[0] == expected[0] && pair[1] == expected[1])
            );
        }
    }

    #[test]
    fn analysis_has_only_video_and_both_passes_share_private_codec_specific_logs() {
        let job_for = |codec, passes| VideoJob {
            codec,
            passes,
            rate: Rate::Bitrate(700),
            ..VideoJob::default()
        };
        let mut extras = VideoExtras::default();
        extras.subtitles.burn = Some("normalized-0.ass".into());
        let args = |job: &VideoJob, phase| {
            ffmpeg(
                job,
                &media(),
                Path::new("test.mp4"),
                "encoded.mp4".as_ref(),
                &extras,
                phase,
            )
            .unwrap()
        };
        for (codec, prefix, log) in [
            (Codec::H264, "-passlogfile", "./encode-pass"),
            (Codec::Hevc10, "-x265-stats", "./x265-pass.log"),
            (Codec::Av1, "-passlogfile", "./encode-pass"),
            (Codec::Vp9, "-passlogfile", "./encode-pass"),
        ] {
            let mode = if codec.supports_turbo_first_pass() {
                PassMode::Turbo
            } else {
                PassMode::TwoPass
            };
            let job = job_for(codec, mode);
            let first = args(&job, EncodePass::Analysis);
            let final_pass = args(&job, EncodePass::Final);
            let option = |args: &[OsString], key: &str, value: &str| {
                args.windows(2)
                    .any(|words| words[0] == key && words[1] == value)
            };
            for pair in [&first, &final_pass] {
                assert!(option(pair, prefix, log));
                assert!(option(pair, "-b:v", "700k"));
                assert!(pair.iter().any(|arg| {
                    arg.to_string_lossy()
                        .contains("subtitles=filename=./normalized-0.ass")
                }));
            }
            assert!(option(&first, "-pass", "1"));
            assert!(option(&final_pass, "-pass", "2"));
            assert_eq!(first.last().unwrap(), "-");
            assert!(
                !first
                    .iter()
                    .any(|arg| arg == "encoded.mp4" || arg == "-movflags")
            );
            assert_eq!(final_pass.last().unwrap(), "encoded.mp4");
            match codec {
                Codec::H264 => assert!(option(&first, "-fastfirstpass", "1")),
                Codec::Hevc10 => assert!(option(&first, "-x265-params", "slow-firstpass=0")),
                Codec::Vp9 => assert!(option(&first, "-cpu-used", "5")),
                _ => (),
            }
        }
        assert!(
            job_for(Codec::Av1, PassMode::Turbo)
                .validate_rate()
                .is_err()
        );
        assert!(
            job_for(Codec::VaapiH264, PassMode::TwoPass)
                .validate_rate()
                .is_err()
        );
        assert!(
            VideoJob {
                passes: PassMode::TwoPass,
                ..VideoJob::default()
            }
            .validate_rate()
            .is_err()
        );
    }

    #[test]
    fn video_geometry_filters_follow_rotation_and_use_the_hardware_scaler() {
        use crate::{Anamorphic, PixelAspect, Rotation, VideoGeometry, VideoSize};
        let mut job = VideoJob {
            codec: Codec::VaapiH264,
            device: Some("/dev/dri/renderD128".into()),
            geometry: Some(VideoGeometry {
                size: VideoSize::Custom {
                    width: 360,
                    height: 640,
                    keep_aspect: false,
                },
                anamorphic: Anamorphic::Custom(PixelAspect::new(3, 2).unwrap()),
                rotation: Rotation::Clockwise90,
                flip: true,
                crop: crate::CropMode::None,
                never_upscale: false,
            }),
            ..VideoJob::default()
        };
        let check = |job: &VideoJob| {
            ffmpeg(
                job,
                &media(),
                Path::new("in"),
                "out.mp4".as_ref(),
                &VideoExtras::default(),
                EncodePass::Single,
            )
            .unwrap()
        };
        assert!(check(&job).windows(2).any(|pair| pair[0] == "-vf" && pair[1] == "transpose=clock,hflip,format=nv12,hwupload,scale_vaapi=w=360:h=640,setsar=3/2:max=65535"));
        job.codec = Codec::H264;
        assert!(check(&job).windows(2).any(|pair| pair[0] == "-vf"
            && pair[1] == "transpose=clock,hflip,scale=w=360:h=640,setsar=3/2:max=65535"));
        job.codec = Codec::Copy;
        assert!(check(&job).iter().all(|arg| arg != "-vf"));
    }
}
