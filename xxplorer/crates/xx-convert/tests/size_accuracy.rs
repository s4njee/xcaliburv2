//! Reproducible sampling spike. The fixtures are generated locally and never saved to the repo.
use std::fs;
use std::process::{Command, Stdio};

use xx_convert::{
    Codec, Container, Job, Rate, SizeBasis, Tools, VideoJob, estimate_video, execute,
};
use xx_ops::JobControl;

#[test]
#[ignore = "measurement spike: generate and fully encode the ten clips"]
fn compare_sampled_sizes_on_ten_clips() {
    let tools = Tools::cached();
    let probe = Command::new("ffprobe")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !tools.video_available(Codec::H264) || !probe.is_ok_and(|status| status.success()) {
        eprintln!("Skipping estimate spike: ffprobe and FFmpeg with libx264 are required");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let control = JobControl::default();
    let cases = [
        ("motion", "testsrc2=s=320x180:r=24:d=13", Codec::H264, 22),
        ("fast", "testsrc2=s=352x288:r=50:d=10", Codec::H264, 26),
        (
            "portrait",
            "testsrc2=s=180x320:r=24:d=12,hflip",
            Codec::H264,
            18,
        ),
        (
            "grain",
            "testsrc2=s=320x180:r=24:d=12,noise=alls=18:allf=t",
            Codec::Hevc,
            24,
        ),
        (
            "low contrast",
            "testsrc2=s=320x180:r=30:d=12,eq=contrast=0.65:saturation=0.4",
            Codec::Hevc10,
            25,
        ),
        (
            "animation",
            "rgbtestsrc=s=320x180:r=24:d=10,scroll=h=0.10:v=0.05",
            Codec::Av1,
            30,
        ),
        (
            "irregular fps",
            "testsrc2=s=320x180:r=30:d=11,select='not(eq(mod(n,5),2))'",
            Codec::Av1Ten,
            32,
        ),
        (
            "music",
            "testsrc2=s=640x360:r=24:d=12,drawgrid=w=54:h=54:t=2:c=white",
            Codec::Vp9,
            29,
        ),
        (
            "static detail",
            "smptebars=s=320x180:r=24:d=12,drawgrid=w=12:h=12:t=2:c=white",
            Codec::H264,
            24,
        ),
        (
            "scene change",
            "testsrc2=s=320x180:r=24:d=12,drawbox=c=gray:t=fill:enable='gte(t,6)'",
            Codec::H264,
            24,
        ),
    ];
    let mut measured = 0;
    let mut outliers = Vec::new();
    for (index, (name, fixture, codec, quality)) in cases.into_iter().enumerate() {
        if !tools.video_available(codec) {
            eprintln!("Skipping {name}: {} is not installed", codec.label());
            continue;
        }
        let path = tmp.path().join(format!("source-{index}.mkv"));
        let generate = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                fixture,
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:r=48000",
                "-shortest",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "15",
                "-c:a",
                "aac",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            generate.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&generate.stderr)
        );
        let media = xx_convert::probe_video(tools, &path, &control).unwrap();
        let duration = media.duration_ms.unwrap();
        let video = VideoJob {
            codec,
            container: Container::Mkv,
            rate: Rate::Quality(quality),
            effort: 1,
            start_ms: 350,
            end_ms: Some(duration - 350),
            audio: index != 8, // Isolate overhead for a nearly still, silent title card.
            ..VideoJob::default()
        };
        let estimate = estimate_video(tools, &path, &media, &video, None, &control)
            .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(
            estimate.basis,
            if index == 8 {
                SizeBasis::CalibratedSamples
            } else {
                SizeBasis::ThreeSamples
            }
        );
        let output = execute(tools, &Job::video(video), &[path], &control, |_| {})
            .unwrap_or_else(|e| panic!("{name}: {e:#}"))
            .outputs
            .remove(0);
        let actual = fs::metadata(output).unwrap().len();
        let error = 100. * (estimate.bytes as f64 / actual as f64 - 1.);
        eprintln!("{name} | {} | {} | {error:+.1}%", estimate.bytes, actual);
        if error.abs() > 25. {
            outliers.push(name);
        }
        measured += 1;
    }
    assert!(measured > 0);
    assert!(
        outliers.is_empty(),
        "Estimate error exceeded ±25% on {outliers:?}"
    );
}
