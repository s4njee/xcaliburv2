//! The real daemon, with a client on its socket (DMN-1, DMN-2).

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use xb_core::job::Secret;
use xb_format::snapshot::Compression;
use xb_proto::{
    About, Call, Change, Changes, Channel, ChannelKind, Channels, Client, Destination, Ended,
    Error, FailureKind, Folder, Hidden, Immutable, Job, Keep, Line, Matches, Name, On, Plan, Plans,
    Preview, Push, Repository, RestorePreview, Retention, RetentionPreview, Role, Schedule,
    Service, Settings, Size, Snapshot, SourcesPreview, State, Status, Versions, read_line,
};

const PATIENCE: Duration = Duration::from_secs(60);

struct Daemon {
    child: Child,
    root: PathBuf,
}

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxbackupd"));
    command
        .arg("--config")
        .arg(root.join("config"))
        .arg("--socket")
        .arg(root.join("run/daemon.sock"))
        .arg("--state")
        .arg(root.join("state"))
        .env_remove("NOTIFY_SOCKET")
        .env_remove("WATCHDOG_USEC")
        .stdin(Stdio::null());
    command
}

impl Daemon {
    fn start(root: &Path) -> Self {
        Self::with(root, &mut command(root))
    }

    fn with(root: &Path, command: &mut Command) -> Self {
        let daemon = Self {
            child: command.spawn().unwrap(),
            root: root.into(),
        };
        let started = Instant::now();
        while UnixStream::connect(root.join("run/daemon.sock")).is_err() {
            assert!(started.elapsed() < PATIENCE, "the daemon does not listen");
            thread::sleep(Duration::from_millis(10));
        }
        daemon
    }

    fn client(&self) -> Client {
        Client::connect(&self.root.join("run/daemon.sock"), "test").unwrap()
    }

    /// What `systemctl stop` does.
    fn stop(mut self) -> ExitStatus {
        let pid = Pid::from_raw(self.child.id().try_into().unwrap());
        kill(pid, Signal::SIGTERM).unwrap();
        self.child.wait().unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn settings(root: &Path) -> Repository {
    let text = |name| root.join(name).to_str().unwrap().to_owned();
    Repository {
        name: "local".into(),
        url: text("repo"),
        cache_dir: Some(text("cache")),
        ..Repository::default()
    }
}

/// A repository without a password that the daemon calls `local`.
fn repository(root: &Path, client: &mut Client, limit: Option<u64>) {
    xb_core::repository::create(&root.join("repo"), Compression::Auto, None, None).unwrap();
    client
        .call::<Value>(Call::PutRepository(Repository {
            limit_upload: limit,
            ..settings(root)
        }))
        .unwrap();
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend(state.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn start(client: &mut Client, request: Value) -> Result<Job, Error> {
    client.call(Call::Start { request })
}

fn backup(client: &mut Client, source: &Path) -> Job {
    let request = json!({"op": "backup", "repo": "local", "sources": [source]});
    start(client, request).unwrap()
}

fn subscribe(client: &mut Client) -> Vec<Job> {
    client.call(Call::Subscribe).unwrap()
}

fn wait(client: &mut Client, id: u64) -> Job {
    loop {
        if let Push::Job(job) = client.push().unwrap()
            && job.id == id
            && job.state.is_over()
        {
            return *job;
        }
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, Error>) -> FailureKind {
    match result.unwrap_err() {
        Error::Refused(failure) => failure.kind,
        Error::Io(error) => panic!("{error}"),
    }
}

#[test]
fn a_job_goes_on_when_its_client_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a"), noise(1, 30 << 20)).unwrap();
    let daemon = Daemon::start(&root);
    let mode = |path: &str| fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("run"), mode("run/daemon.sock")), (0o700, 0o600));

    let mut first = daemon.client();
    repository(&root, &mut first, Some(20 << 20));
    let mut watcher = daemon.client();
    assert!(subscribe(&mut watcher).is_empty());
    let job = backup(&mut first, &source);
    assert_eq!((job.kind.as_str(), job.state), ("backup", State::Running));
    drop(first);

    let ended = wait(&mut watcher, job.id);
    assert_eq!(ended.state, State::Succeeded, "{ended:?}");
    assert!(ended.snapshot.is_some());
    assert_eq!(ended.progress.read, 30 << 20);
    let jobs: Vec<Job> = watcher.call(Call::Jobs).unwrap();
    assert_eq!(jobs, [ended]);
    let status: Status = watcher.call(Call::Status).unwrap();
    assert_eq!((status.running, status.repositories), (0, 1));
    assert!(daemon.stop().success());
    assert!(!root.join("run/daemon.sock").exists());
}

#[test]
fn a_stop_leaves_a_checkpoint_to_go_on_from() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    fs::create_dir(&source).unwrap();
    for i in 0..4 {
        fs::write(source.join(i.to_string()), noise(i + 1, 150 << 20)).unwrap();
    }
    let daemon = Daemon::start(&root);
    let mut client = daemon.client();
    repository(&root, &mut client, Some(100 << 20));
    subscribe(&mut client);
    let job = backup(&mut client, &source);
    loop {
        if let Push::Job(job) = client.push().unwrap() {
            assert_eq!(job.state, State::Running, "{job:?}");
            if job.progress.uploaded > 0 {
                break;
            }
        }
    }
    assert!(daemon.stop().success());
    let ended = wait(&mut client, job.id);
    assert_eq!(ended.state, State::Cancelled, "{ended:?}");
    let names = fs::read_dir(root.join("repo/snapshots")).unwrap();
    let mut names = names.map(|entry| entry.unwrap().file_name());
    assert!(names.any(|name| name.to_string_lossy().contains(".checkpoint")));

    let daemon = Daemon::start(&root);
    let mut client = daemon.client();
    subscribe(&mut client);
    let job = backup(&mut client, &source);
    let ended = wait(&mut client, job.id);
    assert_eq!(ended.state, State::Succeeded, "{ended:?}");
    assert!(ended.progress.uploaded < 600 << 20, "{ended:?}");
}

#[test]
fn an_upload_that_takes_minutes_does_not_hold_up_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a"), noise(1, 150 << 20)).unwrap();
    let daemon = Daemon::start(&root);
    let mut client = daemon.client();
    repository(&root, &mut client, Some(1 << 20));
    subscribe(&mut client);
    let job = backup(&mut client, &source);
    let mut steps = std::collections::BTreeSet::new();
    loop {
        if let Push::Job(job) = client.push().unwrap() {
            assert_eq!(job.state, State::Running);
            steps.insert(job.progress.read);
            if job.progress.read == 150 << 20 {
                break;
            }
        }
    }
    assert!(steps.len() > 2, "{steps:?}");
    thread::sleep(Duration::from_secs(1));
    let asked = Instant::now();
    client.call::<Value>(Call::Cancel { job: job.id }).unwrap();
    assert_eq!(wait(&mut client, job.id).state, State::Cancelled);
    assert!(asked.elapsed() < Duration::from_secs(5), "{asked:?}");
}

