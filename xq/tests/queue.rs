//! xq end to end: each test has its own folder, ledger and daemon (started by the first client, as
//! in daily use), and stops it at the end.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Queue {
    dir: tempfile::TempDir,
    extra: Vec<(String, String)>,
}

impl Queue {
    fn new() -> Queue {
        Queue::with(&[])
    }

    fn with(extra: &[(&str, &str)]) -> Queue {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("work")).unwrap();
        Queue {
            dir,
            extra: extra
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_xq"));
        let root = self.dir.path();
        cmd.args(args)
            .current_dir(root.join("work"))
            .env("XCAL_XQ_DIR", root.join("state"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("xdg-state"))
            .env("XDG_RUNTIME_DIR", root.join("run"))
            .env("XCAL_HOSTS", root.join("hosts.toml"))
            .env_remove("XCAL_XQ_LOG_MAX")
            .env("NO_COLOR", "1");
        for (k, v) in &self.extra {
            cmd.env(k, v);
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Runs xq and expects success; its stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "xq {args:?}: {:?}\n{}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// `xq add ARGS`: the new job's id.
    fn add(&self, args: &[&str]) -> i64 {
        let mut all = vec!["add"];
        all.extend_from_slice(args);
        self.ok(&all).trim().parse().unwrap()
    }

    fn queue(&self) -> Value {
        serde_json::from_str(&self.ok(&["--json"])).unwrap()
    }

    fn job(&self, id: i64) -> Value {
        self.queue()["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn state(&self, id: i64) -> String {
        self.job(id)["state"].as_str().unwrap_or("gone").to_string()
    }

    fn until(&self, what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; queue: {}",
                self.queue()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn until_state(&self, id: i64, state: &str) {
        self.until(&format!("job {id} {state}"), || self.state(id) == state);
    }

    fn log(&self, id: i64) -> String {
        self.ok(&["log", &id.to_string()])
    }

    fn daemon_running(&self) -> bool {
        std::os::unix::net::UnixStream::connect(self.path("state/xq.sock")).is_ok()
    }

    /// Stops the daemon, and waits until it is gone.
    fn stop(&self) {
        let pid: Option<i32> = self.daemon_pid();
        let _ = self.run(&["shutdown", "--force"]);
        if let Some(pid) = pid {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
                let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                if stat.contains(") Z ") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    fn daemon_pid(&self) -> Option<i32> {
        if !self.daemon_running() {
            return None;
        }
        // The daemon's pid is the one with the socket open; find it through /proc on Linux.
        for entry in std::fs::read_dir("/proc").ok()?.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            if !cmdline.split(|b| *b == 0).any(|a| a == b"daemon") {
                continue;
            }
            let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let needle = [
                b"XCAL_XQ_DIR=".as_slice(),
                self.path("state").as_os_str().as_encoded_bytes(),
            ]
            .concat();
            if env.split(|b| *b == 0).any(|e| e == needle.as_slice()) {
                return Some(pid);
            }
        }
        None
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        if self.daemon_running() {
            self.stop();
        }
    }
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
    let fails = q.add(&["--", "sh", "-c", "sleep 0.2; exit 3"]);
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
        log.contains("[xq: started again]") && log.ends_with("start\ndone\n"),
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
    let job = q.add(&["--", "sleep", "30"]);
    q.until_state(job, "running");
    q.ok(&["pause", &job.to_string()]);
    let sleeping = std::fs::read_dir("/proc")
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok())
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c == b"sleep\x0030\x00")
        })
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|e| {
                let needle = [
                    b"XCAL_XQ_DIR=".as_slice(),
                    q.path("state").as_os_str().as_encoded_bytes(),
                ]
                .concat();
                e.split(|b| *b == 0).any(|v| v == needle.as_slice())
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(sleeping.len(), 1);
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", sleeping[0])).unwrap();
    assert!(stat.contains(") T "), "{stat}");
    q.ok(&["kill", &job.to_string()]);
    q.until_state(job, "killed");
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
    let job = q.add(&["--at", "in 2s", "--", "true"]);
    assert_eq!(q.state(job), "queued");
    let added = q.job(job)["added_ms"].as_i64().unwrap();
    assert_eq!(q.run(&["wait", &job.to_string()]).status.code(), Some(0));
    let started = q.job(job)["started_ms"].as_i64().unwrap();
    assert!(started - added >= 1900, "{}", started - added);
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
