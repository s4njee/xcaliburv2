//! Exercise the installed command line, including stdout/stderr and process status.

use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    process::{Command, Output},
};
use xb_core::job::{EntryOutcome, Event, Phase};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_xxbackup"))
}

fn run(args: &[&str], code: i32) -> Output {
    let out = cli().args(args).output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
    out
}

fn events(out: &Output) -> Vec<Event> {
    assert!(out.stdout.ends_with(b"\n"));
    std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("one xb-core event per line"))
        .collect()
}

#[test]
fn help_lists_the_commands_and_each_stub_fails_closed() {
    let help = String::from_utf8(run(&["--help"], 0).stdout).unwrap();
    for name in [
        "mount",
        "repair",
        "copy",
        "replicate",
        "rewrite",
        "drill",
        "daemon",
        "plan",
    ] {
        let line = help
            .lines()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("missing command {name}"));
        assert!(line.contains("not yet"), "{line}");
        let out = run(&[name], 1);
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("not yet"));
    }
    for name in [
        "init",
        "backup",
        "export",
        "import-tar",
        "snapshots",
        "ls",
        "find",
        "diff",
        "dump",
        "restore",
        "check",
        "forget",
        "prune",
        "key",
        "role",
        "serve",
        "stats",
        "unlock",
    ] {
        let line = help
            .lines()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("missing command {name}"));
        assert!(!line.contains("not yet"), "{line}");
    }
    for option in [
        "--repo",
        "--password-file",
        "--password-command",
        "--quiet",
        "-v",
        "--json",
    ] {
        assert!(help.contains(option), "{option}");
    }
    assert!(help.contains("3  Partial"));
    assert!(run(&["--version"], 0).stdout.starts_with(b"xxbackup "));
    run(&["unknown"], 1);
}

#[test]
fn success_is_a_stream_of_core_events_with_one_terminal_summary() {
    let out = run(
        &[
            "--repo", "example", "--json", "fake-job", "a\nb", "--quiet", "-vv",
        ],
        0,
    );
    assert!(out.stderr.is_empty());
    let stream = events(&out);
    let [
        Event::Phase(Phase::Scanning),
        Event::Scan {
            files: 1,
            bytes: 100,
        },
        Event::EntryStarted { path, .. },
        Event::Bytes {
            input: 100,
            output: 40,
        },
        Event::EntryFinished {
            outcome: EntryOutcome::Done,
            ..
        },
        Event::Finished(summary),
    ] = stream.as_slice()
    else {
        panic!("unexpected event sequence: {stream:?}");
    };
    assert_eq!(path.0, std::path::Path::new("a\nb"));
    assert_eq!(
        (summary.entries, summary.input, summary.output),
        (1, 100, 40)
    );
}

#[test]
fn partial_jobs_finish_but_errors_and_cancellations_do_not() {
    let out = run(&["fake-job", "--json", "--outcome", "partial"], 3);
    let stream = events(&out);
    assert!(out.stderr.is_empty());
    assert!(stream.iter().any(|e| matches!(e, Event::Warning(_))));
    assert!(stream.iter().any(|e| matches!(
        e,
        Event::EntryFinished {
            outcome: EntryOutcome::Failed,
            ..
        }
    )));
    assert!(matches!(stream.last(), Some(Event::Finished(summary)) if summary.entries == 2));
    for (status, code) in [("failed", "other"), ("cancelled", "cancelled")] {
        let out = run(&["fake-job", "--json", "--outcome", status], 1);
        assert!(matches!(&events(&out)[..], [Event::Phase(Phase::Scanning)]));
        let diagnostic: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["error"], code);
    }
}

#[test]
fn raw_path_bytes_survive_the_parser_and_json_stream() {
    let path = OsStr::from_bytes(b"source-\xff");
    let out = cli()
        .arg("--repo")
        .arg(OsStr::from_bytes(b"repo-\xfe"))
        .args(["fake-job", "--json", "--"])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(matches!(&events(&out)[2], Event::EntryStarted { path: entry, .. } if entry.0 == path));
}

#[test]
fn password_sources_are_exclusive_inert_and_absent_from_output() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("canary");
    let out = cli()
        .current_dir(dir.path())
        .args(["--password-command", "touch canary", "fake-job", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!marker.exists());
    assert!(out.stderr.is_empty());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("canary"));
    for args in [
        [
            "--password-command",
            "canary",
            "fake-job",
            "--password-file",
            "other-canary",
        ],
        [
            "--password-file",
            "canary",
            "fake-job",
            "--password-command",
            "other-canary",
        ],
        [
            "fake-job",
            "--password-command",
            "canary",
            "--password-file",
            "other-canary",
        ],
    ] {
        let out = cli().arg("--json").args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
        let diagnostic: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diagnostic["error"], "invalid_request");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("canary"));
    }
}

#[test]
fn quiet_and_verbose_control_human_output() {
    let out = run(&["--quiet", "fake-job"], 0);
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    let partial = run(&["fake-job", "--quiet", "--outcome", "partial"], 3);
    assert!(partial.stdout.is_empty());
    assert!(String::from_utf8_lossy(&partial.stderr).contains("warning"));
    let verbose = String::from_utf8(run(&["fake-job", "-vv"], 0).stdout).unwrap();
    assert!(verbose.contains("Scanning") && verbose.contains("example.txt"));
    assert!(verbose.contains("1 entry processed"));
}

/// `--help-llm` (backlog-LLM.md, LLM-D2).
#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = cli().arg("--help-llm").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xxbackup: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
