//! The connection to the backup service, and what is known of it (GUI-1).
//!
//! A thread listens, and connects again when the service comes back. Each
//! request has a thread and a connection of its own, because polkit can ask
//! the user for a password before the answer comes.

use async_channel::{Receiver, Sender, bounded};
use gpui::{App, AppContext, Context, Entity, EventEmitter, Task};
use jiff::Timestamp;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use xb_proto::{Call, Client, Error, Job, Level, Plans, Push, Repository, Size, State, Welcome};

const NAME: &str = concat!("xxbackup-desktop ", env!("CARGO_PKG_VERSION"));
/// Between two tries to connect.
const RETRY: Duration = Duration::from_secs(1);
/// What the scheduler decides comes without a message.
const REFRESH: Duration = Duration::from_secs(10);
/// At 60 frames each second, no more than one update for each.
const FRAME: Duration = Duration::from_millis(16);
const LOG: usize = 500;
/// The daemon gives no more at once.
pub const HISTORY: usize = 500;
/// Between two samples of the rates.
const SECOND: Duration = Duration::from_secs(1);
/// Five minutes of rates.
const SAMPLES: usize = 300;

/// Which service to look for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    /// That of the user, or else that of the computer.
    #[default]
    Any,
    User,
    System,
}

impl Scope {
    fn sockets(self) -> Vec<PathBuf> {
        let both = [(false, Self::System), (true, Self::User)];
        both.into_iter()
            .filter(|(_, other)| self != *other)
            .filter_map(|(system, _)| xb_proto::socket(system))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Offline(String),
    Online(Welcome),
}

pub enum Event {
    Online(PathBuf, Welcome, Vec<Job>),
    Offline(String),
    Push(Push),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub time: Timestamp,
    pub level: Level,
    pub message: String,
}

/// How fast a job uploads, one sample each second.
#[derive(Debug, Default)]
pub struct Rate {
    last: Option<(Instant, u64)>,
    samples: VecDeque<f32>,
}

impl Rate {
    fn add(&mut self, now: Instant, bytes: u64) {
        let Some((then, before)) = self.last else {
            self.last = Some((now, bytes));
            return;
        };
        let time = now.duration_since(then);
        if time < SECOND {
            return;
        }
        let rate = bytes.saturating_sub(before) as f32 / time.as_secs_f32();
        // A pause has samples too.
        for _ in 0..(time.as_secs() as usize).min(SAMPLES) {
            self.samples.push_back(rate);
        }
        let excess = self.samples.len().saturating_sub(SAMPLES);
        self.samples.drain(..excess);
        self.last = Some((now, bytes));
    }

    pub fn samples(&self) -> Vec<f32> {
        self.samples.iter().copied().collect()
    }

    /// Bytes per second, over the last few seconds.
    pub fn now(&self) -> f32 {
        let last = self.samples.iter().rev().take(5);
        let count = last.len().max(1);
        last.sum::<f32>() / count as f32
    }
}

/// All that the views show.
pub struct Model {
    pub connection: Connection,
    pub plans: Plans,
    pub repositories: Vec<Repository>,
    pub sizes: BTreeMap<String, Size>,
    /// Those that wait or run, and the last that ended.
    pub jobs: BTreeMap<u64, Job>,
    /// Jobs that ended, the newest first.
    pub history: Vec<Job>,
    pub logs: HashMap<u64, VecDeque<LogLine>>,
    pub rates: HashMap<u64, Rate>,
    /// Those that were told to stop and have not yet.
    pub cancelling: HashSet<u64>,
    /// The last request that failed.
    pub problem: Option<String>,
    socket: Option<PathBuf>,
    scope: Scope,
    refreshing: bool,
    /// Something changed since the service was asked, so its answers can be old.
    stale: bool,
    /// The service has said what plans and repositories there are.
    pub known: bool,
    _tasks: Vec<Task<()>>,
}

/// A job was started by hand, and its view can open.
pub struct Started(pub u64);

impl EventEmitter<Started> for Model {}

impl Model {
    /// Without a connection.
    pub fn empty() -> Self {
        Self {
            connection: Connection::Connecting,
            plans: Plans::default(),
            repositories: Vec::new(),
            sizes: BTreeMap::new(),
            jobs: BTreeMap::new(),
            history: Vec::new(),
            logs: HashMap::new(),
            rates: HashMap::new(),
            cancelling: HashSet::new(),
            problem: None,
            socket: None,
            scope: Scope::Any,
            refreshing: false,
            stale: false,
            known: false,
            _tasks: Vec::new(),
        }
    }

