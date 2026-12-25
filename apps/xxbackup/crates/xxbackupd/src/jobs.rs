//! The jobs of the daemon and who watches them.

use crate::config::{Config, Result, access, failure};
use crate::log::{Level as Severity, log};
use crate::systemd::Awake;
use jiff::Timestamp;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use xb_core::engine;
use xb_core::job::{
    Answer, Event, JobControl, JobHandle, JobPath, JobResult, QuestionId, QuestionKind, Request,
    Status,
};
use xb_proto::{FailureKind, Job, Level, Line, Progress, Push, State};

/// How many ended jobs are kept.
const ENDED: usize = 100;
/// Between two reports of progress.
const PACE: Duration = Duration::from_millis(100);

/// A connection that wants to know. `close` ends one that does not read.
pub struct Subscriber {
    pub lines: SyncSender<Line>,
    pub close: Box<dyn Fn() + Send>,
}

#[derive(Default)]
struct Inner {
    last: u64,
    jobs: BTreeMap<u64, (Job, Option<JobControl>)>,
    subscribers: Vec<Subscriber>,
    awake: Option<Awake>,
    stopping: bool,
}

impl Inner {
    fn push(&mut self, push: &Push) {
        self.subscribers.retain(|to| {
            match to.lines.try_send(Line::Push(push.clone())) {
                Ok(()) => true,
                // It can come back and ask for the state of things.
                Err(TrySendError::Full(_)) => {
                    (to.close)();
                    false
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
    }

    fn running(&self) -> usize {
        let jobs = self.jobs.values();
        jobs.filter(|(_, control)| control.is_some()).count()
    }

    fn list(&self) -> Vec<Job> {
        self.jobs.values().map(|(job, _)| job.clone()).collect()
    }

    fn control(&self, id: u64) -> Result<&JobControl> {
        match self.jobs.get(&id) {
            Some((_, Some(control))) => Ok(control),
            Some(_) => Err(failure(
                FailureKind::Invalid,
                format!("job {id} has ended already"),
            )),
            None => Err(failure(
                FailureKind::NotFound,
                format!("there is no job {id}"),
            )),
        }
    }
}

#[derive(Clone, Default)]
pub struct Jobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    inner: Mutex<Inner>,
    /// A job ended.
    ended: Condvar,
}

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap()
    }

    pub fn list(&self) -> Vec<Job> {
        self.lock().list()
    }

    pub fn running(&self) -> usize {
        self.lock().running()
    }

    /// The state now, after which `subscriber` gets every change.
    pub fn subscribe(&self, subscriber: Subscriber) -> Vec<Job> {
        let mut inner = self.lock();
        inner.subscribers.push(subscriber);
        inner.list()
    }

    pub fn start(&self, config: &Config, request: Value) -> Result<Job> {
        let (name, request) = resolve(config, request)?;
        let access = access(&config.repository(&name)?);
        let kind = kind(&request).to_owned();
        let mut inner = self.lock();
        if inner.stopping {
            return Err(failure(FailureKind::Other, "the daemon is stopping"));
        }
        let handle =
            engine::start(request, access).map_err(|error| failure(FailureKind::Invalid, error))?;
        inner.last += 1;
        let job = Job {
            id: inner.last,
            kind,
            repository: name,
            state: State::Running,
            started: Timestamp::now().to_string(),
            finished: None,
            progress: Progress::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
        };
        log(
            Severity::Info,
            format!("job {}: {} with {}", job.id, job.kind, job.repository),
        );
        inner
            .jobs
            .insert(job.id, (job.clone(), Some(handle.control())));
        inner.push(&Push::Job(Box::new(job.clone())));
        if inner.awake.is_none() {
            inner.awake = Some(Awake::new());
        }
        let (jobs, following) = (self.clone(), job.clone());
        thread::spawn(move || jobs.follow(following, handle));
        Ok(job)
    }

    pub fn cancel(&self, id: u64) -> Result<()> {
        self.lock().control(id)?.cancel();
        Ok(())
    }

    pub fn answer(&self, id: u64, question: u64, answer: Value) -> Result<()> {
        // The type has no form for a password, so none can come this way.
        let answer: Answer =
            serde_json::from_value(answer).map_err(|error| failure(FailureKind::Invalid, error))?;
        let control = self.lock().control(id)?.clone();
        control
            .answer(QuestionId(question), answer)
            .map_err(|error| failure(FailureKind::Invalid, error))
    }

    /// Start no more jobs and end those that run. A backup writes a checkpoint.
    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.stopping = true;
        inner.push(&Push::Stopping);
        for (_, control) in inner.jobs.values() {
            if let Some(control) = control {
                control.cancel();
            }
        }
    }

    /// Whether all jobs ended within this time.
    pub fn wait(&self, time: Duration) -> bool {
        let inner = self.lock();
        let (inner, _) = self
            .0
            .ended
            .wait_timeout_while(inner, time, |inner| inner.running() > 0)
            .unwrap();
        inner.running() == 0
    }

    fn update(&self, job: &Job) {
        let mut inner = self.lock();
        if let Some((known, _)) = inner.jobs.get_mut(&job.id) {
            known.clone_from(job);
        }
        inner.push(&Push::Job(Box::new(job.clone())));
    }

    fn say(&self, job: u64, level: Level, message: String) {
        let severity = match level {
            Level::Warning => Severity::Warning,
            Level::Info => Severity::Info,
        };
        log(severity, format!("job {job}: {message}"));
        let push = Push::Log {
            job,
            level,
            message,
        };
        self.lock().push(&push);
    }