#[test]
fn a_cancelled_job_and_requests_that_make_no_sense() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let daemon = Daemon::start(&root);
    let mut client = daemon.client();
    repository(&root, &mut client, None);
    subscribe(&mut client);
    let slow = json!({"op": "backup", "repo": "local", "sources": [], "options":
        {"input": {"name": "slow", "command": ["sleep", "1000"]}}});
    let job = start(&mut client, slow).unwrap();
    client.call::<Value>(Call::Cancel { job: job.id }).unwrap();
    assert_eq!(wait(&mut client, job.id).state, State::Cancelled);
    let mut cancel = |job| refused(client.call::<Value>(Call::Cancel { job }));
    assert_eq!(cancel(job.id), FailureKind::Invalid);
    assert_eq!(cancel(99), FailureKind::NotFound);
    for request in [
        json!(null),
        json!([]),
        json!({"op": "backup", "sources": ["/"]}),
        json!({"op": "backup", "repo": "local", "sources": ["relative"]}),
        json!({"op": "backup", "repo": "local", "sources": []}),
        json!({"op": "backup", "repo": "local", "sources": [], "options": {"input": {"name": "x"}}}),
        json!({"op": "init", "repo": "local"}),
        json!({"op": "restore", "repo": "local", "snapshot": "latest", "target": "here"}),
    ] {
        let kind = refused(start(&mut client, request.clone()));
        assert_eq!(kind, FailureKind::Invalid, "{request}");
    }
    let elsewhere = json!({"op": "check", "repo": "elsewhere"});
    assert_eq!(
        refused(start(&mut client, elsewhere)),
        FailureKind::NotFound
    );
    let call = Call::Answer {
        job: job.id,
        question: 1,
        answer: json!({"answer": "password", "password": "secret"}),
    };
    assert_eq!(refused(client.call::<Value>(call)), FailureKind::Invalid);
}

#[test]
fn without_a_password_an_encrypted_repository_fails_and_nothing_waits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let password = Secret::new("bench");
    xb_core::repository::create(&root.join("repo"), Compression::Auto, Some(&password), None)
        .unwrap();
    let daemon = Daemon::start(&root);
    let mut client = daemon.client();
    let mut put = |repository| {
        client
            .call::<Value>(Call::PutRepository(repository))
            .unwrap();
        subscribe(&mut client);
        let job = start(&mut client, json!({"op": "check", "repo": "local"})).unwrap();
        wait(&mut client, job.id)
    };
    let ended = put(settings(&root));
    assert_eq!(ended.state, State::Failed);
    assert!(ended.error.unwrap().contains("password"));

    let ended = put(Repository {
        password_command: Some(
            "echo secret; echo 'Code: 403' >&2; echo ' denied' >&2; exit 2".into(),
        ),
        ..settings(&root)
    });
    let error = ended.error.unwrap();
    assert!(
        error.ends_with("exit status: 2: Code: 403 denied"),
        "{error}"
    );

    let file = root.join("password");
    fs::write(&file, "bench\n").unwrap();
    let ended = put(Repository {
        password_file: Some(file.to_str().unwrap().into()),
        ..settings(&root)
    });
    assert_eq!(ended.state, State::Succeeded, "{ended:?}");
}