    pub fn connect(scope: Scope, cx: &mut App) -> Entity<Self> {
        Self::listen(scope, scope.sockets(), cx)
    }

    fn listen(scope: Scope, sockets: Vec<PathBuf>, cx: &mut App) -> Entity<Self> {
        let (sender, events) = bounded(1024);
        thread::spawn(move || listen(&sockets, &sender));
        cx.new(|cx| {
            let mut model = Self::empty();
            model.scope = scope;
            model._tasks = vec![follow(events, cx), refresh_often(cx), sample_often(cx)];
            model
        })
    }

    pub fn is_online(&self) -> bool {
        matches!(self.connection, Connection::Online(_))
    }

    pub fn is_system(&self) -> bool {
        matches!(&self.connection, Connection::Online(welcome) if welcome.system)
    }

    pub fn active(&self) -> impl Iterator<Item = &Job> {
        self.jobs.values().filter(|job| !job.state.is_over())
    }

    pub fn running(&self) -> impl Iterator<Item = &Job> {
        self.jobs.values().filter(|job| job.state == State::Running)
    }

    /// Of a job that the service has, or had.
    pub fn job(&self, id: u64) -> Option<&Job> {
        let old = || self.history.iter().find(|job| job.id == id);
        self.jobs.get(&id).or_else(old)
    }

    /// What all jobs upload, in bytes per second.
    pub fn upload(&self) -> Option<f32> {
        let mut rates = self
            .running()
            .filter_map(|job| self.rates.get(&job.id))
            .peekable();
        rates.peek()?;
        Some(rates.map(Rate::now).sum())
    }

