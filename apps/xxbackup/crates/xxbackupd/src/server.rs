//! One thread reads what a client asks, and one writes to it.

use crate::browse::Browser;
use crate::config::{Config, Result, access, failure};
use crate::jobs::{Jobs, Subscriber, resolve};
use crate::log::{Level, log};
use crate::manage;
use crate::metrics::Metrics;
use crate::notify::Notifier;
use crate::peer::{Peer, Right};
use crate::scheduler::Outlooks;
use crate::store::Store;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{self, BufReader};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{Sender, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use xb_plan::Ready;
use xb_proto::{
    Call, Failure, FailureKind, Job, Line, Message, Plan, PlanStatus, Plans, Preview, Reply,
    Repository, RetentionPreview, Service, Settings, Status, VERSION, Welcome, read_line,
    write_line,
};

/// For each user, so that nobody can keep the others out.
const CONNECTIONS: usize = 32;
const LINES: usize = 1024;
const PATIENCE: Duration = Duration::from_secs(10);
pub const PROGRAM: &str = concat!("xxbackupd ", env!("CARGO_PKG_VERSION"));

pub struct Server {
    pub config: Config,
    pub jobs: Jobs,
    pub store: Arc<Store>,
    pub outlooks: Outlooks,
    pub notifier: Notifier,
    /// Tells the scheduler that plans changed.
    pub metrics: Arc<Metrics>,
    pub wake: Sender<()>,
    pub browser: Browser,
    /// The settings that it started with.
    pub started: Settings,
    pub system: bool,
    pub since: String,
}

type Open = Arc<Mutex<HashMap<u32, usize>>>;

/// A connection that counts for its user while it lives.
struct Counted {
    open: Open,
    uid: u32,
}

impl Counted {
    fn new(open: &Open, uid: u32) -> Option<Self> {
        let mut all = open.lock().unwrap();
        let count = all.entry(uid).or_default();
        if *count >= CONNECTIONS {
            return None;
        }
        *count += 1;
        let open = Arc::clone(open);
        Some(Self { open, uid })
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut all = self.open.lock().unwrap();
        if let Some(count) = all.get_mut(&self.uid) {
            *count -= 1;
            if *count == 0 {
                all.remove(&self.uid);
            }
        }
    }
}

/// Never returns. The process ends when its main thread does.
pub fn listen(listener: &UnixListener, server: &Arc<Server>) {
    let open = Open::default();
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) => {
                log(
                    Level::Warning,
                    format!("cannot accept a connection: {error}"),
                );
                thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        let Ok(peer) = Peer::of(&stream) else {
            continue;
        };
        let Some(counted) = Counted::new(&open, peer.uid) else {
            continue;
        };
        let server = Arc::clone(server);
        let _ = thread::Builder::new().spawn(move || {
            let _counted = counted;
            // A client that goes away in the middle is no news.
            let _ = serve(&server, peer, &stream);
            let _ = stream.shutdown(Shutdown::Both);
        });
    }
}

fn serve(server: &Server, peer: Peer, stream: &UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut output = stream.try_clone()?;
    let mut input = BufReader::new(stream.try_clone()?);

    let Some(first) = read_line::<Message>(&mut input)? else {
        return Ok(());
    };
    let first = first?;
    let result = greet(server, &peer, &first.call);
    let refused = result.is_err();
    write_line(&mut output, &reply(first.id, result))?;
    if refused {
        return Ok(());
    }
    stream.set_read_timeout(None)?;

    let (lines, queue) = sync_channel::<Line>(LINES);
    let writer = thread::Builder::new().spawn(move || {
        for line in queue {
            if write_line(&mut output, &line).is_err() {
                let _ = output.shutdown(Shutdown::Both);
                return;
            }
        }
    })?;
    let mut connection = Connection {
        server,
        peer,
        stream,
        lines,
        subscribed: false,
    };
    let result = connection.run(&mut input);
    // The jobs may still hold the other end of the queue.
    let _ = stream.shutdown(Shutdown::Both);
    drop(connection);
    drop(writer);
    result
}

