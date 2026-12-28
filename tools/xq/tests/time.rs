//! Recurring jobs, windows, conditions, workflows and batches (plan.md QB-4 to QB-10).

mod common;

use std::time::Duration;

use common::Queue;
use serde_json::Value;

fn json(q: &Queue, args: &[&str]) -> Value {
    serde_json::from_str(&q.ok(args)).unwrap()
}

/// `HH:MM`, that many minutes from now.
fn clock(minutes: i64) -> String {
    let span = x_time::jiff::Span::new().minutes(minutes);
    let at = x_time::now().checked_add(span).unwrap();
    at.strftime("%H:%M").to_string()
}

#[test]
fn a_timer_queues_its_job_again_and_again() {
    let q = Queue::new();
    let said = q.ok(&[
        "--every",
        "1s",
        "-n",
        "tick",
        "--",
        "sh",
        "-c",
        "echo $XQ_NAME >> ticks",
    ]);
    assert!(said.contains("timer tick: every 1s"), "{said}");
    q.until("three runs", || {
        std::fs::read_to_string(q.path("work/ticks")).is_ok_and(|t| t.lines().count() >= 3)
    });
    let timers = json(&q, &["timers", "--json"]);
    assert_eq!(timers[0]["name"], "tick");
    assert!(timers[0]["last_job"].is_i64(), "{timers}");
    assert!(q.ok(&["timers"]).contains("every 1s"));
    // The name is taken; without one it is the command's, made unique.
    let again = q.run(&["--every", "1h", "-n", "tick", "--", "true"]);
    assert_eq!(again.status.code(), Some(3));

    q.ok(&["timers", "pause", "tick"]);
    q.ok(&["wait"]);
    let runs = || {
        std::fs::read_to_string(q.path("work/ticks"))
            .unwrap()
            .lines()
            .count()
    };
    let before = runs();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(runs(), before);
    q.ok(&["timers", "run", "tick"]);
    q.until("the extra run", || runs() == before + 1);
    q.ok(&["timers", "resume", "tick"]);
    q.until("it goes on", || runs() > before + 1);
    q.ok(&["timers", "remove", "tick"]);
    assert_eq!(json(&q, &["timers", "--json"]).as_array().unwrap().len(), 0);
    assert_eq!(q.run(&["timers", "remove", "tick"]).status.code(), Some(66));
}

#[test]
fn timers_come_by_cron_and_keep_what_they_missed() {
    let q = Queue::new();
    q.ok(&["--cron", "0 2 * * *", "--", "/bin/true"]);
    q.ok(&["--cron", "@daily", "--catch-up", "--", "/bin/true", "x"]);
    let timers = json(&q, &["timers", "--json"]);
    assert_eq!(timers[0]["name"], "true");
    assert_eq!(timers[1]["name"], "true-2");
    assert_eq!(timers[0]["cron"], "0 2 * * *");
    assert!(timers[0]["next_ms"].as_i64().unwrap() > 0);
    assert_eq!(
        q.run(&["--cron", "0 25 * * *", "--", "true"]).status.code(),
        Some(2)
    );
    assert_eq!(
        q.run(&["--every", "1h", "--after", "1", "--", "true"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(q.run(&["--catch-up", "--", "true"]).status.code(), Some(2));

    // Two days late: the one that catches up runs, once; the other waits for its next time.
    q.stop();
    let ledger = q.db();
    let late = "UPDATE timers SET next_ms = next_ms - 3 * 86400000";
    assert_eq!(ledger.execute(late, []).unwrap(), 2);
    drop(ledger);
    q.until("the missed run", || {
        json(&q, &["timers", "--json"])[1]["last_job"].is_i64()
    });
    q.ok(&["wait"]);
    let after = json(&q, &["timers", "--json"]);
    assert!(after[0]["last_job"].is_null(), "{after}");
    assert_eq!(after[0]["next_ms"], timers[0]["next_ms"]);
    assert_eq!(after[1]["next_ms"], timers[1]["next_ms"]);
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), 1);
}

#[test]
fn a_run_that_is_due_too_early_is_skipped_queued_or_parallel() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    let hold = "while [ ! -e gate ]; do sleep 0.05; done";
    for how in ["skip", "queue", "parallel"] {
        q.ok(&[
            "--every",
            "1h",
            "--overlap",
            how,
            "-n",
            how,
            "--",
            "sh",
            "-c",
            hold,
        ]);
    }
    q.until("the first runs", || {
        ["skip", "queue", "parallel"].iter().all(|name| {
            let jobs = q.queue()["jobs"].clone();
            jobs.as_array()
                .unwrap()
                .iter()
                .any(|j| j["name"] == *name && j["state"] == "running")
        })
    });
    assert!(q.ok(&["timers", "run", "skip"]).contains("skipped"));
    q.ok(&["timers", "run", "queue", "parallel"]);
    let jobs = q.queue()["jobs"].clone();
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 5, "{jobs:?}");
    let first = jobs.iter().find(|j| j["name"] == "queue").unwrap();
    assert!(
        jobs.iter()
            .any(|j| j["after"] == serde_json::json!([first["id"]]))
    );
    q.until("both in parallel", || {
        let jobs = q.queue()["jobs"].clone();
        let running = |j: &&Value| j["state"] == "running";
        jobs.as_array().unwrap().iter().filter(running).count() == 4
    });
    std::fs::write(q.path("work/gate"), "").unwrap();
    q.ok(&["wait"]);
}

