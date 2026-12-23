use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn success(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    out
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

const RUNGS: &str = r#"
[[rendition]]
name = "av1-hi"
width = 192
height = 112
codec = "av1"
crf = 31
preset = 9
[[rendition]]
name = "avc-lo"
width = 96
height = 56
codec = "h264"
crf = 29
preset = 6
[[rendition]]
name = "hevc-mid"
width = 128
height = 80
codec = "hevc"
crf = 30
preset = 6
"#;

fn make_source(path: &Path) {
    success(
        Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=192x112:rate=24000/1001:duration=3.25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=3.25",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "36",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(path),
    );
}

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xdis"));
    cmd.env("XCAL_XDIS_SSH", root.join("ssh"))
        .arg("--db")
        .arg(root.join("ledger.db"))
        .args(["ladder", "--spec"])
        .arg(root.join("ladder.toml"))
        .args([
            "--host",
            "other",
            "--local-slots",
            "3",
            "--host-slots",
            "other=3",
            "--output",
        ])
        .arg(root.join("out"))
        .arg(root.join("source.mkv"));
    cmd
}

fn events(output: Output) -> Vec<serde_json::Value> {
    String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("{l}")))
        .collect()
}

#[test]
fn ladder_checks_spec_before_contacting_workers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("ladder.toml"), "segment_seconds = 0").unwrap();
    executable(&root.join("ssh"), "#!/bin/sh\nexit 91\n");
    let out = command(root).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid ladder spec"));
    assert!(!root.join("out").exists());
}

#[test]
#[ignore = "requires FFmpeg with libsvtav1, libx264, libx265, AAC and DASH"]
fn aligned_ladder_packages_and_reuses_verified_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let spec = root.join("ladder.toml");
    let package = root.join("out/source.ladder");
    make_source(&root.join("source.mkv"));
    fs::write(&spec, format!("format='both'\nsegment_seconds=2\n{RUNGS}")).unwrap();

    executable(&root.join("ssh"), "#!/bin/sh\nexit 91\n");
    let preview = success(command(root).arg("--dry-run"));
    assert!(String::from_utf8_lossy(&preview.stdout).contains("2 segments × 3 renditions = 6 video tasks"));
    assert!(!root.join("out").exists());

    executable(
        &root.join("ssh"),
        "#!/bin/sh\nfor arg do cmd=$arg; done\nexec /bin/sh -c \"$cmd\"\n",
    );
    let list = events(success(command(root).args(["--progress", "json"])));
    assert_eq!(list[0]["command"], "ladder");
    assert_eq!(list.last().unwrap()["files_published"], 1);
    assert!(list.iter().any(|e| e["state"] == "Packaging"));
    for name in ["av1-hi", "avc-lo", "hevc-mid"] {
        for host in ["local", "other"] {
            assert!(list
                .iter()
                .any(|e| e["rendition"] == name && e["host"] == host && e["phase"] == "verified"));
        }
    }
    let master = fs::read_to_string(package.join("master.m3u8")).unwrap();
    assert!(master.contains("#EXT-X-INDEPENDENT-SEGMENTS"));
    assert_eq!(master.matches("AVERAGE-BANDWIDTH=").count(), 3);
    assert!(
        master.contains("av01.")
            && master.contains("avc1.")
            && master.contains("hvc1.")
            && master.contains("mp4a.40.2")
    );
    for index in 0..3 {
        let media = fs::read_to_string(package.join(format!("media_{index}.m3u8"))).unwrap();
        assert!(media.contains("#EXT-X-PLAYLIST-TYPE:VOD"));
        assert_eq!(media.matches("#EXTINF:").count(), 2);
    }
    let manifest = fs::read_to_string(package.join("manifest.mpd")).unwrap();
    assert_eq!(manifest.matches("<Representation ").count(), 4);
    assert!(manifest.contains("codecs=\"hvc1."));

    let refused = command(root).output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("output already exists"));
    assert_eq!(fs::read_to_string(package.join("master.m3u8")).unwrap(), master);

    fs::rename(&package, root.join("first.ladder")).unwrap();
    fs::write(
        &spec,
        format!(
            "format='dash'\nsegment_seconds=2\n{}",
            RUNGS.replace("crf = 29", "crf = 33")
        ),
    )
    .unwrap();
    let resumed = success(&mut command(root));
    let log = String::from_utf8_lossy(&resumed.stderr);
    assert_eq!(log.matches("av1-hi chunk").count(), 2, "{log}");
    assert_eq!(log.matches("verified from cache").count(), 4, "{log}");
    assert_eq!(log.matches("started on").count(), 2, "{log}");
    assert!(package.join("manifest.mpd").is_file());
    assert!(!package.join("master.m3u8").exists());

    fs::rename(&package, root.join("second.ladder")).unwrap();
    fs::write(
        &spec,
        format!("format='hls'\naudio_kbps=0\nsegment_seconds=2\n{RUNGS}"),
    )
    .unwrap();
    let all_cached = success(&mut command(root));
    assert_eq!(
        String::from_utf8_lossy(&all_cached.stderr)
            .matches("verified from cache")
            .count(),
        6
    );
    assert!(!package.join("manifest.mpd").exists());
    assert!(!fs::read_to_string(package.join("master.m3u8"))
        .unwrap()
        .contains("TYPE=AUDIO"));

    fs::rename(&package, root.join("third.ladder")).unwrap();
    let broken = root.join("broken-ffmpeg");
    executable(
        &broken,
        r#"#!/bin/sh
set -eu
ffmpeg "$@"
for arg do target=$arg; done
case "$target" in
  */manifest.mpd)
    rm -f -- "${target%/*}/seg-1-00002.m4s"
    ;;
