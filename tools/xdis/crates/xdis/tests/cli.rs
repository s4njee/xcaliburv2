//! End-to-end checks of the `xdis` binary for E0.4 and E1.2. Every test points XDIS_CONFIG and
//! XDIS_DB at temporary files, so the user's real config and ledger are never touched.
//!
//! The library holds one archive that is not a ZIP, so every run ends with a failed unit and stays
//! active: that is what lets a rerun resume it. (A run whose units all settle cleanly completes,
//! and the next invocation starts a new one.)

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

/// Stands in for avifenc and avifdec, which a CI machine may not have. Without them the worker is
/// turned away, and a run in which that comes before the archive's own failure exits 3, not 1.
const FAKE_TOOL: &str = r#"#!/bin/sh
case "$1" in -V|--version) echo "Version: 1.0.0"; exit 0 ;; esac
for a; do in="$out"; out="$a"; done
[ -f "$in" ] && cp "$in" "$out"
printf ' * Bit Depth : 10\n * Format    : YUV444\n'
"#;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let env = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::write(env.config(), "[[worker]]\nname = \"local\"\nkind = \"local\"\n").unwrap();
        std::fs::create_dir(env.path().join("library")).unwrap();
        std::fs::write(env.path().join("library/broken.cbz"), "not a zip").unwrap();
        std::fs::write(env.tool(), FAKE_TOOL).unwrap();
        std::fs::set_permissions(env.tool(), std::fs::Permissions::from_mode(0o755)).unwrap();
        env
    }
    fn path(&self) -> &Path {
        self.dir.path()
    }
    fn tool(&self) -> std::path::PathBuf {
        self.path().join("fake-tool")
    }
    fn config(&self) -> std::path::PathBuf {
        self.path().join("xdis.toml")
    }
    fn xdis(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xdis"));
        command
            .args(args)
            .current_dir(self.path())
            .env("XDIS_CONFIG", self.config())
            .env("XDIS_DB", self.path().join("state/xdis.db"))
            .env("XCAL_LEASES", self.path().join("leases.db"))
            .env("XDIS_TOOL_AVIFENC", self.tool())
            .env("XDIS_TOOL_AVIFDEC", self.tool())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME");
        command
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn rerun_resumes_and_fresh_abandons() {
    let env = Env::new();
    let first = env.xdis(&["run", "comics-avif", "library", "--in-place"]);
    assert!(stderr(&first).contains("Started run "), "{}", stderr(&first));
    let id = stderr(&first)
        .split("Started run ")
        .nth(1)
        .unwrap()
        .split('.')
        .next()
        .unwrap()
        .to_string();

    let again = env.xdis(&["run", "comics-avif", "./library/", "--in-place"]);
    assert!(
        stderr(&again).contains(&format!("Resuming run {id}")),
        "{}",
        stderr(&again)
    );

    let other_options = env.xdis(&["run", "comics-avif", "library", "--in-place", "--smaller-only"]);
    assert!(
        stderr(&other_options).contains("Started run "),
        "{}",
        stderr(&other_options)
    );

    let fresh = env.xdis(&["run", "comics-avif", "library", "--in-place", "--fresh"]);
    assert!(
        stderr(&fresh).contains(&format!("Abandoned run {id}")),
        "{}",
        stderr(&fresh)
    );

    let runs = env.xdis(&["runs"]);
    assert!(runs.status.success(), "{}", stderr(&runs));
    let table = stdout(&runs);
    assert_eq!(table.lines().count(), 4, "header plus three runs:\n{table}");
    assert!(table.lines().next().unwrap().starts_with("RUN"));
    assert!(table.contains("abandoned") && table.contains("active"), "{table}");
    assert!(table.contains("(in place)"), "{table}");
}

#[test]
fn output_runs_resolve_symlinks_and_reject_nesting() {
    let env = Env::new();
    std::os::unix::fs::symlink(env.path().join("library"), env.path().join("alias")).unwrap();
    let a = env.xdis(&["run", "comics-avif", "library", "--output", "out"]);
    assert!(stderr(&a).contains("Started run "), "{}", stderr(&a));
    let b = env.xdis(&["run", "comics-avif", "alias", "--output", "./x/../out"]);
    assert!(
        stderr(&b).contains("Resuming run "),
        "same canonical paths: {}",
        stderr(&b)
    );
    assert!(
        !env.path().join("out").exists(),
        "no output directory is created yet"
    );

    let nested = env.xdis(&["run", "comics-avif", "library", "--output", "library/converted"]);
    assert_eq!(nested.status.code(), Some(1));
    assert!(
        stderr(&nested).contains("must be separate"),
        "{}",
        stderr(&nested)
    );
}

#[test]
fn bad_input_and_flag_combinations_fail() {
    let env = Env::new();
    std::fs::write(env.path().join("notes.txt"), "x").unwrap();
    let not_archive = env.xdis(&["run", "comics-avif", "notes.txt", "--in-place"]);
    assert_eq!(not_archive.status.code(), Some(1));
    assert!(
        stderr(&not_archive).contains(".cbz/.zip"),
        "{}",
        stderr(&not_archive)
    );

    let missing = env.xdis(&["run", "comics-avif", "nope", "--in-place"]);
    assert_eq!(missing.status.code(), Some(1));

    // clap's usage errors exit 2.
    let smaller_without_in_place =
        env.xdis(&["run", "comics-avif", "library", "--output", "o", "--smaller-only"]);
    assert_eq!(smaller_without_in_place.status.code(), Some(2));
    let neither = env.xdis(&["run", "comics-avif", "library"]);
    assert_eq!(neither.status.code(), Some(2));
    let both = env.xdis(&["run", "comics-avif", "library", "--in-place", "--output", "o"]);
    assert_eq!(both.status.code(), Some(2));
}

#[test]
fn invalid_config_exits_2_and_names_the_field() {
    let env = Env::new();
    std::fs::write(
        env.config(),
        "[[worker]]\nname = \"mac\"\nkind = \"ssh\"\nslots = 0\n",
    )
    .unwrap();
    let out = env.xdis(&["runs"]);
    assert_eq!(out.status.code(), Some(2));
    let err = stderr(&out);
    assert!(err.contains("worker[0] (\"mac\").host: required"), "{err}");
    assert!(
        err.contains("worker[0] (\"mac\").slots: must be between 1 and 256"),
        "{err}"
    );
}

#[test]
fn runs_with_no_ledger_says_so() {
    let env = Env::new();
    let out = env.xdis(&["runs"]);
    assert!(out.status.success());
    assert!(stdout(&out).starts_with("No runs recorded"), "{}", stdout(&out));
    assert!(
        !env.path().join("state/xdis.db").exists(),
        "listing never creates the ledger"
    );
}

fn json(out: &Output) -> serde_json::Value {
    assert!(out.status.success(), "{}", stderr(out));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("not JSON: {}", stdout(out)))
}