    fn follow(&self, mut job: Job, handle: JobHandle) {
        let mut told = Instant::now();
        // Whether there is news that waits for its time.
        let mut news = false;
        loop {
            let event = if news {
                handle.events().recv_timeout(PACE)
            } else {
                match handle.events().recv() {
                    None => break,
                    event => event,
                }
            };
            let Some(event) = event else {
                self.update(&job);
                (told, news) = (Instant::now(), false);
                continue;
            };
            let phase = matches!(event, Event::Phase(_));
            match event {
                Event::Warning(warning) => {
                    job.warnings += 1;
                    self.say(job.id, Level::Warning, warning.message);
                }
                Event::Question(question) => {
                    if matches!(question.kind, QuestionKind::Password { .. }) {
                        let _ = handle.answer(question.id, Answer::Skip);
                    } else if let Ok(value) = serde_json::to_value(&question) {
                        self.lock().push(&Push::Question {
                            job: job.id,
                            question: value,
                        });
                    }
                }
                event => count(&mut job, event),
            }
            if phase || told.elapsed() >= PACE {
                self.update(&job);
                (told, news) = (Instant::now(), false);
            } else {
                news = true;
            }
        }
        end(&mut job, handle.wait());
        let message = match (&job.snapshot, &job.error) {
            (_, Some(error)) => format!("{:?}: {error}", job.state),
            (Some(snapshot), None) => format!("{:?}: snapshot {snapshot}", job.state),
            (None, None) => format!("{:?}", job.state),
        };
        self.say(
            job.id,
            match job.state {
                State::Failed | State::Partial => Level::Warning,
                _ => Level::Info,
            },
            message,
        );
        self.update(&job);
        let mut inner = self.lock();
        if let Some((_, control)) = inner.jobs.get_mut(&job.id) {
            *control = None;
        }
        let ended = inner.jobs.len() - inner.running();
        let old: Vec<u64> = inner
            .jobs
            .iter()
            .filter(|(_, (_, control))| control.is_none())
            .map(|(&id, _)| id)
            .take(ended.saturating_sub(ENDED))
            .collect();
        for id in old {
            inner.jobs.remove(&id);
        }
        let awake = (inner.running() == 0).then(|| inner.awake.take());
        drop(inner);
        self.0.ended.notify_all();
        // This waits for a process, so nobody else should have to.
        drop(awake);
    }
}

fn count(job: &mut Job, event: Event) {
    let progress = &mut job.progress;
    match event {
        Event::Phase(phase) => progress.phase = Some(phase_name(&phase)),
        Event::Totals { entries, bytes } => {
            progress.total_files = entries.unwrap_or(progress.total_files);
            progress.total_bytes = bytes.unwrap_or(progress.total_bytes);
        }
        Event::Scan { files, bytes } => {
            progress.total_files = files;
            progress.total_bytes = bytes;
        }
        Event::EntryStarted { path, .. } => {
            progress.current = Some(path.0.to_string_lossy().into_owned());
        }
        Event::EntryFinished { entries_done, .. } => progress.entries = entries_done,
        Event::Bytes { input, output } => {
            progress.read = input;
            progress.written = output;
        }
        Event::PartUploaded { bytes, .. } => {
            progress.parts += 1;
            progress.uploaded += bytes;
        }
        Event::Dedup { bytes_saved, .. } => progress.saved = bytes_saved,
        Event::SnapshotCommitted { snapshot } => job.snapshot = Some(snapshot),
        _ => {}
    }
}

fn phase_name(phase: &xb_core::job::Phase) -> String {
    match serde_json::to_value(phase) {
        Ok(Value::String(name)) => name,
        _ => format!("{phase:?}"),
    }
}

/// The result knows also what a full queue has dropped.
fn end(job: &mut Job, result: JobResult) {
    job.state = match result.status {
        Status::Succeeded => State::Succeeded,
        Status::Partial => State::Partial,
        Status::Cancelled => State::Cancelled,
        _ => State::Failed,
    };
    job.finished = Some(Timestamp::now().to_string());
    job.progress.current = None;
    job.progress.entries = result.summary.entries;
    job.progress.read = result.summary.input;
    job.progress.written = result.summary.output;
    job.failed = result.failed_entries;
    job.warnings = result.warnings.len() as u64;
    job.snapshot = result.snapshot;
    job.error = result.error.map(|error| error.message);
}

fn kind(request: &Request) -> &'static str {
    match request {
        Request::Backup { .. } => "backup",
        Request::Restore { .. } => "restore",
        Request::Check { .. } => "check",
        Request::Prune { .. } => "prune",
        Request::ImportTar { .. } => "import_tar",
        _ => "other",
    }
}

/// Put the address of the repository in the place of its name.
fn resolve(config: &Config, mut request: Value) -> Result<(String, Request)> {
    let invalid = |message: String| failure(FailureKind::Invalid, message);
    let Some(Value::String(name)) = request.get("repo").cloned() else {
        return Err(invalid("the request names no repository".into()));
    };
    request["repo"] = config.repository(&name)?.url.into();
    let request: Request =
        serde_json::from_value(request).map_err(|error| invalid(error.to_string()))?;
    let mut paths: Vec<&JobPath> = Vec::new();
    let mut input = None;
    match &request {
        Request::Backup {
            sources, options, ..
        } => {
            paths.extend(sources);
            input = options.input.as_ref();
        }
        Request::Restore { target, .. } => paths.push(target),
        Request::ImportTar { tar, .. } => paths.push(tar),
        _ => {}
    }
    if let Some(path) = paths.iter().find(|path| !path.0.is_absolute()) {
        return Err(invalid(format!(
            "`{}` is not a path from the root",
            path.0.display()
        )));
    }
    if input.is_some_and(|input| input.command.is_empty()) {
        return Err(invalid(
            "the daemon has no standard input to back up".into(),
        ));
    }
    Ok((name, request))
}