#[test]
fn lines_that_are_no_messages() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let socket = dir.path().join("run/daemon.sock");
    let talk = |text: &[u8]| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        let _ = stream.write_all(text);
        let mut kinds = Vec::new();
        // The last call always gets an answer, and only then the end comes.
        let lines = text.iter().filter(|&&byte| byte == b'\n').count();
        for _ in 0..lines {
            let Ok(Some(Ok(Line::Reply(reply)))) = read_line::<Line>(&mut input) else {
                break;
            };
            kinds.push(reply.error.map(|error| error.kind));
        }
        kinds
    };
    let hello = r#"{"id":1,"call":"hello","with":{"version":1,"client":"x"}}"#;
    let old = r#"{"id":1,"call":"hello","with":{"version":9,"client":"x"}}"#;
    let status = r#"{"id":2,"call":"status"}"#;
    let invalid = Some(FailureKind::Invalid);
    assert_eq!(talk(b"\xff\n"), []);
    assert_eq!(talk(format!("{status}\n").as_bytes()), [invalid]);
    assert_eq!(
        talk(format!("{old}\n").as_bytes()),
        [Some(FailureKind::Version)]
    );
    let mixed = format!("{hello}\nnonsense\n{{\"id\":3,\"call\":\"fly\"}}\n{status}\n");
    assert_eq!(talk(mixed.as_bytes()), [None, invalid, invalid, None]);
    let mut long = format!("{hello}\n").into_bytes();
    long.resize(3 << 20, b'x');
    assert_eq!(talk(&long), [None]);
    daemon.client();
}

#[test]
fn one_daemon_for_each_socket_and_a_dead_one_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut daemon = Daemon::start(dir.path());
    let second = command(dir.path()).output().unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("another daemon"));
    daemon.client();
    daemon.child.kill().unwrap();
    daemon.child.wait().unwrap();
    assert!(dir.path().join("run/daemon.sock").exists());
    Daemon::start(dir.path()).client();
}

#[test]
fn a_folder_that_others_can_change_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    fs::create_dir(&run).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o777)).unwrap();
    // A program that a service of systemd starts, such as a terminal, passes this on. The
    // output does not go to the journal then.
    let out = command(dir.path())
        .env("JOURNAL_STREAM", "8:1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("others can change"));
}

#[test]
fn systemd_hears_that_it_is_ready_alive_and_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notify");
    let socket = UnixDatagram::bind(&path).unwrap();
    socket.set_read_timeout(Some(PATIENCE)).unwrap();
    let daemon = Daemon::with(
        dir.path(),
        command(dir.path())
            .env("NOTIFY_SOCKET", &path)
            .env("WATCHDOG_USEC", "300000"),
    );
    let next = || {
        let mut buffer = [0; 200];
        let len = socket.recv(&mut buffer).unwrap();
        String::from_utf8(buffer[..len].to_vec()).unwrap()
    };
    assert_eq!(next(), "READY=1");
    let started = Instant::now();
    for _ in 0..3 {
        assert!(next().starts_with("WATCHDOG=1"));
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(daemon.stop().success());
    while !next().starts_with("STOPPING=1") {}
}

/// Two files, and a plan for them that runs when asked.
fn plan(root: &Path, client: &mut Client, change: impl FnOnce(&mut Plan)) -> PathBuf {
    let source = root.join("source");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("a"), "one").unwrap();
    let mut plan = Plan {
        name: "home".into(),
        sources: vec![source.to_str().unwrap().into()],
        destinations: vec![Destination {
            repository: "local".into(),
            role: Role::Primary,
            enabled: true,
        }],
        ..Plan::default()
    };
    change(&mut plan);
    client.call::<Value>(Call::PutPlan(Box::new(plan))).unwrap();
    source
}

fn plans(client: &mut Client) -> Plans {
    client.call(Call::Plans).unwrap()
}

fn history(client: &mut Client, limit: usize) -> Vec<Job> {
    client
        .call(Call::History {
            plan: Some("home".into()),
            before: None,
            limit,
        })
        .unwrap()
}

/// Until `count` jobs of the plan ended.
fn wait_for(client: &mut Client, count: usize) -> Vec<Job> {
    let started = Instant::now();
    loop {
        let jobs = history(client, 500);
        if jobs.len() >= count {
            return jobs;
        }
        assert!(started.elapsed() < PATIENCE, "{jobs:?}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_plan_backs_up_and_keeps_what_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    let source = plan(dir.path(), &mut client, |plan| {
        plan.exclude.patterns = vec!["*.tmp".into()];
        plan.retention = Some(Retention {
            last: Some(Keep::Count(2)),
            prune: true,
            ..Retention::default()
        });
    });
    // Another snapshot of the same files, which is no business of the plan.
    subscribe(&mut client);
    let job = backup(&mut client, &source);
    assert_eq!(wait(&mut client, job.id).state, State::Succeeded);
    for round in 1..=3 {
        fs::write(source.join("a"), format!("round {round}")).unwrap();
        let jobs: Vec<Job> = client
            .call(Call::RunPlan {
                name: "home".into(),
            })
            .unwrap();
        assert_eq!(jobs[0].plan.as_deref(), Some("home"));
        assert!(!jobs[0].scheduled);
        let jobs = wait_for(&mut client, round * 2);
        assert_eq!(jobs[0].kind, "retain");
        assert_eq!(jobs[1].kind, "backup");
        assert!(
            jobs.iter().all(|job| job.state == State::Succeeded),
            "{jobs:?}"
        );
    }
    let repo = xb_core::repository::open(&dir.path().join("repo"), Default::default(), &mut |_| {
        Ok(None)
    })
    .unwrap();
    let mut left = xb_core::snapshots::list(&repo, None).unwrap();
    left.retain(|snapshot| snapshot.tags == ["plan:home"]);
    assert_eq!(left.len(), 2);
    assert_eq!(xb_core::snapshots::list(&repo, None).unwrap().len(), 3);
    let status = &plans(&mut client).plans[0];
    assert!(status.last_success.contains_key("local"));
    assert_eq!(status.next, None);

    // Another daemon knows what this one did.
    assert!(daemon.stop().success());
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    assert_eq!(history(&mut client, 500).len(), 6);
    let jobs: Vec<Job> = client.call(Call::Jobs).unwrap();
    assert_eq!(jobs.len(), 7);
    let job = backup(&mut client, &source);
    assert_eq!(job.id, 8);
}

