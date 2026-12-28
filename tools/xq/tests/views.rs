//! Progress, input, edits, the history and the short views (plan.md QA-6 to QA-8, QE-2, QE-5, QF).

mod common;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

use common::Queue;
use serde_json::Value;

/// Runs xq with this on a pipe of its own.
fn piped(q: &Queue, args: &[&str], input: &[u8]) -> std::process::Output {
    let mut command = q.command(args);
    command.stdin(Stdio::piped());
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn script(q: &Queue, name: &str, text: &str) -> String {
    let path = q.path(name);
    std::fs::write(&path, format!("#!/bin/sh\n{text}")).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[test]
fn a_job_gets_the_input_it_was_queued_with() {
    let q = Queue::new();
    let input = b"one\ntwo\0\xff\n".repeat(20_000);
    let out = piped(&q, &["-n", "sum", "--", "cksum"], &input);
    assert!(out.status.success(), "{out:?}");
    let id: i64 = String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    q.ok(&["wait", "sum"]);
    let size = format!(" {}\n", input.len());
    assert!(q.ok(&["log", "sum"]).ends_with(&size));
    // It is private, stays for a restart, and goes with the job.
    let saved = q.path(&format!("state/logs/{id}.in"));
    let mode = std::fs::metadata(&saved).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    q.ok(&["restart", "sum"]);
    q.ok(&["wait", "sum"]);
    assert_eq!(q.ok(&["log", "sum"]).matches(&size).count(), 2);
    q.ok(&["remove", "sum"]);
    assert!(!saved.exists());
    let left = std::fs::read_dir(q.path("state/inputs")).unwrap().count();
    assert_eq!(left, 0);

    // A file by its name; none, and the job reads nothing.
    std::fs::write(q.path("work/list"), "from a file\n").unwrap();
    q.ok(&["-w", "-n", "file", "--stdin", "list", "--", "cat"]);
    assert_eq!(q.ok(&["log", "file"]), "from a file\n");
    q.ok(&["-w", "-n", "none", "--", "cat"]);
    assert_eq!(q.ok(&["log", "none"]), "");
    let missing = q.run(&["--stdin", "nothing", "--", "cat"]);
    assert_eq!(missing.status.code(), Some(66));
    // Gone by the time it starts.
    let id = q.add(&["--at", "1s", "--stdin", "list", "--", "cat"]);
    std::fs::remove_file(q.path("work/list")).unwrap();
    q.until_state(id, "failed");
    assert!(q.ok(&["log", &id.to_string()]).contains("its input"));
}

#[test]
fn a_loops_input_stays_the_loops() {
    let q = Queue::new();
    let mut shell = std::process::Command::new("sh");
    let xq = env!("CARGO_BIN_EXE_xq");
    shell.args(["-c", "while read f; do \"$0\" -- echo \"$f\"; done", xq]);
    for (key, value) in q.command(&[]).get_envs() {
        match value {
            Some(value) => shell.env(key, value),
            None => shell.env_remove(key),
        };
    }
    let mut shell = shell
        .current_dir(q.path("work"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    shell.stdin.take().unwrap().write_all(b"a\nb\nc\n").unwrap();
    assert!(shell.wait().unwrap().success());
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), 3);
}

#[test]
fn a_job_says_how_far_it_is() {
    let q = Queue::new();
    // Any program's output, with a pattern.
    let id = q.add(&[
        "--progress-regex",
        r"(\d+)%",
        "--",
        "sh",
        "-c",
        "printf ' 10%%\\r 40%%\\r'; while [ ! -e go ]; do sleep 0.05; done",
    ]);
    q.until("40 %", || q.job(id)["progress"]["percent"] == 40.0);
    assert!(q.ok(&[]).contains("running 40%"));
    assert_eq!(q.ok(&["log", &id.to_string()]), " 10%\r 40%\r");
    std::fs::write(q.path("work/go"), "").unwrap();
    q.until_state(id, "succeeded");
    assert_eq!(q.job(id)["progress"], Value::Null);
    let bad = q.run(&["--progress-regex", "%", "--", "true"]);
    assert_eq!(bad.status.code(), Some(2));

    // A tool of the suite is asked for its events; the log gets words.
    let tool = script(
        &q,
        "xs",
        r#"echo "args: $*"
echo '{"type":"progress","tool":"xs","bytes":1,"bytes_total":4}' >&2
echo '{"type":"warning","tool":"xs","message":"odd"}' >&2
while [ ! -e done ]; do sleep 0.05; done
"#,
    );
    let id = q.add(&["--", &tool, "a/", "b/"]);
    q.until("25 %", || q.job(id)["progress"]["percent"] == 25.0);
    std::fs::write(q.path("work/done"), "").unwrap();
    q.until_state(id, "succeeded");
    let log = q.ok(&["log", &id.to_string()]);
    assert!(log.contains("args: --progress=json a/ b/\n"), "{log}");
    assert!(log.contains("xs: warning: odd\n") && !log.contains("bytes_total"));
    // The saved command stays the user's.
    assert!(!q.job(id)["command"].to_string().contains("progress"));
}

#[test]
fn a_queued_job_can_be_edited() {
    let q = Queue::new();
    q.ok(&["pause", "-g", "default"]);
    let id = q.add(&["-n", "typo", "--", "ecoh", "a b"]);
    let id_text = id.to_string();
    let with = |change: &str| {
        let editor = format!("sed -i.bak -e '{change}'");
        let out = q.command(&["edit", "typo"]).env("VISUAL", editor).output();
        out.unwrap()
    };
    let out = with("s/ecoh/echo/;s/^priority = 0/priority = 7/;s/^group = .*/group = \"more\"/");
    assert!(out.status.success(), "{out:?}");
    let job = q.job(id);
    assert_eq!(
        (&job["priority"], &job["group"]),
        (&7.into(), &"more".into())
    );
    // A new group is paused while all others are.
    q.ok(&["resume", "-g", "more"]);
    q.ok(&["wait", &id_text]);
    assert_eq!(q.ok(&["log", &id_text]), "a b\n");
    // Ended: refused. A broken file changes nothing.
    assert_eq!(with("s/echo/x/").status.code(), Some(3));
    let id = q.add(&["-n", "typo", "--", "true"]);
    assert_eq!(with("s/^folder = .*/folder = 3/").status.code(), Some(78));
    assert_eq!(
        with("s/^folder = .*/folder = \"x\"/").status.code(),
        Some(2)
    );
    assert!(with("s/zzz//").status.success());
    assert_eq!(q.state(id), "queued");
}

#[test]
fn cleaned_jobs_stay_in_the_history() {
    let q = Queue::new();
    q.ok(&[
        "-w",
        "-n",
        "enc",
        "-e",
        "SECRET_THING=hush",
        "--",
        "echo",
        "needle one",
    ]);
    let failed = q.add(&["--", "sh", "-c", "echo needle two; exit 3"]);
    q.until_state(failed, "failed");
    let found = q.ok(&["grep", "needle \\w+"]);
    assert_eq!(found, format!("1:1: needle one\n{failed}:1: needle two\n"));
    q.ok(&["clean", "--all"]);
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), 0);

    let history = |args: &[&str]| -> Vec<i64> {
        let mut all = vec!["history", "--json"];
        all.extend_from_slice(args);
        let list: Value = serde_json::from_str(&q.ok(&all)).unwrap();
        let ids = list.as_array().unwrap().iter();
        ids.map(|j| j["id"].as_i64().unwrap()).collect()
    };
    assert_eq!(history(&[]), [failed, 1]);
    assert_eq!(history(&["ENC"]), [1]);
    assert_eq!(history(&["--state", "failed"]), [failed]);
    assert_eq!(history(&["--folder", "."]).len(), 2);
    assert_eq!(history(&["--folder", "/usr"]).len(), 0);
    assert_eq!(q.ok(&["history", "--log", "1"]), "needle one\n");
    assert!(q.ok(&["history"]).contains("failed (3)"));
    let row: String = q
        .db()
        .query_row("SELECT job FROM history WHERE id = 1", [], |r| r.get(0))
        .unwrap();
    assert!(!row.contains("SECRET_THING"), "{row}");
    // grep reads it too; 1 when nothing matches.
    assert!(q.ok(&["grep", "-i", "NEEDLE ONE"]).starts_with("1:1:"));
    assert_eq!(q.run(&["grep", "hay"]).status.code(), Some(1));
    assert_eq!(q.run(&["grep", "("]).status.code(), Some(2));
    // Removed is removed.
    let id = q.add(&["--", "true"]);
    q.until_state(id, "succeeded");
    q.ok(&["remove", &id.to_string()]);
    assert_eq!(history(&[]), [failed, 1]);
}