#[test]
fn a_window_and_conditions_hold_a_job_back() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    let (open, closed) = (
        format!("{}-{}", clock(-60), clock(60)),
        format!("{}-{}", clock(120), clock(180)),
    );
    let now = q.add(&["--window", &open, "--", "true"]);
    let later = q.add(&["--window", &closed, "--", "true"]);
    q.until_state(now, "succeeded");
    assert!(q.ok(&["show", &later.to_string()]).contains("window opens"));
    assert!(q.ok(&["show", &later.to_string()]).contains(&closed));
    // One that is not in its window holds up no other.
    let behind = q.add(&["--", "true"]);
    q.until_state(behind, "succeeded");

    let waits = q.add(&["--when", "exists:here,load<100000", "--", "true"]);
    q.until("the reason", || {
        q.ok(&["show", &waits.to_string()])
            .contains("it does not exist")
    });
    std::fs::write(q.path("work/here"), "").unwrap();
    q.until_state(waits, "succeeded");
    for bad in [["--when", "sunny"], ["--window", "1-2"]] {
        let out = q.run(&[&bad[..], &["--", "true"]].concat());
        assert_eq!(out.status.code(), Some(2));
    }

    // A group's rules, and --now past them.
    q.config(&format!(
        "[groups.night]\nslots = 2\nwindow = \"{closed}\"\nwhen = \"power\"\n"
    ));
    let held = q.add(&["-g", "night", "--", "true"]);
    assert!(q.ok(&["show", &held.to_string()]).contains("window opens"));
    let past = q.add(&["-g", "night", "--now", "--", "true"]);
    q.until_state(past, "succeeded");
}

#[test]
fn a_job_is_paused_outside_its_window() {
    let q = Queue::new();
    let open = format!("{}-{}", clock(-60), clock(60));
    let closed = format!("{}-{}", clock(120), clock(180));
    let rule = |window: &str| {
        q.config(&format!(
            "[groups.night]\nslots = 2\nwindow = \"{window}\"\nwindow_stop = true\n"
        ));
    };
    rule(&open);
    let job = q.add(&["-g", "night", "--", "sleep", "60"]);
    q.until_state(job, "running");
    // The window moves, as the clock would move past its end.
    rule(&closed);
    q.until_state(job, "paused");
    assert!(q.log(job).contains("its window is over"));
    // Resumed by hand it goes on, though closed.
    q.ok(&["resume", &job.to_string()]);
    let other = q.add(&["--", "true"]);
    q.until_state(other, "succeeded");
    assert_eq!(q.state(job), "running");
    // It opens, and closes again. The daemon reads the file after it has answered a client, so only
    // a job that starts in the window shows that it saw it open.
    let next = q.add(&["-g", "night", "--", "true"]);
    assert_eq!(q.state(next), "queued");
    rule(&open);
    q.until_state(next, "succeeded");
    rule(&closed);
    q.until_state(job, "paused");
    rule(&open);
    q.until_state(job, "running");
    q.ok(&["kill", &job.to_string()]);
    q.until_state(job, "killed");
}

#[test]
fn a_dependency_can_ask_for_an_exit_code_or_a_group() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    let two = q.add(&["--", "sh", "-c", "exit 2"]);
    let yes = q.add(&["--after", &format!("{two}:exit=2"), "--", "true"]);
    let no = q.add(&["--after", &format!("{two}:exit=3"), "--", "true"]);
    q.until_state(yes, "succeeded");
    q.until_state(no, "blocked");
    q.ok(&["remove", &no.to_string()]);

    q.ok(&["-j", "work=2"]);
    let done = q.add(&["-g", "work", "--", "true"]);
    q.until_state(done, "succeeded");
    let gate = "while [ ! -e gate ]; do sleep 0.05; done";
    let live = q.add(&["-g", "work", "--", "sh", "-c", gate]);
    let last = q.add(&["--after", "@work", "--", "true"]);
    assert_eq!(q.job(last)["after"], serde_json::json!([live]));
    let graph = q.ok(&["graph"]);
    assert!(graph.contains(&format!("└─ {last}")), "{graph}");
    std::fs::write(q.path("work/gate"), "").unwrap();
    q.until_state(last, "succeeded");
}

