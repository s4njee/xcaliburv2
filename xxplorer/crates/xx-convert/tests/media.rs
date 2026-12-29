use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::process::{Command, Stdio};

use xx_convert::{Codec, Format, Job, Tools, VideoJob, execute, image_preset, probe_video};
use xx_ops::JobControl;

fn fixture_name(bytes: &[u8]) -> std::ffi::OsString {
    // APFS requires UTF-8. Keep ambiguous punctuation and newlines in both fixtures.
    #[cfg(target_os = "macos")]
    return String::from_utf8_lossy(bytes).into_owned().into();
    #[cfg(target_os = "linux")]
    return std::ffi::OsString::from_vec(bytes.to_vec());
    // Windows' names have no colons or newlines either.
    #[cfg(windows)]
    (String::from_utf8_lossy(bytes).chars())
        .map(|c| if c == ':' || c.is_control() { '_' } else { c })
        .collect::<String>()
        .into()
}

fn tool_fails(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
}
fn run(command: &mut Command) {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn clean(dir: &Path) {
    assert!(!fs::read_dir(dir).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".xxpart-")
    }));
}

#[test]
fn extra_options_are_checked_by_native_encoders_before_publication() {
    use xx_convert::{Container, Output, validate_video_extras};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping extra options fixture: FFmpeg with libx264 and FFprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join(fixture_name(b"-native test:\n'\xff.mp4"));
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=24:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ])
        .arg(&source));
    let control = JobControl::default();
    let media = probe_video(tools, &source, &control).unwrap();
    let before = fs::metadata(&source).unwrap().modified().unwrap();
    if tools.video_available(Codec::Hevc10) {
        let invalid = VideoJob {
            codec: Codec::Hevc10,
            effort: 2,
            extra_options: "bframes=16:rc-lookahead=1".into(),
            output: Output {
                subfolder: Some("not created".into()),
                ..Output::default()
            },
            ..Default::default()
        };
        // Both values are individually legal. x265 rejects this combination.
        assert!(
            invalid
                .codec
                .check_extra_options(&invalid.extra_options)
                .is_ok()
        );
        let diagnostic = validate_video_extras(tools, &source, &media, &invalid, &control)
            .unwrap_err()
            .to_string();
        assert!(diagnostic.contains("Lookahead depth"), "{diagnostic}");
        assert!(
            execute(
                tools,
                &Job::video(invalid),
                std::slice::from_ref(&source),
                &control,
                |_| {}
            )
            .is_err()
        );
        assert!(!tmp.path().join("not created").exists());
    }
    let mut settings = vec![
        (Codec::H264, "keyint=4:scenecut=0", None),
        (
            Codec::Hevc10,
            "aq-mode=3:psy-rd=2.0:no-sao=1:keyint=4",
            None,
        ),
        (Codec::Av1Ten, "film-grain=5:film-grain-denoise=0", None),
        (Codec::Vp9, "row-mt=1:tile-columns=1", None),
    ];
    if let Some(card) = tools
        .hardware
        .iter()
        .find(|card| card.codec == Codec::VaapiH264)
    {
        settings.push((card.codec, "async_depth=2", Some(card.device.clone())));
    }
    for (codec, text, device) in settings {
        if !tools.video_available(codec) {
            eprintln!("Skipping {codec:?}: its encoder is unavailable");
            continue;
        }
        let job = VideoJob {
            codec,
            device,
            container: Container::Mkv,
            effort: 2,
            extra_options: text.to_owned(),
            ..Default::default()
        };
        validate_video_extras(tools, &source, &media, &job, &control)
            .unwrap_or_else(|error| panic!("{codec:?}: {error:#}"));
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
        let output = execute(
            tools,
            &Job::video(job),
            std::slice::from_ref(&source),
            &control,
            |_| {},
        )
        .unwrap_or_else(|error| panic!("{codec:?}: {error:#}"))
        .outputs
        .remove(0);
        if matches!(codec, Codec::H264 | Codec::Hevc10) {
            let observed = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "packet=flags",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&output)
                .output()
                .unwrap();
            assert!(observed.status.success());
            assert!(
                String::from_utf8_lossy(&observed.stdout)
                    .lines()
                    .filter(|a| a.starts_with('K'))
                    .count()
                    >= 10
            );
        }
        fs::remove_file(output).unwrap();
        clean(tmp.path());
    }
    assert_eq!(fs::metadata(source).unwrap().modified().unwrap(), before);
}

#[test]
fn native_encoder_options_reach_real_software_and_detected_hardware() {
    use xx_convert::{Container, EncoderOptions, Level, PassMode, Profile, Rate, Tune};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!(
            "Skipping encoder settings fixture: ffmpeg with libx264 and ffprobe are required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("encoder settings.mp4");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=24:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ])
        .arg(&source));
    let control = JobControl::default();
    let check = |codec, profile, tune, expected_profile, expected_level, device, passes| {
        let video = VideoJob {
            codec,
            container: Container::Mkv,
            effort: 2,
            passes,
            rate: if passes == PassMode::Single {
                Rate::Quality(24)
            } else {
                Rate::Bitrate(700)
            },
            encoder_options: EncoderOptions {
                tune,
                profile,
                level: Some(Level(41)),
            },
            device,
            ..Default::default()
        };
        let [output] = execute(
            tools,
            &Job::video(video),
            std::slice::from_ref(&source),
            &control,
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{codec:?} {profile:?}: {err:#}"))
        .outputs
        .try_into()
        .unwrap();
        let captured = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=profile,level,pix_fmt",
                "-of",
                "compact=p=0",
            ])
            .arg(&output)
            .output()
            .unwrap();
        assert!(captured.status.success());
        let facts = String::from_utf8_lossy(&captured.stdout);
        assert!(
            facts
                .trim()
                .split('|')
                .any(|field| field == format!("profile={expected_profile}")),
            "{codec:?}: {facts}"
        );
        assert!(
            facts
                .trim()
                .split('|')
                .any(|field| field == format!("level={expected_level}")),
            "{codec:?}: {facts}"
        );
        if Codec::ten_bit(codec) {
            assert!(facts.contains("10le"), "{codec:?}: {facts}");
        }
        fs::remove_file(output).unwrap();
    };
    for (codec, profile, tune, name, level, passes) in [
        (
            Codec::H264,
            Profile::Baseline,
            Tune::Animation,
            "Constrained Baseline",
            41,
            PassMode::Single,
        ),
        (
            Codec::Hevc10,
            Profile::Auto,
            Tune::Grain,
            "Main 10",
            123,
            PassMode::Turbo,
        ),
        (
            Codec::Av1Ten,
            Profile::Auto,
            Tune::Ssim,
            "Main",
            9,
            PassMode::Single,
        ),
        (
            Codec::Vp9,
            Profile::Auto,
            Tune::Screen,
            "Profile 0",
            -99,
            PassMode::Single,
        ),
    ] {
        if !tools.video_available(codec) {
            eprintln!("Skipping {codec:?}: its encoder is unavailable");
            continue;
        }
        check(codec, profile, tune, name, level, None, passes);
    }
    for hardware in &tools.hardware {
        let codec = hardware.codec;
        let device = Some(hardware.device.clone());
        let encoder = match codec {
            Codec::VaapiH264 | Codec::NvencH264 => {
                for (profile, name) in [
                    (Profile::Baseline, "Constrained Baseline"),
                    (Profile::Main, "Main"),
                    (Profile::High, "High"),
                ] {
                    if tools.profile_available(codec, device.as_deref(), profile) {
                        check(
                            codec,
                            profile,
                            Tune::None,
                            name,
                            41,
                            device.clone(),
                            PassMode::Single,
                        );
                    }
                }
                continue;
            }
            Codec::VaapiHevc10 => ("Main 10", 123),
            Codec::VaapiHevc | Codec::NvencHevc => ("Main", 123),
            Codec::VaapiAv1 | Codec::VaapiAv1Ten | Codec::NvencAv1 => ("Main", 9),
            _ => continue,
        };
        check(
            codec,
            Profile::Auto,
            Tune::None,
            encoder.0,
            encoder.1,
            device,
            PassMode::Single,
        );
    }
}