    /// Returns whether plans or the history can be others now.
    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Online(socket, welcome, jobs) => {
                self.connection = Connection::Online(welcome);
                self.socket = Some(socket);
                self.cancelling.clear();
                self.rates.clear();
                self.jobs = jobs.into_iter().map(|job| (job.id, job)).collect();
                self.logs.retain(|id, _| self.jobs.contains_key(id));
                true
            }
            Event::Offline(why) => {
                self.connection = Connection::Offline(why);
                // What ran is not known to run any more.
                self.jobs.clear();
                self.rates.clear();
                self.cancelling.clear();
                false
            }
            Event::Push(Push::Job(job)) => {
                let over = job.state.is_over();
                if over {
                    self.cancelling.remove(&job.id);
                    self.rates.remove(&job.id);
                    if self.history.first().is_none_or(|last| last.id != job.id) {
                        self.history.insert(0, (*job).clone());
                        self.history.truncate(HISTORY);
                    }
                }
                self.jobs.insert(job.id, *job);
                // The daemon forgets the oldest, and so must a window that stays open.
                while self.jobs.len() > 200
                    && let Some(id) = self.jobs.values().find(|it| it.state.is_over())
                {
                    let id = id.id;
                    self.jobs.remove(&id);
                    self.logs.remove(&id);
                }
                over
            }
            Event::Push(Push::Log {
                job,
                level,
                message,
            }) => {
                self.log(job, level, message);
                false
            }
            Event::Push(Push::Question { job, .. }) => {
                let text = "The job has a question that this version cannot show.";
                self.log(job, Level::Warning, text.into());
                false
            }
            Event::Push(Push::Overdue { .. }) => true,
            Event::Push(Push::Stopping | Push::Unknown) => false,
        }
    }

    /// Take a sample of each job that runs. Also a job without news has one.
    pub fn sample(&mut self, now: Instant) {
        let running = self.jobs.values();
        for job in running.filter(|job| job.state == State::Running) {
            let rate = self.rates.entry(job.id).or_default();
            rate.add(now, job.progress.uploaded);
        }
    }

    fn log(&mut self, job: u64, level: Level, message: String) {
        let log = self.logs.entry(job).or_default();
        if log.len() == LOG {
            log.pop_front();
        }
        log.push_back(LogLine {
            time: Timestamp::now(),
            level,
            message,
        });
    }

    /// Ask the service. The answer comes later, and an error is shown in the window too.
    pub fn call<T: DeserializeOwned + Send + 'static>(
        &mut self,
        call: Call,
        cx: &mut Context<Self>,
    ) -> Task<Result<T, String>> {
        self.problem = None;
        cx.notify();
        let answer = self.ask(call);
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            if let Err(error) = &answer {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(error.clone());
                    cx.notify();
                });
            }
            answer
        })
    }

    /// The same without a word when it fails.
    pub fn ask<T: DeserializeOwned + Send + 'static>(
        &self,
        call: Call,
    ) -> impl Future<Output = Result<T, String>> + use<T> {
        let socket = self.socket.clone();
        let (sender, answer) = bounded(1);
        thread::spawn(move || {
            let answer = socket
                .ok_or_else(|| "The backup service is not running.".into())
                .and_then(|socket| {
                    let mut client = Client::connect(&socket, NAME).map_err(text)?;
                    client.call(call).map_err(text)
                });
            let _ = sender.send_blocking(answer);
        });
        async move {
            let gone = || Err("The backup service did not answer.".into());
            answer.recv().await.unwrap_or_else(|_| gone())
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.stale = true;
            return;
        }
        if !self.is_online() {
            return;
        }
        self.refreshing = true;
        self.stale = false;
        let plans = self.ask::<Plans>(Call::Plans);
        let repositories = self.ask::<Vec<Repository>>(Call::Repositories);
        let history = self.ask::<Vec<Job>>(Call::History {
            plan: None,
            before: None,
            limit: HISTORY,
        });
        let sizes = self.ask::<BTreeMap<String, Size>>(Call::Sizes);
        cx.spawn(async move |this, cx| {
            let answers = (plans.await, repositories.await, history.await, sizes.await);
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                this.known |= answers.0.is_ok() && answers.1.is_ok();
                if let Ok(plans) = answers.0 {
                    this.plans = plans;
                }
                if let Ok(repositories) = answers.1 {
                    this.repositories = repositories;
                }
                if let Ok(history) = answers.2 {
                    this.history = history;
                }
                if let Ok(sizes) = answers.3 {
                    this.sizes = sizes;
                }
                if this.stale {
                    this.refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_plan(&mut self, name: String, cx: &mut Context<Self>) {
        let jobs = self.call::<Vec<Job>>(Call::RunPlan { name }, cx);
        cx.spawn(async move |this, cx| {
            if let Some(job) = jobs.await.ok().and_then(|jobs| jobs.first().cloned()) {
                let _ = this.update(cx, |_, cx| cx.emit(Started(job.id)));
            }
        })
        .detach();
    }

    pub fn start(&mut self, request: serde_json::Value, cx: &mut Context<Self>) {
        let job = self.call::<Job>(Call::Start { request }, cx);
        cx.spawn(async move |this, cx| {
            if let Ok(job) = job.await {
                let _ = this.update(cx, |_, cx| cx.emit(Started(job.id)));
            }
        })
        .detach();
    }

    pub fn cancel(&mut self, job: u64, cx: &mut Context<Self>) {
        self.cancelling.insert(job);
        let done = self.call::<serde_json::Value>(Call::Cancel { job }, cx);
        cx.spawn(async move |this, cx| {
            if done.await.is_err() {
                let _ = this.update(cx, |this, _| this.cancelling.remove(&job));
            }
        })
        .detach();
    }

    /// Which services can be started here, with the words on the button.
    pub fn starts(&self) -> Vec<(bool, &'static str)> {
        let user = (false, "Start for this user");
        let system = (true, "Start for this computer");
        match self.scope {
            _ if !cfg!(target_os = "linux") => vec![(false, "Start the backup service")],
            Scope::Any => vec![user, system],
            Scope::User => vec![user],
            Scope::System => vec![system],
        }
    }

    pub fn start_service(&mut self, system: bool, cx: &mut Context<Self>) {
        self.problem = None;
        cx.notify();
        let (sender, answer) = bounded(1);
        thread::spawn(move || drop(sender.send_blocking(start_service(system))));
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = answer.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.problem = Some(error);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn text(error: Error) -> String {
    match error {
        Error::Io(error) => format!("The connection to the backup service ended: {error}"),
        Error::Refused(failure) => failure.message,
    }
}

fn follow(events: Receiver<Event>, cx: &Context<Model>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        while let Ok(event) = events.recv().await {
            let updated = this.update(cx, |this, cx| {
                let mut refresh = this.apply(event);
                while let Ok(event) = events.try_recv() {
                    refresh |= this.apply(event);
                }
                if refresh {
                    this.refresh(cx);
                }
                cx.notify();
            });
            if updated.is_err() {
                break;
            }
            cx.background_executor().timer(FRAME).await;
        }
    })
}

fn refresh_often(cx: &Context<Model>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(REFRESH).await;
            if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                break;
            }
        }
    })
}