#[test]
fn a_workflow_runs_in_order_and_is_one_line() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    let flow = q.path("work/flow.toml");
    std::fs::write(
        &flow,
        "[jobs.publish]\ncommand = \"test -e fixed && cat a b > all\"\nafter = [\"a\", \"b\"]\n\
         [jobs.a]\ncommand = \"echo a > a\"\n[jobs.b]\ncommand = \"echo b > b\"\n",
    )
    .unwrap();
    let plan = q.ok(&["run", "flow.toml", "--dry-run"]);
    assert_eq!(plan.lines().count(), 3);
    assert!(
        plan.lines()
            .last()
            .unwrap()
            .starts_with("publish (after a, b)"),
        "{plan}"
    );

    let said = q.ok(&["run", "flow.toml"]);
    assert_eq!(said.trim(), "%1");
    q.run(&["wait", "%1"]);
    let view = q.ok(&[]);
    assert!(
        view.contains("%1") && view.contains("2/3 done, 1 failed"),
        "{view}"
    );
    assert!(!view.contains("%1/a"), "{view}");
    let whole = q.ok(&["list", "%flow"]);
    assert!(
        whole.contains("%1/a") && whole.contains("%1/publish"),
        "{whole}"
    );
    let batch = &q.queue()["batches"][0];
    assert_eq!(batch["counts"]["failed"], 1);

    std::fs::write(q.path("work/fixed"), "").unwrap();
    q.ok(&["restart", "%1", "--failed"]);
    assert_eq!(q.run(&["wait", "%1/publish"]).status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(q.path("work/all")).unwrap(),
        "a\nb\n"
    );
    assert_eq!(q.run(&["run", "flow.toml", "-w"]).status.code(), Some(0));
    assert_eq!(q.run(&["list", "%9"]).status.code(), Some(66));

    // A mistake queues nothing.
    let jobs = q.queue()["jobs"].as_array().unwrap().len();
    std::fs::write(
        &flow,
        "[jobs.a]\ncommand = \"true\"\n[jobs.b]\ncommand = \"true\"\nwhen = \"sunny\"\n",
    )
    .unwrap();
    assert_eq!(q.run(&["run", "flow.toml"]).status.code(), Some(78));
    assert_eq!(q.queue()["jobs"].as_array().unwrap().len(), jobs);
}

#[test]
fn a_job_for_each_file_or_line() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    std::fs::create_dir(q.path("work/in")).unwrap();
    for name in ["a one.txt", "b.txt", ".hidden.txt", "c.md"] {
        std::fs::write(q.path("work/in").join(name), name).unwrap();
    }
    let said = q.ok(&["--each", "in/*.txt", "--", "cp", "{}", "{/.}.out"]);
    assert_eq!(said.trim(), "%1");
    assert_eq!(q.run(&["wait", "%1"]).status.code(), Some(0));
    assert_eq!(
        std::fs::read_to_string(q.path("work/a one.out")).unwrap(),
        "a one.txt"
    );
    assert!(q.path("work/b.out").exists());
    assert_eq!(q.queue()["batches"][0]["counts"]["succeeded"], 2);
    assert_eq!(
        q.run(&["--each", "*.nope", "--", "true"]).status.code(),
        Some(66)
    );

    let mut lines = q.command(&["--each-line", "-n", "words", "-s", "echo got: {}"]);
    lines
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let mut child = lines.spawn().unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"it's\n\n$HOME\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "%2");
    q.ok(&["wait", "%words"]);
    let id = |task: &str| {
        let jobs = q.queue()["jobs"].clone();
        let job = jobs
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["task"] == task)
            .cloned();
        job.unwrap()["id"].as_i64().unwrap()
    };
    assert_eq!(q.log(id("it's")), "got: it's\n");
    assert_eq!(q.log(id("$HOME")), "got: $HOME\n");
}

#[test]
fn groups_share_a_limit_for_all_by_weight() {
    let q = Queue::new();
    q.config("[groups.big]\nslots = 9\nweight = 3\n[groups.small]\nslots = 9\n");
    q.ok(&["--max-total", "4"]);
    // Held until all are queued, so that the shares do not depend on who came first.
    q.ok(&["pause"]);
    let gate = "while [ ! -e gate ]; do sleep 0.05; done";
    for group in ["small", "big"] {
        for _ in 0..5 {
            q.add(&["-g", group, "--", "sh", "-c", gate]);
        }
    }
    q.ok(&["resume"]);
    let running = |group: &str| {
        let jobs = q.queue()["jobs"].clone();
        let on = |j: &&Value| j["group"] == group && j["state"] == "running";
        jobs.as_array().unwrap().iter().filter(on).count()
    };
    q.until("four running", || running("big") + running("small") == 4);
    assert_eq!((running("big"), running("small")), (3, 1));
    let jobs = q.queue()["jobs"].clone();
    let waiting = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["state"] == "queued")
        .unwrap();
    let why = q.ok(&["show", &waiting["id"].to_string()]);
    assert!(why.contains("4 of 4 jobs run in all"), "{why}");
    std::fs::write(q.path("work/gate"), "").unwrap();
    q.ok(&["wait"]);
    q.ok(&["--max-total", "0"]);
    assert_eq!(q.queue()["max_total"], 0);
}