#[test]
fn video_size_cards_report_packet_sizes_and_real_settings() {
    use xx_convert::{
        AudioCodec, AudioTrack, Rate, SizeBasis, VideoRange, estimate_video, measure_video_source,
    };

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping size fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join(fixture_name(b"-source:'\n\xff.mp4"));
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=24:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=1760:r=48000:d=3",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "libx264",
            "-bf",
            "3",
            "-c:a",
            "aac",
            "-b:a:0",
            "64k",
            "-b:a:1",
            "128k",
        ])
        .arg(&source));
    let ctrl = JobControl::default();
    let media = probe_video(tools, &source, &ctrl).unwrap();
    let whole =
        measure_video_source(tools, &source, &media, VideoRange::default(), false, &ctrl).unwrap();
    let length = fs::metadata(&source).unwrap().len();
    assert_eq!(whole.bytes, length);
    assert!(whole.whole_file);
    let selected = VideoRange {
        start_us: 400_000,
        end_us: Some(1_500_000),
    };
    let measured = measure_video_source(tools, &source, &media, selected, true, &ctrl).unwrap();
    assert!(!measured.whole_file);
    let packet_bytes = |stream: &str| {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                stream,
                "-show_entries",
                "packet=pts_time,size",
                "-of",
                "csv=p=0",
            ])
            .arg(&source)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split(',');
                let pts: f64 = fields.next()?.parse().ok()?;
                let bytes: u64 = fields.next()?.parse().ok()?;
                (0.4..1.5).contains(&pts).then_some(bytes)
            })
            .sum::<u64>()
    };
    let video_bytes = packet_bytes("v:0");
    let a0 = packet_bytes("a:0");
    let a1 = packet_bytes("a:1");
    assert_eq!(measured.bytes, video_bytes + a0 + a1);
    let mut job = VideoJob {
        codec: Codec::Copy,
        audio_tracks: Some(vec![AudioTrack {
            source: 1,
            codec: AudioCodec::Passthrough,
            ..Default::default()
        }]),
        ..VideoJob::default()
    };
    job.set_range(selected);
    let copy = estimate_video(tools, &source, &media, &job, Some(&measured), &ctrl).unwrap();
    assert_eq!(copy.basis, SizeBasis::CopiedStreams);
    assert_eq!(copy.bytes, video_bytes + a1);
    job.codec = Codec::H264;
    job.rate = Rate::Bitrate(800);
    let target = estimate_video(tools, &source, &media, &job, Some(&measured), &ctrl).unwrap();
    assert_eq!(target.basis, SizeBasis::TargetBitrate);
    assert_eq!(target.bytes, 110_000 + a1);
    job.rate = Rate::Quality(24);
    let sampled = estimate_video(tools, &source, &media, &job, None, &ctrl).unwrap();
    assert_eq!(sampled.basis, SizeBasis::WholeEncode);
    assert_eq!(sampled.duration_us, 1_100_000);
    assert_eq!(
        fs::read_dir(tmp.path()).unwrap().count(),
        1,
        "Sampling must not stage near the source"
    );
    let output = execute(
        tools,
        &Job::video(job),
        std::slice::from_ref(&source),
        &ctrl,
        |_| {},
    )
    .unwrap()
    .outputs
    .remove(0);
    assert_eq!(sampled.bytes, fs::metadata(output).unwrap().len());
    assert_eq!(fs::metadata(&source).unwrap().len(), length);
    ctrl.cancel();
    assert!(measure_video_source(tools, &source, &media, selected, true, &ctrl).is_err());
}

#[test]
fn software_two_pass_bitrate_encodes_a_trim_and_keeps_opus_audio() {
    use xx_convert::{AudioCodec, Container, EncodePass, PassMode, Progress, Rate};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping two-pass fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join(fixture_name(b"two passes : ' source.mp4"));
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=24:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ])
        .arg(&src));
    for (codec, container, passes, name) in [
        (Codec::H264, Container::Mp4, PassMode::TwoPass, "h264"),
        (Codec::H264, Container::Mkv, PassMode::Turbo, "h264"),
        (Codec::Hevc10, Container::Mkv, PassMode::Turbo, "hevc"),
        (Codec::Av1Ten, Container::WebM, PassMode::TwoPass, "av1"),
        (Codec::Vp9, Container::WebM, PassMode::Turbo, "vp9"),
    ] {
        if !tools.video_available(codec) || !tools.audio_available(AudioCodec::Opus, container) {
            eprintln!("Skipping {codec:?}: its encoder or libopus is unavailable");
            continue;
        }
        let video = VideoJob {
            codec,
            container,
            start_ms: 500,
            end_ms: Some(3500),
            rate: Rate::Bitrate(450),
            passes,
            effort: 2,
            audio_codec: AudioCodec::Opus,
            ..VideoJob::default()
        };
        let mut progress = Vec::new();
        let ctrl = JobControl::default();
        let dest = execute(
            tools,
            &Job::video(video),
            std::slice::from_ref(&src),
            &ctrl,
            |event| {
                if let Progress::Encoding {
                    pass,
                    elapsed_ms,
                    duration_ms,
                    ..
                } = event
                {
                    progress.push((pass, elapsed_ms, duration_ms));
                }
            },
        )
        .unwrap_or_else(|e| panic!("{codec:?} {passes:?}: {e:#}"))
        .outputs
        .remove(0);
        assert!(progress.contains(&(EncodePass::Analysis, 0, Some(6000))));
        assert!(progress.contains(&(EncodePass::Final, 3000, Some(6000))));
        assert!(progress.windows(2).all(|pair| pair[0].1 <= pair[1].1));
        let output = probe_video(tools, &dest, &ctrl).unwrap();
        assert_eq!(output.codec.as_deref(), Some(name));
        assert_eq!(output.audio[0].codec.as_deref(), Some("opus"));
        assert_eq!(output.ten_bit, codec.ten_bit());
        assert!(
            output.duration_ms.is_some_and(|ms| ms.abs_diff(3000) <= 42),
            "{codec:?}: {:?}",
            output.duration_ms
        );
        assert_eq!(
            fs::metadata(&src).unwrap().modified().unwrap(),
            fs::metadata(&dest).unwrap().modified().unwrap()
        );
        clean(tmp.path());
        assert!(
            !fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .any(|file| file.file_name().to_string_lossy().contains("pass.log"))
        );
    }
}

#[test]
fn frame_ranges_use_exact_cfr_and_vfr_timestamps_in_real_encodes() {
    use xx_convert::{Rate, index_video_frames};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping frame range fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ctrl = JobControl::default();
    let decode = |path: &Path| {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-fps_mode",
                "passthrough",
                "-an",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let (frames, tail) = out.stdout.as_chunks::<{ 16 * 16 * 3 / 2 }>();
        assert!(tail.is_empty());
        frames.iter().map(|frame| frame[0]).collect::<Vec<_>>()
    };
    for (name, variable) in [
        ("fractional.mp4", false),
        ("rounded.mkv", false),
        ("variable.mkv", true),
    ] {
        let source = dir.path().join(name);
        let mut generate = Command::new("ffmpeg");
        generate.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=16x16:r=30000/1001:d=1,geq=lum='32+N*6':cb=128:cr=128",
        ]);
        if variable {
            generate.args([
                "-vf",
                "select='not(eq(mod(n,5),2))'",
                "-fps_mode",
                "passthrough",
            ]);
        }
        run(generate.args(["-c:v", "libx264", "-crf", "0"]).arg(&source));
        let media = probe_video(tools, &source, &ctrl).unwrap();
        let index = index_video_frames(tools, &source, &media, &ctrl).unwrap();
        let source_frames = decode(&source);
        assert_eq!(index.count(), source_frames.len());
        if variable {
            assert!(index.timestamp(3).unwrap() - index.timestamp(2).unwrap() > 65_000);
        } else if name.ends_with(".mp4") {
            assert_eq!(index.timestamp(5), Some(133_467));
        }
        let mut video = VideoJob {
            rate: Rate::Quality(0),
            ..VideoJob::default()
        };
        video.set_range(index.range(5, 10).unwrap());
        let out = execute(tools, &Job::video(video), &[source], &ctrl, |_| {})
            .unwrap_or_else(|e| panic!("{e:#}"))
            .outputs
            .remove(0);
        assert_eq!(decode(&out), source_frames[4..10], "{name}");
    }
}

