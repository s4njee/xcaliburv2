//! xq end to end: each test has its own folder, ledger and daemon (started by the first client, as
//! in daily use), and stops it at the end.

use std::io::BufRead;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

mod common;

use common::{Queue, process_state};

#[test]
fn batch_submission_rolls_back_and_replays_across_a_daemon_restart() {
    use xq::ledger::NewJob;
    use xq::proto::{Request, Response, receive, send};

    let q = Queue::new();
    q.ok(&["pause"]);
    let submit = |key: &str, names: &[&str]| {
        let jobs = names
            .iter()
            .map(|name| NewJob {
                group: "batch".into(),
                name: Some((*name).into()),
                argv: vec![b"/bin/true".to_vec()],
                cwd: b"/".to_vec(),
                ..NewJob::default()
            })
            .collect();
        let mut stream = std::os::unix::net::UnixStream::connect(q.path("state/xq.sock")).unwrap();
        send(
            &mut stream,
            &Request::Submit {
                key: key.into(),
                slots: 2,
                jobs,
            },
        )
        .unwrap();
        receive::<Response>(&mut stream).unwrap()
    };
    assert!(matches!(
        submit("bad", &["same", "same"]),
        Response::Error { .. }
    ));
    assert!(q.queue()["jobs"].as_array().unwrap().is_empty());
    assert!(
        q.queue()["groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|group| group["name"] != "batch")
    );
    let Response::Submitted { ids } = submit("abc", &["one", "two"]) else {
        panic!("the valid batch was rejected");
    };
    assert_eq!(ids.len(), 2);
    q.stop();
    q.ok(&["list"]);
    assert!(
        matches!(submit("abc", &["one", "two"]), Response::Submitted { ids: repeated } if repeated == ids)
    );
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), 2);
    assert!(q.queue()["groups"].as_array().unwrap().iter().any(|group| {
        group["name"] == "batch" && group["slots"] == 2 && group["paused"] == true
    }));
}

#[test]
fn jobs_run_in_order_in_the_folder_and_environment_they_were_added_from() {
    let q = Queue::new();
    let first = q.add(&[
        "--",
        "sh",
        "-c",
        "pwd; echo \"$XQ_TEST_VAR\"; sleep 0.3; echo err >&2",
    ]);
    let second = q.add(&["--", "sh", "-c", "echo second"]);
    let mut cmd = q.command(&[
        "add",
        "-l",
        "named",
        "--",
        "sh",
        "-c",
        "echo \"$XQ_TEST_VAR\"",
    ]);
    cmd.env("XQ_TEST_VAR", "from the client")
        .current_dir(q.path("."));
    let third: i64 = String::from_utf8(cmd.output().unwrap().stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!((second, third), (first + 1, first + 2));

    assert_eq!(q.run(&["wait"]).status.code(), Some(0));
    let work = q.path("work").canonicalize().unwrap();
    assert_eq!(q.log(first), format!("{}\n\nerr\n", work.display()));
    assert_eq!(q.log(third), "from the client\n");
    // One slot: the second started after the first ended.
    let (a, b) = (q.job(first), q.job(second));
    assert!(
        b["started_ms"].as_i64() >= a["finished_ms"].as_i64(),
        "{a}\n{b}"
    );
    assert_eq!(a["cwd"], work.to_str().unwrap());
    assert_eq!(q.job(third)["label"], "named");

    let table = q.ok(&[]);
    assert!(table.starts_with("ID  STATE"), "{table}");
    assert!(
        table.contains("succeeded") && table.contains("named: sh -c"),
        "{table}"
    );
    assert_eq!(q.run(&["log", "999"]).status.code(), Some(66));
    assert_eq!(q.ok(&["log", "-n", "1", &first.to_string()]), "err\n");
}

#[test]
fn groups_run_as_many_at_once_as_their_slots() {
    let q = Queue::new();
    q.ok(&["-j", "2"]);
    q.ok(&["-j", "encode=1"]);
    let gate = q.path("gate");
    let wait = format!("while [ ! -e {} ]; do sleep 0.02; done", gate.display());
    let a = q.add(&["--", "sh", "-c", &wait]);
    let b = q.add(&["--", "sh", "-c", &wait]);
    let c = q.add(&["--", "sh", "-c", &wait]);
    let e1 = q.add(&["-g", "encode", "--", "sh", "-c", &wait]);
    let e2 = q.add(&["-g", "encode", "--", "sh", "-c", &wait]);
    q.until("two default and one encode running", || {
        [a, b, e1].iter().all(|id| q.state(*id) == "running")
    });
    assert_eq!(
        (q.state(c), q.state(e2)),
        ("queued".into(), "queued".into())
    );
    let groups = q.queue()["groups"].clone();
    assert_eq!(groups[0]["name"], "default");
    assert_eq!(groups[0]["slots"], 2);
    std::fs::write(&gate, "").unwrap();
    assert_eq!(q.run(&["wait"]).status.code(), Some(0));
    assert_eq!(q.run(&["-j", "0"]).status.code(), Some(2));
    assert_eq!(q.run(&["-j", "x"]).status.code(), Some(2));
}

#[test]
fn a_failed_dependency_blocks_its_dependents_and_after_any_runs_anyway() {
    let q = Queue::new();
    let gate = q.path("gate");
    let wait = format!(
        "while [ ! -e {} ]; do sleep 0.02; done; exit 3",
        gate.display()
    );
    let fails = q.add(&["--", "sh", "-c", &wait]);
    let blocked = q.add(&["--after", &fails.to_string(), "--", "echo", "never"]);
    let chained = q.add(&["--after", &blocked.to_string(), "--", "echo", "never"]);
    let anyway = q.add(&[
        "--after-any",
        &fails.to_string(),
        "-s",
        "--",
        "echo any | tr a-z A-Z",
    ]);
    assert_eq!(q.state(blocked), "queued");
    std::fs::write(&gate, "").unwrap();
    assert_eq!(q.run(&["wait", &fails.to_string()]).status.code(), Some(3));
    q.until_state(anyway, "succeeded");
    assert_eq!(q.state(blocked), "blocked");
    assert_eq!(q.state(chained), "blocked");
    assert_eq!(q.log(anyway), "ANY\n");
    assert!(
        q.log(blocked)
            .contains(&format!("job {fails} did not succeed"))
    );
    assert_eq!(q.job(fails)["exit_code"], 3);
    assert_eq!(
        q.run(&["add", "--after", "999", "--", "true"])
            .status
            .code(),
        Some(2)
    );
    // Restarting the failed job does not unblock: blocked jobs are restarted on their own.
    assert_eq!(q.run(&["wait"]).status.code(), Some(0));
}

#[test]
fn pause_resume_kill_restart_and_remove() {
    let q = Queue::new();
    q.ok(&["pause"]);
    let gate = q.path("go");
    let script = format!(
        "echo start; while [ ! -e {} ]; do sleep 0.05; done; echo done",
        gate.display()
    );
    let job = q.add(&["--", "sh", "-c", &script]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(q.state(job), "queued");
    assert!(q.ok(&[]).contains("(paused)"));
    q.ok(&["resume"]);
    q.until_state(job, "running");

    // SIGSTOP: the process stops.
    q.ok(&["pause", &job.to_string()]);
    assert_eq!(q.state(job), "paused");
    q.ok(&["resume", &job.to_string()]);
    assert_eq!(q.state(job), "running");
    assert_eq!(q.run(&["resume", &job.to_string()]).status.code(), Some(1));

    q.ok(&["kill", &job.to_string()]);
    q.until_state(job, "killed");
    assert!(q.run(&["remove", "12345"]).status.code() == Some(1));

    std::fs::write(&gate, "").unwrap();
    q.ok(&["restart", &job.to_string()]);
    q.until_state(job, "succeeded");
    assert_eq!(q.job(job)["attempts"], 2);
    let log = q.log(job);
    assert!(
        log.contains("[xq: started again (attempt 2)]") && log.ends_with("start\ndone\n"),
        "{log}"
    );

    let queued = q.add(&["--at", "in 1h", "--", "true"]);
    assert!(q.ok(&[]).contains("queued (at "));
    q.ok(&["kill", &queued.to_string()]);
    assert_eq!(q.state(queued), "killed");
    q.ok(&["clean"]);
    assert_eq!(q.state(job), "gone");
    assert_eq!(q.state(queued), "killed");
    q.ok(&["remove", &queued.to_string()]);
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), 0);
    assert!(!q.path(&format!("state/logs/{job}.log")).exists());
}

