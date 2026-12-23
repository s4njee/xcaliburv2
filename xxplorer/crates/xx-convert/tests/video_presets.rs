use std::fs;
use std::path::Path;
use std::process::Command;

use xx_convert::{AudioCodec, Codec, Container, Job, Tools, execute, probe_video, video_presets};
use xx_ops::JobControl;

#[test]
fn every_available_video_preset_encodes_the_fixture() {
    let tools = Tools::cached();
    if !tools.video_available(Codec::H264)
        || !tools.audio_available(AudioCodec::Aac, Container::Mkv)
        || Command::new("ffprobe").arg("-version").output().is_err()
    {
        eprintln!("Skipping video preset fixture: FFmpeg with x264, AAC and FFprobe are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("surround.mkv");
    let fixture = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=768x432:r=36:d=1",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=5.1",
            "-f",
            "lavfi",
            "-i",
            "sine=f=800:r=48000",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:a",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-t",
            "1",
        ])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    let modified = fs::metadata(&source).unwrap().modified().unwrap();
    let original = fs::read(&source).unwrap();
    let control = JobControl::default();
    let mut tested = 0;
    let mut hardware = 0;
    for preset in video_presets(tools) {
        if !preset.settings.preset_available(tools) {
            eprintln!("Skipping {}: an encoder is unavailable", preset.label);
            continue;
        }
        tested += 1;
        if preset.id.starts_with("hardware:") {
            hardware += 1;
        }
        let output = execute(
            tools,
            &Job::video(preset.settings.clone()),
            std::slice::from_ref(&source),
            &control,
            |_| {},
        )
        .unwrap_or_else(|err| panic!("{} / {}: {err:#}", preset.group, preset.label))
        .outputs
        .remove(0);
        let result = probe_video(tools, &output, &control).unwrap();
        let codec = match preset.settings.codec {
            Codec::H264 | Codec::VaapiH264 | Codec::NvencH264 | Codec::VtH264 => "h264",
            Codec::Hevc10
            | Codec::VaapiHevc
            | Codec::VaapiHevc10
            | Codec::NvencHevc
            | Codec::VtHevc
            | Codec::VtHevc10 => "hevc",
            Codec::VtProRes => "prores",
            Codec::Av1 | Codec::VaapiAv1 | Codec::VaapiAv1Ten | Codec::NvencAv1 => "av1",
            codec => panic!("Unexpected preset codec {codec:?}"),
        };
        assert_eq!(result.codec.as_deref(), Some(codec), "{}", preset.label);
        assert_eq!(
            result.ten_bit,
            // ProRes 422 is always 10-bit, so its codec has no 8-bit twin to tell apart.
            preset.settings.codec.ten_bit() || preset.settings.codec == Codec::VtProRes,
            "{}",
            preset.label
        );
        let small = preset.id == "builtin:6";
        assert_eq!(
            result.dimensions,
            Some(if small { (640, 360) } else { (768, 432) }),
            "{}",
            preset.label
        );
        let max_fps = if ["builtin:0", "builtin:4", "builtin:6"].contains(&preset.id.as_str()) {
            30.
        } else {
            36.
        };
        assert!(
            result
                .frame_rate
                .is_some_and(|fps| (fps - max_fps).abs() < 1.),
            "{}: {:?}",
            preset.label,
            result.frame_rate
        );
        assert!(
            result
                .duration_ms
                .is_some_and(|duration| duration.abs_diff(1000) <= 55),
            "{}: {:?}",
            preset.label,
            result.duration_ms
        );
        let expected_audio: &[(&str, u32)] = match preset.id.as_str() {
            "builtin:3" => &[("opus", 6), ("opus", 1)],
            "builtin:4" | "builtin:5" => &[("aac", 2), ("ac3", 6), ("aac", 2)],
            "builtin:6" => &[("aac", 2)],
            _ => &[("aac", 6), ("aac", 1)],
        };
        assert_eq!(
            result
                .audio
                .iter()
                .map(|a| (a.codec.as_deref().unwrap(), a.channels.unwrap()))
                .collect::<Vec<_>>(),
            expected_audio,
            "{}",
            preset.label
        );
        assert_eq!(
            output.extension().unwrap(),
            preset.settings.container.extension()
        );
        assert_eq!(fs::metadata(&output).unwrap().modified().unwrap(), modified);
        if small {
            assert!(
                fs::metadata(&output).unwrap().len() < 150_000,
                "small preset overshot rate on the one-second fixture"
            );
        }
        eprintln!("PASS {} / {}", preset.group, preset.label);
    }
    assert!(tested >= 3, "missing x264 MP4 presets");
    assert_eq!(hardware, tools.hardware.len());
    assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), modified);
    assert!(fs::read_dir(dir.path()).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".xxpart-")
    }));
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn peak_cap_keeps_slower_variable_frame_timestamps() {
    let tools = Tools::cached();
    if !tools.video_available(Codec::H264)
        || Command::new("ffprobe").arg("-version").output().is_err()
    {
        eprintln!(
            "Skipping variable frame rate fixture: FFmpeg with x264 and FFprobe are required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("vfr.mkv");
    let fixture = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=60",
            "-vf",
            "settb=AVTB,setpts='N*60000+mod(N,3)*7000'",
            "-frames:v",
            "10",
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "filter",
            "-c:v",
            "libx264",
        ])
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "{}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    let timestamps = |path: &Path| {
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=best_effort_timestamp_time",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(probe.status.success());
        let json: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        json["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| {
                frame["best_effort_timestamp_time"]
                    .as_str()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let mut selected = xx_convert::video_preset(0);
    selected.audio = false;
    let output = execute(
        tools,
        &Job::video(selected),
        std::slice::from_ref(&source),
        &JobControl::default(),
        |_| {},
    )
    .unwrap()
    .outputs
    .remove(0);
    let expected = vec![
        0., 0.067, 0.134, 0.18, 0.247, 0.314, 0.36, 0.427, 0.494, 0.54,
    ];
    assert_eq!(timestamps(&source), expected);
    assert_eq!(timestamps(&output), expected);
}