#[test]
fn subtitle_tracks_clip_keep_and_burn_with_byte_paths() {
    use xx_convert::{ChapterMode, Container, SubtitleSource, SubtitleTrack, VideoMetadata};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264)
        || tool_fails("ffprobe")
        || !tools.filter_available("subtitles")
        || ["ass", "srt", "mov_text"]
            .iter()
            .any(|name| !tools.subtitle_encoder_available(name))
    {
        eprintln!("Skipping subtitle fixture: requires libass, ass, srt and mov_text");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = |name| dir.path().join(name);
    let embedded = file("english.srt");
    fs::write(&embedded, "1\n00:00:00,250 --> 00:00:00,900\nEmbedded starts early\n\n2\n00:00:01,250 --> 00:00:01,750\nEmbedded ends late\n").unwrap();
    let chapters = file("chapters.txt");
    fs::write(
        &chapters,
        ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=2000\ntitle=First\n",
    )
    .unwrap();
    let source = dir.path().join(fixture_name(b"'beach:take, one\xff.mkv"));
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x240:r=20:d=2",
            "-i",
        ])
        .arg(&embedded)
        .args(["-f", "ffmetadata", "-i"])
        .arg(&chapters)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:s",
            "-map_chapters",
            "2",
            "-c:v",
            "libx264",
            "-c:s",
            "srt",
            "-metadata:s:s:0",
            "language=eng",
            "-metadata:s:s:0",
            "title=Original English",
            "-disposition:s:0",
            "default+forced",
        ])
        .arg(&source));
    let sidecar = dir.path().join(fixture_name(b"sidecar'part:1,2\xff.VTT"));
    fs::write(
        &sidecar,
        "WEBVTT\n\n00:00:00.600 --> 00:00:01.700\nVisible sidecar\n",
    )
    .unwrap();
    let ctrl = JobControl::default();
    let probe = |path: &Path| probe_video(tools, path, &ctrl).unwrap();
    let input = probe(&source);
    assert_eq!(input.subtitles.len(), 1);
    assert_eq!(input.subtitles[0].language.as_deref(), Some("eng"));
    assert_eq!(
        input.subtitles[0].title.as_deref(),
        Some("Original English")
    );
    assert!(input.subtitles[0].default && input.subtitles[0].forced);

    let mut video = VideoJob {
        start_ms: 500,
        end_ms: Some(1500),
        audio: false,
        metadata: Some(VideoMetadata {
            chapters: ChapterMode::Source,
            ..VideoMetadata::default()
        }),
        subtitles: vec![
            SubtitleTrack {
                source: SubtitleSource::Embedded(0),
                keep: true,
                burn: false,
                default: false,
            },
            SubtitleTrack {
                source: SubtitleSource::Sidecar(sidecar.clone()),
                keep: true,
                burn: true,
                default: true,
            },
        ],
        ..VideoJob::default()
    };
    let convert = |job: &VideoJob| {
        execute(
            tools,
            &Job::video(job.clone()),
            std::slice::from_ref(&source),
            &ctrl,
            |_| {},
        )
        .unwrap_or_else(|e| panic!("{e:#}"))
        .outputs
        .remove(0)
    };
    let mp4 = convert(&video);
    let converted = probe(&mp4);
    assert_eq!(converted.chapters.len(), 1);
    assert_eq!(
        converted
            .subtitles
            .iter()
            .map(|r| r.codec.as_str())
            .collect::<Vec<_>>(),
        ["mov_text", "mov_text"]
    );
    assert_eq!(converted.subtitles[0].language.as_deref(), Some("eng"));
    assert_eq!(
        converted.subtitles[0].title.as_deref(),
        Some("Original English")
    );
    assert!(!converted.subtitles[0].default);
    assert!(converted.subtitles[1].default);

    let cues = |index| {
        let cap = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&mp4)
            .args([
                "-map",
                &format!("0:s:{index}"),
                "-c:s",
                "srt",
                "-f",
                "srt",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            cap.status.success(),
            "{}",
            String::from_utf8_lossy(&cap.stderr)
        );
        String::from_utf8(cap.stdout).unwrap()
    };
    let embedded = cues(0);
    assert!(
        embedded.contains("00:00:00,000 --> 00:00:00,400"),
        "{embedded}"
    );
    assert!(
        embedded.contains("00:00:00,750 --> 00:00:01,000"),
        "{embedded}"
    );
    assert!(cues(1).contains("00:00:00,100 --> 00:00:01,000"));
    let bright = |at| {
        let cap = Command::new("ffmpeg")
            .args(["-v", "error", "-ss", at, "-i"])
            .arg(&mp4)
            .args(["-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert!(cap.status.success() && !cap.stdout.is_empty());
        cap.stdout.into_iter().filter(|&pixel| pixel > 150).count()
    };
    assert_eq!(bright("0"), 0);
    assert!(
        bright("0.35") > 30,
        "the burned subtitle must appear in decoded pixels"
    );

    video.codec = Codec::Copy;
    video.container = Container::Mkv;
    video.start_ms = 0;
    video.end_ms = None;
    video.subtitles[1].burn = false;
    let styled = file("lettered subtitles.ASS");
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(file("english.srt"))
        .args(["-c:s", "ass"])
        .arg(&styled));
    video.subtitles.push(SubtitleTrack {
        source: SubtitleSource::Sidecar(styled),
        keep: true,
        burn: false,
        default: false,
    });
    fs::write(
        &sidecar,
        "WEBVTT\n\n00:00:00.600 --> 00:00:05.700\nClipped at the video end\n",
    )
    .unwrap();
    let mkv = probe(&convert(&video));
    assert_eq!(
        mkv.subtitles
            .iter()
            .map(|s| s.codec.as_str())
            .collect::<Vec<_>>(),
        ["subrip", "webvtt", "ass"]
    );
    assert!(mkv.subtitles[0].forced);
    assert_eq!(mkv.duration_ms, Some(2000));

    if tools.video_available(Codec::Vp9) && tools.subtitle_encoder_available("webvtt") {
        video.codec = Codec::Vp9;
        video.container = Container::WebM;
        let webm = probe(&convert(&video));
        assert_eq!(
            webm.subtitles
                .iter()
                .map(|s| s.codec.as_str())
                .collect::<Vec<_>>(),
            ["webvtt", "webvtt", "webvtt"]
        );
    }
    clean(dir.path());
}