#[test]
fn old_jobs_leave_the_queue_on_their_own() {
    let q = Queue::new();
    q.config("[history]\nkeep = \"1s\"\n");
    q.ok(&["-w", "--", "echo", "kept"]);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    // It looks when it starts, and then each hour.
    q.ok(&["shutdown"]);
    let next = q.add(&["--", "true"]);
    q.until("the history", || q.job(1) == Value::Null);
    assert_eq!(q.ok(&["history", "--log", "1"]), "kept\n");
    q.until_state(next, "succeeded");
    q.config("[history]\nkeep = \"soon\"\n");
    assert_eq!(q.run(&["config", "check"]).status.code(), Some(78));
}

#[test]
fn the_status_line_never_starts_a_daemon() {
    let q = Queue::new();
    assert_eq!(q.ok(&["status", "--short"]), "");
    assert!(!q.path("state/xq.db").exists());
    let id = q.add(&["--", "sleep", "30"]);
    q.until_state(id, "running");
    q.add(&["--", "true"]);
    let short = q.ok(&["status", "--short"]);
    assert_eq!(short.split_whitespace().count(), 2, "{short}");
    assert_eq!(q.ok(&["status"]), "1 running, 1 queued\n");
    let waybar: Value = serde_json::from_str(&q.ok(&["status", "--waybar"])).unwrap();
    assert_eq!(waybar["class"], "running");
    // top needs a terminal, and says so.
    assert_eq!(q.run(&["top"]).status.code(), Some(2));
    q.ok(&["kill", &id.to_string()]);
}