fn greet(server: &Server, peer: &Peer, call: &Call) -> Result<Value> {
    let Call::Hello { version, .. } = call else {
        return Err(failure(
            FailureKind::Invalid,
            "the first call must be hello",
        ));
    };
    if *version != VERSION {
        return Err(failure(
            FailureKind::Version,
            format!("{PROGRAM} speaks version {VERSION} of the protocol, and the client {version}"),
        ));
    }
    if !peer.may(Right::Read, server.system) {
        return Err(denied(peer));
    }
    value(&Welcome {
        version: VERSION,
        server: PROGRAM.into(),
        system: server.system,
    })
}

fn denied(peer: &Peer) -> Failure {
    log(
        Level::Warning,
        format!("refused a request of the user {}", peer.uid),
    );
    failure(
        FailureKind::Denied,
        "you may not do this with the backup daemon",
    )
}

fn value(value: &impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value).map_err(|error| failure(FailureKind::Other, error))
}

fn reply(id: u64, result: Result<Value>) -> Line {
    let (error, result) = match result {
        Ok(result) => (None, result),
        Err(error) => (Some(error), Value::Null),
    };
    Line::Reply(Reply { id, error, result })
}

struct Connection<'a> {
    server: &'a Server,
    peer: Peer,
    stream: &'a UnixStream,
    lines: SyncSender<Line>,
    subscribed: bool,
}

