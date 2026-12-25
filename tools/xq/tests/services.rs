//! Services end to end (plan.md QD). As in `queue.rs`, each test has its own folder and daemon.

mod common;

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Queue, process_state};
use serde_json::Value;

fn ps(q: &Queue) -> Vec<Value> {
    serde_json::from_str(&q.ok(&["ps", "--json"])).unwrap()
}

fn service(q: &Queue, name: &str) -> Value {
    ps(q)
        .into_iter()
        .find(|s| s["name"] == name)
        .unwrap_or_default()
}

fn status(q: &Queue, name: &str) -> String {
    service(q, name)["status"]
        .as_str()
        .unwrap_or("gone")
        .to_string()
}

fn until_status(q: &Queue, name: &str, wanted: &str) {
    q.until(&format!("{name} {wanted}"), || status(q, name) == wanted);
}

fn pid(q: &Queue, name: &str) -> i64 {
    service(q, name)["pid"].as_i64().unwrap_or(0)
}

/// How many lines a file in the test's folder has.
fn lines(q: &Queue, name: &str) -> usize {
    std::fs::read_to_string(q.path(name)).map_or(0, |t| t.lines().count())
}

#[test]
fn a_service_runs_until_it_is_stopped_and_starts_again_with_the_daemon() {
    let q = Queue::new();
    q.ok(&["start", "web", "-s", "--", "echo up; exec sleep 60"]);
    until_status(&q, "web", "online");
    let first = pid(&q, "web");
    // `kill 0` would end this test's own process group.
    assert!(first > 1, "no pid: {}", service(&q, "web"));
    // It is no job of the queue: it is not listed there, not waited for and not cleaned.
    let queue = q.queue();
    assert_eq!(queue["jobs"].as_array().unwrap().len(), 0);
    assert_eq!(queue["services"]["online"], 1);
    q.ok(&["wait"]);
    // Killed from outside: it comes back.
    Command::new("kill")
        .args(["-9", &first.to_string()])
        .status()
        .unwrap();
    q.until("a new process", || {
        let now = pid(&q, "web");
        now > 0 && now != first && status(&q, "web") == "online"
    });
    assert_eq!(service(&q, "web")["restarts"], 1);

    // The daemon may stop with services running, and they start with the next one.
    let second = pid(&q, "web");
    q.ok(&["shutdown"]);
    q.until("a new process", || {
        let now = pid(&q, "web");
        now > 0 && now != second && status(&q, "web") == "online"
    });
    q.ok(&["stop", "web"]);
    assert_eq!(status(&q, "web"), "stopped");
    q.stop();
    assert_eq!(status(&q, "web"), "stopped");
    q.ok(&["start", "web"]);
    until_status(&q, "web", "online");
    assert!(q.ok(&["ps"]).contains("web"));
    q.ok(&["stop", "--all"]);
    q.ok(&["remove", "web"]);
    assert!(ps(&q).is_empty());
}

#[test]
fn a_crash_loop_ends_as_errored_and_a_start_tries_again() {
    let q = Queue::new();
    let told = q.path("told").display().to_string();
    q.config(&format!(
        "[notify]\nto = [\"command:echo $XQ_TITLE >> {told}\"]\nwhen = [\"errored\"]\n"
    ));
    q.ok(&[
        "start",
        "bad",
        "--restart-delay",
        "10ms",
        "--max-restarts",
        "2",
        "-s",
        "--",
        "echo x >> ../runs; exit 3",
    ]);
    until_status(&q, "bad", "errored");
    assert_eq!(lines(&q, "runs"), 3);
    q.until_file("told", "bad");
    assert!(q.ok(&["ps"]).contains("errored (ended 3 times in 1m)"));
    q.ok(&["start", "bad"]);
    q.until("three more runs", || lines(&q, "runs") == 6);
    until_status(&q, "bad", "errored");

    // `on-failure`: a good end is an end.
    q.ok(&["start", "once", "--restart", "on-failure", "--", "true"]);
    until_status(&q, "once", "exited");
}