/// MAC-Z6: an HLG clip is labelled from its own `colr` box when FFprobe loses the transfer
/// (Homebrew's FFmpeg 9.0.2 reports "unknown"). Needs only x265, so it runs on the Mac.
#[test]
fn hlg_clips_are_labelled_even_where_ffprobe_drops_the_tags() {
    let tools = Tools::cached();
    if !tools.video_available(Codec::Hevc10) || tool_fails("ffprobe") {
        eprintln!("Skipping HLG label fixture: requires ffmpeg with x265");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("hlg.mov");
    run(Command::new("ffmpeg").args([
        "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=64x64:r=5:d=1",
        "-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1",
        "-x265-params", "pools=none:frame-threads=1:log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
        "-color_trc", "arib-std-b67", "-color_primaries", "bt2020", "-colorspace", "bt2020nc", "-movflags", "+write_colr",
    ]).arg(&source));
    let media = probe_video(tools, &source, &JobControl::default()).unwrap();
    assert_eq!(media.hdr, Some("HLG"));
    assert_eq!(media.color.transfer.as_deref(), Some("arib-std-b67"));
    assert_eq!(media.color.primaries.as_deref(), Some("bt2020"));
}

#[test]
fn hdr_filters_map_hlg_pixels_to_sdr_and_keep_hlg_in_main10() {
    use xx_convert::{Container, ToneMap, VideoFilters};

    let tools = Tools::cached();
    let requires = ["zscale", "tonemap", "sidedata"];
    if !tools.video_available(Codec::H264)
        || !tools.video_available(Codec::Hevc10)
        || tool_fails("ffprobe")
        || requires.iter().any(|f| !tools.filter_available(f))
    {
        eprintln!(
            "Skipping HDR fixture: requires ffmpeg with x264, x265, zscale, tonemap and sidedata"
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("hlg-ramp.mov");
    run(Command::new("ffmpeg").args([
        "-v", "error", "-f", "lavfi", "-i",
        "nullsrc=s=160x96:r=8:d=1,format=yuv420p10le,geq=lum='64+876*X/(W-1)':cb='512':cr='512'",
        "-c:v", "libx265", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1",
        "-x265-params", "pools=none:frame-threads=1:log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc:max-cll=1000,200:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,50)",
        "-color_trc", "arib-std-b67", "-color_primaries", "bt2020", "-colorspace", "bt2020nc", "-movflags", "+write_colr",
    ]).arg(&source));
    let control = JobControl::default();
    let input = probe_video(tools, &source, &control).unwrap();
    assert_eq!(input.hdr, Some("HLG"));
    let encode = |codec, container, tone_map| {
        let job = Job::video(VideoJob {
            codec,
            container,
            effort: 0,
            filters: VideoFilters {
                tone_map,
                ..VideoFilters::default()
            },
            ..VideoJob::default()
        });
        execute(tools, &job, std::slice::from_ref(&source), &control, |_| {})
            .unwrap_or_else(|e| panic!("{e:#}"))
            .outputs
            .remove(0)
    };
    let sdr = encode(Codec::H264, Container::Mp4, ToneMap::Automatic);
    let tags = probe_video(tools, &sdr, &control).unwrap();
    assert_eq!(tags.hdr, None);
    assert!(!tags.ten_bit);
    assert_eq!(tags.color.primaries.as_deref(), Some("bt709"));
    assert_eq!(tags.color.matrix.as_deref(), Some("bt709"));
    assert_eq!(tags.color.transfer.as_deref(), Some("bt709"));
    let hlg = encode(Codec::Hevc10, Container::Mkv, ToneMap::Off);
    let tags = probe_video(tools, &hlg, &control).unwrap();
    assert_eq!(tags.hdr, Some("HLG"));
    assert!(tags.ten_bit);
    assert_eq!(tags.color.primaries.as_deref(), Some("bt2020"));
    assert_eq!(tags.color.matrix.as_deref(), Some("bt2020nc"));
    let no_map = encode(Codec::H264, Container::Mp4, ToneMap::Off);
    let luma = |path: &Path| {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "yuv420p",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout[40 * 160..41 * 160].to_vec()
    };
    let (mapped, untouched) = (luma(&sdr), luma(&no_map));
    assert!(
        mapped[120].abs_diff(untouched[120]) > 12,
        "SDR must alter the highlight curve, not just tags: {} vs {}",
        mapped[120],
        untouched[120]
    );
    assert!(
        mapped[142] > mapped[36].saturating_add(50),
        "SDR must retain visible contrast"
    );
    let side_data = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame_side_data=side_data_type",
            "-of",
            "csv=p=0",
        ])
        .arg(&sdr)
        .output()
        .unwrap();
    assert!(side_data.status.success());
    let side_data = String::from_utf8_lossy(&side_data.stdout);
    assert!(!side_data.contains("Mastering display") && !side_data.contains("Content light"));
    clean(tmp.path());
}

#[test]
fn video_field_filters_bob_interlaced_frames_and_run_the_picture_chain() {
    use xx_convert::{
        ColorSpace, Deinterlace, DeinterlaceMode, Denoise, InterlaceDetection, Strength,
        VideoFilters,
    };

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264)
        || tool_fails("ffprobe")
        || [
            "idet",
            "bwdif",
            "hqdn3d",
            "deblock",
            "unsharp",
            "colorspace",
            "hue",
        ]
        .iter()
        .any(|f| !tools.filter_available(f))
    {
        eprintln!("Skipping field filter fixture: ffmpeg build lacks a required filter");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("interlaced.mkv");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x96:r=60:d=1,tinterlace=mode=interleave_top",
            "-c:v",
            "ffv1",
        ])
        .arg(&source));
    let control = JobControl::default();
    let input = probe_video(tools, &source, &control).unwrap();
    assert_eq!(input.frame_rate, Some(30.));
    let job = Job::video(VideoJob {
        filters: VideoFilters {
            interlace: InterlaceDetection::Default,
            deinterlace: Deinterlace::Bwdif,
            deinterlace_mode: DeinterlaceMode::Bob,
            denoise: Denoise::Hqdn3d,
            denoise_strength: Strength::Medium,
            chroma_blur: Some(Strength::Light),
            sharpen: Some(Strength::UltraLight),
            deblock: Some(Strength::Strong),
            colorspace: ColorSpace::Bt709,
            grayscale: true,
            ..VideoFilters::default()
        },
        ..VideoJob::default()
    });
    let output = execute(tools, &job, &[source], &control, |_| {})
        .unwrap_or_else(|e| panic!("{e:#}"))
        .outputs
        .remove(0);
    let output_video = probe_video(tools, &output, &control).unwrap();
    assert_eq!(output_video.frame_rate, Some(60.));
    assert_eq!(output_video.color.matrix.as_deref(), Some("bt709"));
    let raw = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&output)
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p",
            "-",
        ])
        .output()
        .unwrap();
    assert!(raw.status.success());
    assert!(raw.stdout[160 * 96..].iter().all(|&v| v.abs_diff(128) <= 1));
}

#[test]
fn detelecine_filters_restore_a_24_fps_film_cadence() {
    use xx_convert::{Detelecine, VideoFilters};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264)
        || tool_fails("ffprobe")
        || ["fieldmatch", "decimate", "telecine"]
            .iter()
            .any(|f| !tools.filter_available(f))
    {
        eprintln!("Skipping telecine fixture: requires fieldmatch, decimate and telecine");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("telecined.mkv");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x96:r=24:d=2,telecine=pattern=23",
            "-c:v",
            "ffv1",
        ])
        .arg(&source));
    let ctrl = JobControl::default();
    let input = probe_video(tools, &source, &ctrl).unwrap();
    assert_eq!(input.frame_rate, Some(30.));
    let job = Job::video(VideoJob {
        filters: VideoFilters {
            detelecine: Detelecine::Default,
            ..VideoFilters::default()
        },
        ..VideoJob::default()
    });
    let out = execute(tools, &job, &[source], &ctrl, |_| {})
        .unwrap_or_else(|e| panic!("{e:#}"))
        .outputs
        .remove(0);
    let media = probe_video(tools, &out, &ctrl).unwrap();
    assert_eq!(media.frame_rate, Some(24.));
    assert!(media.duration_ms.is_some_and(|ms| ms.abs_diff(2000) <= 42));
}

#[test]
fn crop_detection_and_encoding_match_a_letterbox_and_keep_variable_framing() {
    use xx_convert::{CropInsets, CropMode, VideoGeometry, crop_preview, detect_crop};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping crop fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join(fixture_name(b"letterbox:'\xFF.mp4"));
    run(Command::new("ffmpeg").args([
        "-v", "error", "-f", "lavfi", "-i",
        "testsrc2=s=320x180:r=12:d=4,pad=320:240:0:30:black[p];testsrc2=s=320x240:r=12:d=1[q];[p][q]concat=n=2:v=1:a=0",
        "-c:v", "libx264", "-preset", "veryfast",
    ]).arg(&source));
    let control = JobControl::default();
    let media = probe_video(tools, &source, &control).unwrap();
    assert_eq!(media.dimensions, Some((320, 240)));
    let whole = detect_crop(tools, &source, &media, 0..5000, &control).unwrap();
    assert_eq!(whole.sampled, 10);
    assert_eq!(whole.usable, 10);
    assert!(whole.automatic.top.abs_diff(30) <= 2 && whole.automatic.bottom.abs_diff(30) <= 2);
    assert_eq!(whole.conservative, CropInsets::default());
    let trimmed = detect_crop(tools, &source, &media, 500..3500, &control).unwrap();
    assert!(
        trimmed.conservative.top.abs_diff(30) <= 2 && trimmed.conservative.bottom.abs_diff(30) <= 2
    );

    let frame = crop_preview(tools, &source, 1000, &control).unwrap();
    let png = fs::read(frame.path()).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[16..20], &320_u32.to_be_bytes());
    let path = frame.path().to_owned();
    drop(frame);
    assert!(!path.exists());

    for (mode, range, size) in [
        (CropMode::Automatic, None, (320_u32, 180_u32)),
        (CropMode::Conservative, None, (320, 240)),
        (CropMode::Conservative, Some(500..3500), (320, 180)),
        (
            CropMode::Custom(CropInsets {
                top: 10,
                left: 7,
                right: 9,
                bottom: 30,
            }),
            None,
            (304, 200),
        ),
        (CropMode::None, None, (320, 240)),
    ] {
        let job = Job::video(VideoJob {
            start_ms: range.as_ref().map_or(0, |r| r.start),
            end_ms: range.map(|r| r.end),
            geometry: Some(VideoGeometry {
                crop: mode,
                ..VideoGeometry::default()
            }),
            ..VideoJob::default()
        });
        let output = execute(tools, &job, std::slice::from_ref(&source), &control, |_| {})
            .unwrap()
            .outputs
            .remove(0);
        let result = probe_video(tools, &output, &control)
            .unwrap()
            .dimensions
            .unwrap();
        assert_eq!(result.0, size.0, "{mode:?}");
        assert!(
            result.1.abs_diff(size.1) <= 2,
            "{result:?} != {size:?} for {mode:?}"
        );
    }
    clean(tmp.path());
}