impl Connection<'_> {
    fn run(&mut self, input: &mut BufReader<UnixStream>) -> io::Result<()> {
        while let Some(message) = read_line::<Message>(input)? {
            let line = match message {
                Ok(Message { id, call }) => reply(id, self.answer(call)),
                Err(error) => reply(0, Err(failure(FailureKind::Invalid, error))),
            };
            if self.lines.send(line).is_err() {
                break;
            }
        }
        Ok(())
    }

    fn answer(&mut self, call: Call) -> Result<Value> {
        let right = match call {
            Call::Hello { .. }
            | Call::Status
            | Call::Repositories
            | Call::Plans
            | Call::Sizes
            | Call::History { .. }
            | Call::Jobs
            | Call::Subscribe => Right::Read,
            Call::PutRepository(_)
            | Call::Suggest
            | Call::Settings
            | Call::PutSettings(_)
            | Call::Channels
            | Call::PutChannel(_)
            | Call::RemoveChannel { .. }
            | Call::RemoveRepository { .. }
            | Call::ProbeRepository(_)
            | Call::CreateRepository { .. }
            | Call::AboutRepository { .. }
            | Call::RecoveryKit { .. }
            | Call::AddKey { .. }
            | Call::RemoveKey { .. }
            | Call::Unlock { .. }
            | Call::PutPlan(_)
            | Call::RemovePlan { .. }
            | Call::RunPlan { .. }
            | Call::DrillPlan { .. }
            | Call::PreviewPlan(_)
            | Call::PreviewSources(_)
            | Call::PreviewRetention { .. }
            | Call::PlanText(_)
            | Call::PreviewRestore { .. }
            | Call::TestChannel { .. }
            // The names of files are nothing for everybody.
            | Call::Snapshots { .. }
            | Call::Folder { .. }
            | Call::Changes { .. }
            | Call::Versions { .. }
            | Call::Search { .. }
            | Call::Start { .. }
            | Call::Cancel { .. }
            | Call::Answer { .. } => Right::Manage,
        };
        // To read was allowed at the start.
        if right == Right::Manage && !self.peer.may(right, self.server.system) {
            return Err(denied(&self.peer));
        }
        let Server { config, jobs, .. } = self.server;
        match call {
            Call::Hello { .. } => Err(failure(FailureKind::Invalid, "hello comes only once")),
            Call::Status => {
                let (running, queued) = jobs.count();
                value(&Status {
                    server: PROGRAM.into(),
                    system: self.server.system,
                    since: self.server.since.clone(),
                    running,
                    queued,
                    repositories: config.repositories()?.0.len(),
                })
            }
            Call::Plans => self.server.plans(),
            Call::Suggest => value(&crate::suggest::suggest(self.server.system)),
            Call::Settings => value(&self.server.service()?),
            Call::PutSettings(settings) => {
                config.put_settings(&settings)?;
                jobs.set(settings.concurrent_jobs, settings.traces);
                crate::log::set(settings.log);
                log(Level::Info, "saved the settings");
                value(&self.server.service()?)
            }
            Call::Channels => value(&config.channels(self.server.system)?),
            Call::PutChannel(channel) => {
                let name = channel.name.clone();
                config.put_channel(*channel, self.server.system)?;
                log(Level::Info, format!("saved the channel {name}"));
                Ok(Value::Null)
            }
            Call::RemoveChannel { name } => {
                config.remove_channel(&name, self.server.system)?;
                log(Level::Info, format!("removed the channel {name}"));
                Ok(Value::Null)
            }
            Call::ProbeRepository(repository) => value(&manage::probe(&repository)?),
            Call::CreateRepository {
                repository,
                password,
                immutable,
                existing,
            } => {
                let (password, lock) = (password.as_ref(), immutable.as_ref());
                manage::create(config, repository, password, lock, existing)?;
                Ok(Value::Null)
            }
            Call::AboutRepository { repository } => {
                let repository = config.repository(&repository)?;
                value(&self.server.browser.about(&repository)?)
            }
            Call::RecoveryKit { repository } => {
                value(&manage::recovery_kit(&config.repository(&repository)?)?)
            }
            Call::AddKey {
                repository,
                password,
                recipient,
            } => {
                let repository = config.repository(&repository)?;
                let recipient = recipient.as_deref();
                value(&manage::add_key(&repository, password.as_ref(), recipient)?)
            }
            Call::RemoveKey { repository, key } => {
                manage::remove_key(&config.repository(&repository)?, &key)?;
                Ok(Value::Null)
            }
            Call::Unlock { repository } => {
                value(&manage::unlock(&config.repository(&repository)?)?)
            }
            Call::Sizes => value(&self.server.store.sizes()),
            Call::PutPlan(plan) => {
                config.put_plan(&plan)?;
                log(Level::Info, format!("saved the plan {}", plan.name));
                let _ = self.server.wake.send(());
                Ok(Value::Null)
            }
            Call::RemovePlan { name } => {
                config.remove_plan(&name)?;
                self.server.store.remove(&name);
                log(Level::Info, format!("removed the plan {name}"));
                let _ = self.server.wake.send(());
                Ok(Value::Null)
            }
            Call::RunPlan { name } => value(&self.server.run(&name)?),
            Call::DrillPlan { name } => value(&self.server.drill(&name)?),
            Call::TestChannel { name } => self.server.notifier.test(&name).map(|()| Value::Null),
            Call::PreviewPlan(plan) => value(&preview(*plan)?),
            Call::PreviewSources(plan) => value(&Ready::new(*plan)?.sources()?),
            Call::PreviewRetention { plan, repository } => {
                let repository = config.repository(&repository)?;
                value(&kept(&Ready::new(*plan)?, &repository)?)
            }
            Call::PlanText(plan) => value(&config.plan_text(&plan)?.1),
            Call::PreviewRestore { request } => {
                let (repository, request) = resolve(config, request)?;
                value(&self.server.browser.preview(&repository, request)?)
            }
            Call::Snapshots { repository } => {
                let repository = config.repository(&repository)?;
                value(&self.server.browser.snapshots(&repository)?)
            }
            Call::Folder {
                repository,
                snapshot,
                path,
                after,
            } => {
                let repository = config.repository(&repository)?;
                let browser = &self.server.browser;
                value(&browser.folder(&repository, &snapshot, &path, after.as_ref())?)
            }
            Call::Changes {
                repository,
                snapshot,
                path,
                deep,
            } => {
                let repository = config.repository(&repository)?;
                let browser = &self.server.browser;
                value(&browser.changes(&repository, &snapshot, &path, deep)?)
            }
            Call::Versions {
                repository,
                snapshot,
                path,
            } => {
                let repository = config.repository(&repository)?;
                let browser = &self.server.browser;
                value(&browser.versions(&repository, &snapshot, &path)?)
            }
            Call::Search { repository, text } => {
                let repository = config.repository(&repository)?;
                value(&self.server.browser.search(&repository, &text)?)
            }
            Call::History {
                plan,
                before,
                limit,
            } => {
                let limit = limit.min(500);
                let jobs = self.server.store.history(plan.as_deref(), before, limit);
                value(&jobs.map_err(|error| failure(FailureKind::Other, error))?)
            }
            Call::Repositories => {
                let (good, bad) = config.repositories()?;
                for failure in bad {
                    log(Level::Warning, failure.message);
                }
                value(&good)
            }
            Call::PutRepository(repository) => {
                config.put(&repository)?;
                log(
                    Level::Info,
                    format!("saved the repository {}", repository.name),
                );
                Ok(Value::Null)
            }
            Call::RemoveRepository { name } => {
                config.remove(&name)?;
                log(Level::Info, format!("removed the repository {name}"));
                Ok(Value::Null)
            }
            Call::Start { request } => value(&jobs.start(config, request)?),
            Call::Jobs => value(&jobs.list()),
            Call::Cancel { job } => jobs.cancel(job).map(|()| Value::Null),
            Call::Answer {
                job,
                question,
                answer,
            } => jobs.answer(job, question, answer).map(|()| Value::Null),
            Call::Subscribe => self.subscribe(),
        }
    }

    fn subscribe(&mut self) -> Result<Value> {
        if self.subscribed {
            return value(&self.server.jobs.list());
        }
        let stream = self
            .stream
            .try_clone()
            .map_err(|error| failure(FailureKind::Other, error))?;
        self.subscribed = true;
        value(&self.server.jobs.subscribe(Subscriber {
            lines: self.lines.clone(),
            close: Box::new(move || drop(stream.shutdown(Shutdown::Both))),
        }))
    }
}

