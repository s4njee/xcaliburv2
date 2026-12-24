#![cfg(target_os = "linux")]

//! Plasma job tracker and desktop notifications (polish backlog B5) against a fake plasmashell
//! on a private dbus-daemon (`scripts/e2e/session.conf`: no service activation).

#![cfg(target_os = "linux")]

#[path = "support/fake_plasma.rs"]
mod fake_plasma;

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use fake_plasma::{FakePlasma, Options};
use xx_sys::jobview::{JobState, Outcome, Report, Request, Tracker};
use xx_sys::notifications::Notice;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

struct Bus {
    daemon: Child,
    address: String,
}

impl Bus {
    /// A private bus, or `None` (test skipped) where dbus-daemon isn't installed.
    fn start() -> Option<Self> {
        let config =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/e2e/session.conf");
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--print-address", "--nofork"])
            .stdout(Stdio::piped())
            .spawn()
            .inspect_err(|e| eprintln!("skipped: dbus-daemon: {e}"))
            .ok()?;
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Some(Self {
            daemon,
            address: address.trim().to_owned(),
        })
    }

    fn client(&self) -> Connection {
        Builder::address(self.address.as_str())
            .unwrap()
            .build()
            .unwrap()
    }

    fn plasma(&self, options: Options) -> FakePlasma {
        fake_plasma::start(Builder::address(self.address.as_str()).unwrap(), options).unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn everything() -> Options {
    Options {
        jobs: true,
        notifications: true,
        ..Options::default()
    }
}

fn copying(info: &str) -> JobState {
    JobState {
        title: "Copying".into(),
        info: info.into(),
        destination: Some(PathBuf::from("/tmp/dest")),
        percent: Some(10),
        ..JobState::default()
    }
}

fn finished(outcome: Outcome) -> Report {
    Report::Finished {
        outcome,
        notice: Some(Notice::new("Copied 2 items", "to <dest> & co")),
    }
}

fn wait_for(plasma: &FakePlasma, prefix: &str, count: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while plasma.count(prefix) < count && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let lines = plasma.lines();
    assert!(
        plasma.count(prefix) >= count,
        "expected {count} × {prefix:?} in {lines:#?}"
    );
    lines
}

fn next_request(requests: &async_channel::Receiver<Request>) -> Option<Request> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(request) = requests.try_recv() {
            return Some(request);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

fn tracker(bus: &Bus, delay: Duration) -> (Tracker, async_channel::Receiver<Request>) {
    let conn = bus.client();
    let (tx, rx) = async_channel::unbounded();
    (Tracker::spawn(move || Some(conn), delay, tx), rx)
}

#[test]
fn long_jobs_show_in_the_tray_and_take_its_requests() {
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(Options {
        script: vec![(Duration::from_millis(100), "suspendRequested".into())],
        ..everything()
    });
    let (job, requests) = tracker(&bus, Duration::from_millis(50));
    job.report(Report::Progress(copying("Preparing")));
    let lines = wait_for(&plasma, "update", 1);
    assert!(
        lines[0].starts_with(
            "requestView /org/kde/notificationmanager/jobs/JobView_1 dev.xxplorer.Xxplorer 3"
        ),
        "cancellable and suspendable: {lines:?}"
    );
    assert!(
        lines[1].contains("title=\"Copying\"") && lines[1].contains("infoMessage=\"Preparing\"")
    );
    assert!(
        lines[1].contains("destUrl=\"file:///tmp/dest\""),
        "{}",
        lines[1]
    );

    let request = next_request(&requests);
    assert_eq!(request, Some(Request::Suspend));
    job.report(Report::Progress(JobState {
        suspended: true,
        ..copying("Paused")
    }));
    wait_for(&plasma, "update", 2);
    job.report(finished(Outcome::Done));
    let lines = wait_for(&plasma, "terminate", 1);
    assert!(lines.last().unwrap().ends_with("JobView_1 0 "));
    assert!(lines.iter().any(|l| l.contains("suspended=true")));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        plasma.count("notify"),
        0,
        "the tray already shows the result"
    );
}

#[test]
fn updates_are_coalesced() {
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(everything());
    let (job, _requests) = tracker(&bus, Duration::ZERO);
    for i in 0..200 {
        job.report(Report::Progress(copying(&format!("item {i}"))));
    }
    std::thread::sleep(Duration::from_millis(300));
    job.report(finished(Outcome::Failed("2 need attention".into())));
    let lines = wait_for(&plasma, "terminate", 1);
    let updates = plasma.count("update");
    assert!((1..=4).contains(&updates), "{updates} updates: {lines:#?}");
    let last_update = lines
        .iter()
        .rev()
        .find(|l| l.starts_with("update"))
        .unwrap();
    assert!(
        last_update.contains("item 199"),
        "the newest state wins: {last_update}"
    );
    assert!(lines.last().unwrap().ends_with(" 100 2 need attention"));
}

#[test]
fn short_jobs_skip_the_tray_but_can_notify() {
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(everything());
    let (job, _requests) = tracker(&bus, Duration::from_secs(1));
    job.report(Report::Progress(copying("Preparing")));
    job.report(finished(Outcome::Done));
    let lines = wait_for(&plasma, "notify", 1);
    assert_eq!(
        lines,
        vec![
            "notify Copied 2 items | to &lt;dest&gt; &amp; co | dev.xxplorer.Xxplorer | xxplorer | dev.xxplorer.Xxplorer"
        ]
    );

    let (quiet, _requests) = tracker(&bus, Duration::from_secs(1));
    quiet.report(Report::Finished {
        outcome: Outcome::Done,
        notice: None,
    });
    drop(quiet);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        plasma.lines().len(),
        1,
        "a focused window gets no notification"
    );
}

#[test]
fn without_a_tray_the_result_is_a_notification() {
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(Options {
        notifications: true,
        ..Options::default()
    });
    let (job, _requests) = tracker(&bus, Duration::ZERO);
    job.report(Report::Progress(copying("Preparing")));
    job.report(finished(Outcome::Done));
    let lines = wait_for(&plasma, "notify", 1);
    assert_eq!(lines.len(), 1, "{lines:?}");
}

#[test]
fn actionable_notices_accept_immediate_answers_from_the_server() {
    use xx_sys::notifications::{Answer, notify_and_wait};
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(Options {
        notifications: true,
        invoke_notification_action: true,
        ..Options::default()
    });
    let (send, receive) = std::sync::mpsc::channel();
    let client = bus.client();
    std::thread::spawn(move || {
        let notice = Notice::new("Done", "a & b").action("reveal-output", "Show in folder");
        let _ = send.send(notify_and_wait(&client, &notice));
    });
    assert_eq!(
        receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        Answer::Action("reveal-output".into())
    );
    let lines = wait_for(&plasma, "actions 1", 1);
    assert!(lines[0].contains("a &amp; b"));
    assert_eq!(lines[1], "actions 1 reveal-output | Show in folder");
}

#[test]
fn unrelated_clients_ids_and_keys_cannot_answer_notifications() {
    use xx_sys::notifications::{Answer, BUS, PATH, notify_and_wait};
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(Options {
        notifications: true,
        ..Options::default()
    });
    let (send, receive) = std::sync::mpsc::channel();
    let client = bus.client();
    std::thread::spawn(move || {
        let notice = Notice::new("Conversion failed", "diagnostic").action("copy", "Copy details");
        let _ = send.send(notify_and_wait(&client, &notice));
    });
    wait_for(&plasma, "actions 1", 1);
    let press = |conn: &Connection, id: u32, key: &str| {
        conn.emit_signal(None::<&str>, PATH, BUS, "ActionInvoked", &(id, key))
            .unwrap();
    };
    press(&bus.client(), 1, "copy");
    press(&plasma.conn, 2, "copy");
    press(&plasma.conn, 1, "unoffered");
    assert!(matches!(
        receive.recv_timeout(Duration::from_millis(150)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    press(&plasma.conn, 1, "copy");
    assert_eq!(
        receive
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        Answer::Action("copy".into())
    );
}

#[test]
fn a_restarted_tray_falls_back_to_a_notification() {
    let Some(bus) = Bus::start() else { return };
    let first = bus.plasma(Options {
        jobs: true,
        ..Options::default()
    });
    let (job, _requests) = tracker(&bus, Duration::ZERO);
    job.report(Report::Progress(copying("Preparing")));
    wait_for(&first, "update", 1);
    drop(first);
    let second = bus.plasma(everything());
    job.report(finished(Outcome::Done));
    let lines = wait_for(&second, "notify", 1);
    assert!(
        !lines.iter().any(|l| l.starts_with("terminate")),
        "the new tray never had this view: {lines:?}"
    );
}

#[test]
fn only_the_tray_can_steer_its_views() {
    let Some(bus) = Bus::start() else { return };
    let plasma = bus.plasma(everything());
    let (job, requests) = tracker(&bus, Duration::ZERO);
    job.report(Report::Progress(copying("Preparing")));
    wait_for(&plasma, "update", 1);
    let stranger = bus.client();
    stranger
        .emit_signal(
            None::<&str>,
            "/org/kde/notificationmanager/jobs/JobView_1",
            "org.kde.JobViewV3",
            "cancelRequested",
            &(),
        )
        .unwrap();
    plasma
        .conn
        .emit_signal(
            None::<&str>,
            "/org/kde/notificationmanager/jobs/JobView_1",
            "org.kde.JobViewV3",
            "cancelRequested",
            &(),
        )
        .unwrap();
    assert_eq!(next_request(&requests), Some(Request::Cancel));
    std::thread::sleep(Duration::from_millis(100));
    assert!(requests.is_empty(), "the stranger's cancel was ignored");
    job.report(finished(Outcome::Cancelled));
    let lines = wait_for(&plasma, "terminate", 1);
    assert!(lines.last().unwrap().ends_with("JobView_1 1 "));
}