#[test]
fn video_geometry_respects_display_matrix_and_pixel_aspect() {
    use xx_convert::{Anamorphic, PixelAspect, Rotation, VideoGeometry, VideoSize};

    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping geometry fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let landscape = dir.path().join("sensor.mov");
    let phone = dir.path().join("phone.mov");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=720x576:r=4",
            "-vf",
            "setsar=64/45",
            "-frames:v",
            "4",
            "-c:v",
            "libx264",
            "-crf",
            "0",
        ])
        .arg(&landscape));
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-display_rotation", "90", "-i"])
        .arg(&landscape)
        .args(["-c", "copy"])
        .arg(&phone));
    let control = JobControl::default();
    let source = probe_video(tools, &phone, &control).unwrap();
    assert_eq!(source.dimensions, Some((576, 720)));
    assert_eq!(source.pixel_aspect, PixelAspect::new(45, 64));

    let mut video = VideoJob {
        rate: xx_convert::Rate::Quality(0),
        geometry: Some(VideoGeometry {
            anamorphic: Anamorphic::Automatic,
            flip: true,
            ..VideoGeometry::default()
        }),
        ..VideoJob::default()
    };
    let encode = |video: &VideoJob| {
        execute(
            tools,
            &Job::video(video.clone()),
            std::slice::from_ref(&phone),
            &control,
            |_| {},
        )
        .unwrap()
        .outputs
        .remove(0)
    };
    let oriented = encode(&video);
    let media = probe_video(tools, &oriented, &control).unwrap();
    assert_eq!(media.dimensions, Some((576, 720)));
    assert_eq!(media.pixel_aspect, PixelAspect::new(45, 64));
    let decode = |file: &Path, extra: &[&str]| -> Vec<u8> {
        let result = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(file)
            .args(extra)
            .args([
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "yuv420p",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    assert!(
        decode(&phone, &["-vf", "hflip"]) == decode(&oriented, &[]),
        "source rotation and requested flip must both be applied exactly once"
    );

    video.geometry = Some(VideoGeometry {
        size: VideoSize::Custom {
            width: 1025,
            height: 577,
            keep_aspect: true,
        },
        rotation: Rotation::Clockwise90,
        ..VideoGeometry::default()
    });
    let custom = encode(&video);
    let media = probe_video(tools, &custom, &control).unwrap();
    assert_eq!(media.dimensions, Some((1024, 576)));
    assert_eq!(media.pixel_aspect, Some(PixelAspect::SQUARE));

    video.codec = Codec::Copy;
    let copied = encode(&video);
    let media = probe_video(tools, &copied, &control).unwrap();
    assert_eq!(media.dimensions, source.dimensions);
    assert_eq!(media.pixel_aspect, source.pixel_aspect);
    assert!(
        decode(&phone, &[]) == decode(&copied, &[]),
        "passthru must retain the original display matrix"
    );
}

#[test]
fn vaapi_geometry_scales_and_preserves_custom_pixel_aspect() {
    use xx_convert::{Anamorphic, PixelAspect, VideoGeometry, VideoSize};

    let tools = Tools::cached();
    let Some(hardware) = tools
        .hardware
        .iter()
        .find(|gpu| gpu.codec == Codec::VaapiH264)
    else {
        eprintln!("Skipping VAAPI geometry fixture: no working VAAPI H.264 encoder");
        return;
    };
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping VAAPI geometry fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("wide.mp4");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=960x540:r=12",
            "-frames:v",
            "6",
            "-c:v",
            "libx264",
        ])
        .arg(&source));
    let pixel_aspect = PixelAspect::new(4, 3);
    let job = Job::video(VideoJob {
        codec: hardware.codec,
        device: Some(hardware.device.clone()),
        geometry: Some(VideoGeometry {
            size: VideoSize::Custom {
                width: 640,
                height: 360,
                keep_aspect: false,
            },
            anamorphic: Anamorphic::Custom(pixel_aspect.unwrap()),
            ..VideoGeometry::default()
        }),
        ..VideoJob::default()
    });
    let control = JobControl::default();
    let output = execute(tools, &job, &[source], &control, |_| {})
        .unwrap()
        .outputs
        .remove(0);
    let media = probe_video(tools, &output, &control).unwrap();
    assert_eq!(media.dimensions, Some((640, 360)));
    assert_eq!(media.pixel_aspect, pixel_aspect);
}

