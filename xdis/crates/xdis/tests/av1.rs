//! The version gate runs without FFmpeg. The full media case uses FFmpeg and a
//! local SSH stand-in; an actual aarch64 worker is exercised separately.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn executable(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn mock_ssh(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("ssh");
    executable(&path, r#"for word do cmd=$word; done; exec /bin/sh -c "$cmd""#);
    path
}

fn run(cmd: &mut Command) -> Output {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn an_explicit_host_with_a_different_ffmpeg_version_never_encodes() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = mock_ssh(dir.path());
    let local = dir.path().join("local-ffmpeg");
    let remote = dir.path().join("remote-ffmpeg");
    executable(
        &local,
        r#"if [ "$1" = -version ]; then echo "ffmpeg version 9.1-test"; else echo "Encoder libsvtav1 [test]"; fi"#,
    );
    executable(
        &remote,
        r#"if [ "$1" = -version ]; then echo "ffmpeg version 8.1-test"; else exit 99; fi"#,
    );
    let source = dir.path().join("source.mkv");
    fs::write(&source, b"version check must happen before reading this").unwrap();
    let output = dir.path().join("out");
    let result = Command::new(env!("CARGO_BIN_EXE_xdis"))
        .env("XCAL_XDIS_SSH", ssh)
        .arg("--db")
        .arg(dir.path().join("ledger.db"))
        .args(["av1", "--host", "other", "--ffmpeg"])
        .arg(&local)
        .arg("--remote-ffmpeg")
        .arg(&remote)
        .arg("--output")
        .arg(&output)
        .arg(&source)
        .output()
        .unwrap();
    assert!(!result.status.success(), "wrong FFmpeg version was accepted");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("FFmpeg version 8.1-test does not match local 9.1-test"),
        "{stderr}"
    );
    assert!(!output.join("source.av1.mkv").exists());
}

#[test]
#[ignore = "requires FFmpeg with libx264 and libsvtav1"]
fn prepared_source_is_reused_without_splitting_again() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mkv");
    run(Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=24:d=12"])
        .args(["-c:v", "libx264", "-g", "24", "-sc_threshold", "0", "-threads", "2"])
        .arg(&source));
    let output = dir.path().join("out");
    let gate = dir.path().join("no-more-splits");
    let ffmpeg = dir.path().join("ffmpeg-guard");
    executable(
        &ffmpeg,
        r#"if [ -f "$SPLIT_GATE" ]; then
  for word do
    case "$word" in */seg00000.mkv|*/seg%05d.mkv) echo 'unexpected source split' >&2; exit 81 ;; esac
  done
fi
exec ffmpeg "$@""#,
    );
    let xdis = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xdis"));
        cmd.env("SPLIT_GATE", &gate)
            .arg("--db")
            .arg(dir.path().join("ledger.db"))
            .args(["av1", "--method", "keyframes", "--chunk", "5", "--lp", "1"])
            .arg("--ffmpeg")
            .arg(&ffmpeg)
            .arg("--output")
            .arg(&output)
            .arg(&source);
        cmd
    };
    let unreachable = dir.path().join("ssh-unreachable");
    executable(&unreachable, "exit 91");
    fs::create_dir_all(output.join(".xdis")).unwrap();
    let active_encode = fs::File::create(output.join(".xdis/lock")).unwrap();
    active_encode.lock().unwrap();
    let prep = run(xdis().args(["--prepare-only", "--host", "not-used", "--crf", "30"])
        .env("XCAL_XDIS_SSH", &unreachable));
    drop(active_encode);
    let ready = std::path::PathBuf::from(String::from_utf8(prep.stdout).unwrap().trim());
    assert!(ready.join("segments.json").is_file());
    assert!(!output.join("source.av1.mkv").exists());
    fs::write(&gate, b"").unwrap();
    let encoded = run(xdis().args(["--crf", "23", "--preset", "12", "--progress", "always"]));
    assert!(String::from_utf8_lossy(&encoded.stderr).contains("using prepared source segments"));
    assert!(output.join("source.av1.mkv").is_file());
    use std::io::Write;
    fs::OpenOptions::new().append(true).open(ready.join("seg00000.mkv")).unwrap().write_all(b"corrupt").unwrap();
    let rejected = xdis().arg("--prepare-only").output().unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("failed their checksum"));
}

#[test]
fn invalid_slot_budgets_fail_before_work_starts() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mkv");
    let output = dir.path().join("out");
    for (limits, expected) in [
        (
            &["--local-slots", "1"][..],
            "local has 1 slots, but each chunk needs 2",
        ),
        (
            &["--host-slots", "other=1"][..],
            "other has 1 slots, but each chunk needs 2",
        ),
        (
            &["--host-slots", "typo=4"][..],
            "typo, which was not selected with --host",
        ),
        (
            &["--host-slots", "other=3", "--host-slots", "other=4"][..],
            "duplicate --host-slots for other",
        ),
        (
            &["--host-prefetch", "typo=4"][..],
            "typo, which was not selected with --host",
        ),
        (
            &["--host-prefetch", "other=3", "--host-prefetch", "other=4"][..],
            "duplicate --host-prefetch for other",
        ),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_xdis"))
            .arg("--db")
            .arg(dir.path().join("ledger.db"))
            .args([
                "av1",
                "--dry-run",
                "--host",
                "other",
                "--cpus-per-task",
                "2",
                "--output",
            ])
            .arg(&output)
            .args(limits)
            .arg(&source)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains(expected), "{log}");
        assert!(!output.exists());
    }
}