fn sample_often(cx: &Context<Model>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(SECOND).await;
            let sampled = this.update(cx, |this, cx| {
                if this.running().next().is_some() {
                    this.sample(Instant::now());
                    cx.notify();
                }
            });
            if sampled.is_err() {
                break;
            }
        }
    })
}

/// Until nobody wants the events.
fn listen(sockets: &[PathBuf], events: &Sender<Event>) {
    let mut told = None;
    loop {
        let mut why = String::from("HOME is not set, so the service cannot be found");
        for socket in sockets {
            match attend(socket, events) {
                Ok(()) => return,
                Err((true, error)) => {
                    why = error;
                    told = None;
                    break;
                }
                Err((false, error)) => why = error,
            }
        }
        if told.as_ref() != Some(&why) {
            if events.send_blocking(Event::Offline(why.clone())).is_err() {
                return;
            }
            told = Some(why);
        }
        thread::sleep(RETRY);
        if events.is_closed() {
            return;
        }
    }
}

/// The error says whether there was a connection.
fn attend(socket: &Path, events: &Sender<Event>) -> Result<(), (bool, String)> {
    let mut client = Client::connect(socket, NAME).map_err(|error| (false, text(error)))?;
    let jobs = client
        .call(Call::Subscribe)
        .map_err(|error| (false, text(error)))?;
    let online = Event::Online(socket.into(), client.welcome.clone(), jobs);
    if events.send_blocking(online).is_err() {
        return Ok(());
    }
    loop {
        let push = client.push().map_err(|error| (true, text(error)))?;
        if events.send_blocking(Event::Push(push)).is_err() {
            return Ok(());
        }
    }
}

/// The program that came with this one, or else the one that is installed.
pub(crate) fn program(name: &str) -> PathBuf {
    let beside = std::env::current_exe().ok();
    let beside = beside.map(|program| program.with_file_name(name));
    let beside = beside.filter(|program| program.exists());
    beside.unwrap_or_else(|| name.into())
}