#[test]
fn a_paused_job_is_stopped() {
    let q = Queue::new();
    let job = q.add(&["-s", "--", "echo $$ > ../pid; exec sleep 30"]);
    let pid = q.until_file("pid", "\n");
    let pid = pid.trim();
    q.ok(&["pause", &job.to_string()]);
    q.until("the job stopped", || process_state(pid).starts_with('T'));
    q.ok(&["kill", &job.to_string()]);
    q.until_state(job, "killed");
}

#[test]
fn jobs_end_when_the_daemon_is_killed() {
    let q = Queue::new();
    q.ok(&["-j", "2"]);
    let running = q.add(&["-s", "--", "echo $$ > ../pid; exec sleep 60"]);
    let paused = q.add(&["-s", "--", "echo $$ > ../pid2; exec sleep 60"]);
    let (one, two) = (q.until_file("pid", "\n"), q.until_file("pid2", "\n"));
    q.ok(&["pause", &paused.to_string()]);
    let daemon = q.daemon_pid().unwrap();
    let killed = Command::new("kill")
        .args(["-9", &daemon.to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    // Not through xq: its next daemon would stop them too.
    let deadline = Instant::now() + Duration::from_secs(20);
    while !process_state(one.trim()).is_empty() || !process_state(two.trim()).is_empty() {
        assert!(Instant::now() < deadline, "a job outlived its daemon");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(q.state(running), "interrupted");
    assert_eq!(q.state(paused), "interrupted");
}

#[test]
fn a_socket_path_that_is_too_long_fails_at_once() {
    let q = Queue::new();
    let long = q.path(&"x".repeat(120));
    let started = Instant::now();
    let out = q.command(&[]).env("XCAL_XQ_DIR", &long).output().unwrap();
    assert_eq!(out.status.code(), Some(78));
    let message = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        message.contains("too long") && message.contains("XCAL_XQ_DIR"),
        "{message}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// The launchd agent, in the real account: for CI (`-- --ignored launchd`).
#[test]
#[ignore = "installs an agent in ~/Library/LaunchAgents"]
#[cfg(target_os = "macos")]
fn launchd_starts_the_daemon_for_its_first_client() {
    let q = Queue::new();
    q.ok(&["service", "install"]);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(q.run(&["service", "install"]).status.code(), Some(3));
        let job = q.add(&["--", "echo", "from launchd"]);
        q.until_state(job, "succeeded");
        let first = q.daemon_pid();
        q.ok(&["shutdown"]);
        q.until("another daemon", || q.daemon_pid() != first);
        assert!(q.log(job).contains("from launchd"));
    }));
    q.ok(&["service", "uninstall"]);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn jobs_running_when_the_daemon_stops_are_interrupted_or_queued_again() {
    let q = Queue::new();
    q.ok(&["-j", "2"]);
    let plain = q.add(&["--", "sleep", "30"]);
    let retried = q.add(&[
        "--retry-interrupted",
        "--",
        "sh",
        "-c",
        "echo run; [ -e ../again ] || sleep 30",
    ]);
    q.until("both running", || {
        q.state(plain) == "running" && q.state(retried) == "running"
    });
    assert_eq!(q.run(&["shutdown"]).status.code(), Some(3));
    std::fs::write(q.path("again"), "").unwrap();
    q.stop();
    assert!(!q.daemon_running());
    // The next client starts a new daemon, which finds them.
    assert_eq!(q.state(plain), "interrupted");
    q.until_state(retried, "succeeded");
    assert_eq!(q.job(retried)["attempts"], 2);
    assert!(
        q.log(plain)
            .contains("[xq: interrupted when the daemon stopped]")
    );
    assert!(
        q.log(retried)
            .contains("queued again (--retry-interrupted)")
    );
    // And it was not left running.
    q.ok(&["restart", &plain.to_string()]);
    q.until_state(plain, "running");
}

#[test]
fn the_log_keeps_its_tail_and_follow_prints_until_the_job_ends() {
    let q = Queue::with(&[("XCAL_XQ_LOG_MAX", "4K")]);
    let big = q.add(&[
        "--",
        "sh",
        "-c",
        "i=0; while [ $i -lt 3000 ]; do echo line $i; i=$((i+1)); done",
    ]);
    assert_eq!(q.run(&["wait", &big.to_string()]).status.code(), Some(0));
    let log = q.log(big);
    assert!(
        log.starts_with("[xq: earlier output was not kept]\n"),
        "{}",
        &log[..80]
    );
    assert!(log.ends_with("line 2999\n"));
    assert!(log.len() <= 4096 + 40, "{}", log.len());
    assert_eq!(
        q.ok(&["log", "-n", "2", &big.to_string()]),
        "line 2998\nline 2999\n"
    );

    let slow = q.add(&[
        "--",
        "sh",
        "-c",
        "for i in 1 2 3 4 5; do echo tick $i; sleep 0.2; done",
    ]);
    let out = q.run(&["log", "-f", &slow.to_string()]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "tick 1\ntick 2\ntick 3\ntick 4\ntick 5\n"
    );
}

#[test]
fn at_waits_for_its_time() {
    let q = Queue::new();
    // The wait counts from the command, not from when the daemon stored the job.
    let asked = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    let job = q.add(&["--at", "in 2s", "--", "true"]);
    let state = q.state(job);
    // On a busy machine the time may have come before the answer.
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
    assert!(state == "queued" || now - asked >= 1900, "{state}");
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    let started = q.job(job)["started_ms"].as_i64().unwrap();
    assert!(started - asked >= 1900, "{}", started - asked);
    assert_eq!(
        q.run(&["add", "--at", "every 1h", "--", "true"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        q.run(&["add", "--at", "someday", "--", "true"])
            .status
            .code(),
        Some(2)
    );
}

/// A stand-in for ssh that runs the remote command here.
fn fake_ssh(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-ssh");
    std::fs::write(&path, "#!/bin/sh\nfor a; do last=$a; done\necho \"$*\" >> \"$(dirname \"$0\")/ssh.calls\"\nexec /bin/sh -c \"$last\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn jobs_run_on_another_host_and_can_be_killed_there() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = fake_ssh(dir.path());
    let q = Queue::with(&[("XCAL_SSH", ssh.to_str().unwrap())]);
    std::fs::write(
        q.path("hosts.toml"),
        "[[host]]\nname = \"here\"\n\n[[host]]\nname = \"far\"\nssh = \"far.example\"\nslots = 1\n\n[[host]]\nname = \"farther\"\nssh = \"farther.example\"\n",
    )
    .unwrap();
    q.ok(&["-j", "4"]);
    // The client's own environment stays on this machine; -e passes a variable.
    let mut add = q.command(&[
        "add",
        "--on",
        "far",
        "-e",
        "MODE=fast",
        "--",
        "sh",
        "-c",
        "echo \"$MODE\"; pwd; echo \"${XQ_CLIENT_ONLY:-no client env}\"",
    ]);
    add.env("XQ_CLIENT_ONLY", "leaked");
    let job: i64 = String::from_utf8(add.output().unwrap().stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    let work = q.path("work").canonicalize().unwrap();
    assert_eq!(
        q.log(job),
        format!("fast\n{}\nno client env\n", work.display())
    );
    assert_eq!(q.job(job)["host"], "far");
    let calls = std::fs::read_to_string(dir.path().join("ssh.calls")).unwrap();
    assert!(calls.contains("far.example"), "{calls}");

    // `any`: the remote hosts, one slot each.
    let a = q.add(&["--on", "any", "--", "sleep", "30"]);
    let b = q.add(&["--on", "any", "--", "sleep", "30"]);
    let c = q.add(&["--on", "any", "--", "true"]);
    q.until("two running", || {
        q.state(a) == "running" && q.state(b) == "running"
    });
    let hosts: Vec<Value> = vec![q.job(a)["host"].clone(), q.job(b)["host"].clone()];
    assert!(
        hosts.contains(&"far".into()) && hosts.contains(&"farther".into()),
        "{hosts:?}"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(q.state(c), "queued");
    q.ok(&["kill", &a.to_string()]);
    q.until_state(a, "killed");
    q.until_state(c, "succeeded");
    q.ok(&["kill", "--all"]);
    q.until_state(b, "killed");
    assert_eq!(
        q.run(&["add", "--on", "mars", "--", "true"]).status.code(),
        Some(2)
    );
    // `here` is this machine.
    let local = q.add(&["--on", "here", "--", "true"]);
    assert_eq!(q.run(&["wait", &local.to_string()]).status.code(), Some(0));
    assert!(q.job(local)["host"].is_null());
}

/// A queue with one other host, `far`.
fn queue_with_far(ssh: &Path) -> Queue {
    let q = Queue::with(&[("XCAL_SSH", ssh.to_str().unwrap())]);
    std::fs::write(
        q.path("hosts.toml"),
        "[[host]]\nname = \"here\"\n\n[[host]]\nname = \"far\"\nssh = \"far.example\"\nslots = 4\n",
    )
    .unwrap();
    q
}

/// QG-3: the daemon ends, the job on the other machine does not.
#[test]
fn a_job_on_another_host_outlives_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = fake_ssh(dir.path());
    let q = queue_with_far(&ssh);
    let go = q.path("go");
    let line = format!(
        "echo one; while [ ! -e '{}' ]; do sleep 0.1; done; echo two; exit 4",
        go.display()
    );
    let job = q.add(&["--on", "far", "--", "sh", "-c", &line]);
    q.until("its first line", || q.log(job) == "one\n");
    let said = q.ok(&["shutdown"]);
    assert!(said.contains("1 job(s) go on"), "{said}");
    q.until("no daemon", || !q.daemon_running());
    std::fs::write(&go, "").unwrap();
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(4));
    assert_eq!(q.log(job), "one\ntwo\n");
    let found = q.job(job);
    assert_eq!(
        (found["state"].as_str(), found["attempts"].as_i64()),
        (Some("failed"), Some(1))
    );
}

/// QG-1: the connection breaks, the job goes on and its output is whole.
#[test]
fn a_job_on_another_host_outlives_its_connection() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = fake_ssh(dir.path());
    // Each session is its own process group, noted here, so that the test can end it.
    let text = std::fs::read_to_string(&ssh).unwrap();
    let noted = text.replace(
        "exec /bin/sh",
        "echo $$ >> \"$(dirname \"$0\")/ssh.pids\"\nexec /bin/sh",
    );
    std::fs::write(&ssh, noted).unwrap();
    let q = queue_with_far(&ssh);
    let go = q.path("go");
    let line = format!(
        "echo one; while [ ! -e '{}' ]; do sleep 0.1; done; echo two",
        go.display()
    );
    let job = q.add(&["--on", "far", "--", "sh", "-c", &line]);
    q.until("its first line", || q.log(job) == "one\n");
    let pids = std::fs::read_to_string(dir.path().join("ssh.pids")).unwrap();
    let session: i32 = pids.lines().next().unwrap().parse().unwrap();
    assert_eq!(unsafe { libc::kill(-session, libc::SIGKILL) }, 0);
    q.until("a second session", || q.log(job).contains("trying again"));
    std::fs::write(&go, "").unwrap();
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    let log = q.log(job);
    assert!(log.starts_with("one\n") && log.ends_with("two\n"), "{log}");
    assert_eq!(log.matches("one\n").count(), 1, "{log}");

    // Input goes there whole, and nothing is left behind.
    let input = q.path("input");
    std::fs::write(&input, vec![b'x'; 300_000]).unwrap();
    let job = q.add(&[
        "--on",
        "far",
        "--stdin",
        input.to_str().unwrap(),
        "--",
        "wc",
        "-c",
    ]);
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    assert_eq!(q.log(job).trim(), "300000");
}

/// QG-2: a job with files of its own runs in a folder of its own there.
#[test]
fn files_go_to_another_host_and_come_back() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let ssh = fake_ssh(dir.path());
    // Stands in for xs: -a --from0 --files-from=LIST -e SSH -- FROM/ TO/, one of them on a host.
    let xs = dir.path().join("fake-xs");
    std::fs::write(
        &xs,
        "#!/bin/sh\n[ \"$1\" = --version ] && exit\nl=${3#--files-from=}\nf=${7#far.example:}; t=${8#far.example:}\n\
         tar -C \"$f\" --null -T \"$l\" -cf - | tar -C \"$t\" -xpf -\n",
    )
    .unwrap();
    std::fs::set_permissions(&xs, std::fs::Permissions::from_mode(0o755)).unwrap();
    let q = Queue::with(&[
        ("XCAL_SSH", ssh.to_str().unwrap()),
        ("XCAL_XQ_XS", xs.to_str().unwrap()),
    ]);
    std::fs::write(
        q.path("hosts.toml"),
        "[[host]]\nname = \"far\"\nssh = \"far.example\"\nslots = 4\n",
    )
    .unwrap();
    let work = q.path("work");
    let read = |name: &str| std::fs::read_to_string(work.join(name)).unwrap_or_default();
    std::fs::write(work.join("in put.txt"), "one\n").unwrap();
    std::fs::write(work.join("other"), "not sent\n").unwrap();
    let ends = |job: i64| q.run(&["wait", &job.to_string()]).status.code();

    // The file the command names goes there, and nothing else.
    let line = "cat \"$1\" > out/a.txt; ls > out/list; pwd";
    let job = q.add(&[
        "--on",
        "far",
        "--out",
        "out",
        "--",
        "sh",
        "-c",
        line,
        "sh",
        "in put.txt",
    ]);
    assert_eq!(ends(job), Some(1), "out/ is not there: {}", q.log(job));
    let line = format!("mkdir out; {line}");
    let job = q.add(&[
        "--on",
        "far",
        "--out",
        "out",
        "--",
        "sh",
        "-c",
        &line,
        "sh",
        "in put.txt",
    ]);
    assert_eq!(ends(job), Some(0), "{}", q.log(job));
    assert_eq!(read("out/a.txt"), "one\n");
    assert_eq!(read("out/list"), "in put.txt\nout\n");
    assert!(
        !q.log(job).contains(work.to_str().unwrap()),
        "{}",
        q.log(job)
    );

    // All that it changes; what it only reads stays as it is.
    std::fs::create_dir(work.join("tree")).unwrap();
    std::fs::write(work.join("tree/read"), "r").unwrap();
    std::fs::write(work.join("tree/change"), "c").unwrap();
    let line =
        "echo more >> tree/change; mkdir -p new; echo n > new/file; touch -t 200001010000 new/file";
    let job = q.add(&["--on", "far", "--in", "tree", "--changes", "-s", "--", line]);
    assert_eq!(ends(job), Some(0), "{}", q.log(job));
    assert!(q.log(job).contains("2 file(s) back"), "{}", q.log(job));
    assert_eq!(
        (read("tree/change"), read("new/file")),
        ("cmore\n".into(), "n\n".into())
    );

    // A file that changed here since is not replaced.
    let go = q.path("go");
    let line = format!(
        "echo theirs > result; while [ ! -e '{}' ]; do sleep 0.1; done",
        go.display()
    );
    let job = q.add(&["--on", "far", "--out", "result", "-s", "--", &line]);
    q.until_state(job, "running");
    std::fs::write(work.join("result"), "mine\n").unwrap();
    std::fs::write(&go, "").unwrap();
    assert_eq!(ends(job), Some(1));
    assert_eq!(read("result"), "mine\n");
    assert_eq!(read(&format!("result.xq-{job}")), "theirs\n");

    // An output that is missing fails the job; nothing of ours is touched.
    let job = q.add(&["--on", "far", "--out", "gone", "--", "true"]);
    assert_eq!(ends(job), Some(1));
    assert!(
        q.log(job).contains("did not write ./gone"),
        "{}",
        q.log(job)
    );
    for wrong in ["../x", "/etc/hosts"] {
        let out = q.run(&["add", "--on", "far", "--in", wrong, "--", "true"]);
        assert_eq!(out.status.code(), Some(2), "{wrong}");
    }
    let left = std::fs::read_dir(&work).unwrap().flatten();
    let left: Vec<_> = left.map(|e| e.file_name().into_string().unwrap()).collect();
    assert!(
        !left.iter().any(|name| name.ends_with(".incoming")),
        "{left:?}"
    );
}

/// QG-4: hosts that do not answer, lack the program or are drained get no jobs.
#[test]
fn hosts_are_chosen_by_what_they_say() {
    let dir = tempfile::tempdir().unwrap();
    let ssh = fake_ssh(dir.path());
    let text = std::fs::read_to_string(&ssh).unwrap();
    let text = text.replace(
        "exec /bin/sh",
        "case \"$*\" in *dead.example*) exit 255;; esac\nexec /bin/sh",
    );
    std::fs::write(&ssh, text).unwrap();
    let q = Queue::with(&[("XCAL_SSH", ssh.to_str().unwrap())]);
    let host = |name: &str, slots: u32| {
        format!("[[host]]\nname = \"{name}\"\nssh = \"{name}.example\"\nslots = {slots}\n")
    };
    std::fs::write(
        q.path("hosts.toml"),
        host("dead", 9) + &host("far", 1) + &host("near", 2),
    )
    .unwrap();
    q.ok(&["-j", "8"]);
    // The dead one has the most slots.
    let a = q.add(&["--on", "any", "--", "sleep", "30"]);
    q.until_state(a, "running");
    assert_eq!(q.job(a)["host"], "near");
    let listed: Value = serde_json::from_str(&q.ok(&["hosts", "--json"])).unwrap();
    let ups: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["up"].as_bool())
        .collect();
    assert_eq!(ups, [Some(false), Some(true), Some(true)], "{listed}");
    assert!(q.ok(&["hosts"]).contains("no answer"));

    q.ok(&["hosts", "drain", "near"]);
    let b = q.add(&["--on", "any", "--", "sleep", "30"]);
    q.until_state(b, "running");
    assert_eq!(q.job(b)["host"], "far");
    let c = q.add(&["--on", "near", "--", "true"]);
    q.until("a drained host", || {
        q.ok(&["list"]).contains("host drained")
    });
    assert_eq!(q.state(a), "running", "what runs there goes on");
    q.ok(&["hosts", "resume", "near"]);
    assert_eq!(q.run(&["wait", &c.to_string()]).status.code(), Some(0));
    assert_eq!(q.run(&["hosts", "drain", "mars"]).status.code(), Some(66));

    let d = q.add(&["--on", "any", "--", "no-such-program-anywhere"]);
    assert_eq!(q.run(&["wait", &d.to_string()]).status.code(), Some(1));
    assert!(
        q.log(d).contains("no host that answers has"),
        "{}",
        q.log(d)
    );
    q.ok(&["kill", "--all"]);
}

/// QH-1: xdis runs take turns in a group of their own, and an interrupted one can go on.
#[test]
fn xdis_runs_are_jobs_that_can_be_gone_on_with() {
    use std::os::unix::fs::PermissionsExt;
    let q = Queue::new();
    let xdis = q.path("xdis");
    // Interrupted the first time, done the second.
    std::fs::write(
        &xdis,
        "#!/bin/sh\ncase \"$*\" in *a.toml) ;; *) trap 'exit 20' TERM; sleep 30 & wait;; esac\n\
         [ -e ran ] && exit 0\ntouch ran\n\
         echo '{\"type\":\"done\",\"tool\":\"xdis\",\"exit_code\":20,\"ended\":\"drained\"}' >&2\nexit 20\n",
    )
    .unwrap();
    std::fs::set_permissions(&xdis, std::fs::Permissions::from_mode(0o755)).unwrap();
    let xdis = xdis.to_str().unwrap();
    q.ok(&["-j", "4"]);
    let a = q.add(&["--", xdis, "run", "a.toml"]);
    q.until_state(a, "interrupted");
    assert_eq!(q.job(a)["group"], "xdis");
    std::fs::remove_file(q.path("work/ran")).unwrap();
    let b = q.add(&["--retry-interrupted", "--", xdis, "run", "a.toml"]);
    q.until_state(b, "succeeded");
    assert!(q.log(b).contains("queued again"), "{}", q.log(b));

    let c = q.add(&["--", xdis, "run", "c.toml"]);
    let d = q.add(&["--", xdis, "run", "d.toml"]);
    q.until_state(c, "running");
    assert_eq!(q.state(d), "queued", "one at a time");
    q.ok(&["kill", &d.to_string(), &c.to_string()]);
    q.until_state(c, "killed");
    let e = q.add(&["-g", "default", "--", xdis, "run", "a.toml"]);
    assert_eq!(q.job(e)["group"], "default");
}

/// QH-2: `--each` as one run of xd.
#[test]
fn a_batch_can_be_one_xdis_run() {
    use std::os::unix::fs::PermissionsExt;
    let q = Queue::new();
    let bin = q.path("bin");
    std::fs::create_dir(&bin).unwrap();
    let xd = bin.join("xd");
    std::fs::write(&xd, "#!/bin/sh\necho \"$@\"\ntr '\\0' '|'\n").unwrap();
    std::fs::set_permissions(&xd, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    for name in ["a b.txt", "c.txt"] {
        std::fs::write(q.path("work").join(name), "").unwrap();
    }
    let add = |args: &[&str]| {
        let out = q.command(args).env("PATH", &path).output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let (code, id) = add(&[
        "add", "--each", "*.txt", "--xdis", "-e", "MODE=x", "--", "gzip", "{}",
    ]);
    assert_eq!(code, Some(0));
    let id: i64 = id.trim().parse().unwrap();
    assert_eq!(q.run(&["wait", &id.to_string()]).status.code(), Some(0));
    let log = q.log(id);
    assert!(
        log.contains("--xd-files=- --xd-env=MODE -x gzip {}"),
        "{log}"
    );
    assert!(log.contains("a b.txt|c.txt|"), "{log}");
    assert_eq!(q.job(id)["group"], "xdis");
    assert_eq!(q.job(id)["label"], "gzip: 2 items");
    assert_eq!(add(&["add", "--xdis", "--", "true"]).0, Some(2));
    let shell = ["add", "--each", "*.txt", "--xdis", "-s", "--", "gzip {}"];
    assert_eq!(add(&shell).0, Some(2));
}

/// QH-5: jobs and xdis's workers share the cores through one table.
#[test]
fn reserved_cores_are_shared_with_xdis() {
    use x_hosts::leases::{Lease, Leases};
    let q = Queue::new();
    q.config("[machine]\ncores = 4\n");
    q.ok(&["-j", "8"]);
    // This test plays the others.
    let mut table = Leases::open(&q.path("run/xcalibur/leases.db")).unwrap();
    let worker = Lease {
        holder: "xdis worker".into(),
        cores: 4,
        elastic: true,
        ..Lease::default()
    };
    table.hold(std::slice::from_ref(&worker)).unwrap();
    // The worker can do with fewer: only a job of a lower priority waits for it.
    let a = q.add(&[
        "--needs",
        "cores=3",
        "-s",
        "echo lease=$XCAL_LEASE; sleep 30",
    ]);
    q.until_state(a, "running");
    q.until("its reservation", || {
        let others = table.others().unwrap();
        others.len() == 1 && others[0].cores == 3 && others[0].holder == format!("xq job {a}")
    });
    q.until("its log", || q.log(a).contains("lease=xq"));
    q.ok(&["kill", &a.to_string()]);
    q.until("its cores back", || table.others().unwrap().is_empty());
    let b = q.add(&[
        "--priority",
        "-1",
        "--needs",
        "cores=1",
        "-s",
        "echo b=$XCAL_LEASE",
    ]);
    let c = q.add(&["--priority", "-1", "-s", "echo c=$XCAL_LEASE"]);
    q.until_state(c, "succeeded");
    assert_eq!(q.log(c).trim(), "c=", "it reserves nothing");
    assert_eq!(q.state(b), "queued");
    table.hold(&[]).unwrap();
    q.until_state(b, "succeeded");

    // What cannot do with fewer is waited for.
    table
        .hold(&[Lease {
            elastic: false,
            cores: 3,
            ..worker
        }])
        .unwrap();
    let d = q.add(&["--needs", "cores=2", "--", "true"]);
    let e = q.add(&["--needs", "cores=1", "--priority", "5", "--", "true"]);
    q.until_state(e, "succeeded");
    assert_eq!(q.state(d), "queued");
    drop(table);
    q.until_state(d, "succeeded");
}

#[test]
fn usage_errors_and_the_version() {
    let q = Queue::new();
    let out = q.run(&["--version"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("xq 0.") && text.contains(" ("), "{text}");
    assert_eq!(q.run(&["add"]).status.code(), Some(2));
    assert_eq!(
        q.run(&["add", "-e", "novalue", "--", "true"]).status.code(),
        Some(2)
    );
    assert_eq!(q.run(&["-j", "2", "list"]).status.code(), Some(2));
    assert!(!q.daemon_running(), "usage errors do not start the daemon");
    assert_eq!(q.ok(&["shutdown"]), "the daemon is not running\n");
}

#[test]
fn xq_cmd_queues_the_command() {
    let q = Queue::new();
    let id: i64 = q.ok(&["sh", "-c", "echo bare"]).trim().parse().unwrap();
    let grouped: i64 = q
        .ok(&[
            "-g",
            "encode",
            "--after",
            &id.to_string(),
            "echo",
            "-n",
            "grouped",
        ])
        .trim()
        .parse()
        .unwrap();
    // A program named like a subcommand, after --.
    let named: i64 = q
        .ok(&["-l", "named", "--", "log", "--not-xq"])
        .trim()
        .parse()
        .unwrap();
    q.run(&[
        "wait",
        &id.to_string(),
        &grouped.to_string(),
        &named.to_string(),
    ]);
    assert_eq!(q.log(id), "bare\n");
    assert_eq!(q.log(grouped), "grouped");
    let job = q.job(named);
    assert_eq!(
        (job["label"].as_str(), job["argv"][0].as_str()),
        (Some("named"), Some("log"))
    );
    assert_eq!(q.job(grouped)["group"], "encode");
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn jobs_have_names_and_references() {
    let q = Queue::new();
    q.ok(&["pause"]);
    let a = q.add(&["-n", "enc", "--", "true"]);
    let out = q.run(&["add", "-n", "enc", "--", "true"]);
    assert_eq!(out.status.code(), Some(3), "a second live job named enc");
    assert_eq!(
        q.run(&["add", "-n", "12", "--", "true"]).status.code(),
        Some(2)
    );
    let b = q.add(&["-g", "web", "--", "true"]);
    let c = q.add(&["-g", "web", "--", "true"]);
    let shown: Value = serde_json::from_str(&q.ok(&["show", "enc", "--json"])).unwrap();
    assert_eq!(
        (shown["id"].as_i64(), shown["name"].as_str()),
        (Some(a), Some("enc"))
    );
    let last: Value = serde_json::from_str(&q.ok(&["show", "last", "--json"])).unwrap();
    assert_eq!(last["id"].as_i64(), Some(c));
    assert_eq!(q.run(&["show", "@web"]).status.code(), Some(2), "two jobs");
    assert_eq!(q.run(&["show", "nope"]).status.code(), Some(66));
    // A group: what applies is done, the rest passed over.
    q.ok(&["kill", "@web"]);
    assert_eq!((q.state(b), q.state(c)), ("killed".into(), "killed".into()));
    q.ok(&["restart", &format!("{a}-{c}")]);
    assert_eq!(q.state(b), "queued");
    // --after takes a name.
    let d = q.add(&["--after", "enc", "--", "true"]);
    assert_eq!(q.job(d)["after"][0].as_i64(), Some(a));
    assert!(q.ok(&[]).contains("NAME"));
    q.ok(&["resume"]);
    assert_eq!(
        q.run(&["wait", "@web", "enc", &d.to_string()])
            .status
            .code(),
        Some(0)
    );
    // Finished, the name is free again; the name then means the live job.
    let e = q.add(&["-n", "enc", "--at", "in 1h", "--", "true"]);
    let shown: Value = serde_json::from_str(&q.ok(&["show", "enc", "--json"])).unwrap();
    assert_eq!(shown["id"].as_i64(), Some(e));
}

#[test]
fn show_tells_everything_and_masks_secrets() {
    let q = Queue::with(&[
        ("GITHUB_TOKEN", "ghp_secret"),
        ("AWS_SECRET", "aws-value"),
        ("MY_VAR", "1"),
    ]);
    q.config("[env]\nexclude = [\"AWS_*\"]\n");
    let job = q.add(&[
        "-n",
        "show-me",
        "-e",
        "AWS_REGION=eu",
        "--timeout",
        "1h",
        "--retry",
        "2",
        "--on-failure",
        "echo no",
        "--",
        "sh",
        "-c",
        "echo \"$AWS_SECRET $AWS_REGION\"",
    ]);
    q.until_state(job, "succeeded");
    // Kept out of the ledger, and given to the job from the daemon's environment.
    assert_eq!(q.log(job), "aws-value eu\n");
    let env: Vec<u8> = q
        .db()
        .query_row("SELECT env FROM jobs WHERE id = ?1", [job], |r| r.get(0))
        .unwrap();
    let env = String::from_utf8_lossy(&env);
    assert!(
        !env.contains("aws-value") && env.contains("AWS_REGION=eu"),
        "{env}"
    );

    let text = q.ok(&["show", "show-me"]);
    for part in [
        "job ",
        "(show-me)",
        "succeeded",
        "command",
        "folder",
        "timeout",
        "retries",
        "on-failure",
        "attempts",
        "1 succeeded",
        "log",
    ] {
        assert!(text.contains(part), "{part:?} in\n{text}");
    }
    let env = q.ok(&["show", "show-me", "--env"]);
    assert!(
        env.contains("MY_VAR=1\n") && env.contains("GITHUB_TOKEN=****\n"),
        "{env}"
    );
    assert!(
        !env.contains("ghp_secret") && !env.contains("XQ_PASS_"),
        "{env}"
    );
    let revealed = q.ok(&["show", "show-me", "--env", "--reveal"]);
    assert!(revealed.contains("GITHUB_TOKEN=ghp_secret\n"), "{revealed}");
    let diff = String::from_utf8(
        q.command(&["show", "show-me", "--env-diff"])
            .env("MY_VAR", "2")
            .env("ONLY_HERE", "x")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        diff.contains("+MY_VAR=1\n") && diff.contains("-ONLY_HERE\n"),
        "{diff}"
    );
    assert!(
        !diff.contains("GITHUB_TOKEN") && !diff.contains("AWS_SECRET"),
        "{diff}"
    );
    let json: Value = serde_json::from_str(&q.ok(&["show", "show-me", "--json"])).unwrap();
    assert_eq!(json["attempt_ends"][0]["state"], "succeeded");
    assert_eq!(json["env"]["GITHUB_TOKEN"], "****");
}

/// A job is over once its output is in its log, whatever it leaves running.
#[test]
fn a_finished_job_has_all_its_output_in_its_log() {
    let q = Queue::new();
    q.ok(&["-j", "8"]);
    let jobs: Vec<i64> = (0..24)
        .map(|n| {
            q.add(&[
                "-s",
                &format!("echo {n}; head -c 50000 /dev/zero | tr '\\0' x"),
            ])
        })
        .collect();
    for (n, job) in jobs.iter().enumerate() {
        assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
        assert_eq!(q.log(*job).len(), n.to_string().len() + 1 + 50_000);
    }
    // What stays behind holds the pipe, but not the job; its output still arrives.
    let gate = q.path("gate");
    let left = format!(
        "(while [ ! -e {} ]; do sleep 0.05; done; echo later) & echo now",
        gate.display()
    );
    let started = Instant::now();
    let job = q.add(&["-s", &left]);
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    assert_eq!(q.log(job), "now\n");
    assert!(started.elapsed() < Duration::from_secs(8));
    std::fs::write(&gate, "").unwrap();
    q.until("the late output", || q.log(job) == "now\nlater\n");
    // One that never stops writing does not hold the job up either.
    let job = q.add(&["-s", "(while [ ! -e over ]; do echo y; done) & echo now"]);
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    std::fs::write(q.path("work/over"), "").unwrap();
}

#[test]
fn wait_and_follow_exit_as_the_job_did_and_now_skips_the_line() {
    let q = Queue::new();
    let out = q.run(&["-w", "sh", "-c", "exit 7"]);
    assert_eq!(out.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&out.stderr).contains("queued"));
    assert!(out.stdout.is_empty());
    let out = q.run(&["-f", "sh", "-c", "echo hi; sleep 0.3; echo there; exit 3"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hi\nthere\n");
    assert_eq!(q.run(&["-w", "true"]).status.code(), Some(0));

    // --now: past a paused group and a full one.
    let gate = q.path("gate");
    let wait = format!("while [ ! -e {} ]; do sleep 0.05; done", gate.display());
    let long = q.add(&["--", "sh", "-c", &wait]);
    q.until_state(long, "running");
    let behind = q.add(&["--", "true"]);
    q.ok(&["pause"]);
    let out = q.run(&["--now", "-w", "true"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(q.state(behind), "queued");
    assert!(
        q.ok(&["show", &behind.to_string()])
            .contains("its group to be resumed")
    );
    q.ok(&["resume"]);
    std::fs::write(&gate, "").unwrap();
    assert_eq!(q.run(&["wait"]).status.code(), Some(0));
}

#[test]
fn priorities_and_moves_decide_the_order() {
    let q = Queue::new();
    let order = q.path("order");
    q.ok(&["pause"]);
    let add = |name: &str, extra: &[&str]| {
        let line = format!("echo {name} >> {}", order.display());
        let mut args = vec!["-n", name];
        args.extend_from_slice(extra);
        args.extend(["-s", "--", &line]);
        q.add(&args)
    };
    add("a", &[]);
    add("b", &[]);
    add("c", &[]);
    add("d", &["-p", "5"]);
    let queued = |q: &Queue| -> Vec<String> {
        q.queue()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["state"] == "queued")
            .map(|j| j["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(queued(&q), ["d", "a", "b", "c"]);
    q.ok(&["first", "c"]);
    assert_eq!(queued(&q), ["c", "d", "a", "b"]);
    q.ok(&["move", "a", "--before", "d"]);
    assert_eq!(queued(&q), ["c", "a", "d", "b"]);
    q.ok(&["bump", "b"]);
    assert_eq!(queued(&q), ["c", "a", "b", "d"]);
    q.ok(&["priority", "d", "+10"]);
    assert_eq!(queued(&q), ["d", "c", "a", "b"]);
    assert_eq!(q.run(&["move", "a"]).status.code(), Some(2));
    let table = q.ok(&["--format", "name,pri"]);
    assert!(
        table.starts_with("groups: default 1 (paused)\nNAME  PRI\nd     15"),
        "{table}"
    );
    q.ok(&["resume"]);
    assert_eq!(q.run(&["wait"]).status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(&order).unwrap(), "d\nc\na\nb\n");
    assert_eq!(q.run(&["first", "d"]).status.code(), Some(3), "not queued");
}

#[test]
fn a_job_that_runs_too_long_is_stopped() {
    let q = Queue::new();
    let job = q.add(&["--timeout", "300ms", "--", "sleep", "30"]);
    let out = q.run(&["wait", &job.to_string()]);
    assert_eq!(out.status.code(), Some(124));
    assert_eq!(q.state(job), "timed_out");
    assert!(
        q.log(job).contains("timed out after 300ms"),
        "{}",
        q.log(job)
    );
    assert!(q.ok(&[]).contains("timed out"));
}

#[test]
fn failed_attempts_are_retried_by_their_rules() {
    let q = Queue::new();
    let count = q.path("count");
    let script = format!(
        "n=$(cat {c} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {c}; echo try $n; [ $n -ge 3 ]",
        c = count.display()
    );
    let job = q.add(&[
        "--retry",
        "3",
        "--retry-delay",
        "100ms",
        "-s",
        "--",
        &script,
    ]);
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    let shown: Value = serde_json::from_str(&q.ok(&["show", &job.to_string(), "--json"])).unwrap();
    assert_eq!(
        (shown["attempts"].as_i64(), shown["failures"].as_i64()),
        (Some(3), Some(2))
    );
    let ends: Vec<&str> = shown["attempt_ends"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["state"].as_str().unwrap())
        .collect();
    assert_eq!(ends, ["failed", "failed", "succeeded"]);
    let log = q.log(job);
    assert!(
        log.contains("try 1\n")
            && log.contains("retry 1 of 3 in 100ms")
            && log.contains("(attempt 3)"),
        "{log}"
    );

    // Only the exits --retry-on names.
    let picky = q.add(&[
        "--retry",
        "3",
        "--retry-on",
        "75,timeout",
        "--",
        "sh",
        "-c",
        "exit 4",
    ]);
    assert_eq!(q.run(&["wait", &picky.to_string()]).status.code(), Some(4));
    assert_eq!(q.job(picky)["attempts"], 1);
    let flaky = q.add(&[
        "--retry",
        "1",
        "--retry-on",
        "timeout",
        "--timeout",
        "200ms",
        "--",
        "sleep",
        "30",
    ]);
    assert_eq!(
        q.run(&["wait", &flaky.to_string()]).status.code(),
        Some(124)
    );
    assert_eq!(q.job(flaky)["attempts"], 2);
    assert_eq!(
        q.run(&["add", "--retry-on", "oops", "--retry", "1", "true"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn events_stream_every_change() {
    let q = Queue::new();
    q.ok(&["list"]);
    let mut child = q
        .command(&["events", "--json"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    std::thread::sleep(Duration::from_millis(400));
    let job = q.add(&["-n", "ev", "--", "sh", "-c", "exit 2"]);
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            (v["id"].as_i64(), v["name"].as_str()),
            (Some(job), Some("ev"))
        );
        seen.push(format!(
            "{} {}",
            v["event"].as_str().unwrap(),
            v["state"].as_str().unwrap()
        ));
        if v["event"] == "finished" {
            assert_eq!(v["exit_code"], 2);
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(seen, ["added queued", "started running", "finished failed"]);

    // --progress=json: the suite's events on stderr.
    let out = q.run(&["wait", "--progress=json", &job.to_string()]);
    let kinds: Vec<String> = String::from_utf8_lossy(&out.stderr)
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["type"]
                .as_str()
                .unwrap_or("?")
                .to_string()
        })
        .collect();
    assert_eq!(
        kinds,
        ["start", "item", "done"],
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn hooks_and_notifications_run_when_jobs_end() {
    let q = Queue::new();
    let hooks = q.path("hooks");
    let notes = q.path("notes");
    q.config(&format!(
        "[hooks]\non_finish = \"echo global $XQ_ID $XQ_STATE >> {h}\"\n\n\
         [notify]\nto = [\"command:cat >> {n}; echo >> {n}\"]\nwhen = [\"failed@default\"]\n",
        h = hooks.display(),
        n = notes.display()
    ));
    let ok = q.add(&[
        "-n",
        "h1",
        "--on-success",
        &format!("echo ok $XQ_NAME $XQ_EXIT >> {}", hooks.display()),
        "--on-failure",
        &format!("echo never >> {}", hooks.display()),
        "--",
        "true",
    ]);
    q.until_file("hooks", &format!("global {ok} succeeded"));
    let text = q.until_file("hooks", "ok h1 0");
    assert!(!text.contains("never"), "{text}");
    q.until(&format!("job {ok}'s log notes its hook"), || {
        q.log(ok).contains("[xq: on-success hook:")
    });

    let bad = q.add(&["--", "sh", "-c", "exit 4"]);
    let note = q.until_file("notes", &format!("\"id\":{bad}"));
    assert!(
        note.contains("\"state\":\"failed\"") && note.contains("\"exit_code\":4"),
        "{note}"
    );
    q.until_file("hooks", &format!("global {bad} failed"));

    let asked = q.add(&["--notify", "--", "true"]);
    q.until_file("notes", &format!("\"id\":{asked}"));
    let elsewhere = q.add(&["-g", "other", "--", "false"]);
    assert_eq!(
        q.run(&["wait", &elsewhere.to_string()]).status.code(),
        Some(1)
    );
    q.until_file("hooks", &format!("global {elsewhere} failed"));
    assert!(
        !std::fs::read_to_string(&notes)
            .unwrap()
            .contains(&format!("\"id\":{elsewhere}"))
    );

    // A broken xq.toml refuses new jobs, saying why.
    q.config("[hookz]\n");
    let out = q.run(&["add", "true"]);
    assert_eq!(out.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&out.stderr).contains("xq.toml"));
}

#[test]
fn the_ledger_and_logs_are_private() {
    let q = Queue::new();
    let job = q.add(&["--", "echo", "x"]);
    q.until_state(job, "succeeded");
    assert_eq!(mode(&q.path("state")), 0o700);
    assert_eq!(mode(&q.path("state/xq.db")), 0o600);
    assert_eq!(mode(&q.path("state/logs")), 0o700);
    assert_eq!(mode(&q.path(&format!("state/logs/{job}.log"))), 0o600);
    assert_eq!(mode(&q.path("state/daemon.log")), 0o600);
}

#[test]
fn a_long_history_is_folded_and_stays_fast() {
    let q = Queue::new();
    let recent = q.add(&["-n", "recent", "--", "true"]);
    q.until_state(recent, "succeeded");
    let failed = q.add(&["--", "false"]);
    q.until_state(failed, "failed");
    // 100,000 jobs that ended two days ago.
    let old = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        - 2 * 86_400_000;
    let mut db = q.db();
    let tx = db.transaction().unwrap();
    {
        let mut insert = tx
            .prepare(
                "INSERT INTO jobs (grp, shell, argv, cwd, env, state, added_ms, started_ms, \
                 finished_ms, exit_code, after, after_any, retry_interrupted, position) \
                 VALUES ('default', 0, x'7472756500', x'2f', x'', ?1, ?2, ?2, ?2, ?3, '', 0, 0, 0)",
            )
            .unwrap();
        for i in 0..100_000 {
            let (state, code) = if i % 100 == 0 {
                ("failed", 1)
            } else {
                ("succeeded", 0)
            };
            insert.execute(rusqlite::params![state, old, code]).unwrap();
        }
    }
    tx.commit().unwrap();
    let started = Instant::now();
    let table = q.ok(&[]);
    let took = started.elapsed();
    eprintln!("xq with 100,000 finished jobs: {took:?}");
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert!(
        table.contains("100000 jobs ended over a day ago: 99000 succeeded, 1000 failed"),
        "{table}"
    );
    assert_eq!(
        table
            .lines()
            .filter(|l| l.contains("true") || l.contains("false"))
            .count(),
        2,
        "{table}"
    );
    let failed_only: Value = serde_json::from_str(&q.ok(&["--json", "--state", "failed"])).unwrap();
    assert_eq!(failed_only["jobs"].as_array().unwrap().len(), 1);
    let since: Value =
        serde_json::from_str(&q.ok(&["--json", "--since", "3d", "--state", "failed"])).unwrap();
    assert_eq!(since["jobs"].as_array().unwrap().len(), 1001);
    assert!(q.ok(&["list", "-g", "nope"]).contains("no jobs match"));
    assert_eq!(q.run(&["--state", "bogus"]).status.code(), Some(2));
    // The scheduler is not slowed by them either.
    assert_eq!(q.run(&["-w", "true"]).status.code(), Some(0));
}

/// Takes a few hundred MiB, slowly enough to be seen where nothing but a look stops it.
const HUNGRY: &str = "x=$(head -c 300000000 /dev/zero | tr '\\0' a); sleep 20; echo ${#x}";

#[test]
fn a_job_runs_under_its_limits_and_its_groups() {
    let q = Queue::new();
    q.config("[groups.encode]\nslots = 3\nnice = 7\ntimeout = \"1h\"\npriority = 4\n");
    let nice = ["--", "sh", "-c", "ps -o nice= -p $$"];
    let own = q.add(&[&["-g", "encode", "--nice", "9"], &nice[..]].concat());
    let group = q.add(&[&["-g", "encode"], &nice[..]].concat());
    let plain = q.add(&nice);
    q.ok(&["wait"]);
    assert_eq!(q.log(own).trim(), "9");
    assert_eq!(q.log(group).trim(), "7");
    // Whatever the tests themselves run at: CI's macOS machines start them at -10.
    let mine = Command::new(nice[1]).args(&nice[2..]).output().unwrap();
    let mine = String::from_utf8(mine.stdout).unwrap();
    assert_eq!(q.log(plain).trim(), mine.trim());
    assert_eq!(q.job(group)["priority"], 4);
    assert!(q.ok(&["show", &own.to_string()]).contains("nice 9"));
    assert!(q.ok(&[]).contains("encode 3"));

    // An edit applies without a restart; a broken file changes nothing, and `config check` says so.
    q.config("[groups.encode]\nslots = 3\nnice = 11\n# edited\n");
    let edited = q.add(&[&["-g", "encode"], &nice[..]].concat());
    q.until_state(edited, "succeeded");
    assert_eq!(q.log(edited).trim(), "11");
    assert!(q.ok(&["config", "check"]).contains("no problems"));
    q.config("[groups.encode]\nnicee = 11\n");
    let out = q.run(&["config", "check"]);
    assert_eq!(out.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nicee"));
    // Nothing is queued with settings its owner did not write (or without `[env] exclude`).
    assert_eq!(q.run(&["add", "--", "true"]).status.code(), Some(78));
    q.config("");

    for bad in [
        &["--mem", "lots"][..],
        &["--cpus", "x"],
        &["--needs", "disk=1"],
        &["--cpus", "0", "--cores", "1"],
        &["--ionice", "realtime"],
    ] {
        let out = q.run(&[&["add"], bad, &["--", "true"]].concat());
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
    }
}

#[test]
fn a_job_over_its_memory_fails_and_says_so() {
    let q = Queue::new();
    let id = q.add(&["--mem", "60M", "--retry", "0", "--", "sh", "-c", HUNGRY]);
    q.until_state(id, "failed");
    let job = q.job(id);
    assert_eq!(job["reason"], "out of memory", "{job}");
    assert!(q.ok(&[]).contains("out of memory"));
    assert!(q.log(id).contains("its limit, 60M"), "{}", q.log(id));
}

#[test]
fn jobs_wait_for_the_resources_they_need() {
    let q = Queue::new();
    q.config("[machine]\ncores = 2\nmem = \"4G\"\ngpus = 2\n");
    q.ok(&["-j", "4"]);
    let gpus = "echo gpu=$CUDA_VISIBLE_DEVICES; sleep 30";
    let a = q.add(&["--needs", "cores=1,mem=3G", "--gpus", "1", "-s", gpus]);
    let b = q.add(&["--gpus", "1", "-s", gpus]);
    let c = q.add(&["--needs", "mem=2G", "--", "true"]);
    // Asks for nothing, so nothing is in its way.
    let d = q.add(&["--", "true"]);
    q.until_state(a, "running");
    q.until_state(b, "running");
    q.until_state(d, "succeeded");
    q.until("both GPUs in use", || {
        q.log(a).contains("gpu=0") && q.log(b).contains("gpu=1")
    });
    assert_eq!(q.state(c), "queued");
    let show = q.ok(&["show", &c.to_string()]);
    assert!(show.contains("2.0 GiB of memory (1.0 GiB free)"), "{show}");
    q.ok(&["kill", &a.to_string()]);
    q.until_state(c, "succeeded");
    // More than the machine has: refused, not queued for ever.
    let out = q.run(&["add", "--needs", "cores=3", "--", "true"]);
    assert_eq!(out.status.code(), Some(3));
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(text.contains("3 cores"), "{text}");
}

#[test]
fn stats_sum_what_jobs_cost() {
    let q = Queue::new();
    let busy = "i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done";
    let a = q.add(&["-g", "work", "-s", busy]);
    let b = q.add(&["--", "true"]);
    q.ok(&["wait"]);
    let usage = q.job(a)["usage"].clone();
    assert!(usage["cpu_ms"].as_u64().unwrap() > 50, "{usage}");
    assert!(usage["mem_peak"].as_u64().unwrap() > 100_000, "{usage}");
    assert!(q.ok(&["show", &a.to_string()]).contains("of CPU"));
    let sums: Value = serde_json::from_str(&q.ok(&["stats", "--json"])).unwrap();
    assert_eq!(sums["work"]["runs"], 1);
    assert_eq!(sums["work"]["cpu_ms"], usage["cpu_ms"]);
    assert_eq!(sums["default"]["runs"], 1);
    let table = q.ok(&["stats", "--by", "command", "--since", "1h"]);
    assert!(
        table.starts_with("RUNS") && table.contains("true"),
        "{table}"
    );
    let days: Value = serde_json::from_str(&q.ok(&["stats", "--by", "day", "--json"])).unwrap();
    let runs: u64 = days
        .as_object()
        .unwrap()
        .values()
        .map(|d| d["runs"].as_u64().unwrap())
        .sum();
    assert_eq!(runs, 2, "{days}");
    // Removing a job forgets its cost.
    q.ok(&["remove", &b.to_string()]);
    let sums: Value = serde_json::from_str(&q.ok(&["stats", "--json"])).unwrap();
    assert!(sums.get("default").is_none());
}

/// With real cgroups (QC-3): limits the kernel keeps, a job's stragglers, and its accounting.
/// CI runs it for a user with a systemd of its own.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs a user systemd that delegates cgroups"]
fn cgroups_limit_and_account_for_a_job() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
    let q = Queue::with(&[("XDG_RUNTIME_DIR", &runtime)]);
    let limits = "p=/sys/fs/cgroup$(sed s/0::// /proc/self/cgroup); cat $p/memory.max $p/pids.max $p/cpu.max";
    let id = q.add(&[
        "--mem",
        "64M",
        "--pids-max",
        "50",
        "--cpu",
        "150%",
        "-s",
        limits,
    ]);
    q.until_state(id, "succeeded");
    assert_eq!(q.log(id), "67108864\n50\n150000 100000\n");

    let hungry = q.add(&["--mem", "64M", "--", "sh", "-c", HUNGRY]);
    q.until_state(hungry, "failed");
    assert_eq!(q.job(hungry)["reason"], "out of memory");

    // A process that left the job's process group and session still ends with it.
    let pid = q.path("pid");
    let stray = format!(
        "setsid sh -c 'echo $$ > {0}.new; mv {0}.new {0}; exec sleep 60' & sleep 60",
        pid.display()
    );
    let id = q.add(&["-s", &stray]);
    q.until("the stray process", || pid.exists());
    let pid = std::fs::read_to_string(&pid).unwrap().trim().to_string();
    q.ok(&["kill", &id.to_string()]);
    q.until_state(id, "killed");
    q.until("the stray to end", || {
        !Path::new(&format!("/proc/{pid}")).exists()
    });

    let written = q.path("written");
    let id = q.add(&[
        "--",
        "dd",
        "if=/dev/zero",
        &format!("of={}", written.display()),
        "bs=1M",
        "count=8",
        "conv=fsync",
    ]);
    q.until_state(id, "succeeded");
    let usage = q.job(id)["usage"].clone();
    assert!(usage["written"].is_u64(), "{usage}");
}