#[test]
#[ignore = "requires FFmpeg with libx264, libsvtav1 and libopus"]
fn weighted_encode_mux_and_reuse_verified_chunks_after_rebudgeting() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = mock_ssh(dir.path());
    let source = dir.path().join("source.mkv");
    run(Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=192x112:rate=24000/1001:duration=16",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=16",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-x264-params",
            "keyint=48:min-keyint=48:scenecut=0",
            "-bf",
            "2",
            "-c:a",
            "pcm_s16le",
            "-metadata",
            "title=Test AV1 chunks",
        ])
        .arg(&source));
    let output = dir.path().join("out");
    let execute = |cost, local, other| {
        run(Command::new(env!("CARGO_BIN_EXE_xdis"))
            .env("XCAL_XDIS_SSH", &ssh)
            .arg("--db")
            .arg(dir.path().join("ledger.db"))
            .args([
                "av1",
                "--host",
                "other",
                "--cpus-per-task",
                cost,
                "--local-slots",
                local,
                "--host-slots",
                other,
                "--chunk",
                "5",
                "--preset",
                "9",
                "--method",
                "keyframes",
                "--output",
            ])
            .arg(&output)
            .arg(&source))
    };
    let initial = execute("2", "2", "other=5");
    let log = String::from_utf8_lossy(&initial.stderr);
    assert!(log.contains("verified on local"), "{log}");
    assert!(log.contains("verified on other"), "{log}");
    assert!(log.contains("local peak: 1/1 tasks, 2/2 slots"), "{log}");
    assert!(log.contains("other peak: 2/2 tasks, 4/5 slots"), "{log}");
    let final_path = output.join("source.av1.mkv");
    assert!(final_path.is_file());
    fs::rename(&final_path, dir.path().join("verified-first.mkv")).unwrap();
    let work = fs::read_dir(output.join(".xdis/av1"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(work.join("chunk00001.mkv"), b"corrupted cache entry").unwrap();
    let rerun = execute("3", "6", "other=3");
    let log = String::from_utf8_lossy(&rerun.stderr);
    assert!(log.contains("chunk 0 verified from cache"), "{log}");
    assert_eq!(log.matches(" started on ").count(), 1, "{log}");
    assert!(log.contains("chunk 1 verified on"), "{log}");
    assert!(final_path.is_file());

    let preview = run(Command::new(env!("CARGO_BIN_EXE_xdis"))
        .arg("--db")
        .arg(dir.path().join("ledger.db"))
        .args([
            "av1",
            "--dry-run",
            "--estimate-fps",
            "96",
            "--host",
            "no-connection-needed",
            "--chunk",
            "5",
            "--output",
        ])
        .arg(dir.path().join("not-created"))
        .arg(&source));
    let preview = String::from_utf8_lossy(&preview.stdout);
    assert!(
        preview.contains("workers local, no-connection-needed"),
        "{preview}"
    );
    assert!(
        preview.contains("at 96.0 fps (excludes transfer and mux)"),
        "{preview}"
    );
    assert!(!dir.path().join("not-created").exists());

    let json = run(Command::new(env!("CARGO_BIN_EXE_xdis"))
        .env("XCAL_XDIS_SSH", &ssh)
        .arg("--db")
        .arg(dir.path().join("ledger.db"))
        .args([
            "av1",
            "--host",
            "other",
            "--chunk",
            "5",
            "--preset",
            "9",
            "--method",
            "keyframes",
            "--progress",
            "json",
            "--output",
        ])
        .arg(dir.path().join("json-output"))
        .arg(&source));
    let raw = String::from_utf8(json.stderr).unwrap();
    let events = raw
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap_or_else(|e| panic!("{line}: {e}")))
        .collect::<Vec<_>>();
    assert_eq!(events.first().unwrap()["command"], "av1");
    assert_eq!(events.last().unwrap()["type"], "done");
    assert_eq!(events.last().unwrap()["files_published"], 1);
    for phase in ["pushing", "pushed", "encoding", "pulling", "pulled", "verified"] {
        assert!(
            events
                .iter()
                .any(|e| e["item"] == "chunk" && e["host"] == "other" && e["phase"] == phase),
            "{phase}: {raw}"
        );
    }
    let published = events
        .iter()
        .find(|e| e["type"] == "progress" && e["state"] == "Published")
        .unwrap();
    assert_eq!(published["frames_verified"], published["frames_total"]);
    assert!(published["frames_total"].as_u64().unwrap() > 0);
    assert!(
        !dir.path().join("json-output/.xdis/live-av1.json").exists(),
        "the finished live frame was not cleared"
    );
}