#[test]
fn tab_offers_names_and_ids() {
    let q = Queue::new();
    let ask = |what: &str| q.ok(&["__complete", what]);
    assert_eq!(ask("jobs"), "");
    assert!(!q.path("state/xq.db").exists());
    let id = q.add(&["-n", "film", "--", "sleep", "30"]);
    q.until_state(id, "running");
    q.ok(&["start", "web", "--", "sleep", "30"]);
    q.ok(&["--every", "1h", "-n", "hourly", "--", "true"]);
    let jobs = ask("jobs");
    for name in [
        "film\trunning: sleep 30",
        &format!("{id}\t"),
        "last\t",
        "@default\t",
        "web\t",
    ] {
        assert!(jobs.lines().any(|l| l.starts_with(name)), "{name}:\n{jobs}");
    }
    assert!(ask("services").starts_with("web\t"));
    assert!(ask("timers").starts_with("hourly\t"));

    // The bash script, as bash uses it. (macOS has bash 3, which has all that it needs.)
    let bin = q.path("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_xq"), bin.join("xq")).unwrap();
    let completions = concat!(env!("CARGO_MANIFEST_DIR"), "/../../completions/bash/xq");
    let tab = |line: &str| {
        let script = "source \"$1\" 2>/dev/null; COMP_WORDS=($2); COMP_CWORD=$((${#COMP_WORDS[@]} - 1))\n\
                      _xq_or_names xq \"${COMP_WORDS[COMP_CWORD]}\" \"${COMP_WORDS[COMP_CWORD-1]}\" 2>/dev/null\n\
                      printf '%s\\n' \"${COMPREPLY[@]}\"";
        let mut bash = std::process::Command::new("bash");
        bash.args(["--norc", "-c", script, "bash", completions, line]);
        for (key, value) in q.command(&[]).get_envs() {
            if let Some(value) = value {
                bash.env(key, value);
            }
        }
        let path = std::env::var("PATH").unwrap();
        bash.env("PATH", format!("{}:{path}", bin.display()));
        String::from_utf8(bash.output().unwrap().stdout).unwrap()
    };
    assert_eq!(tab("xq log fi"), "film\n");
    assert_eq!(tab("xq stop w"), "web\n");
    assert_eq!(tab("xq timers remove h"), "hourly\n");
    assert_eq!(tab("xq add --after fi"), "film\n");
    assert!(tab("xq log --fol").contains("--follow"));
    assert!(tab("xq hist").contains("history"));
}

