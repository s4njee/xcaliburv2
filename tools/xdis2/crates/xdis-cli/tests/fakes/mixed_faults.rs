use super::{DaemonProcess, EPISODE, FleetFixture, PATIENCE, await_child};
use std::cell::RefCell;
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use xdis_core::{JobState, TaskKind, TaskState};
use xdis_store::{Store, TaskRow};
use xq::ledger::{Job, State};
use xq::proto::{Request, Response};

#[derive(Clone, Copy, Debug)]
enum Fault {
    Coordinator,
    Agent,
    Client,
    Queue,
}

fn next(seed: &mut u64) -> usize {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed as usize
}

fn queue_jobs(socket: &Path) -> Option<Vec<Job>> {
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    xq::proto::send(
        &mut stream,
        &Request::List {
            since_ms: None,
            all: true,
            ids: None,
        },
    )
    .ok()?;
    match xq::proto::receive(&mut stream).ok()? {
        Response::Queue { jobs, .. } => Some(jobs),
        _ => None,
    }
}

fn encodes(fleet: &FleetFixture) -> BTreeMap<(i64, u32), usize> {
    let mut counts = BTreeMap::new();
    for line in fleet.fixture.log() {
        let Some((_, part)) = line.split_once("encode ") else {
            continue;
        };
        let (filename, job) = part.split_once(" job=").unwrap();
        let ordinal = filename.split('.').next().unwrap().parse().unwrap();
        *counts.entry((job.parse().unwrap(), ordinal)).or_default() += 1;
    }
    counts
}