#[test]
fn a_run_that_was_due_when_the_daemon_was_off() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    plan(dir.path(), &mut client, |plan| {
        plan.schedule = Some(Schedule {
            every: Some("1d".into()),
            ..Schedule::default()
        });
    });
    let started = Instant::now();
    while plans(&mut client).plans[0].next.is_none() {
        assert!(started.elapsed() < PATIENCE);
        thread::sleep(Duration::from_millis(20));
    }
    assert!(daemon.stop().success());
    // Two days pass.
    let file = dir.path().join("state/plans.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let last: jiff::Timestamp = state["home"]["last"].as_str().unwrap().parse().unwrap();
    let last = last - Duration::from_secs(2 * 86_400);
    state["home"]["last"] = last.to_string().into();
    fs::write(&file, state.to_string()).unwrap();

    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    let jobs = wait_for(&mut client, 1);
    assert_eq!(jobs[0].state, State::Succeeded);
    assert!(jobs[0].scheduled);
    let next = plans(&mut client).plans[0].next.clone().unwrap();
    assert!(next.parse::<jiff::Timestamp>().unwrap() > jiff::Timestamp::now());
}

#[test]
fn two_plans_never_prune_while_the_other_backs_up() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    subscribe(&mut client);
    let mut watcher = daemon.client();
    let retention = Some(Retention {
        last: Some(Keep::Count(1)),
        prune: true,
        ..Retention::default()
    });
    for name in ["home", "work"] {
        plan(dir.path(), &mut watcher, |plan| {
            plan.name = name.into();
            plan.retention = retention.clone();
        });
    }
    for _ in 0..5 {
        for name in ["home", "work"] {
            let name = name.into();
            watcher.call::<Vec<Job>>(Call::RunPlan { name }).unwrap();
        }
    }
    let (mut running, mut ended) = (std::collections::BTreeSet::new(), 0);
    while ended < 20 {
        let Push::Job(job) = client.push().unwrap() else {
            continue;
        };
        if job.state == State::Running {
            running.insert(job.id);
            assert_eq!(running.len(), 1, "{running:?}");
        } else if job.state.is_over() {
            assert_eq!(job.state, State::Succeeded, "{job:?}");
            running.remove(&job.id);
            ended += 1;
        }
    }
}

#[test]
fn plans_with_mistakes() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    plan(dir.path(), &mut client, |_| {});
    let mut plan = plans(&mut client).plans[0].plan.clone();
    plan.schedule = Some(Schedule {
        cron: Some("0 2 * * *".into()),
        ..Schedule::default()
    });
    let call = Call::PreviewPlan(Box::new(plan.clone()));
    let preview: Preview = client.call(call).unwrap();
    assert_eq!(preview.next.len(), 5);
    plan.schedule = Some(Schedule::default());
    let call = Call::PreviewPlan(Box::new(plan));
    assert_eq!(refused(client.call::<Preview>(call)), FailureKind::Invalid);

    let name = || "local".to_owned();
    let remove = Call::RemoveRepository { name: name() };
    assert_eq!(refused(client.call::<Value>(remove)), FailureKind::Invalid);
    fs::write(dir.path().join("config/plans/bad.toml"), "sources = 3").unwrap();
    let all = plans(&mut client);
    assert_eq!((all.plans.len(), all.broken.len()), (1, 1));
    let run = Call::RunPlan { name: name() };
    assert_eq!(refused(client.call::<Value>(run)), FailureKind::NotFound);
    for name in ["home", "bad"] {
        let name = name.into();
        client.call::<Value>(Call::RemovePlan { name }).unwrap();
    }
    assert_eq!(plans(&mut client), Plans::default());
}

/// The events that a webhook gets.
fn webhook() -> (String, std::sync::mpsc::Receiver<Value>) {
    use std::io::{BufRead, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    let (sender, events) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut input = BufReader::new(stream.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while line != "\r\n" {
                line.clear();
                input.read_line(&mut line).unwrap();
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            input.read_exact(&mut body).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
            let _ = sender.send(serde_json::from_slice(&body).unwrap());
        }
    });
    (url, events)
}

