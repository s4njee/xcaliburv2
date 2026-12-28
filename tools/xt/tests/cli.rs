use std::ffi::OsString;
use std::fs;
use std::os::unix::{ffi::OsStringExt, fs::PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const EXE: &str = env!("CARGO_BIN_EXE_xt");

fn run(args: &[&str]) -> Output {
    Command::new(EXE).args(args).output().unwrap()
}

fn success(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn eventually(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !done() {
        assert!(Instant::now() < deadline, "condition did not become true");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Watch(Child);

impl Watch {
    fn spawn(dir: &Path, args: &[&str]) -> Self {
        // FSEvents can report changes made just before the watch began, such as the creation of
        // the watched folder.
        #[cfg(target_os = "macos")]
        std::thread::sleep(Duration::from_secs(1));
        let stderr = dir.join("watch-status");
        let child = Self(
            Command::new(EXE)
                .current_dir(dir)
                .args(args)
                .stdout(Stdio::null())
                .stderr(fs::File::create(&stderr).unwrap())
                .spawn()
                .unwrap(),
        );
        eventually(|| {
            fs::read_to_string(&stderr)
                .unwrap()
                .contains("watching for file changes")
        });
        child
    }

    fn finish(&mut self) {
        eventually(|| self.0.try_wait().unwrap().is_some());
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            // SAFETY: this is the still-running child owned by the fixture.
            unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
            let _ = self.0.wait();
        }
    }
}

#[test]
fn delays_and_forwards_bytes_and_child_flags() {
    let started = Instant::now();
    let output = success(
        Command::new(EXE)
            .args(["+65ms", "-x", "printf", "%s"])
            .arg(OsString::from_vec(b"\xff".to_vec()))
            .args(["--", "-k"])
            .output()
            .unwrap(),
    );
    assert!(started.elapsed() >= Duration::from_millis(65));
    assert_eq!(output.stdout, b"\xff---k");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn rejects_unconfirmed_future_and_skips_past() {
    let far = run(&["2200-01-01", "--", "false"]);
    assert_eq!(far.status.code(), Some(3), "{far:?}");
    assert!(String::from_utf8_lossy(&far.stderr).contains("--yes"));
    let past = success(run(&["--skip-missed", "2000-01-01", "--", "false"]));
    assert!(String::from_utf8_lossy(&past.stderr).contains("skipped"));
    let missed = success(run(&["2000-01-01", "--", "printf", "late"]));
    assert_eq!(missed.stdout, b"late");
    assert!(String::from_utf8_lossy(&missed.stderr).contains("late"));
}

#[test]
fn timeout_kills_the_process_group_and_propagates_normal_status() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("leak");
    let output = Command::new(EXE)
        .args([
            "-k",
            "100ms",
            "--grace",
            "25ms",
            "--",
            "sh",
            "-c",
            "trap '' TERM; (sleep 0.45; touch \"$1\") & wait",
            "xt-test",
        ])
        .arg(&marker)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(124), "{output:?}");
    std::thread::sleep(Duration::from_millis(500));
    assert!(!marker.exists(), "a descendant escaped the time limit");
    assert_eq!(
        run(&["-k", "1s", "--", "sh", "-c", "exit 8"]).status.code(),
        Some(8)
    );
}

#[test]
fn repeat_skips_busy_ticks_and_counts_launches() {
    let output = success(run(&[
        "every",
        "60ms",
        "--verbose",
        "--count",
        "3",
        "--",
        "sh",
        "-c",
        "printf A; sleep 0.15; printf B",
    ]));
    assert_eq!(output.stdout, b"ABABAB", "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("skipped an overlapping run"));
    let output = success(run(&[
        "every",
        "25ms",
        "--overlap",
        "--count",
        "3",
        "--",
        "sh",
        "-c",
        "printf A; sleep 0.25; printf B",
    ]));
    assert_eq!(output.stdout, b"AAABBB", "{output:?}");
    let output = success(run(&[
        "every",
        "1s",
        "--until",
        "2000-01-01",
        "--",
        "false",
    ]));
    assert!(output.stdout.is_empty());
}

#[test]
fn output_watch_exits_on_change_and_success() {
    let dir = tempfile::tempdir().unwrap();
    let output = success(Command::new(EXE).current_dir(dir.path())
        .args(["every", "25ms", "--count", "5", "--diff", "--exit-on-change", "--", "sh",
            "-c", "if [ -e state ]; then printf 'changed\\n'; else touch state; printf 'first\\n'; fi"])
        .output().unwrap());
    assert_eq!(output.stdout, b"first\nchanged\n");
    let output = success(run(&[
        "every",
        "25ms",
        "--count",
        "3",
        "--exit-on-success",
        "--",
        "printf",
        "once",
    ]));
    assert_eq!(output.stdout, b"once");
}

#[test]
fn output_watch_stops_a_command_that_exceeds_the_capture_limit() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(EXE)
        .current_dir(dir.path())
        .args([
            "every",
            "5s",
            "--diff",
            "--count",
            "1",
            "--timeout",
            "4s",
            "--grace",
            "0ms",
            "--",
            "sh",
            "-c",
            "dd if=/dev/zero bs=1048576 count=17; sleep 1; touch survived",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("watch output exceeded 16 MiB"));
    assert!(!dir.path().join("survived").exists());
}

#[test]
fn recursive_file_watch_filters_ignores_and_expands_paths() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("child")).unwrap();
    fs::write(dir.path().join(".gitignore"), "*.tmp\n").unwrap();
    let mut watch = Watch::spawn(
        dir.path(),
        &[
            "on",
            "src",
            "--count",
            "1",
            "--",
            "sh",
            "-c",
            "printf '%s\\n' \"$@\" > got",
            "xt-test",
            "{}",
        ],
    );
    fs::write(src.join("child/ignored.tmp"), "").unwrap();
    std::thread::sleep(Duration::from_millis(170));
    assert!(!dir.path().join("got").exists());
    #[cfg(target_os = "linux")]
    let name = OsString::from_vec(b"file-\xff".to_vec());
    #[cfg(target_os = "macos")]
    let name = "file-雪";
    let path = src.join("child").join(name);
    fs::write(&path, "").unwrap();
    watch.finish();
    let mut expected = path.canonicalize().unwrap().into_os_string().into_vec();
    expected.push(b'\n');
    assert_eq!(fs::read(dir.path().join("got")).unwrap(), expected);

    let mut watch = Watch::spawn(
        dir.path(),
        &[
            "on",
            "src",
            "--all",
            "--count",
            "1",
            "--",
            "sh",
            "-c",
            "printf '%s\\n' \"$@\" > got",
            "xt-test",
            "{}",
        ],
    );
    let ignored = src.join("child/new.tmp");
    fs::write(&ignored, "").unwrap();
    watch.finish();
    let mut expected = ignored.canonicalize().unwrap().into_os_string().into_vec();
    expected.push(b'\n');
    assert_eq!(fs::read(dir.path().join("got")).unwrap(), expected);
}

#[test]
fn file_watch_queues_or_restarts_an_active_command() {
    for restart in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        let mut args = vec!["on", "src", "--count", "2", "--grace", "25ms"];
        if restart {
            args.push("--restart");
        }
        args.extend(["--", "sh", "-c",
            "if [ ! -e started ]; then touch started; sleep 0.5; touch completed; fi; printf '%s\\n' \"$1\" >> got",
            "xt-test", "{}"]);
        let mut watch = Watch::spawn(dir.path(), &args);
        fs::write(dir.path().join("src/first"), "").unwrap();
        eventually(|| dir.path().join("started").exists());
        fs::write(dir.path().join("src/second"), "").unwrap();
        watch.finish();
        let got = fs::read_to_string(dir.path().join("got")).unwrap();
        assert!(got.contains("/second"), "{got}");
        assert_eq!(got.contains("/first"), !restart, "{got}");
        assert_eq!(dir.path().join("completed").exists(), !restart);
    }
}