#[test]
fn starting_a_changed_definition_restarts_and_the_same_one_does_nothing() {
    let q = Queue::new();
    let start = |line: &str| q.ok(&["start", "web", "-s", "--", line]);
    start("exec sleep 60");
    until_status(&q, "web", "online");
    let first = pid(&q, "web");
    assert!(start("exec sleep 60").contains("unchanged"));
    assert_eq!(pid(&q, "web"), first);
    assert!(start("exec sleep 61").contains("changed"));
    q.until("the new command", || {
        let web = service(&q, "web");
        web["status"] == "online" && web["pid"] != first
    });
    assert!(
        q.ok(&["ps"]).contains("sleep 61"),
        "the new command is shown"
    );
    // A job cannot take a service's name, nor a service a live job's.
    let out = q.run(&["add", "-n", "web", "--", "true"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let job = q.add(&["-n", "db", "--", "sleep", "60"]);
    assert_eq!(
        q.run(&["start", "db", "--", "sleep", "1"]).status.code(),
        Some(3)
    );
    q.ok(&["kill", &job.to_string()]);
}

#[test]
fn instances_have_a_number_and_a_port_and_reload_one_at_a_time() {
    let q = Queue::new();
    q.ok(&[
        "start",
        "web",
        "-i",
        "3",
        "--port-base",
        "8000",
        "-s",
        "--",
        "echo $XQ_INSTANCE $PORT $XQ_NAME >> ../seen; exec sleep 60",
    ]);
    for name in ["web-0", "web-1", "web-2"] {
        until_status(&q, name, "online");
    }
    q.until("three lines", || lines(&q, "seen") == 3);
    let mut seen: Vec<String> = std::fs::read_to_string(q.path("seen"))
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    seen.sort();
    assert_eq!(seen, ["0 8000 web-0", "1 8001 web-1", "2 8002 web-2"]);

    let before: Vec<i64> = ps(&q).iter().map(|s| s["pid"].as_i64().unwrap()).collect();
    // While it reloads, at most one instance is away.
    let mut reload = q
        .command(&["reload", "web"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while reload.try_wait().unwrap().is_none() {
        let away = ps(&q).iter().filter(|s| s["status"] != "online").count();
        assert!(away <= 1, "{away} instances away");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(reload.wait().unwrap().success());
    let after: Vec<i64> = ps(&q).iter().map(|s| s["pid"].as_i64().unwrap()).collect();
    assert!(before.iter().all(|pid| !after.contains(pid)));

    // Fewer instances: the others go.
    q.ok(&[
        "start",
        "web",
        "-i",
        "2",
        "--port-base",
        "8000",
        "-s",
        "--",
        "echo $XQ_INSTANCE $PORT $XQ_NAME >> ../seen; exec sleep 60",
    ]);
    q.until("two instances", || {
        let all = ps(&q);
        all.len() == 2 && all.iter().all(|s| s["status"] == "online")
    });
}

#[test]
fn a_reload_stops_at_an_instance_that_does_not_come_up() {
    let q = Queue::new();
    q.ok(&[
        "start",
        "web",
        "-i",
        "2",
        // Without a check, one that takes a second to fail counts as up.
        "--health-cmd",
        "[ ! -e ../broken ]",
        "--health-interval",
        "10m",
        "-s",
        "--",
        "[ ! -e ../broken ] || exit 1; echo up > ../up$XQ_INSTANCE; exec sleep 60",
    ]);
    until_status(&q, "web-0", "online");
    until_status(&q, "web-1", "online");
    // Past the look at `broken`, which a busy machine can delay.
    q.until_file("up0", "up");
    q.until_file("up1", "up");
    let other = pid(&q, "web-1");
    std::fs::write(q.path("broken"), "").unwrap();
    let out = q.run(&["reload", "web"]);
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("web-0 did not come up"), "{said}");
    assert_eq!(pid(&q, "web-1"), other);
    assert_eq!(status(&q, "web-1"), "online");
}

#[test]
fn an_unhealthy_service_is_restarted_and_dependents_wait_until_it_is_ready() {
    let q = Queue::new();
    let started = Instant::now();
    q.ok(&[
        "start",
        "db",
        "--health-cmd",
        "test -e ../healthy",
        "--health-interval",
        "200ms",
        "--health-failures",
        "2",
        "--health-start",
        "2m",
        "--",
        "sleep",
        "60",
    ]);
    let job = q.add(&["--after", "db", "--", "true"]);
    until_status(&q, "db", "starting");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(q.state(job), "queued");
    std::fs::write(q.path("healthy"), "").unwrap();
    q.until_state(job, "succeeded");
    assert_eq!(status(&q, "db"), "online");
    // A passed check makes it ready, not the end of the start period.
    assert!(started.elapsed() < Duration::from_secs(120));
    let first = pid(&q, "db");
    std::fs::remove_file(q.path("healthy")).unwrap();
    q.until("a restart", || {
        let now = pid(&q, "db");
        now > 0 && now != first
    });
    assert_eq!(status(&q, "db"), "starting");
    assert!(q.ok(&["log", "db"]).contains("unhealthy"));
}

#[test]
fn a_change_runs_a_watched_job_again_but_ignored_files_do_not() {
    let q = Queue::new();
    std::fs::write(q.path("work/.gitignore"), "*.tmp\n").unwrap();
    std::fs::write(q.path("work/a.c"), "1").unwrap();
    q.ok(&[
        "-n",
        "build",
        "--watch",
        ".",
        "--ignore",
        "*.o",
        "-s",
        "--",
        "echo run >> ../runs; echo x > out.o; echo x > scratch.tmp",
    ]);
    until_status(&q, "build", "watching");
    assert_eq!(lines(&q, "runs"), 1, "{}", q.ok(&["log", "build"]));
    // The watcher starts with the job; give it time to be in place.
    std::thread::sleep(Duration::from_millis(1000));
    std::fs::write(q.path("work/a.c"), "2").unwrap();
    q.until("a second run", || lines(&q, "runs") == 2);
    until_status(&q, "build", "watching");
    std::fs::write(q.path("work/b.o"), "2").unwrap();
    std::fs::write(q.path("work/b.tmp"), "2").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(lines(&q, "runs"), 2);
}

#[test]
fn environment_files_are_read_at_each_start_and_variables_can_change() {
    let q = Queue::new();
    std::fs::write(q.path("work/.env"), "A=1\nAPI_KEY=hidden\n").unwrap();
    let line = "echo $A $B $C >> ../seen; exec sleep 60";
    q.ok(&[
        "start",
        "web",
        "--env-file",
        ".env",
        "-e",
        "B=2",
        "-s",
        "--",
        line,
    ]);
    q.until_file("seen", "1 2\n");
    std::fs::write(q.path("work/.env"), "A=5\nAPI_KEY=hidden\n").unwrap();
    q.ok(&["env", "web", "C=3"]);
    q.ok(&["restart", "web"]);
    q.until_file("seen", "5 2 3\n");
    let env = q.ok(&["env", "web"]);
    assert!(env.contains("A=5\n") && env.contains("API_KEY=****\n"));
    assert!(
        q.ok(&["env", "web", "--reveal"])
            .contains("API_KEY=hidden\n")
    );
    // What the file holds is never stored.
    let stored: Vec<u8> = q
        .db()
        .query_row("select env from jobs", [], |row| row.get(0))
        .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains("hidden"));
    // Nor what --env-pass names: it is the daemon's.
    let job = q.command(&["add", "--env-pass", "PASSED", "-s", "--", "echo =$PASSED="]);
    let out = { job }.env("PASSED", "from-the-client").output().unwrap();
    let job: i64 = String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    q.until_state(job, "succeeded");
    assert_eq!(q.log(job), "==\n");
    let stored: Vec<u8> = q
        .db()
        .query_row("select env from jobs where id = ?1", [job], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains("from-the-client"));
    // A missing file stops the start, with a reason.
    std::fs::remove_file(q.path("work/.env")).unwrap();
    let job = q.add(&["--env-file", ".env", "--", "true"]);
    q.until_state(job, "failed");
    assert!(q.log(job).contains(".env"));
}

#[test]
fn stop_signals_and_signals() {
    let q = Queue::new();
    let trap = "trap 'echo usr >> ../seen' USR1; trap 'echo int >> ../seen; exit 0' INT; \
                echo up >> ../seen; while :; do sleep 0.05; done";
    q.ok(&["start", "a", "--stop-signal", "INT", "-s", "--", trap]);
    q.until_file("seen", "up\n");
    q.ok(&["signal", "a", "USR1"]);
    q.until_file("seen", "usr\n");
    q.ok(&["stop", "a"]);
    q.until_file("seen", "int\n");
    assert_eq!(status(&q, "a"), "stopped");
    // One that ignores it is killed after its time.
    q.ok(&[
        "start",
        "b",
        "--stop-timeout",
        "300ms",
        "-s",
        "--",
        "trap '' TERM; echo b >> ../seen; while :; do sleep 0.05; done",
    ]);
    q.until_file("seen", "b\n");
    let id = pid(&q, "b").to_string();
    let started = Instant::now();
    q.ok(&["stop", "b"]);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(process_state(&id), "");
    assert_eq!(q.run(&["signal", "b", "nope"]).status.code(), Some(2));
}

#[test]
fn logs_of_services_are_merged_with_names_times_and_streams() {
    let q = Queue::new();
    q.ok(&[
        "start",
        "a",
        "-s",
        "--",
        "echo one; echo bad >&2; exec sleep 60",
    ]);
    q.ok(&["start", "bb", "-s", "--", "echo two; exec sleep 60"]);
    q.until("both logs", || {
        let logs = q.ok(&["logs"]);
        logs.contains("a  | one\n") && logs.contains("a  | bad\n") && logs.contains("bb | two\n")
    });
    let errors = q.ok(&["logs", "a", "--stderr"]);
    assert!(errors.contains("bad") && !errors.contains("one"));
    let timed = q.ok(&["log", "a", "--timestamps"]);
    let line = timed.lines().find(|l| l.ends_with(" one")).unwrap();
    assert!(line.starts_with("20") && line.len() == "2026-12-23 14:03:07.123 one".len());
    assert!(q.ok(&["log", "a", "--since", "1h"]).contains("one"));
}

#[test]
fn a_project_file_is_brought_up_changed_and_taken_down() {
    let q = Queue::new();
    let write = |text: &str| std::fs::write(q.path("work/xq.toml"), text).unwrap();
    write(
        r#"
        [services.db]
        command = ["sleep", "60"]
        [services.web]
        command = "echo $MODE >> ../modes; exec sleep 60"
        env = { MODE = "dev" }
        after = ["db", "migrate"]
        [jobs.migrate]
        command = "echo migrated >> ../modes"
        after = ["db"]
        [profile.production.services.web]
        env = { MODE = "production" }
        "#,
    );
    assert!(q.ok(&["up", "--dry-run"]).contains("service web: "));
    assert!(ps(&q).is_empty());
    q.ok(&["up"]);
    until_status(&q, "web", "online");
    assert_eq!(q.until_file("modes", "dev"), "migrated\ndev\n");
    let db = pid(&q, "db");
    // The same again changes no service.
    let said = q.ok(&["up"]);
    assert!(said.contains("db is unchanged") && said.contains("web is unchanged"));
    q.ok(&["up", "--profile", "production"]);
    q.until_file("modes", "production");
    assert_eq!(pid(&q, "db"), db);
    // What the file no longer has is removed.
    write("[services.db]\ncommand = [\"sleep\", \"60\"]\n");
    q.ok(&["up"]);
    q.until("web removed", || status(&q, "web") == "gone");
    assert_eq!(pid(&q, "db"), db);
    // Another way to start it is refused: the file owns it.
    assert_eq!(
        q.run(&["start", "db", "--", "sleep", "1"]).status.code(),
        Some(3)
    );
    q.ok(&["down"]);
    until_status(&q, "db", "stopped");
    write("[services.db]\ncommnd = \"x\"\n");
    let out = q.run(&["up"]);
    assert_eq!(out.status.code(), Some(78));
    assert!(String::from_utf8_lossy(&out.stderr).contains("commnd"));
}

#[test]
fn metrics_are_printed_and_served() {
    let q = Queue::new();
    q.ok(&["start", "web", "--", "sleep", "60"]);
    until_status(&q, "web", "online");
    let up = "xq_service_up{service=\"web\",instance=\"0\"} 1\n";
    let text = q.ok(&["metrics"]);
    assert!(text.contains(up) && text.ends_with("# EOF\n"), "{text}");
    q.until("samples", || {
        q.ok(&["metrics"]).contains("xq_service_memory_bytes{")
    });

    let mut server = q
        .command(&["metrics", "--listen", "127.0.0.1:0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(server.stdout.take().unwrap()),
        &mut said,
    )
    .unwrap();
    let address = said
        .trim()
        .strip_prefix("serving http://")
        .and_then(|s| s.strip_suffix("/metrics"))
        .unwrap();
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n") && response.contains(up));
}
