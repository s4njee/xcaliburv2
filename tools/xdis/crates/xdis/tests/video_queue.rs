use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

use serde_json::Value;

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_xdis"));
    cmd.current_dir(root)
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XCALIBUR_HOME", root)
        .env_remove("XCALIBUR_TOOL");
    cmd
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn queue_snapshots_each_recipe_and_chains_job_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("source.mkv"), "").unwrap();
    let common = "input = ['source.mkv']\n[video]\nschedule = 'chunks'\n";
    let first = format!(
        "name = 'Vietnam'\noutput = 'one'\n{common}[audio]\nmode = 'opus'\ntracks = [0]\n[subtitles]\nmode = 'tesseract'\n"
    );
    let second = format!(
        "name = 'World at War'\noutput = 'two'\n{common}[audio]\nmode = 'copy'\n[subtitles]\nmode = 'copy'\n[index]\nworkers = ['apollo', 'freya']\n[[workers]]\nname = 'freya'\nslots = 1\n[[workers]]\nname = 'apollo'\nhost = 'apollo'\nslots = 1\n"
    );
    fs::write(root.join("vietnam.toml"), first).unwrap();
    fs::write(root.join("world.toml"), second).unwrap();
    let xq = root.join("xq");
    fs::write(&xq, "#!/bin/sh\nset -eu\nn=41; test ! -f call-41 || n=42\nprintf '%s\\n' \"$@\" > \"call-$n\"\nprintf '%s\\n' \"$n\"\n").unwrap();
    fs::set_permissions(&xq, fs::Permissions::from_mode(0o700)).unwrap();

    let failed = command(root)
        .args(["queue", "add", "--xq", "./xq", "vietnam.toml", "nonexistent.toml"])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(!root.join("call-41").exists());

    let ids = stdout(
        command(root)
            .args([
                "queue",
                "add",
                "--xq",
                "./xq",
                "--after",
                "40",
                "vietnam.toml",
                "world.toml",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(ids, "41\n42\n");
    fs::write(root.join("vietnam.toml"), "now invalid").unwrap();
    for (id, before, name, audio, subs) in [
        (41, "40", "Vietnam", "opus", "tesseract"),
        (42, "41", "World at War", "copy", "copy"),
    ] {
        let call = fs::read_to_string(root.join(format!("call-{id}"))).unwrap();
        let args = call.lines().collect::<Vec<_>>();
        assert_eq!(
            &args[0..7],
            &[
                "add",
                "--retry-interrupted",
                "--label",
                name,
                "--after",
                before,
                "--"
            ]
        );
        assert_eq!(&args[8..11], &["video", "run", "--snapshot"]);
        let path = Path::new(args[11]);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let spec: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(spec["name"], name);
        assert_eq!(spec["input"][0], root.join("source.mkv").to_str().unwrap());
        assert_eq!(spec["audio"]["mode"], audio);
        assert_eq!(spec["subtitles"]["mode"], subs);
        if id == 42 {
            assert_eq!(spec["index"]["workers"], serde_json::json!(["apollo", "freya"]));
        }
    }
}

#[test]
fn live_slot_edits_are_selective_and_atomic() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let state = root.join("outputs/.xdis/video");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("workers.json"), r#"{"apollo":2,"freya":3}"#).unwrap();
    fs::write(
        state.join("status.json"),
        r#"{"workers":{"apollo":{"active":1}}}"#,
    )
    .unwrap();
    let slots = |edits: &[&str]| {
        command(root)
            .args(["video", "slots", "outputs"])
            .args(edits)
            .output()
            .unwrap()
    };
    assert_eq!(
        stdout(slots(&["apollo=4"])),
        "apollo: 1/4 active\nfreya: 0/3 active\n"
    );
    assert!(!slots(&["apollo=7", "unknown=2"]).status.success());
    assert_eq!(
        stdout(slots(&["freya=0"])),
        "apollo: 1/4 active\nfreya: 0/0 active\n"
    );
}

#[test]
fn custom_output_names_are_snapshotted_and_cannot_escape_or_overlap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for name in ["first.mkv", "second.mkv"] {
        fs::write(root.join(name), "").unwrap();
    }
    let plan = |table: &str| {
        fs::write(
            root.join("recipe.toml"),
            format!(
                "name = 'Media'\ninput = ['first.mkv', 'second.mkv']\noutput = 'out'\n[output_names]\n{table}"
            ),
        )
        .unwrap();
        command(root).args(["video", "plan", "recipe.toml"]).output().unwrap()
    };
    let spec: Value = serde_json::from_str(&stdout(plan(
        "'first.mkv' = 'Media.S01E01.1080p.AV1-XDiS.mkv'",
    )))
    .unwrap();
    assert_eq!(spec["output_names"]["first.mkv"], "Media.S01E01.1080p.AV1-XDiS.mkv");
    for table in [
        "'first.mkv' = '../outside.mkv'",
        "'first.mkv' = 'second.av1.mkv'",
        "'unknown.mkv' = 'custom.mkv'",
        "'first.mkv' = 'custom.mkv'\n'second.mkv' = 'custom.mkv'",
    ] {
        assert!(!plan(table).status.success(), "{table}");
    }
}

#[test]
fn buffered_dispatch_uses_idle_slots_and_preserves_inflight_chunks() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    stdout(
        Command::new("python3")
            .arg("-B")
            .arg(root.join("tests/fixtures/video_lookahead.py"))
            .arg(root.join("src/video/runner.py"))
            .output()
            .unwrap(),
    );
}

#[test]
fn mux_scratch_is_resolved_and_a_remote_collector_must_be_a_remote_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::write(root.join("source.mkv"), "").unwrap();
    fs::create_dir(root.join("scratch")).unwrap();
    let recipe = root.join("recipe.toml");
    let text = "name = 'Media'\ninput = ['source.mkv']\noutput = 'out'\n\
                [mux]\nscratch = 'scratch'\nworker = 'apollo'\nremote_scratch = '~/.cache'\n\
                [[workers]]\nname = 'apollo'\nhost = 'apollo'\nslots = 1\n";
    fs::write(&recipe, text).unwrap();
    let plan = || {
        command(root)
            .args(["video", "plan", "recipe.toml"])
            .output()
            .unwrap()
    };
    let v: Value = serde_json::from_str(&stdout(plan())).unwrap();
    assert_eq!(v["mux"]["scratch"], root.join("scratch").to_str().unwrap());
    assert_eq!(v["mux"]["worker"], "apollo");
    fs::write(&recipe, text.replace("host = 'apollo'", "")).unwrap();
    assert!(String::from_utf8_lossy(&plan().stderr).contains("mux.worker must name a remote worker"));
}