#[test]
fn people_hear_of_backups_and_of_their_absence() {
    let dir = tempfile::tempdir().unwrap();
    let (url, events) = webhook();
    let event = || {
        let event = events.recv_timeout(PATIENCE).unwrap();
        assert_eq!(event["plan"], "home");
        event["event"].as_str().unwrap().to_owned()
    };
    fs::create_dir(dir.path().join("config")).unwrap();
    let on = "[\"start\", \"success\", \"overdue\"]";
    let text =
        format!("[[channel]]\nname = \"it\"\nkind = \"webhook\"\nurl = \"{url}\"\non = {on}");
    fs::write(dir.path().join("config/notify.toml"), text).unwrap();

    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    plan(dir.path(), &mut client, |plan| plan.rpo = Some("1d".into()));
    let name = "home".into();
    client.call::<Value>(Call::RunPlan { name }).unwrap();
    let mut both = [event(), event()];
    both.sort();
    assert_eq!(both, ["start", "success"]);
    let name = "other".into();
    let test = Call::TestChannel { name };
    assert_eq!(refused(client.call::<Value>(test)), FailureKind::NotFound);
    assert!(daemon.stop().success());

    // Two days pass without a daemon.
    let file = dir.path().join("state/plans.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let old = jiff::Timestamp::now() - Duration::from_secs(2 * 86_400);
    state["home"]["success"]["local"] = old.to_string().into();
    fs::write(&file, state.to_string()).unwrap();
    let daemon = Daemon::start(dir.path());
    assert_eq!(event(), "overdue");
    assert_eq!(plans(&mut daemon.client()).plans[0].overdue, ["local"]);
}

#[test]
fn people_hear_of_a_repository_that_cannot_be_restored() {
    let dir = tempfile::tempdir().unwrap();
    let (url, events) = webhook();
    fs::create_dir(dir.path().join("config")).unwrap();
    let text = format!("[[channel]]\nname = \"it\"\nkind = \"webhook\"\nurl = \"{url}\"");
    fs::write(dir.path().join("config/notify.toml"), text).unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    let scratch = dir.path().join("scratch");
    fs::create_dir(&scratch).unwrap();
    plan(dir.path(), &mut client, |plan| {
        plan.drill = Some(xb_proto::Drill {
            every: Some("7d".into()),
            scratch: Some(scratch.to_str().unwrap().into()),
            ..xb_proto::Drill::default()
        });
    });
    let name = || "home".to_owned();
    let call = Call::RunPlan { name: name() };
    client.call::<Value>(call).unwrap();
    let saved = wait_for(&mut client, 1).remove(0);
    let call = Call::DrillPlan { name: name() };
    client.call::<Value>(call.clone()).unwrap();
    let jobs = wait_for(&mut client, 2);
    assert_eq!((&*jobs[0].kind, jobs[0].state), ("drill", State::Succeeded));
    assert_eq!(jobs[0].snapshot, saved.snapshot);
    assert_eq!(jobs[0].drill.as_ref().unwrap().files, 1);

    let mut parts = walk(&dir.path().join("repo/parts"));
    parts.retain(|path| !path.to_str().unwrap().contains(".idx"));
    assert_eq!(parts.len(), 1);
    fs::remove_file(&parts[0]).unwrap();
    // Eight days later the time for one has come, and nobody asks.
    assert!(daemon.stop().success());
    let file = dir.path().join("state/plans.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let old = jiff::Timestamp::now() - Duration::from_secs(8 * 86_400);
    state["home"]["seen"] = old.to_string().into();
    fs::write(&file, state.to_string()).unwrap();
    let daemon = Daemon::start(dir.path());
    let event = events.recv_timeout(PATIENCE).unwrap();
    assert_eq!(event["event"], "failure", "{event}");
    assert_eq!(event["job"]["kind"], "drill");
    let jobs = wait_for(&mut daemon.client(), 3);
    assert!(
        jobs[0].scheduled && jobs[0].state == State::Failed,
        "{jobs:?}"
    );
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
}

fn metrics(address: &str) -> String {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    write!(stream, "GET /metrics HTTP/1.1\r\nHost: {address}\r\n\r\n").unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).unwrap();
    text.split_once("\r\n\r\n").unwrap().1.to_owned()
}

#[test]
fn prometheus_and_the_dashboard_get_what_they_ask_for() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("config")).unwrap();
    // A port that was free a moment ago.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = free.local_addr().unwrap().to_string();
    drop(free);
    let (collector, traces) = webhook();
    let text = format!("metrics = \"{address}\"\ntraces = \"{collector}\"\nlog = \"json\"");
    fs::write(dir.path().join("config/daemon.toml"), text).unwrap();
    let log = dir.path().join("log");
    let mut command = command(dir.path());
    command.stderr(fs::File::create(&log).unwrap());
    // Where nobody is signed in, the computer cannot be kept awake.
    let tools = dir.path().join("tools");
    fs::create_dir(&tools).unwrap();
    for name in ["systemd-inhibit", "caffeinate"] {
        let tool = tools.join(name);
        fs::write(&tool, "#!/bin/sh\necho 'Failed to inhibit' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var("PATH").unwrap();
    command.env("PATH", format!("{}:{path}", tools.display()));
    let daemon = Daemon::with(dir.path(), &mut command);
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    plan(dir.path(), &mut client, |plan| {
        plan.rpo = Some("1d".into());
        plan.schedule = Some(Schedule {
            every: Some("1d".into()),
            ..Schedule::default()
        });
    });
    let name = "home".into();
    client.call::<Value>(Call::RunPlan { name }).unwrap();
    wait_for(&mut client, 1);
    let trace = traces.recv_timeout(PATIENCE).unwrap();
    let spans = &trace["resourceSpans"][0]["scopeSpans"][0]["spans"];
    assert_eq!(spans[0]["name"], "backup");
    assert!(spans.as_array().unwrap().len() > 1, "{spans}");

    let page = metrics(&address);
    let good = "xxbackup_last_job_ok{plan=\"home\",repository=\"local\",kind=\"backup\"} 1\n";
    assert!(page.contains(good), "{page}");
    assert!(page.contains("xxbackup_plan_rpo_seconds{plan=\"home\"} 86400\n"));

    let dashboard = include_str!("../../../docs/grafana-dashboard.json");
    let dashboard: Value = serde_json::from_str(dashboard).unwrap();
    let mut asked = 0;
    for panel in dashboard["panels"].as_array().unwrap() {
        for target in panel["targets"].as_array().unwrap() {
            let expression = target["expr"].as_str().unwrap();
            for name in expression.split(|c: char| !c.is_alphanumeric() && c != '_') {
                if name.starts_with("xxbackup_") {
                    asked += 1;
                    assert!(page.contains(&format!("# TYPE {name} ")), "{name}");
                }
            }
        }
    }
    assert!(asked > 10);

    // Each line about a job says which.
    let said = || fs::read_to_string(&log).unwrap();
    let started = Instant::now();
    while !said().contains("may sleep during jobs: Failed to inhibit") {
        assert!(started.elapsed() < PATIENCE, "{}", said());
        thread::sleep(Duration::from_millis(10));
    }
    let log = said();
    let lines: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).expect(line))
        .collect();
    let ended = lines.iter().find(|it| it["state"] == "succeeded").unwrap();
    assert_eq!(ended["plan"], "home");
    assert_eq!(ended["repository"], "local");
}