/// The arguments of a process, without `/proc`.
#[cfg(not(target_os = "linux"))]
fn arguments(pid: i64) -> Option<Vec<String>> {
    let out = Command::new("ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let line = String::from_utf8(out.stdout).ok()?;
    out.status
        .success()
        .then(|| line.split_whitespace().map(String::from).collect())
}

/// Checked just before the signal: there is no pidfd to hold on to the process with.
#[cfg(not(target_os = "linux"))]
fn kill_checked(pid: i64, marker: &Path, mode: &str) -> bool {
    let marker = marker.to_str().unwrap();
    arguments(pid).is_some_and(|args| {
        args.iter().any(|arg| arg == marker) && args.iter().any(|arg| arg == mode)
    }) && Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap()
        .success()
}

#[cfg(target_os = "linux")]
fn kill_checked(pid: i64, marker: &Path, mode: &str) -> bool {
    // Tie the signal to that process, and verify its arguments belong to this test's scratch.
    Command::new("python3")
        .args([
            "-c",
            r#"
import os, signal, sys
pid = int(sys.argv[1])
try:
    fd = os.pidfd_open(pid)
    with open(f'/proc/{pid}/cmdline', 'rb') as args:
        argv = args.read().split(b'\0')
    if os.fsencode(sys.argv[2]) not in argv or os.fsencode(sys.argv[3]) not in argv:
        raise SystemExit(1)
    signal.pidfd_send_signal(fd, signal.SIGKILL)
except (FileNotFoundError, ProcessLookupError):
    raise SystemExit(1)
"#,
            &pid.to_string(),
        ])
        .arg(marker)
        .arg(mode)
        .status()
        .unwrap()
        .success()
}

/// Signals a child that this test has not waited for, so the number is still its own.
fn signal(pid: u32, name: &str) {
    let status = Command::new("python3")
        .args([
            "-c",
            "import os, signal, sys; os.kill(int(sys.argv[1]), signal.Signals[sys.argv[2]])",
        ])
        .args([&pid.to_string(), name])
        .status()
        .unwrap();
    assert!(status.success(), "{name} to {pid}");
}

fn agent_pid(pids: &Path, host: &str) -> Option<i64> {
    let pid = std::fs::read_to_string(pids.join(format!("{host}.pid")))
        .ok()?
        .parse()
        .ok()?;
    // A coordinator restart leaves the prior session's PID file until the new SSH exec.
    let scratch = pids.parent()?.join(host);
    #[cfg(target_os = "linux")]
    let ours = {
        let argv = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let mut args = argv.split(|&byte| byte == 0);
        args.clone().any(|arg| arg == b"agent")
            && args.any(|arg| arg == scratch.as_os_str().as_bytes())
    };
    #[cfg(not(target_os = "linux"))]
    let ours = {
        let args = arguments(pid)?;
        args.iter().any(|arg| arg == "agent") && args.iter().any(|arg| Path::new(arg) == scratch)
    };
    ours.then_some(pid)
}

fn exercise(seed: u64) {
    let fleet = FleetFixture::empty();
    let root = fleet.fixture.root();
    let library = root.join("library");
    let mut source: serde_json::Value =
        serde_json::from_slice(&std::fs::read(library.join(EPISODE)).unwrap()).unwrap();
    for episode in ["02", "03", "04", "05"] {
        // Keep the chunk counts comparable while exercising both reservation sizes.
        let interlaced = matches!(episode, "02" | "03");
        source["streams"][0]["field_order"] = if interlaced { "tt" } else { "progressive" }.into();
        source["streams"][0]["packets"] = if interlaced { 1_400 } else { 2_800 }.into();
        std::fs::write(
            library.join(EPISODE.replace("E02", &format!("E{episode}"))),
            source.to_string(),
        )
        .unwrap();
    }
    let xq_dir = root.join("xq");
    let xq_socket = xq_dir.join("xq.sock");
    let xq_config = root.join("xq-config");
    let start_xq = || {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "isolated_xq_daemon"])
            .env("XDIS2_TEST_XQ_DAEMON", "1")
            .env("XCAL_XQ_DIR", &xq_dir)
            .env("XDG_CONFIG_HOME", &xq_config)
            .env("XCAL_HOSTS", &fleet.hosts)
            .env_remove("XCAL_XQ_CONFIG")
            .env_remove("LISTEN_FDS")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut process = DaemonProcess(Some(child));
        await_child(
            process.0.as_mut().unwrap(),
            || queue_jobs(&xq_socket).is_some(),
            || "isolated xq did not start".into(),
        );
        process
    };
    let pids = root.join("agent-pids");
    std::fs::create_dir(&pids).unwrap();
    let start_fleet = || {
        fleet.daemon_with(|cmd| {
            cmd.args(["--slots", "1"])
                .env("XCAL_XQ_DIR", &xq_dir)
                .env("XDIS2_FAKE_AGENT_PIDS", &pids)
                .env("XDIS2_FAKE_DELAY", "0.35");
        })
    };
    let mut xq = start_xq();
    let mut coordinator = start_fleet();
    let call = |args: &[&str]| {
        let output = fleet
            .command(args)
            .env("XCAL_XQ_DIR", &xq_dir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    for (queue, first, last) in [("docs", "02", "03"), ("tv", "04", "05")] {
        call(&["queue", "new", queue, "--open", "1", "--profile", "test"]);
        call(&[
            "add",
            "-q",
            queue,
            "-o",
            root.join(queue).to_str().unwrap(),
            library
                .join(EPISODE.replace("E02", &format!("E{first}")))
                .to_str()
                .unwrap(),
            library
                .join(EPISODE.replace("E02", &format!("E{last}")))
                .to_str()
                .unwrap(),
        ]);
    }
    let db = root.join("fleet.db");
    let store = || Store::open(&db).unwrap();
    let tasks = || -> Vec<TaskRow> {
        let store = store();
        store
            .jobs(None)
            .unwrap()
            .into_iter()
            .flat_map(|j| store.tasks(j.id).unwrap())
            .filter(|t| t.kind == TaskKind::Encode)
            .collect()
    };
    let diagnostics = || {
        let jobs: Vec<_> = queue_jobs(&xq_socket)
            .unwrap_or_default()
            .into_iter()
            .map(|job| (job.id, job.group, job.state, job.attempts, job.why))
            .collect();
        let mut outstanding = BTreeMap::new();
        for task in tasks()
            .into_iter()
            .filter(|t| t.state != TaskState::Verified)
        {
            *outstanding
                .entry((task.job, task.state.to_string(), task.host))
                .or_insert(0) += 1;
        }
        format!(
            "seed {seed:#x}\n{}\nxq jobs: {jobs:?}\nunverified encodes: {outstanding:?}",
            fleet.diagnostics()
        )
    };
    let mut random = seed;
    let mut faults = [
        Fault::Coordinator,
        Fault::Agent,
        Fault::Client,
        Fault::Queue,
    ];
    for end in (1..faults.len()).rev() {
        faults.swap(end, next(&mut random) % (end + 1));
    }
    eprintln!("seed {seed:#x} fault order {faults:?}");
    let mut verified = BTreeMap::new();
    for (round, fault) in faults.into_iter().enumerate() {
        eprintln!("seed {seed:#x} waiting to inject {fault:?}");
        std::thread::sleep(Duration::from_millis(40 + (next(&mut random) % 270) as u64));
        let ready = RefCell::new(None);
        await_child(
            coordinator.0.as_mut().unwrap(),
            || {
                let jobs = queue_jobs(&xq_socket).unwrap_or_default();
                let running = jobs
                    .iter()
                    .filter(|j| j.state == State::Running && j.pid.is_some())
                    .count();
                let tasks = tasks();
                let remote_running = tasks.iter().any(|t| {
                    t.state == TaskState::Running
                        && matches!(t.host.as_deref(), Some("north" | "south"))
                        && t.host
                            .as_deref()
                            .and_then(|host| agent_pid(&pids, host))
                            .is_some()
                });
                if running >= (if round == 0 { 2 } else { 1 })
                    && remote_running
                    && tasks.iter().any(|t| t.state == TaskState::Verified)
                {
                    ready.replace(Some((tasks, jobs)));
                    true
                } else {
                    false
                }
            },
            diagnostics,
        );
        let (snapshot, jobs) = ready.into_inner().unwrap();
        eprintln!("seed {seed:#x} injecting {fault:?}");
        let invocations = encodes(&fleet);
        for task in snapshot.iter().filter(|t| t.state == TaskState::Verified) {
            let count = invocations[&(task.job, task.ordinal)];
            verified.entry(task.id).or_insert((task.epoch, count));
        }
        match fault {
            Fault::Coordinator => {
                // xq tries a client again at once, and a client that finds no coordinator starts
                // one, with settings of its own. Hold xq until ours is there.
                let pid = xq.0.as_ref().unwrap().id();
                signal(pid, "SIGSTOP");
                // A client that xq has just started gets to the old one meanwhile.
                std::thread::sleep(Duration::from_millis(500));
                coordinator.crash();
                coordinator = start_fleet();
                signal(pid, "SIGCONT");
            }
            Fault::Queue => {
                xq.crash();
                xq = start_xq();
            }
            Fault::Client => {
                let running: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.state == State::Running && j.pid.is_some())
                    .collect();
                let victim = running[next(&mut random) % running.len()];
                assert!(
                    kill_checked(victim.pid.unwrap(), &db, "run"),
                    "could not kill xq job {}",
                    victim.id
                );
                await_child(
                    coordinator.0.as_mut().unwrap(),
                    || {
                        queue_jobs(&xq_socket)
                            .unwrap_or_default()
                            .iter()
                            .any(|job| {
                                job.id == victim.id
                                    && (matches!(job.state, State::Queued | State::Succeeded)
                                        || job.pid.is_some_and(|pid| Some(pid) != victim.pid))
                            })
                    },
                    diagnostics,
                );
            }
            Fault::Agent => {
                let killed = RefCell::new(None);
                let offset = next(&mut random);
                await_child(
                    coordinator.0.as_mut().unwrap(),
                    || {
                        let tasks = tasks();
                        let mut running: Vec<_> = tasks
                            .iter()
                            .filter(|t| t.state == TaskState::Running)
                            .filter_map(|t| t.host.as_deref())
                            .filter_map(|host| agent_pid(&pids, host).map(|pid| (host, pid)))
                            .collect();
                        let len = running.len().max(1);
                        running.rotate_left(offset % len);
                        let victim = running
                            .into_iter()
                            .find(|(host, pid)| kill_checked(*pid, &root.join(host), "agent"))
                            .map(|(host, pid)| (host.to_owned(), pid));
                        if let Some((host, pid)) = victim {
                            killed.replace(Some((host, pid, tasks)));
                            true
                        } else {
                            false
                        }
                    },
                    diagnostics,
                );
                let (host, pid, before_kill) = killed.into_inner().unwrap();
                let invocations = encodes(&fleet);
                for task in before_kill
                    .iter()
                    .filter(|t| t.state == TaskState::Verified)
                {
                    verified
                        .entry(task.id)
                        .or_insert((task.epoch, invocations[&(task.job, task.ordinal)]));
                }
                await_child(
                    coordinator.0.as_mut().unwrap(),
                    || agent_pid(&pids, &host).is_some_and(|new| new != pid),
                    diagnostics,
                );
            }
        }
    }

    // How long all of it takes depends on the machine; standing still is what is wrong.
    let (mut done, mut deadline) = (0, Instant::now() + PATIENCE);
    loop {
        let now_done = tasks()
            .iter()
            .filter(|t| t.state == TaskState::Verified)
            .count();
        if now_done > done {
            (done, deadline) = (now_done, Instant::now() + PATIENCE);
        }
        let jobs = queue_jobs(&xq_socket).unwrap_or_default();
        assert!(
            !jobs
                .iter()
                .any(|j| j.state.finished() && j.state != State::Succeeded),
            "{}",
            diagnostics()
        );
        if jobs.len() == 4 && jobs.iter().all(|j| j.state == State::Succeeded) {
            break;
        }
        assert!(
            Instant::now() < deadline
                && coordinator
                    .0
                    .as_mut()
                    .unwrap()
                    .try_wait()
                    .unwrap()
                    .is_none(),
            "{}",
            diagnostics()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let store = store();
    let invocations = encodes(&fleet);
    for (id, (epoch, count)) in verified {
        let task = store.task(id).unwrap();
        assert_eq!(task.epoch, epoch, "verified task {id} was leased again");
        assert_eq!(
            invocations[&(task.job, task.ordinal)],
            count,
            "verified task {id} was encoded again"
        );
    }
    let events = store.events(0, 10_000).unwrap();
    let jobs = store.jobs(None).unwrap();
    assert_eq!(jobs.len(), 4);
    for job in jobs {
        assert_eq!(job.state, JobState::Published, "{job:?}");
        let published = events
            .iter()
            .filter(|e| e.job == Some(job.id) && e.kind == "job" && e.body["state"] == "published")
            .count();
        assert_eq!(published, 1, "job {} publication count", job.id);
        assert_eq!(
            store.receipt(job.id).unwrap(),
            Some(xdis_pipeline::files::hash_file(&job.spec.output).unwrap())
        );
        assert!(
            store
                .tasks(job.id)
                .unwrap()
                .into_iter()
                .filter(|t| t.kind == TaskKind::Encode)
                .all(|t| t.state == TaskState::Verified)
        );
    }
    assert!(store.intents().unwrap().is_empty());
}

#[test]
fn a_busy_fleet_recovers_from_shuffled_process_crashes() {
    exercise(0x58ef_211e_211b_4c37);
    exercise(0xf143_9871_71db_c445);
}