esac
"#,
    );
    let failed = command(root).arg("--ffmpeg").arg(broken).output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("seg-1-00002.m4s"));
    assert!(!package.exists());
}

#[test]
#[ignore = "requires FFmpeg with libsvtav1, libx264, libx265, AAC and DASH"]
fn batches_default_to_one_host_per_file_and_can_opt_into_chunk_distribution() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let spec = root.join("ladder.toml");
    make_source(&root.join("source.mkv"));
    fs::copy(root.join("source.mkv"), root.join("second.mkv")).unwrap();
    fs::write(&spec, format!("format='both'\nsegment_seconds=2\n{RUNGS}")).unwrap();
    fs::write(
        root.join("zones.toml"),
        "[[zone]]\nstart_frame=48\nend_frame=78\n",
    )
    .unwrap();
    executable(
        &root.join("ssh"),
        "#!/bin/sh\nfor arg do cmd=$arg; done\nexec /bin/sh -c \"$cmd\"\n",
    );

    let run = |kind: &str, mode: Option<&str>, dest: &str| {
        let mut argv = Command::new(env!("CARGO_BIN_EXE_xdis"));
        argv.env("XCAL_XDIS_SSH", root.join("ssh"))
            .arg("--db")
            .arg(root.join("db"))
            .arg(kind)
            .args(["--host", "other", "--progress", "json", "--output"])
            .arg(root.join(dest));
        if kind == "ladder" {
            argv.arg("--spec").arg(&spec);
        } else {
            argv.args(["--method", "whole", "--preset", "9", "--zones"])
                .arg(root.join("zones.toml"));
        }
        if let Some(mode) = mode {
            argv.args(["--schedule", mode]);
        }
        events(success(
            argv.arg(root.join("source.mkv")).arg(root.join("second.mkv")),
        ))
    };
    for kind in ["ladder", "av1"] {
        let list = run(kind, None, kind);
        assert_eq!(list.last().unwrap()["files_published"], 2);
        let first_publish = list.iter().position(|e| e["phase"] == "published").unwrap();
        assert_eq!(
            list[..first_publish]
                .iter()
                .filter(|e| e["phase"] == "assigned")
                .count(),
            2
        );
        assert!(list
            .iter()
            .any(|e| e["active_files"].as_array().is_some_and(|f| f.len() == 2)));
        for (file, worker) in [("source.mkv", "local"), ("second.mkv", "other")] {
            let verified: Vec<_> = list
                .iter()
                .filter(|e| e["phase"] == "verified" && e["file"] == file)
                .collect();
            assert_eq!(verified.len(), if kind == "ladder" { 6 } else { 2 });
            assert!(verified.iter().all(|e| e["host"] == worker));
        }
    }

    let list = run("ladder", Some("chunks"), "chunks");
    assert_eq!(list.last().unwrap()["files_published"], 2);
    assert!(!list.iter().any(|e| e["phase"] == "assigned"));
    for file in ["source.mkv", "second.mkv"] {
        for host in ["local", "other"] {
            assert!(list
                .iter()
                .any(|e| e["phase"] == "verified" && e["file"] == file && e["host"] == host));
        }
    }
}