fn start_service(system: bool) -> Result<(), String> {
    if cfg!(target_os = "linux") {
        let mut command = Command::new("systemctl");
        if !system {
            command.arg("--user");
        }
        // For the computer's service systemd asks polkit, which asks the user.
        let output = command
            .args(["start", "xxbackupd.service"])
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("systemctl: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let program = program("xxbackupd");
    let mut child = Command::new(&program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    // It goes on when this program ends. Until then something has to wait for it.
    thread::spawn(move || drop(child.wait()));
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use xb_proto::Progress;

    pub(crate) fn job(id: u64, state: State) -> Job {
        Job {
            id,
            kind: "backup".into(),
            repository: "nas".into(),
            plan: Some("home".into()),
            scheduled: false,
            state,
            started: Timestamp::now().to_string(),
            finished: state.is_over().then(|| Timestamp::now().to_string()),
            progress: Progress::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        }
    }

    pub(crate) fn online(jobs: Vec<Job>) -> Event {
        let welcome = Welcome {
            version: 1,
            server: "xxbackupd 0.0.1".into(),
            system: false,
        };
        Event::Online("/nowhere/daemon.sock".into(), welcome, jobs)
    }

    /// Stands in for the daemon, until the test ends.
    pub(crate) fn service(
        socket: &Path,
        answer: impl Fn(Call) -> serde_json::Value + Send + Sync + 'static,
    ) {
        let listener = UnixListener::bind(socket).unwrap();
        let answer = std::sync::Arc::new(answer);
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let answer = answer.clone();
                thread::spawn(move || {
                    let mut output = stream.try_clone().unwrap();
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        let xb_proto::Message { id, call } = serde_json::from_str(&line).unwrap();
                        let result = match call {
                            Call::Hello { .. } => {
                                serde_json::json!({"version": 1, "server": "stub", "system": false})
                            }
                            call => answer(call),
                        };
                        let line = serde_json::json!({"line": "reply", "id": id, "result": result});
                        if writeln!(output, "{line}").is_err() {
                            break;
                        }
                    }
                });
            }
        });
    }

    #[gpui::test]
    fn a_change_during_a_refresh_is_seen(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let (asked, was_asked) = std::sync::mpsc::channel();
        let (go_on, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        let first = std::sync::atomic::AtomicBool::new(true);
        service(&socket, move |call| match call {
            Call::Repositories if first.swap(false, std::sync::atomic::Ordering::SeqCst) => {
                asked.send(()).unwrap();
                wait.lock().unwrap().recv().unwrap();
                serde_json::json!([])
            }
            Call::Repositories => serde_json::json!([{"name": "new", "url": "/new"}]),
            Call::Plans => serde_json::json!({"plans": []}),
            Call::Sizes => serde_json::json!({}),
            _ => serde_json::json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let model = cx.new(|_| Model::empty());
        model.update(cx, |model, cx| {
            model.apply(event);
            model.refresh(cx);
        });
        was_asked.recv_timeout(Duration::from_secs(60)).unwrap();
        // The repository is made after the service has looked.
        model.update(cx, |model, cx| model.refresh(cx));
        go_on.send(()).unwrap();
        let start = Instant::now();
        while model.read_with(cx, |model, _| model.repositories.is_empty()) {
            assert!(start.elapsed() < Duration::from_secs(60));
            cx.run_until_parked();
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn jobs_come_and_go() {
        let mut model = Model::empty();
        let start = Instant::now();
        assert!(model.apply(online(vec![job(1, State::Succeeded)])));
        for second in 0..4 {
            let mut job = job(2, State::Running);
            job.progress.uploaded = second * 1000;
            let time = start + Duration::from_secs(second);
            assert!(!model.apply(Event::Push(Push::Job(job.into()))));
            model.sample(time);
        }
        assert_eq!(model.rates[&2].samples(), [1000.; 3]);
        assert_eq!(model.upload(), Some(1000.));
        assert_eq!(model.active().count(), 1);
        model.cancelling.insert(2);
        let over = Event::Push(Push::Job(job(2, State::Cancelled).into()));
        assert!(model.apply(over));
        assert_eq!(model.upload(), None);
        assert!(model.cancelling.is_empty());
        assert_eq!(model.history[0].id, 2);
        model.apply(Event::Offline("gone".into()));
        assert!(model.jobs.is_empty() && !model.is_online());
        // What was known of the past stays.
        assert!(model.job(2).is_some());
    }

    #[test]
    fn a_window_that_stays_open_forgets() {
        let mut model = Model::empty();
        for id in 0..300 {
            model.apply(Event::Push(Push::Job(job(id, State::Failed).into())));
            for _ in 0..2 {
                model.log(id, Level::Info, "x".into());
            }
        }
        assert_eq!(model.jobs.len(), 200);
        assert!(model.logs.len() <= 200);
        for _ in 0..LOG + 5 {
            model.log(299, Level::Info, "x".into());
        }
        assert_eq!(model.logs[&299].len(), LOG);
    }

    /// Answers one connection as the service does, and then goes away.
    fn serve(listener: &UnixListener) {
        let (mut stream, _) = listener.accept().unwrap();
        let input = BufReader::new(stream.try_clone().unwrap());
        for (id, line) in input.lines().take(2).enumerate() {
            assert!(line.unwrap().contains(["hello", "subscribe"][id]));
            let result = [r#"{"version":1,"server":"stub","system":true}"#, "[]"][id];
            writeln!(
                stream,
                r#"{{"line":"reply","id":{},"result":{result}}}"#,
                id + 1
            )
            .unwrap();
        }
    }

    #[test]
    fn it_connects_again() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let (sender, events) = bounded(16);
        let sockets = vec![dir.path().join("none"), socket.clone()];
        let listener = thread::spawn(move || listen(&sockets, &sender));
        let next = || events.recv_blocking().unwrap();
        assert!(matches!(next(), Event::Offline(_)));
        for _ in 0..2 {
            let service = UnixListener::bind(&socket).unwrap();
            serve(&service);
            drop(service);
            std::fs::remove_file(&socket).unwrap();
            let Event::Online(_, welcome, _) = next() else {
                panic!("not online");
            };
            assert!(welcome.system);
            assert!(matches!(next(), Event::Offline(_)));
        }
        drop(events);
        listener.join().unwrap();
    }

    #[gpui::test]
    fn a_request_without_a_service_says_so(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let model = cx.new(|_| Model::empty());
        let answer = model.update(cx, |model, cx| {
            model.call::<serde_json::Value>(Call::Status, cx)
        });
        let answer = cx.foreground_executor().block_test(answer);
        assert!(answer.unwrap_err().contains("not running"));
        assert!(model.read_with(cx, |model, _| model.problem.is_some()));
    }
}