#[test]
fn a_plan_can_be_tried_before_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    let mut saved = None;
    plan(dir.path(), &mut client, |plan| saved = Some(plan.clone()));
    for _ in 0..2 {
        let name = "home".into();
        for job in client.call::<Vec<Job>>(Call::RunPlan { name }).unwrap() {
            while !matches!(
                client.call::<Vec<Job>>(Call::Jobs).unwrap().iter().find(|it| it.id == job.id),
                Some(job) if job.state == State::Succeeded
            ) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
    let sizes: BTreeMap<String, Size> = loop {
        let sizes: BTreeMap<_, _> = client.call(Call::Sizes).unwrap();
        if !sizes.is_empty() {
            break sizes;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let size = &sizes["local"];
    assert!(size.stored_bytes > 0 && !size.growth.is_empty(), "{size:?}");

    let mut plan = saved.unwrap();
    let source = Path::new(&plan.sources[0]).to_owned();
    fs::write(source.join("junk.tmp"), [0; 77]).unwrap();
    plan.exclude.patterns = vec!["*.tmp".into()];
    let call = Call::PreviewSources(Box::new(plan.clone()));
    let preview: SourcesPreview = client.call(call).unwrap();
    assert!(preview.complete && preview.files > 0);
    let [rule] = preview.excluded.as_slice() else {
        panic!("{preview:?}");
    };
    assert_eq!(
        (rule.rule.as_str(), rule.files, rule.bytes),
        ("*.tmp", 1, 77)
    );

    plan.retention = Some(Retention {
        last: Some(Keep::Count(1)),
        ..Retention::default()
    });
    let preview: RetentionPreview = client
        .call(Call::PreviewRetention {
            plan: Box::new(plan.clone()),
            repository: "local".into(),
        })
        .unwrap();
    assert_eq!((preview.total, preview.kept.len()), (2, 1));
    assert!(!preview.kept[0].reasons.is_empty());

    let text: String = client.call(Call::PlanText(Box::new(plan))).unwrap();
    assert!(text.contains("last = 1"), "{text}");
    // Nothing of this was saved.
    assert!(plans(&mut client).plans[0].plan.retention.is_none());
}

#[test]
fn a_plan_file_with_a_mistake_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    let mut saved = None;
    plan(dir.path(), &mut client, |plan| saved = Some(plan.clone()));
    let mut files = walk(dir.path());
    files.retain(|path| path.ends_with("plans/home.toml"));
    let text = fs::read_to_string(&files[0]).unwrap() + "scheduel = 1\n";
    fs::write(&files[0], &text).unwrap();
    let call = Call::PutPlan(Box::new(saved.unwrap()));
    assert!(client.call::<Value>(call).is_err());
    assert_eq!(fs::read_to_string(&files[0]).unwrap(), text);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// GUI-5: what the snapshot browser of the app asks.
#[test]
fn snapshots_are_browsed() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    repository(dir.path(), &mut client, None);
    subscribe(&mut client);
    let source = dir.path().join("source");
    fs::create_dir_all(source.join("deep/er")).unwrap();
    let write = |name: &str, text: &str| fs::write(source.join(name), text).unwrap();
    write("stays", "1");
    write("goes", "1");
    write("deep/er/changes", "1");
    let job = backup(&mut client, &source);
    assert_eq!(wait(&mut client, job.id).state, State::Succeeded);
    // Snapshots have the time in seconds.
    thread::sleep(Duration::from_millis(1100));
    fs::remove_file(source.join("goes")).unwrap();
    write("comes", "2");
    write("deep/er/changes", "22");
    let job = backup(&mut client, &source);
    assert_eq!(wait(&mut client, job.id).state, State::Succeeded);

    let named = || "local".to_owned();
    let list = |client: &mut Client| -> Vec<Snapshot> {
        let repository = named();
        client.call(Call::Snapshots { repository }).unwrap()
    };
    let snapshots = list(&mut client);
    assert_eq!(snapshots.len(), 2);
    let (new, old) = (&snapshots[0], &snapshots[1]);
    assert_eq!(new.previous.as_ref(), Some(&old.id));
    assert_eq!((&old.previous, new.files), (&None, 3));

    let folder = Name(source.as_os_str().as_encoded_bytes().to_vec());
    let page: Folder = client
        .call(Call::Folder {
            repository: named(),
            snapshot: old.id.clone(),
            path: folder.clone(),
            after: None,
        })
        .unwrap();
    let names: Vec<_> = page.entries.iter().map(|it| it.name.text()).collect();
    assert_eq!(
        (names, page.more),
        (vec!["deep".into(), "goes".into(), "stays".into()], false)
    );

    let mut changes = |deep| -> Vec<(String, Change)> {
        let call = Call::Changes {
            repository: named(),
            snapshot: new.id.clone(),
            path: folder.clone(),
            deep,
        };
        let changes: Changes = client.call(call).unwrap();
        let entries = changes.entries.iter();
        let all = entries.map(|it| (it.name.last().text().into(), it.change.unwrap()));
        all.filter(|(_, change)| *change != Change::Metadata)
            .collect()
    };
    let of = |name: &str, change| (name.to_owned(), change);
    let (added, removed) = (of("comes", Change::Added), of("goes", Change::Removed));
    let below = of("deep", Change::Modified);
    assert_eq!(changes(false), [added.clone(), below, removed.clone()]);
    let below = of("changes", Change::Modified);
    assert_eq!(changes(true), [added, below, removed]);

    let mut versions = |name: &str| -> Versions {
        let call = Call::Versions {
            repository: named(),
            snapshot: new.id.clone(),
            path: folder.join(&name.into()),
        };
        client.call(call).unwrap()
    };
    let all = versions("deep/er/changes");
    assert_eq!((all.snapshots, all.unread), (2, 0));
    let sizes: Vec<_> = all
        .versions
        .iter()
        .map(|it| (it.entry.size, it.count))
        .collect();
    assert_eq!(sizes, [(2, 1), (1, 1)]);
    let same = versions("stays").versions;
    assert_eq!((same.len(), same[0].count), (1, 2));
    assert_eq!((&same[0].since, &same[0].until), (&old.time, &new.time));

    let mut search = |text: &str| -> Matches {
        let (repository, text) = (named(), text.to_owned());
        client.call(Call::Search { repository, text }).unwrap()
    };
    let found = search("er/CHANG");
    assert_eq!((found.snapshots, found.unread, found.more), (2, 0, false));
    let [hit] = found.matches.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(hit.entry.name, folder.join(&"deep/er/changes".into()));
    assert_eq!((hit.entry.size, hit.versions, hit.snapshots), (2, 2, 2));
    assert_eq!((&hit.snapshot, &found.within[0]), (&new.id, new));
    let same = search(same[0].entry.b3.as_ref().unwrap()).matches;
    // Two that stayed or went, and the old version of the one that changed.
    assert_eq!(same.len(), 3);
    assert_eq!(search(" ").matches, []);

    // Restore one of them to where it was, and another to an archive.
    write("deep/er/changes", "333");
    write("comes", "333");
    let request = |target: &Path, more: serde_json::Value| {
        let mut request = serde_json::json!({
            "op": "restore", "repo": "local", "snapshot": new.id, "target": target,
            "options": {"path": source, "only": [source.join("deep")], "overwrite": "if-changed"},
        });
        for (key, value) in more.as_object().unwrap() {
            request[key] = value.clone();
        }
        request
    };
    let mut preview = |request| client.call::<RestorePreview>(Call::PreviewRestore { request });
    let found = preview(request(&source, serde_json::json!({}))).unwrap();
    let counts = (found.create, found.replace, found.keep, found.delete);
    assert_eq!((counts, found.bytes, found.parts), ((0, 1, 0, 0), 2, 1));
    assert!(found.free.is_some_and(|free| free > 0));
    let archive = dir.path().join("deep.tar");
    let dump = || serde_json::json!({"op": "dump", "archive": "tar"});
    let found = preview(request(&archive, dump())).unwrap();
    assert_eq!((found.create, found.replace), (1, 0));
    assert!(preview(request(&source, dump())).is_err());
    assert!(!archive.exists());

    let mut start = |request| {
        let job: Job = client.call(Call::Start { request }).unwrap();
        let job = wait(&mut client, job.id);
        assert_eq!(job.state, State::Succeeded, "{job:?}");
    };
    start(request(&source, serde_json::json!({})));
    start(request(&archive, dump()));
    let read = |name: &str| fs::read_to_string(source.join(name)).unwrap();
    assert_eq!(
        (read("deep/er/changes"), read("comes")),
        ("22".into(), "333".into())
    );
    assert!(archive.metadata().unwrap().len() > 1024);

    // A new snapshot is seen without opening the repository again.
    let job = backup(&mut client, &source);
    assert_eq!(wait(&mut client, job.id).state, State::Succeeded);
    assert_eq!(list(&mut client).len(), 3);
}

/// Make a repository as the app does, and go through its keys. With
/// XXB_TEST_CREATE it is there, with objects that nobody can delete for a day.
fn made_and_managed(url: &str, immutable: Option<Immutable>, dir: &Path) {
    let daemon = Daemon::start(dir);
    let mut client = daemon.client();
    subscribe(&mut client);
    let named = || "made".to_owned();
    let repository = Repository {
        name: named(),
        url: url.into(),
        cache_dir: Some(dir.join("cache").to_string_lossy().into_owned()),
        ..Repository::default()
    };
    let hidden = |text: &str| Some(Hidden::new(text.into()));
    let probe = Call::ProbeRepository(repository.clone());
    assert!(!client.call::<bool>(probe.clone()).unwrap());
    let create = |name: &str, password: &str, existing: bool| Call::CreateRepository {
        repository: Repository {
            name: name.into(),
            ..repository.clone()
        },
        password: hidden(password),
        immutable: immutable.clone().filter(|_| !existing),
        existing,
    };
    client
        .call::<Value>(create("made", "correct horse", false))
        .unwrap();
    assert!(client.call::<bool>(probe).unwrap());
    // Neither a second one in the same place nor a wrong password leaves a file.
    let file = |name: &str| dir.join("config/passwords").join(name);
    for (password, existing) in [("other", false), ("wrong", true)] {
        client
            .call::<Value>(create("again", password, existing))
            .unwrap_err();
        assert!(!file("again").exists());
    }
    client
        .call::<Value>(create("again", "correct horse", true))
        .unwrap();
    let mode = file("made").metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let about = |client: &mut Client| -> About {
        let repository = named();
        client.call(Call::AboutRepository { repository }).unwrap()
    };
    let first = about(&mut client);
    assert_eq!((first.encrypted, first.keys.len()), (true, 1));
    assert_eq!(first.immutable, immutable);
    let kit: Hidden = client
        .call(Call::RecoveryKit {
            repository: named(),
        })
        .unwrap();
    assert!(kit.expose().contains("AGE-SECRET-KEY-"));
    let second: String = client
        .call(Call::AddKey {
            repository: named(),
            password: hidden("battery staple"),
            recipient: None,
        })
        .unwrap();
    assert_eq!(about(&mut client).keys.len(), 2);
    let mut remove = |key: &str| {
        let (repository, key) = (named(), key.to_owned());
        client.call::<Value>(Call::RemoveKey { repository, key })
    };
    // The daemon keeps its own way in.
    assert!(format!("{:?}", remove(&first.keys[0].id)).contains("itself"));
    // Objects that are locked stay. The server hides them, or refuses.
    if immutable.is_none() {
        remove(&second).unwrap();
        assert_eq!(about(&mut client).keys.len(), 1);
    }
    let ended: Vec<Ended> = client
        .call(Call::Unlock {
            repository: named(),
        })
        .unwrap();
    assert!(ended.is_empty());

    fs::create_dir(dir.join("source")).unwrap();
    fs::write(dir.join("source/file"), "content").unwrap();
    let request = serde_json::json!({
        "op": "backup", "repo": "made", "sources": [dir.join("source")],
    });
    let job = start(&mut client, request).unwrap();
    assert_eq!(wait(&mut client, job.id).state, State::Succeeded);
}

#[test]
fn a_repository_is_made_and_its_keys_change() {
    let dir = tempfile::tempdir().unwrap();
    let url = dir.path().join("made");
    made_and_managed(url.to_str().unwrap(), None, dir.path());
}

#[test]
#[ignore = "needs a server, see scripts/test-s3.sh"]
fn a_repository_with_locked_objects_is_made_in_s3() {
    let dir = tempfile::tempdir().unwrap();
    let url = std::env::var("XXB_TEST_CREATE").unwrap();
    let lock = Immutable {
        mode: "governance".into(),
        days: 1,
    };
    made_and_managed(&url, Some(lock), dir.path());
}

#[test]
fn settings_and_channels_are_changed() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    fs::create_dir(&config).unwrap();
    let file = config.join("daemon.toml");
    fs::write(&file, "# for two disks\nconcurrent-jobs = 2 # not more\n").unwrap();
    let daemon = Daemon::start(dir.path());
    let mut client = daemon.client();
    let service: Service = client.call(Call::Settings).unwrap();
    assert_eq!(service.settings, Settings::default());
    assert_eq!((service.restart, service.format), (false, 1));

    let settings = Settings {
        concurrent_jobs: 3,
        ..Settings::default()
    };
    let service: Service = client.call(Call::PutSettings(settings.clone())).unwrap();
    assert!(!service.restart);
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text, "# for two disks\nconcurrent-jobs = 3 # not more\n");
    // This one only counts from the next start.
    let metrics = Some("127.0.0.1:9187".into());
    let settings = Settings {
        metrics,
        ..settings
    };
    let service: Service = client.call(Call::PutSettings(settings.clone())).unwrap();
    assert!(service.restart);
    let wrong = Settings {
        metrics: Some("everywhere".into()),
        ..settings
    };
    let error = client.call::<Value>(Call::PutSettings(wrong)).unwrap_err();
    assert!(error.to_string().contains("127.0.0.1:9187"), "{error}");

    let phone = Channel {
        name: "phone".into(),
        kind: ChannelKind::Ntfy,
        url: Some(Hidden::new("https://ntfy.example/secret".into())),
        on: vec![On::Failure],
        ..Channel::default()
    };
    let put = |channel: &Channel| Call::PutChannel(Box::new(channel.clone()));
    client.call::<Value>(put(&phone)).unwrap();
    let channels: Channels = client.call(Call::Channels).unwrap();
    assert_eq!(channels.all, std::slice::from_ref(&phone));
    let path = config.join("notify.toml");
    let mode = path.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let wrong = Channel {
        url: Some(Hidden::new("ftp://secret".into())),
        ..phone.clone()
    };
    let error = client.call::<Value>(put(&wrong)).unwrap_err();
    assert!(!error.to_string().contains("secret"), "{error}");
    let name = phone.name;
    client.call::<Value>(Call::RemoveChannel { name }).unwrap();
    let channels: Channels = client.call(Call::Channels).unwrap();
    assert!(channels.all.is_empty());
}