#[test]
fn image_preview_measures_the_full_encode_or_only_the_visible_output_pixels() {
    use xx_convert::{
        ImageGeometry, ImageResize, ImageViewport, PixelRect, Rotation, preview_image,
        preview_image_region, probe_image,
    };
    if tool_fails("vips") || tool_fails("vipsheader") {
        eprintln!("Skipping image comparison fixture: libvips CLI is not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let tools = Tools::cached();
    let dir = tmp.path();
    let src = dir.join("camera [A].png");
    let mut pixels = b"P6\n360 280\n255\n".to_vec();
    for y in 0..280u32 {
        for x in 0..360u32 {
            pixels.extend([(x % 256) as u8, (y % 256) as u8, 137]);
        }
    }
    fs::write(dir.join("seed.ppm"), pixels).unwrap();
    run(Command::new("vips")
        .arg("copy")
        .arg(dir.join("seed.ppm"))
        .arg(dir.join("safe.png")));
    fs::rename(dir.join("safe.png"), &src).unwrap();
    let original = fs::read(&src).unwrap();
    let control = JobControl::default();
    let mut job = image_preset(0);
    job.format = Format::Png;
    job.geometry = Some(ImageGeometry {
        rotation: Rotation::Clockwise90,
        resize: ImageResize::Keep,
        ..Default::default()
    });
    job.metadata = None;
    job.colour = None;
    job.keep_metadata = true;
    let fit = preview_image(tools, &src, &job, &control).unwrap();
    assert!(fit.is_whole());
    assert_eq!(fit.output, (280, 360));
    assert!(!dir.join("converted").exists());
    let published = execute(
        tools,
        &Job::Image(job.clone()),
        std::slice::from_ref(&src),
        &control,
        |_| {},
    )
    .unwrap()
    .outputs
    .remove(0);
    assert_eq!(fit.sample_bytes, fs::metadata(&published).unwrap().len());
    let region = preview_image_region(
        tools,
        &src,
        &job,
        Some(ImageViewport {
            visible: (92, 64),
            center: (1_000_000, 0),
        }),
        &control,
    )
    .unwrap();
    assert!(!region.is_whole());
    assert_eq!(
        region.region,
        PixelRect {
            x: 188,
            y: 0,
            width: 92,
            height: 64
        }
    );
    for path in [region.before(), region.after()] {
        assert_eq!(
            probe_image(tools, &path, &control).unwrap().dimensions,
            (92, 64)
        );
        let out = Command::new("vips")
            .arg("getpoint")
            .arg(&path)
            .args(["5", "7"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .collect::<Vec<_>>(),
            ["7", "86", "137"]
        );
    }
    assert!(region.sample_bytes < fit.sample_bytes);
    assert_eq!(fs::read(src).unwrap(), original);
}

#[test]
fn geometry_controls_resize_crop_orient_and_preserve_raw_image_coordinates() {
    use xx_convert::{
        BoxMode, CropRect, ImageCrop, ImageGeometry, ImageResize, PixelRect, Resample, Rotation,
        Sharpen, image_crop_preview, probe_image,
    };

    if tool_fails("vips") || tool_fails("vipsheader") {
        eprintln!("Skipping image geometry fixture: libvips CLI is not installed");
        return;
    }
    let tools = Tools::cached();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let seed = dir.join("pixels.ppm");
    let input = dir.join("source[brackets].png");
    let mut ppm = b"P6\n120 80\n255\n".to_vec();
    for y in 0..80u8 {
        for x in 0..120u8 {
            ppm.extend([x, y, x ^ y]);
        }
    }
    fs::write(&seed, ppm).unwrap();
    // Vips brackets are syntax even in a fixture generator. Only xx-convert's
    // byte-safe aliases may pass a source with brackets to the worker.
    run(Command::new("vips")
        .arg("copy")
        .arg(&seed)
        .arg(dir.join("seed.png")));
    fs::rename(dir.join("seed.png"), &input).unwrap();
    let original = fs::read(&input).unwrap();
    let control = JobControl::default();
    let header = probe_image(tools, &input, &control).unwrap();
    assert_eq!(header.dimensions, (120, 80));
    let output = |source: &Path, geometry| {
        let mut image = image_preset(0);
        image.format = Format::Png;
        image.geometry = Some(geometry);
        image.metadata = None;
        image.colour = None;
        image.keep_metadata = true;
        execute(
            tools,
            &Job::Image(image),
            &[source.to_owned()],
            &control,
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{geometry:?}: {err:#}"))
        .outputs
        .remove(0)
    };
    let point = |path: &Path, x: u32, y: u32| {
        let alias = dir.join("point.png");
        if alias.exists() {
            fs::remove_file(&alias).unwrap();
        }
        // The loader sniffs the JPEG even when it is passed under a .png alias.
        fs::hard_link(path, &alias).unwrap();
        let out = Command::new("vips")
            .arg("getpoint")
            .arg(&alias)
            .arg(x.to_string())
            .arg(y.to_string())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .split_whitespace()
            .map(|n| n.parse::<u8>().unwrap())
            .collect::<Vec<_>>()
    };
    for (resize, never_enlarge, kernel, expected) in [
        (
            ImageResize::Longest(180),
            true,
            Resample::Nearest,
            (120, 80),
        ),
        (
            ImageResize::Box {
                width: 60,
                height: 60,
                mode: BoxMode::Fit,
            },
            true,
            Resample::Mitchell,
            (60, 40),
        ),
        (
            ImageResize::Box {
                width: 60,
                height: 60,
                mode: BoxMode::Fill,
            },
            true,
            Resample::CatmullRom,
            (60, 60),
        ),
        (
            ImageResize::Box {
                width: 60,
                height: 100,
                mode: BoxMode::Stretch,
            },
            true,
            Resample::Bilinear,
            (60, 80),
        ),
        (
            ImageResize::Percent(125),
            false,
            Resample::Lanczos3,
            (150, 100),
        ),
    ] {
        let plan = ImageGeometry {
            resize,
            never_enlarge,
            kernel,
            sharpen: Sharpen::Light,
            ..Default::default()
        };
        let converted = output(&input, plan);
        assert_eq!(
            probe_image(tools, &converted, &control).unwrap().dimensions,
            expected
        );
    }
    let geometry = ImageGeometry {
        crop: ImageCrop::Free(CropRect::from_pixels(
            PixelRect {
                x: 20,
                y: 10,
                width: 60,
                height: 40,
            },
            (120, 80),
        )),
        rotation: Rotation::Clockwise90,
        flip: true,
        ..Default::default()
    };
    let actual = output(&input, geometry);
    assert_eq!(
        probe_image(tools, &actual, &control).unwrap().dimensions,
        (40, 60)
    );
    assert_eq!(point(&actual, 5, 20), [40, 15, 40 ^ 15]);
    let reference = image_crop_preview(tools, &input, true, &control).unwrap();
    assert_eq!(reference.header.dimensions, (120, 80));
    let path = reference.path();
    drop(reference);
    assert!(!path.exists());

    let jpeg = dir.join("untagged.jpg");
    fs::hard_link(&input, dir.join("before-jpeg.png")).unwrap();
    run(Command::new("vips")
        .arg("copy")
        .arg(dir.join("before-jpeg.png"))
        .arg(&jpeg));
    let untagged = fs::read(&jpeg).unwrap();
    let vips_orientation = |orientation| {
        let mut marked = vec![0xff, 0xd8, 0xff, 0xe1, 0, 34];
        marked.extend(b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0");
        marked.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
        marked.extend_from_slice(&untagged[2..]);
        marked
    };
    for orientation in 2..=8u8 {
        let source = dir.join(format!("orientation-{orientation}.jpg"));
        fs::write(&source, vips_orientation(orientation)).unwrap();
        assert_eq!(
            probe_image(tools, &source, &control).unwrap().orientation,
            orientation
        );
        let restored = output(
            &source,
            ImageGeometry {
                apply_orientation: false,
                ..Default::default()
            },
        );
        let restored_header = probe_image(tools, &restored, &control).unwrap();
        assert_eq!(restored_header.dimensions, (120, 80), "EXIF {orientation}");
        assert_eq!(restored_header.orientation, 1);
        assert_eq!(
            point(&restored, 44, 24),
            point(&jpeg, 44, 24),
            "EXIF {orientation}"
        );
        let applied = output(&source, ImageGeometry::default());
        assert_eq!(
            probe_image(tools, &applied, &control).unwrap().dimensions,
            if orientation >= 5 {
                (80, 120)
            } else {
                (120, 80)
            }
        );
    }
    assert_eq!(fs::read(input).unwrap(), original);
}

#[test]
fn image_conversions_resize_keep_source_and_never_replace() {
    if tool_fails("vips") {
        eprintln!("Skipping image fixture: libvips CLI is not installed");
        return;
    }
    let tools = Tools::cached();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let src = dir.join(fixture_name(b"-beach[thing]:\n\xff.png"));
    run(Command::new("vips")
        .arg("black")
        .arg(dir.join("input.png"))
        .args(["64", "32", "--bands", "3"]));
    fs::rename(dir.join("input.png"), &src).unwrap();
    let original = fs::read(&src).unwrap();
    for format in Format::ALL {
        if !tools.image_available(format) {
            eprintln!("Skipping {}: saver is missing", format.label());
            continue;
        }
        let mut image = image_preset(0);
        image.format = format;
        image.longest_edge = Some(32);
        let job = Job::Image(image);
        let report = execute(
            tools,
            &job,
            std::slice::from_ref(&src),
            &JobControl::default(),
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{format:?}: {err:#}"));
        let path = &report.outputs[0];
        assert_eq!(path.extension().unwrap(), format.extension());
        assert_eq!(
            fs::metadata(path).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );
        if format == Format::WebP {
            // The filename contains bracket syntax, so probe the same file under its own safe name.
            fs::hard_link(path, dir.join("preview.webp")).unwrap();
            let header = Command::new("vipsheader")
                .args(["-f", "width"])
                .arg(dir.join("preview.webp"))
                .output()
                .unwrap();
            assert_eq!(std::str::from_utf8(&header.stdout).unwrap().trim(), "32");
            let bytes = fs::read(path).unwrap();
            let second = execute(
                tools,
                &job,
                std::slice::from_ref(&src),
                &JobControl::default(),
                |_| {},
            )
            .unwrap();
            assert_ne!(second.outputs[0], *path);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
    for image in [image_preset(0), image_preset(4)] {
        if image.format == Format::Jxl
            && (!tools.image_available(Format::Jxl) || tool_fails("djxl"))
        {
            eprintln!("Skipping JPEG XL preview: cjxl and djxl are required");
            continue;
        }
        let sample = xx_convert::preview_image(tools, &src, &image, &JobControl::default())
            .unwrap_or_else(|err| panic!("{} preview: {err:#}", image.format.label()));
        assert!(sample.sample_bytes > 0);
        let rendered = [sample.before(), sample.after()];
        for png in &rendered {
            assert_eq!(&fs::read(png).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
        }
        drop(sample);
        assert!(rendered.iter().all(|path| !path.exists()));
    }
    assert_eq!(fs::read(&src).unwrap(), original);
    clean(&dir.join("converted"));
}

#[test]
fn video_range_and_playlist_refusal() {
    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping video fixture: ffmpeg with libx264 and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let movie = dir.join(fixture_name(b"-phone:\n\xff.mp4"));
    run(Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=24",
            "-t",
            "2",
            "-c:v",
            "libx264",
        ])
        .arg(&movie));
    let job = Job::video(VideoJob {
        start_ms: 500,
        end_ms: Some(1500),
        ..xx_convert::video_preset(0)
    });
    let mut times = Vec::new();
    let control = JobControl::default();
    let result = execute(tools, &job, &[movie], &control, |progress| {
        if let xx_convert::Progress::Encoding { elapsed_ms, .. } = progress {
            times.push(elapsed_ms);
        }
    })
    .unwrap();
    assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
    let media = probe_video(tools, &result.outputs[0], &control).unwrap();
    assert_eq!(media.codec.as_deref(), Some("h264"));
    assert!(media.duration_ms.unwrap().abs_diff(1000) <= 42);
    let playlist = dir.join("hostile.mp4");
    fs::write(
        &playlist,
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nhttp://127.0.0.1:9/file.ts\n",
    )
    .unwrap();
    assert!(execute(tools, &job, &[playlist], &control, |_| {}).is_err());
    assert!(!dir.join("hostile converted.mp4").exists());
    clean(dir);
}

#[test]
fn ffmpeg_software_encoders_mux_real_libopus_audio() {
    use xx_convert::{AudioCodec, Container, Output};
    let tools = Tools::cached();
    if tool_fails("ffprobe") || !tools.audio_available(AudioCodec::Opus, Container::Mkv) {
        eprintln!("Skipping software/Opus fixture: ffmpeg with libopus and ffprobe are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let movie = tmp.path().join("sample.mkv");
    run(Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=192x128:r=24",
            "-f",
            "lavfi",
            "-i",
            "sine=f=1000:sample_rate=48000",
            "-t",
            "0.25",
            "-c:v",
            "mpeg4",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(&movie));
    for (codec, container, expected) in [
        (Codec::H264, Container::Mp4, "h264"),
        (Codec::Hevc, Container::Mkv, "hevc"),
        (Codec::Av1, Container::WebM, "av1"),
    ] {
        if !tools.video_available(codec) {
            eprintln!("Skipping {}: encoder is absent", codec.encoder());
            continue;
        }
        let job = Job::video(VideoJob {
            codec,
            container,
            effort: 0,
            audio_codec: AudioCodec::Opus,
            audio_kbps: Some(96),
            output: Output {
                pattern: "{name} encoded".into(),
                ..Output::default()
            },
            ..VideoJob::default()
        });
        let control = JobControl::default();
        let report = execute(tools, &job, std::slice::from_ref(&movie), &control, |_| {})
            .unwrap_or_else(|err| panic!("{}: {err:#}", codec.encoder()));
        let file = &report.outputs[0];
        assert_eq!(
            probe_video(tools, file, &control).unwrap().codec.as_deref(),
            Some(expected)
        );
        let audio = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "a:0",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(file)
            .output()
            .unwrap();
        assert!(audio.status.success());
        assert_eq!(std::str::from_utf8(&audio.stdout).unwrap().trim(), "opus");
    }
}

#[test]
fn video_audio_rows_reorder_copy_and_process_streams_independently() {
    use xx_convert::{AudioCodec, AudioTrack, Container, Mixdown, Output};

    let tools = Tools::cached();
    if tool_fails("ffprobe")
        || !tools.video_available(Codec::H264)
        || !tools.audio_available(AudioCodec::Opus, Container::Mkv)
        || !tools.audio_available(AudioCodec::Flac24, Container::Mkv)
        || !tools.audio_available(AudioCodec::Aac, Container::Mkv)
    {
        eprintln!("Skipping track table fixture: FFmpeg needs x264, AAC, libopus and FLAC");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let movie = tmp.path().join("tracks.mkv");
    run(Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=192x128:r=24",
            "-f",
            "lavfi",
            "-i",
            "sine=f=600:sample_rate=48000",
            "-f",
            "lavfi",
            "-i",
            "sine=f=1000:sample_rate=48000",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-t",
            "0.5",
            "-c:v",
            "mpeg4",
            "-c:a:0",
            "aac",
            "-c:a:1",
            "flac",
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:a:1",
            "language=deu",
        ])
        .arg(&movie));
    let control = JobControl::default();
    let input = probe_video(tools, &movie, &control).unwrap();
    assert_eq!(input.audio.len(), 2);
    assert_eq!(input.audio[0].language.as_deref(), Some("eng"));
    assert_eq!(input.audio[1].language.as_deref(), Some("deu"));

    let mut video = VideoJob {
        container: Container::Mkv,
        effort: 0,
        audio_tracks: Some(vec![
            AudioTrack {
                source: 1,
                codec: AudioCodec::Opus,
                bitrate: Some(96),
                mixdown: Mixdown::Stereo,
                gain_db: 3,
                drc: 20,
                ..AudioTrack::default()
            },
            AudioTrack {
                source: 0,
                codec: AudioCodec::Passthrough,
                ..AudioTrack::default()
            },
            AudioTrack {
                source: 1,
                codec: AudioCodec::Flac24,
                sample_rate: Some(24000),
                ..AudioTrack::default()
            },
        ]),
        output: Output {
            pattern: "{name} encoded".into(),
            ..Output::default()
        },
        ..VideoJob::default()
    };
    let convert = |video: &VideoJob| {
        execute(
            tools,
            &Job::video(video.clone()),
            std::slice::from_ref(&movie),
            &control,
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{err:#}"))
        .outputs
        .remove(0)
    };
    let path = convert(&video);
    let media = probe_video(tools, &path, &control).unwrap();
    assert_eq!(
        media
            .audio
            .iter()
            .map(|row| (row.codec.as_deref(), row.channels, row.sample_rate))
            .collect::<Vec<_>>(),
        [
            (Some("opus"), Some(2), Some(48000)),
            (Some("aac"), Some(1), Some(48000)),
            (Some("flac"), Some(1), Some(24000)),
        ]
    );
    let depth = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:2",
            "-show_entries",
            "stream=bits_per_raw_sample",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(depth.status.success());
    assert_eq!(String::from_utf8_lossy(&depth.stdout).trim(), "24");

    let optional = [
        (AudioCodec::Aac, "aac"),
        (AudioCodec::Ac3, "ac3"),
        (AudioCodec::Eac3, "eac3"),
        (AudioCodec::Flac16, "flac"),
        (AudioCodec::Mp3, "mp3"),
        (AudioCodec::Vorbis, "vorbis"),
        (AudioCodec::HeAac, "aac"),
    ];
    let mut expected = Vec::new();
    let mut rows = Vec::new();
    for (codec, format) in optional {
        if tools.audio_available(codec, video.container) {
            rows.push(AudioTrack {
                codec,
                ..AudioTrack::default()
            });
            expected.push(Some(format));
        } else {
            eprintln!("Skipping {}: encoder unavailable", codec.label());
        }
    }
    video.audio_tracks = Some(rows);
    let optional_media = probe_video(tools, &convert(&video), &control).unwrap();
    assert_eq!(
        optional_media
            .audio
            .iter()
            .map(|track| track.codec.as_deref())
            .collect::<Vec<_>>(),
        expected
    );

    video.audio = false;
    assert!(
        probe_video(tools, &convert(&video), &control)
            .unwrap()
            .audio
            .is_empty()
    );
}

#[test]
fn overwrite_batch_accepts_only_the_planned_destinations_and_can_be_undone() {
    use xx_convert::{Existing, Output, execute_with_undo};
    use xx_ops::{Trash, UndoHistory};
    let tools = Tools::cached();
    if !tools.image_available(Format::WebP) {
        eprintln!("Skipping overwrite integration: libvips needs WebP support");
        return;
    }
    let area = tempfile::tempdir().unwrap();
    let root = &xx_core::paths::canonicalize(area.path()).unwrap();
    let source = root.join("photo.png");
    let target = root.join("photo.webp");
    run(Command::new("vips")
        .arg("black")
        .arg(&source)
        .args(["40", "32"]));
    fs::write(&target, b"previous destination").unwrap();
    let mut image = image_preset(0);
    image.output = Output {
        existing: Existing::Overwrite,
        ..Output::default()
    };
    let job = Job::Image(image);
    let control = JobControl::default();
    let paths = std::slice::from_ref(&source);
    assert!(
        execute(tools, &job, paths, &control, |_| {}).is_err(),
        "overwrite requires journal"
    );
    #[cfg(unix)]
    let trash = Trash::new(&root.join("trash-data"));
    #[cfg(windows)]
    let trash = Trash;
    let history = UndoHistory::new(root.join("jobs"));
    let original = [xx_ops::TrashSnapshot::file(&source).unwrap()];
    let mut undo = history.begin_conversion(trash.clone()).unwrap();
    let result = execute_with_undo(tools, &job, paths, &control, &mut undo, |_| {}).unwrap();
    assert_eq!(result.outputs, std::slice::from_ref(&target));
    // Converting left the original as it was, or this would refuse it.
    undo.trash_originals(&original).unwrap();
    assert!(!source.exists());
    assert_eq!(&fs::read(&target).unwrap()[8..12], b"WEBP");
    assert!(undo.journal().is_some());
    drop(undo);
    assert_eq!(history.undo(&trash).unwrap(), Some(2));
    assert_eq!(fs::read(&target).unwrap(), b"previous destination");
    assert!(source.exists());

    fs::remove_file(&target).unwrap();
    fs::hard_link(&source, &target).unwrap();
    let mut undo = history.begin_conversion(trash).unwrap();
    let error = execute_with_undo(tools, &job, paths, &control, &mut undo, |_| {}).unwrap_err();
    // Windows' Recycle Bin can't give a file with two names back, so it is refused before.
    let reason = if cfg!(windows) {
        "multiple hard links"
    } else {
        "aliases a source file"
    };
    assert!(format!("{error:#}").contains(reason), "{error:#}");
    assert_eq!(fs::read(&target).unwrap(), fs::read(&source).unwrap());
    assert!(undo.journal().is_none());
    clean(root);
}

#[test]
fn video_metadata_round_trips_only_selected_fields_and_clips_chapters() {
    use std::time::{Duration, UNIX_EPOCH};

    use xx_convert::{Chapter, ChapterMode, Container, Output, VideoMetadata};
    let tools = Tools::cached();
    if !tools.video_available(Codec::H264) || tool_fails("ffprobe") {
        eprintln!("Skipping metadata fixture: FFmpeg needs x264 and ffprobe");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let chapter_input = tmp.path().join("source.ffmeta");
    fs::write(&chapter_input, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=Opening\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1000\nEND=3000\ntitle=Overlook\n").unwrap();
    let source = tmp.path().join("phone.mov");
    let hlg = tools.video_available(Codec::Hevc10);
    let mut generate = Command::new("ffmpeg");
    generate
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=s=128x96:r=12:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:sample_rate=48000",
            "-f",
            "ffmetadata",
            "-i",
        ])
        .arg(&chapter_input)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map_chapters",
            "2",
            "-t",
            "3",
            "-c:a",
            "aac",
            "-metadata:s:a:0",
            "language=eng",
            "-movflags",
            "use_metadata_tags",
            "-metadata",
            "creation_time=2025-01-02T09:00:00Z",
            "-metadata",
            "com.apple.quicktime.creationdate=2025-01-02T04:00:00-0500",
            "-metadata",
            "com.apple.quicktime.make=Apple",
            "-metadata",
            "com.apple.quicktime.model=iPhone 16",
            "-metadata",
            "com.apple.quicktime.location.ISO6709=+47.1234-122.5555+002.000/",
            "-metadata",
            "comment=private source note",
        ]);
    if hlg {
        generate.args([
            "-c:v",
            "libx265",
            "-tag:v",
            "hvc1",
            "-pix_fmt",
            "yuv420p10le",
            "-x265-params",
            "pools=none:frame-threads=1:log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
            "-color_trc",
            "arib-std-b67",
            "-color_primaries",
            "bt2020",
            "-colorspace",
            "bt2020nc",
            "-movflags",
            "+use_metadata_tags+write_colr",
        ]);
    } else {
        generate.args(["-c:v", "libx264"]);
    }
    run(generate.arg(&source));
    let mtime = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();

    let ctrl = JobControl::default();
    let media = probe_video(tools, &source, &ctrl).unwrap();
    let taken = Some("2025-01-02T09:00:00Z".parse::<jiff::Timestamp>().unwrap());
    assert_eq!(media.facts.taken, taken);
    assert_eq!(media.facts.camera().as_deref(), Some("Apple iPhone 16"));
    assert_eq!(
        media.facts.location_label().as_deref(),
        Some("47.12° N · 122.56° W")
    );
    assert_eq!(media.dimensions, Some((128, 96)));
    assert_eq!(media.frame_rate, Some(12.));
    assert!(media.bitrate_kbps.is_some());
    assert_eq!(media.chapters.len(), 2);
    assert_eq!(media.audio[0].language.as_deref(), Some("eng"));
    if hlg {
        assert_eq!(media.hdr, Some("HLG"));
        assert!(media.ten_bit);
        assert_eq!(media.profile.as_deref(), Some("Main 10"));
    }

    let mut job = VideoJob {
        start_ms: 500,
        end_ms: Some(2500),
        effort: 0,
        filters: xx_convert::VideoFilters {
            tone_map: xx_convert::ToneMap::Off,
            ..xx_convert::VideoFilters::default()
        },
        metadata: Some(VideoMetadata {
            keep_date: true,
            keep_camera: true,
            keep_location: false,
            chapters: ChapterMode::Source,
            title: Some("Edited #1 = Coast; sunrise".into()),
        }),
        output: Output {
            pattern: "camera".into(),
            ..Output::default()
        },
        ..VideoJob::default()
    };
    let convert = |job: &VideoJob| {
        execute(
            tools,
            &Job::video(job.clone()),
            std::slice::from_ref(&source),
            &ctrl,
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{err:#}"))
        .outputs
        .remove(0)
    };

    let mp4 = convert(&job);
    let facts = probe_video(tools, &mp4, &ctrl).unwrap();
    assert_eq!(facts.facts.taken, taken);
    assert_eq!(facts.facts.camera().as_deref(), Some("Apple iPhone 16"));
    assert!(facts.facts.location.is_none());
    assert_eq!(facts.audio[0].language.as_deref(), Some("eng"));
    assert_eq!(
        facts.chapters,
        [
            Chapter {
                start_ms: 0,
                end_ms: 500,
                title: Some("Opening".into())
            },
            Chapter {
                start_ms: 500,
                end_ms: 2000,
                title: Some("Overlook".into())
            },
        ]
    );
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags:stream_tags",
            "-of",
            "json",
        ])
        .arg(&mp4)
        .output()
        .unwrap();
    let tags = String::from_utf8(output.stdout).unwrap();
    assert!(tags.contains("Edited #1 = Coast; sunrise"));
    assert!(!tags.contains("private source note"));
    assert!(!tags.contains("+47.1234"));
    assert_eq!(fs::metadata(&mp4).unwrap().modified().unwrap(), mtime);

    job.container = Container::Mkv;
    job.metadata.as_mut().unwrap().keep_location = true;
    job.metadata.as_mut().unwrap().chapters = ChapterMode::EveryMinutes(1);
    let mkv = convert(&job);
    let facts = probe_video(tools, &mkv, &ctrl).unwrap();
    assert_eq!(facts.facts.taken, taken);
    assert_eq!(facts.facts.camera().as_deref(), Some("Apple iPhone 16"));
    assert_eq!(
        facts.facts.location_label().as_deref(),
        Some("47.12° N · 122.56° W")
    );
    assert_eq!(
        facts.chapters,
        [Chapter {
            start_ms: 0,
            end_ms: 2000,
            title: Some("Chapter 1".into())
        },]
    );

    job.metadata = Some(VideoMetadata::default());
    let stripped = probe_video(tools, &convert(&job), &ctrl).unwrap();
    assert!(stripped.facts.taken.is_none());
    assert!(stripped.facts.camera().is_none());
    assert!(stripped.facts.location.is_none());
    assert!(stripped.chapters.is_empty());
}

/// MAC-F14: exFAT and FAT have no rename that refuses to replace.
#[cfg(target_os = "macos")]
#[test]
fn conversions_onto_exfat_and_fat_publish_number_and_overwrite() {
    use xx_convert::{Existing, Output, execute_with_undo};
    use xx_ops::{Trash, UndoHistory};
    struct Stick<'a>(&'a Path);
    impl Drop for Stick<'_> {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(self.0)
                .status();
        }
    }
    let tools = Tools::cached();
    if !tools.image_available(Format::WebP) {
        eprintln!("Skipping: libvips needs WebP support");
        return;
    }
    for format in ["ExFAT", "MS-DOS"] {
        let area = tempfile::tempdir().unwrap();
        let (source, image) = (area.path().join("photo.png"), area.path().join("stick.dmg"));
        let stick = area.path().join("stick");
        fs::create_dir(&stick).unwrap();
        run(Command::new("vips")
            .arg("black")
            .arg(&source)
            .args(["40", "32"]));
        run(Command::new("hdiutil")
            .args(["create", "-quiet", "-size", "40m", "-fs", format])
            .args(["-volname", "XXTEST"])
            .arg(&image));
        run(Command::new("hdiutil")
            .args(["attach", "-quiet", "-nobrowse", "-mountpoint"])
            .arg(&stick)
            .arg(&image));
        let mounted = Stick(&stick);
        let mut settings = image_preset(0);
        settings.output = Output {
            folder: Some(stick.clone()),
            ..Output::default()
        };
        let job = Job::Image(settings.clone());
        let control = JobControl::default();
        let paths = std::slice::from_ref(&source);
        let webp = |path: &Path| fs::read(path).unwrap()[8..12] == *b"WEBP";
        for _ in 0..2 {
            let report = execute(tools, &job, paths, &control, |_| {}).unwrap();
            assert!(webp(&report.outputs[0]), "{format}");
        }
        let names = || {
            let mut names: Vec<_> = fs::read_dir(&stick)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| !name.starts_with('.'))
                .collect();
            names.sort();
            names
        };
        assert_eq!(names().len(), 2, "{format}: {:?}", names());

        let target = stick.join("photo.webp");
        fs::write(&target, b"previous").unwrap();
        settings.output.existing = Existing::Overwrite;
        let job = Job::Image(settings);
        let trash = Trash::new(&area.path().join("trash-data"));
        let history = UndoHistory::new(area.path().join("jobs"));
        let mut undo = history.begin_conversion(trash.clone()).unwrap();
        execute_with_undo(tools, &job, paths, &control, &mut undo, |_| {}).unwrap();
        assert!(webp(&target), "{format}");
        drop(undo);
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert_eq!(fs::read(&target).unwrap(), b"previous", "{format}");
        assert_eq!(names().len(), 2, "{format}: {:?}", names());
        let left = fs::read_dir(&stick).unwrap().flatten();
        let left: Vec<_> = left.map(|entry| entry.file_name()).collect();
        assert!(
            !left
                .iter()
                .any(|n| n.as_encoded_bytes().starts_with(b".xxpart-")),
            "{format}: {left:?}"
        );
        drop(mounted);
    }
}