#[test]
fn runs_status_and_failures_are_there_as_json() {
    let env = Env::new();
    assert_eq!(json(&env.xdis(&["runs", "--json"]))["runs"], serde_json::json!([]));
    assert!(json(&env.xdis(&["status", "--json"])).is_null());
    assert_eq!(json(&env.xdis(&["failures", "--json"]))["failures"], serde_json::json!([]));

    env.xdis(&["run", "comics-avif", "library", "--in-place"]);
    let runs = json(&env.xdis(&["runs", "--json"]));
    let run = &runs["runs"][0];
    assert_eq!((run["state"].as_str(), run["job"].as_str()), (Some("active"), Some("comics-avif")));
    assert_eq!((run["running"].as_bool(), run["units"]["failed"].as_u64()), (Some(false), Some(1)));
    assert!(run["output"].is_null(), "in place: {run}");
    let status = json(&env.xdis(&["status", "--json"]));
    assert_eq!(status["id"], run["id"]);
    for list in [&status["failures"], &json(&env.xdis(&["failures", "--json"]))["failures"]] {
        assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
        assert!(list[0]["path"].as_str().unwrap().ends_with("broken.cbz"), "{list}");
        assert!(!list[0]["error"].as_str().unwrap().is_empty(), "{list}");
    }
    assert_eq!(env.xdis(&["failures", "--json", "--tsv"]).status.code(), Some(2));
}

#[test]
fn a_reader_that_stops_early_is_no_failure() {
    let env = Env::new();
    for recorded in [false, true] {
        for command in ["runs", "status", "failures"] {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let out = env.command(&[command]).stdout(writer).output().unwrap();
            assert!(out.status.success() && out.stderr.is_empty(), "{command}, {recorded}: {out:?}");
        }
        env.xdis(&["run", "comics-avif", "library", "--in-place"]);
    }
}

/// `--progress=json`: the suite's events on stderr and nothing else (docs/events.md).
#[test]
fn json_progress_writes_the_suites_events() {
    let env = Env::new();
    let out = env.xdis(&["run", "comics-avif", "library", "--in-place", "--progress=json"]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let events: Vec<serde_json::Value> = stderr(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not an event: {line}")))
        .collect();
    let first = &events[0];
    assert_eq!((first["type"].as_str(), first["tool"].as_str()), (Some("start"), Some("xdis")));
    assert_eq!(first["job"], events.last().unwrap()["job"]);
    let item = events.iter().find(|e| e["type"] == "item").expect("an item event");
    assert_eq!(item["outcome"], "failed");
    assert!(item["path"].as_str().unwrap().ends_with("broken.cbz"), "{item}");
    assert!(events.iter().any(|e| e["type"] == "warning"), "the errors.log note");
    let done = events.last().unwrap();
    assert_eq!(done["type"], "done");
    assert_eq!(done["exit_code"], 1);
    assert_eq!(done["failed"], 1);
    assert!(done["run"].as_str().is_some_and(|run| !run.is_empty()), "{done}");

    // A bad value is a usage error, before any event.
    let bad = env.xdis(&["run", "comics-avif", "library", "--in-place", "--progress=loud"]);
    assert_eq!(bad.status.code(), Some(2));
}