#[test]
fn countdown_and_xt_notifications_use_the_requested_transport() {
    let dir = tempfile::tempdir().unwrap();
    let transport = if cfg!(target_os = "macos") {
        "osascript"
    } else {
        "notify-send"
    };
    for program in [transport, "curl"] {
        let script = dir.path().join(program);
        fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\" > notified\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(EXE)
            .current_dir(dir.path())
            .env("PATH", dir.path())
            .env("XCAL_XT_NTFY_URL", "http://localhost:12345")
            .args(args)
            .output()
            .unwrap()
    };
    let output = success(run(&["15ms"]));
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert!(
        fs::read_to_string(dir.path().join("notified"))
            .unwrap()
            .contains("Time is up")
    );
    let output = run(&["--notify=ntfy:topic_1", "--", "/bin/sh", "-c", "exit 7"]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let args = fs::read_to_string(dir.path().join("notified")).unwrap();
    assert!(args.contains("http://localhost:12345/topic_1"), "{args}");
    assert!(args.contains("Exit status 7 after"), "{args}");
}

#[test]
fn progress_events_are_json_and_separate_from_command_output() {
    let output = success(run(&["--progress=json", "20ms", "--", "printf", "payload"]));
    assert_eq!(output.stdout, b"payload");
    let rows: Vec<serde_json::Value> = String::from_utf8(output.stderr)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows[0]["type"], "start");
    assert_eq!(rows.last().unwrap()["type"], "done");
    assert!(
        rows.iter()
            .all(|row| row["tool"] == "xt" && row["job"] == rows[0]["job"])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn detached_timers_keep_private_argv_and_run_only_once() {
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let tools = dir.path().join("bin");
    fs::create_dir(&tools).unwrap();
    for program in ["systemctl", "loginctl", "journalctl"] {
        let tool = tools.join(program);
        fs::write(&tool, "#!/bin/sh\nprintf 'yes\\n'\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let xt = || {
        let mut command = Command::new(EXE);
        command
            .current_dir(dir.path())
            .env("PATH", &tools)
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .env("XT_TEST_ENV", "saved");
        command
    };
    let pending = success(
        xt().args(["--detach", "1h", "--", "/bin/false"])
            .output()
            .unwrap(),
    );
    let pending_id = std::str::from_utf8(&pending.stdout).unwrap().trim();
    let listing = success(xt().arg("ls").output().unwrap());
    assert!(listing.stdout.starts_with(pending_id.as_bytes()));
    let units = dir.path().join("config/systemd/user");
    let timer = fs::read_to_string(units.join(format!("{pending_id}.timer"))).unwrap();
    assert!(timer.contains("Persistent=true") && timer.contains("WantedBy=timers.target"));
    success(xt().args(["cancel", pending_id]).output().unwrap());
    assert!(!units.join(format!("{pending_id}.timer")).exists());
    assert!(!units.join(format!("{pending_id}.service")).exists());

    let data = OsString::from_vec(b"argument-\xff".to_vec());
    let done = success(
        xt().args([
            "--detach",
            "0ms",
            "--",
            "/bin/sh",
            "-c",
            "printf '%s:%s\\n' \"$XT_TEST_ENV\" \"$1\" >> result",
            "xt-test",
        ])
        .arg(&data)
        .output()
        .unwrap(),
    );
    let id = std::str::from_utf8(&done.stdout).unwrap().trim();
    let slot = dir.path().join("state/xcalibur/xt/timers").join(id);
    assert_eq!(
        fs::metadata(slot.join("job.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    let runner = || {
        xt().arg("__run-detached")
            .arg(&slot)
            .env("XT_TEST_ENV", "overwritten")
            .spawn()
            .unwrap()
    };
    let mut one = runner();
    let mut two = runner();
    assert!(one.wait().unwrap().success());
    assert!(two.wait().unwrap().success());
    let mut expected = b"saved:".to_vec();
    expected.extend_from_slice(data.as_bytes());
    expected.push(b'\n');
    assert_eq!(fs::read(dir.path().join("result")).unwrap(), expected);
    let listing = success(xt().arg("ls").output().unwrap());
    assert!(listing.stdout.is_empty());
    success(xt().args(["cancel", id]).output().unwrap());
}

#[cfg(target_os = "linux")]
#[test]
fn detached_list_excludes_jobs_that_fail_to_install() {
    let dir = tempfile::tempdir().unwrap();
    let manager = dir.path().join("systemctl");
    fs::write(
        &manager,
        "#!/bin/sh\ncase $2 in\n  enable)\n    : > enabling\n    i=0\n    while [ ! -e release ] && [ \"$i\" -lt 160 ]; do\n      /bin/sleep 0.05\n      i=$((i + 1))\n    done\n    exit 1;;\nesac\n",
    )
    .unwrap();
    fs::set_permissions(&manager, fs::Permissions::from_mode(0o700)).unwrap();
    let xt = || {
        let mut command = Command::new(EXE);
        command
            .current_dir(dir.path())
            .env("PATH", dir.path())
            .env("XDG_STATE_HOME", dir.path().join("state"))
            .env("XDG_CONFIG_HOME", dir.path().join("config"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let install = xt()
        .args(["--detach", "1h", "--", "/bin/false"])
        .spawn()
        .unwrap();
    eventually(|| dir.path().join("enabling").exists());
    let mut listing = xt().arg("ls").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let listed_during_install = listing.try_wait().unwrap().is_some();
    fs::write(dir.path().join("release"), "").unwrap();

    let install = install.wait_with_output().unwrap();
    let listing = success(listing.wait_with_output().unwrap());
    assert_eq!(install.status.code(), Some(1), "{install:?}");
    assert!(listing.stdout.is_empty(), "{listing:?}");
    assert!(!listed_during_install);
}

#[cfg(target_os = "macos")]
mod launch_agent {
    use super::*;
    use x_time::jiff::Timestamp;

    fn xt(state: &Path) -> Command {
        let mut command = Command::new(EXE);
        command
            .current_dir(state)
            .env("XDG_STATE_HOME", state)
            .env("XT_TEST_VALUE", "saved environment");
        command
    }

    struct Agent {
        state: tempfile::TempDir,
        id: String,
    }

    impl Agent {
        fn install(state: tempfile::TempDir, at: Timestamp) -> Self {
            let installed = success(
                xt(state.path())
                    .args([
                        "--detach",
                        &at.to_string(),
                        "--",
                        "/bin/sh",
                        "-c",
                        "printf '%s\\n' \"$XT_TEST_VALUE\"; /bin/date +%s",
                    ])
                    .output()
                    .unwrap(),
            );
            let id = str::from_utf8(&installed.stdout).unwrap().trim().to_owned();
            Self { state, id }
        }

        fn directory(&self) -> std::path::PathBuf {
            self.state.path().join("xcalibur/xt/timers").join(&self.id)
        }

        fn assert_fired(&self, at: Timestamp, missed: bool) {
            let deadline = Instant::now()
                + Timestamp::now().duration_until(at).unsigned_abs()
                + Duration::from_secs(20);
            let log = self.directory().join("output.log");
            let expected_lines = if missed { 3 } else { 2 };
            while !fs::read_to_string(&log).is_ok_and(|text| text.lines().count() >= expected_lines)
            {
                assert!(
                    Instant::now() < deadline,
                    "LaunchAgent output: {:?}",
                    fs::read_to_string(&log)
                );
                std::thread::sleep(Duration::from_millis(200));
            }
            let output = success(
                xt(self.state.path())
                    .args(["log", &self.id])
                    .output()
                    .unwrap(),
            );
            let log = str::from_utf8(&output.stdout).unwrap();
            let mut lines = log.lines();
            if missed {
                assert!(lines.next().unwrap().ends_with(" late"), "{log}");
            }
            assert_eq!(lines.next(), Some("saved environment"), "{log}");
            let fired_at = lines.next().unwrap().parse::<i64>().unwrap();
            assert!(fired_at >= at.as_second(), "{log}");
            assert!(lines.next().is_none(), "{log}");
            assert!(
                success(xt(self.state.path()).arg("ls").output().unwrap())
                    .stdout
                    .is_empty()
            );
        }
    }

    impl Drop for Agent {
        fn drop(&mut self) {
            let _ = xt(self.state.path()).args(["cancel", &self.id]).output();
        }
    }

    #[test]
    #[ignore = "requires a macOS GUI login session and creates a temporary LaunchAgent"]
    fn fires_at_its_deadline() {
        // RunAtLoad checks the deadline and returns. The calendar activation must
        // wait a further five seconds after the minute boundary.
        let now = Timestamp::now().as_second();
        let at = Timestamp::from_second(now.div_euclid(60) * 60 + 125).unwrap();
        let agent = Agent::install(tempfile::tempdir().unwrap(), at);
        let directory = agent.directory();
        let listing = success(xt(agent.state.path()).arg("ls").output().unwrap());
        assert!(listing.stdout.starts_with(agent.id.as_bytes()));
        agent.assert_fired(at, false);
        success(
            xt(agent.state.path())
                .args(["cancel", &agent.id])
                .output()
                .unwrap(),
        );
        assert!(!directory.exists());
    }

    #[test]
    #[ignore = "requires a macOS GUI login session and creates a temporary LaunchAgent"]
    fn catches_up_after_reload() {
        // Dated times are given to the second.
        let at = Timestamp::from_second(Timestamp::now().as_second() + 13).unwrap();
        let agent = Agent::install(tempfile::tempdir().unwrap(), at);
        // SAFETY: geteuid takes no pointer arguments.
        let domain = format!("gui/{}", unsafe { libc::geteuid() });
        let label = format!("org.xcalibur.{}", agent.id);
        let plist = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join("Library/LaunchAgents")
            .join(format!("{label}.plist"));
        success(
            Command::new("launchctl")
                .args(["bootout", &format!("{domain}/{label}")])
                .output()
                .unwrap(),
        );
        let now = Timestamp::now();
        assert!(now < at, "LaunchAgent was unloaded after its deadline");
        std::thread::sleep(now.duration_until(at).unsigned_abs() + Duration::from_secs(2));
        assert!(!agent.directory().join("started").exists());

        // Reload the saved plist after its deadline, reproducing the RunAtLoad
        // activation that occurs at login without disrupting the GUI session.
        success(
            Command::new("launchctl")
                .args(["bootstrap", &domain])
                .arg(plist)
                .output()
                .unwrap(),
        );
        agent.assert_fired(at, true);
    }
}

#[test]
fn a_dated_wall_timer_runs_at_the_specified_second() {
    let current = x_time::jiff::Timestamp::now();
    let at = x_time::jiff::Timestamp::from_second(current.as_second() + 2).unwrap();
    let when = at.to_string();
    let output = Command::new(EXE)
        .args([&when, "--", "printf", "fired"])
        .output()
        .unwrap();
    let after = x_time::jiff::Timestamp::now();
    let output = success(output);
    assert!(after >= at, "timer fired before the deadline");
    assert_eq!(output.stdout, b"fired");
    assert!(String::from_utf8_lossy(&output.stderr).contains("fires in"));
}

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = run(&["--help-llm"]);
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xt: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}

/// Without a terminal nobody could answer a question or press `q` (LLM-G1).
#[test]
fn nothing_waits_for_a_person_who_is_not_there() {
    let bare = run(&[]);
    assert_eq!(bare.status.code(), Some(2), "{bare:?}");
    assert!(String::from_utf8_lossy(&bare.stderr).contains("the stopwatch needs a terminal"));
    for args in [
        &["30h", "--", "true"][..],
        &["25h"],
        &["--detach", "30h", "--", "true"],
    ] {
        let long = run(args);
        assert_eq!(long.status.code(), Some(3), "{args:?}: {long:?}");
        assert!(
            String::from_utf8_lossy(&long.stderr).contains("--yes"),
            "{long:?}"
        );
    }
}