impl Server {
    fn service(&self) -> Result<Service> {
        let settings = self.config.settings()?;
        Ok(Service {
            // The others were applied when they were saved.
            restart: settings.metrics != self.started.metrics,
            settings,
            folder: self.config.folder().display().to_string(),
            version: env!("CARGO_PKG_VERSION").into(),
            format: xb_format::snapshot::FORMAT.into(),
        })
    }

    /// Forget old jobs, which also happens at each start.
    pub fn clean(&self) {
        let days = self.config.settings().map(|settings| settings.history_days);
        if let Ok(days) = days
            && let Err(error) = self.store.clean(days, &x_time::now())
        {
            log(Level::Error, format!("cannot clean the history: {error}"));
        }
    }

    fn plans(&self) -> Result<Value> {
        let (plans, broken) = self.config.plans()?;
        let outlooks = self.outlooks.lock().unwrap().clone();
        let plans = plans.into_iter().map(|ready| {
            let name = &ready.plan.name;
            let outlook = outlooks.get(name).cloned().unwrap_or_default();
            let state = self.store.get(name);
            let success = state.map(|it| it.success).unwrap_or_default();
            PlanStatus {
                next: outlook.next.map(|time| time.timestamp().to_string()),
                waiting: outlook.waiting,
                overdue: outlook.overdue,
                last_success: success
                    .into_iter()
                    .map(|(name, time)| (name, time.to_string()))
                    .collect(),
                plan: ready.plan,
            }
        });
        value(&Plans {
            plans: plans.collect(),
            broken: broken.into_iter().map(|it| it.message).collect(),
        })
    }

    fn drill(&self, name: &str) -> Result<Vec<Job>> {
        let plan = self.config.plan(name)?;
        for repository in plan.repositories() {
            self.config.repository(repository)?;
        }
        plan.repositories()
            .map(|repository| self.jobs.drill(&self.config, &plan, repository, false))
            .collect()
    }

    /// All destinations, or none when one of them cannot be used.
    fn run(&self, name: &str) -> Result<Vec<Job>> {
        let plan = self.config.plan(name)?;
        for repository in plan.repositories() {
            self.config.repository(repository)?;
        }
        // So that it is known when the backup ends.
        self.store.update(name, jiff::Timestamp::now(), |_| {});
        plan.repositories()
            .map(|repository| self.jobs.run(&self.config, &plan, repository, false, false))
            .collect()
    }
}

fn preview(plan: Plan) -> Result<Preview> {
    let timing = Ready::new(plan)?.timing;
    let starts = timing.map(|timing| timing.starts(5)).unwrap_or_default();
    Ok(Preview {
        next: starts
            .iter()
            .map(|start| start.timestamp().to_string())
            .collect(),
    })
}

fn kept(plan: &Ready, repository: &Repository) -> Result<RetentionPreview> {
    let other = |error: xb_core::job::Error| failure(FailureKind::Other, error.message());
    let access = access(repository);
    let repo = access
        .open(Path::new(&repository.url), &mut |_| Ok(None))
        .map_err(other)?;
    let caches = access.caches(&repo).ok();
    let all = xb_core::snapshots::list(&repo, caches.as_ref()).map_err(other)?;
    plan.kept(all).map_err(other)
}