#[test]
#[ignore = "requires FFmpeg with libx264, libsvtav1 and libvmaf"]
fn scene_quality_probes_are_distributed_reported_and_reused_after_zone_changes() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = mock_ssh(dir.path());
    let source = dir.path().join("quality.mkv");
    let output = dir.path().join("out");
    let zones = dir.path().join("zones.toml");
    run(Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x96:rate=24:duration=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "24",
        ])
        .arg(&source));
    let encode = || {
        run(Command::new(env!("CARGO_BIN_EXE_xdis"))
            .env("XCAL_XDIS_SSH", &ssh)
            .arg("--db")
            .arg(dir.path().join("ledger.db"))
            .args([
                "av1", "--target", "vmaf:90", "--method", "whole", "--preset", "9", "--host", "other",
                "--zones",
            ])
            .arg(&zones)
            .arg("--output")
            .arg(&output)
            .arg(&source))
    };
    let video = output.join("quality.av1.mkv");
    let sidecar = output.join("quality.av1.mkv.quality.json");
    let read_report = || {
        let raw = run(Command::new(env!("CARGO_BIN_EXE_xdis"))
            .args(["report", "--json"])
            .arg(&video))
        .stdout;
        assert_eq!(raw, fs::read(&sidecar).unwrap());
        serde_json::from_slice::<serde_json::Value>(&raw).unwrap()
    };
    fs::write(&zones, "[[zone]]\nstart_frame=30\nend_frame=80\ncrf=28\n").unwrap();
    encode();
    let first = read_report();
    let scenes = first["scenes"].as_array().unwrap();
    let trial_hosts: std::collections::BTreeSet<_> = scenes
        .iter()
        .flat_map(|s| {
            let trials = s["search"]["trials"].as_array().unwrap();
            assert!((1..=4).contains(&trials.len()));
            assert!(trials
                .iter()
                .all(|t| t["score"]["frames"].as_u64().unwrap() <= 48));
            trials.iter().map(|t| t["host"].as_str().unwrap())
        })
        .collect();
    assert_eq!(trial_hosts, ["local", "other"].into_iter().collect());
    assert_eq!(first["percentile"], 5);
    assert_eq!(
        scenes
            .iter()
            .map(|s| s["first_frame"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [0, 30, 80]
    );
    assert_eq!(scenes[1]["encoding"]["crf"], 28);
    for s in scenes {
        assert_eq!(s["frames"], s["score"]["frames"]);
        assert!(s["score"]["value"].is_number());
        assert!(s["target_met"].is_boolean());
    }

    // Simulate a crash after publishing the report but before installing the video.
    fs::remove_file(&video).unwrap();
    let intent = output.join(".xdis/av1-report-intents/quality.av1.mkv.quality.json");
    fs::hard_link(&sidecar, &intent).unwrap();
    fs::write(
        &zones,
        "[[zone]]\nstart_frame=30\nend_frame=80\ncrf=18\npreset=8\ngrain=2\nfilters='hflip'\n",
    )
    .unwrap();
    let log = String::from_utf8(encode().stderr).unwrap();
    assert_eq!(log.matches(" started on ").count(), 1, "{log}");
    assert_eq!(log.matches("verified from cache").count(), 2, "{log}");
    assert!(!intent.is_file());

    let second = read_report();
    assert_eq!(second["scenes"][0], first["scenes"][0]);
    assert_eq!(second["scenes"][2], first["scenes"][2]);
    assert_eq!(second["scenes"][1]["search"], first["scenes"][1]["search"]);
    assert_eq!(
        second["scenes"][1]["encoding"],
        serde_json::json!({
            "crf": 18, "preset": 8, "grain": 2, "filters": "hflip"
        })
    );
}

#[test]
fn invalid_quality_cli_does_not_start_a_worker() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.mkv");
    fs::write(&source, "").unwrap();
    for (args, message) in [
        (vec!["--target", "vmaf:101"], "outside this metric"),
        (vec!["--percentile", "20"], "--target"),
        (
            vec!["--target", "vmaf:93", "--gpu-host", "not-selected"],
            "or a selected",
        ),
        (
            vec!["--target", "xpsnr:35", "--gpu-host", "local"],
            "requires a VMAF target",
        ),
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_xdis"))
            .env("XCAL_XDIS_SSH", "/no/ssh")
            .arg("--db")
            .arg(dir.path().join("ledger.db"))
            .args(["av1", "--host", "neo.local", "--output"])
            .arg(dir.path().join("out"))
            .args(args)
            .arg(&source)
            .output()
            .unwrap();
        assert!(!result.status.success());
        let log = String::from_utf8_lossy(&result.stderr);
        assert!(log.contains(message), "{log}");
        assert!(!dir.path().join("out").exists());
    }
}