#[test]
fn a_struggling_machine_starts_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let set = |cpu: u32, memory: u32| {
        for (name, value) in [("cpu", cpu), ("memory", memory)] {
            // In one step: the daemon may read at any time.
            let new = dir.path().join("new");
            std::fs::write(&new, format!("some avg10={value}.00 avg60=0.00\n")).unwrap();
            std::fs::rename(new, dir.path().join(name)).unwrap();
        }
    };
    set(90, 0);
    let q = Queue::with(&[("XCAL_XQ_PRESSURE", dir.path().to_str().unwrap())]);
    q.config("[pressure]\ncpu = 80\nmemory = 20\npause = true\n");
    q.ok(&["-j", "3"]);
    let first = q.add(&["--", "sleep", "60"]);
    q.until("it to wait", || q.ok(&[]).contains("queued (pressure)"));
    assert!(
        q.ok(&["show", &first.to_string()])
            .contains("cpu pressure is 90%, over 80%")
    );
    // --now does not wait.
    let now = q.add(&["--now", "-p", "5", "--", "sleep", "60"]);
    q.until_state(now, "running");
    set(10, 10);
    q.until_state(first, "running");

    // Too little memory: the one that matters least stops, and the last one never does.
    set(10, 50);
    q.until_state(first, "paused");
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert_eq!(q.state(now), "running");
    // Below the limit is not enough; half of it is.
    set(10, 15);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(q.state(first), "paused");
    set(10, 5);
    q.until_state(first, "running");
    assert!(
        q.ok(&["log", &first.to_string()])
            .contains("memory pressure is 50%")
    );
}

/// Answers as a daemon from before versions were exchanged, until it is told to end.
fn old_daemon(q: &Queue, busy: bool) -> std::thread::JoinHandle<Vec<String>> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    let state = q.path("state");
    std::fs::create_dir_all(&state).unwrap();
    let socket = state.join("xq.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let mut heard = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let answer = if line.contains("shutdown") && !busy {
                r#"{"reply":"done","lines":["the daemon is stopping"]}"#
            } else if line.contains("shutdown") {
                r#"{"reply":"error","message":"1 job(s) running","code":3}"#
            } else if line.contains("kill") {
                r#"{"reply":"done","lines":["killed"]}"#
            } else {
                r#"{"reply":"error","message":"bad request: unknown variant","code":76}"#
            };
            let end = answer.contains("stopping") || answer.contains("killed");
            heard.push(line);
            if end {
                std::fs::remove_file(&socket).unwrap();
            }
            // It may have gone: a client that only looked whether something answers.
            let _ = writeln!(stream, "{answer}");
            if end {
                return heard;
            }
        }
        heard
    })
}

#[test]
fn an_older_daemon_is_replaced_unless_it_has_jobs() {
    let q = Queue::new();
    let old = old_daemon(&q, false);
    q.ok(&["-w", "--", "true"]);
    assert_eq!(old.join().unwrap().len(), 2);
    q.ok(&["shutdown"]);

    let q = Queue::new();
    let old = old_daemon(&q, true);
    let out = q.run(&["add", "--", "true"]);
    assert_eq!(out.status.code(), Some(3));
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.contains("older xq") && said.contains("shutdown --force"),
        "{said}"
    );
    // What an old daemon can do still works.
    assert_eq!(q.ok(&["kill", "1"]), "killed\n");
    assert!(!old.join().unwrap().iter().any(|line| line.contains("argv")));
}

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = Queue::new().run(&["--help-llm"]);
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xq: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
