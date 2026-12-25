//! The jobs of the daemon, which of them runs next (DMN-4), and who watches.
//!
//! A repository has one job at a time that writes, and a prune has it alone.
//! Other computers and commands are kept away by the locks in the repository.

use crate::config::{Config, Result, access, failure};
use crate::log::{Level as Severity, log, log_job};
use crate::manage::immutable;
use crate::metrics::Metrics;
use crate::notify::{Notice, Notifier};
use crate::store::Store;
use crate::systemd::Awake;
use crate::traces::{self, Phases};
use jiff::Timestamp;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use xb_core::engine::{self, Access};
use xb_core::job::{
    Answer, Event, JobControl, JobHandle, JobPath, JobResult, QuestionId, QuestionKind, Request,
    Status,
};
use xb_core::{snapshots, stats};
use xb_format::snapshot::Encryption;
use xb_plan::Ready;
use xb_proto::{Drilled, FailureKind, Job, Level, Line, Progress, Push, Repository, Size, State};

/// How many ended jobs are kept.
const ENDED: usize = 100;
/// Between two reports of progress.
const PACE: Duration = Duration::from_millis(100);
/// Between two times that a repository is measured, which reads its indexes.
const MEASURE: Duration = Duration::from_secs(6 * 3600);
/// How many points of the growth are kept.
const POINTS: usize = 200;

/// A connection that wants to know. `close` ends one that does not read.
pub struct Subscriber {
    pub lines: SyncSender<Line>,
    pub close: Box<dyn Fn() + Send>,
}

/// What a job does to its repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Read,
    Write,
    /// Nobody else may even read.
    Alone,
}

impl Use {
    fn of(request: &Request) -> Self {
        match request {
            Request::Restore { .. }
            | Request::Dump { .. }
            | Request::Check { .. }
            | Request::Drill { .. } => Self::Read,
            Request::Prune { dry_run: true, .. }
            | Request::RepairIndex { dry_run: true, .. }
            | Request::RepairSnapshots { dry_run: true, .. }
            | Request::Rewrite { dry_run: true, .. }
            | Request::Rekey { dry_run: true, .. }
            | Request::Replicate { .. } => Self::Read,
            Request::RepairSnapshots { .. } | Request::Rewrite { .. } | Request::Rekey { .. } => {
                Self::Alone
            }
            Request::Prune { .. } | Request::Retain { prune: Some(_), .. } => Self::Alone,
            _ => Self::Write,
        }
    }

    fn goes_with(self, other: Self) -> bool {
        self != Self::Alone && other != Self::Alone && (self == Self::Read || other == Self::Read)
    }
}

/// A request with the address of its repository.
struct Work {
    name: String,
    url: String,
    request: Request,
    access: Access,
    /// Reads every file.
    full: bool,
    /// Comes after a good end.
    then: Option<Box<Work>>,
}

impl Work {
    fn new(config: &Config, request: Value) -> Result<Self> {
        let (repository, request) = resolve(config, request)?;
        request
            .validate()
            .map_err(|error| failure(FailureKind::Invalid, error))?;
        if kind(&request) == "other" {
            return Err(failure(FailureKind::Invalid, "this request is not a job"));
        }
        Ok(Self {
            access: access(&repository),
            name: repository.name,
            url: repository.url,
            request,
            full: false,
            then: None,
        })
    }
}

enum Stage {
    Queued(Box<Work>),
    Running(JobControl),
    Ended,
}

struct Entry {
    job: Job,
    url: String,
    using: Use,
    stage: Stage,
}

struct Inner {
    last: u64,
    jobs: BTreeMap<u64, Entry>,
    subscribers: Vec<Subscriber>,
    awake: Option<Awake>,
    stopping: bool,
    /// How many may write at the same time.
    most: usize,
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
        jobs.filter(|it| matches!(it.stage, Stage::Running(_)))
            .count()
    }

    fn list(&self) -> Vec<Job> {
        self.jobs.values().map(|it| it.job.clone()).collect()
    }

    fn entry(&mut self, id: u64) -> Result<&mut Entry> {
        let entry = self
            .jobs
            .get_mut(&id)
            .ok_or_else(|| failure(FailureKind::NotFound, format!("there is no job {id}")))?;
        if matches!(entry.stage, Stage::Ended) {
            return Err(failure(
                FailureKind::Invalid,
                format!("job {id} has ended already"),
            ));
        }
        Ok(entry)
    }

    /// The job that can start now: what people asked for comes first, then
    /// what waits longest. A job that waits for its repository keeps later
    /// ones out of it, or prune would never have its turn.
    fn next(&self) -> Option<u64> {
        let mut writing = 0;
        let mut taken: Vec<(&str, Use)> = Vec::new();
        let mut queue: Vec<(u64, &Entry)> = Vec::new();
        for (&id, entry) in &self.jobs {
            match entry.stage {
                Stage::Running(_) => {
                    writing += usize::from(entry.using != Use::Read);
                    taken.push((&entry.url, entry.using));
                }
                Stage::Queued(_) => queue.push((id, entry)),
                Stage::Ended => {}
            }
        }
        queue.sort_by_key(|(id, entry)| (entry.job.scheduled, *id));
        for (id, entry) in queue {
            let free = taken
                .iter()
                .all(|(url, using)| *url != entry.url || using.goes_with(entry.using));
            // Nobody has to wait for backups elsewhere to restore a file.
            if free && (entry.using == Use::Read || writing < self.most) {
                return Some(id);
            }
            taken.push((&entry.url, entry.using));
        }
        None
    }
}

#[derive(Clone)]
pub struct Jobs(Arc<Shared>);

struct Shared {
    inner: Mutex<Inner>,
    /// A job ended.
    ended: Condvar,
    store: Arc<Store>,
    notifier: Notifier,
    metrics: Arc<Metrics>,
    /// Where traces go.
    traces: Mutex<Option<String>>,
}

impl Jobs {
    pub fn new(
        store: Arc<Store>,
        notifier: Notifier,
        most: usize,
        metrics: Arc<Metrics>,
        traces: Option<String>,
    ) -> Result<Self> {
        let mut ended = store
            .history(None, None, ENDED)
            .map_err(|error| failure(FailureKind::Other, error))?;
        ended.reverse();
        let entry = |job: Job| {
            let entry = Entry {
                url: String::new(),
                using: Use::Read,
                stage: Stage::Ended,
                job,
            };
            (entry.job.id, entry)
        };
        let jobs: BTreeMap<_, _> = ended.into_iter().map(entry).collect();
        Ok(Self(Arc::new(Shared {
            inner: Mutex::new(Inner {
                last: jobs.keys().last().copied().unwrap_or(0),
                jobs,
                subscribers: Vec::new(),
                awake: None,
                stopping: false,
                most,
            }),
            ended: Condvar::new(),
            store,
            notifier,
            metrics,
            traces: Mutex::new(traces),
        })))
    }

    /// Settings that were changed. More jobs can start at once, and none that
    /// runs has to end.
    pub fn set(&self, most: usize, traces: Option<String>) {
        *self.0.traces.lock().unwrap() = traces;
        let mut inner = self.lock();
        inner.most = most;
        self.advance(&mut inner);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.inner.lock().unwrap()
    }

    pub fn list(&self) -> Vec<Job> {
        self.lock().list()
    }

    /// How many run, and how many wait.
    pub fn count(&self) -> (usize, usize) {
        let inner = self.lock();
        let queued = inner.jobs.values();
        let queued = queued.filter(|it| matches!(it.stage, Stage::Queued(_)));
        (inner.running(), queued.count())
    }

    /// Whether a scheduled job of this kind for this plan has not ended.
    pub fn is_busy(&self, plan: &str, kind: &str) -> bool {
        self.lock().jobs.values().any(|it| {
            !matches!(it.stage, Stage::Ended)
                && it.job.scheduled
                && it.job.kind == kind
                && it.job.plan.as_deref() == Some(plan)
        })
    }

    /// The state now, after which `subscriber` gets every change.
    pub fn subscribe(&self, subscriber: Subscriber) -> Vec<Job> {
        let mut inner = self.lock();
        inner.subscribers.push(subscriber);
        inner.list()
    }

    pub fn start(&self, config: &Config, request: Value) -> Result<Job> {
        self.add(Work::new(config, request)?, None, false)
    }

    /// Try to restore from one destination of a plan.
    pub fn drill(
        &self,
        config: &Config,
        plan: &Ready,
        repository: &str,
        scheduled: bool,
    ) -> Result<Job> {
        let request = serde_json::to_value(plan.drill(repository));
        let request = request.map_err(|error| failure(FailureKind::Other, error))?;
        let work = Work::new(config, request)?;
        self.add(work, Some(plan.plan.name.clone()), scheduled)
    }

    /// Back up one destination of a plan, and then keep what its retention says.
    pub fn run(
        &self,
        config: &Config,
        plan: &Ready,
        repository: &str,
        full: bool,
        scheduled: bool,
    ) -> Result<Job> {
        let work = |request: Request| {
            let request = serde_json::to_value(request);
            Work::new(
                config,
                request.map_err(|error| failure(FailureKind::Other, error))?,
            )
        };
        let mut backup = work(plan.backup(repository, full))?;
        backup.full = full;
        backup.then = plan.retain(repository).map(work).transpose()?.map(Box::new);
        self.add(backup, Some(plan.plan.name.clone()), scheduled)
    }

    fn add(&self, work: Work, plan: Option<String>, scheduled: bool) -> Result<Job> {
        let mut inner = self.lock();
        if inner.stopping {
            return Err(failure(FailureKind::Other, "the daemon is stopping"));
        }
        inner.last += 1;
        let job = Job {
            id: inner.last,
            kind: kind(&work.request).to_owned(),
            repository: work.name.clone(),
            plan,
            scheduled,
            state: State::Queued,
            started: Timestamp::now().to_string(),
            finished: None,
            progress: Progress::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        };
        let plan = job
            .plan
            .as_ref()
            .map(|plan| format!(" for the plan {plan}"));
        log_job(
            Severity::Info,
            &job,
            format!(
                "job {}: {} with {}{}",
                job.id,
                job.kind,
                job.repository,
                plan.unwrap_or_default()
            ),
        );
        let entry = Entry {
            job: job.clone(),
            url: work.url.clone(),
            using: Use::of(&work.request),
            stage: Stage::Queued(Box::new(work)),
        };
        inner.jobs.insert(job.id, entry);
        self.advance(&mut inner);
        let job = inner.jobs.get(&job.id).map_or(job, |it| it.job.clone());
        if job.state == State::Queued {
            inner.push(&Push::Job(Box::new(job.clone())));
        }
        Ok(job)
    }

    /// Start all that can start.
    fn advance(&self, inner: &mut Inner) {
        while !inner.stopping
            && let Some(id) = inner.next()
        {
            let entry = inner.jobs.get_mut(&id).expect("it is in the queue");
            let Stage::Queued(work) = std::mem::replace(&mut entry.stage, Stage::Ended) else {
                unreachable!("only jobs in the queue come next");
            };
            let Work {
                name,
                url,
                request,
                access,
                full,
                then,
            } = *work;
            let measure = Measure {
                name,
                url,
                access: access.clone(),
            };
            entry.job.started = Timestamp::now().to_string();
            match engine::start(request, access) {
                Ok(handle) => {
                    entry.stage = Stage::Running(handle.control());
                    entry.job.state = State::Running;
                    let (jobs, job) = (self.clone(), entry.job.clone());
                    thread::spawn(move || jobs.follow(job, handle, full, then, &measure));
                }
                Err(error) => {
                    entry.job.state = State::Failed;
                    entry.job.error = Some(error.message());
                    entry.job.finished = Some(Timestamp::now().to_string());
                    let job = entry.job.clone();
                    self.record(&job, full, false);
                }
            }
            let job = entry.job.clone();
            if job.state == State::Running {
                self.tell(&job);
            }
            inner.push(&Push::Job(Box::new(job)));
            if inner.awake.is_none() && inner.running() > 0 {
                inner.awake = Some(Awake::new());
            }
        }
    }

    fn tell(&self, job: &Job) {
        if let Some(notice) = Notice::of(job) {
            self.0.notifier.tell(&notice);
        }
    }

    /// People hear of it, and clients show it.
    pub fn overdue(&self, notice: &Notice) {
        log(
            Severity::Warning,
            format!("{}. {}", notice.title, notice.text),
        );
        self.0.notifier.tell(notice);
        self.lock().push(&Push::Overdue {
            plan: notice.plan.clone(),
            repository: notice.repository.clone(),
            message: notice.text.clone(),
        });
    }

    /// Remember how a job ended.
    fn record(&self, job: &Job, full: bool, stopped: bool) {
        self.0.store.ended(job);
        self.0.metrics.ended(job);
        self.tell(job);
        if job.kind == "backup" {
            self.0.store.backed_up(job, full, stopped);
        }
        if job.kind == "drill" && stopped && job.state == State::Cancelled {
            self.0.store.not_drilled(job);
        }
    }

    /// End a job that has not started.
    fn drop_queued(&self, inner: &mut Inner, id: u64, why: Option<&str>) {
        let Some(entry) = inner.jobs.get_mut(&id) else {
            return;
        };
        entry.stage = Stage::Ended;
        entry.job.state = State::Cancelled;
        entry.job.finished = Some(Timestamp::now().to_string());
        entry.job.error = why.map(str::to_owned);
        let job = entry.job.clone();
        log_job(Severity::Info, &job, format!("job {id}: Cancelled"));
        self.record(&job, false, why.is_some());
        inner.push(&Push::Job(Box::new(job)));
    }

    pub fn cancel(&self, id: u64) -> Result<()> {
        let mut inner = self.lock();
        if let Stage::Running(control) = &inner.entry(id)?.stage {
            control.cancel();
        } else {
            self.drop_queued(&mut inner, id, None);
            // It can have kept others waiting.
            self.advance(&mut inner);
        }
        Ok(())
    }

    pub fn answer(&self, id: u64, question: u64, answer: Value) -> Result<()> {
        // The type has no form for a password, so none can come this way.
        let answer: Answer =
            serde_json::from_value(answer).map_err(|error| failure(FailureKind::Invalid, error))?;
        let control = match &self.lock().entry(id)?.stage {
            Stage::Running(control) => control.clone(),
            _ => {
                return Err(failure(
                    FailureKind::Invalid,
                    format!("job {id} has not started"),
                ));
            }
        };
        control
            .answer(QuestionId(question), answer)
            .map_err(|error| failure(FailureKind::Invalid, error))
    }

    /// Start no more jobs and end those that run. A backup writes a checkpoint.
    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.stopping = true;
        inner.push(&Push::Stopping);
        let mut queued = Vec::new();
        for (&id, entry) in &inner.jobs {
            match &entry.stage {
                Stage::Running(control) => control.cancel(),
                Stage::Queued(_) => queued.push(id),
                Stage::Ended => {}
            }
        }
        for id in queued {
            self.drop_queued(&mut inner, id, Some("the daemon stopped before it began"));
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
        if let Some(entry) = inner.jobs.get_mut(&job.id) {
            entry.job.clone_from(job);
        }
        inner.push(&Push::Job(Box::new(job.clone())));
    }

    fn say(&self, job: &Job, level: Level, message: String) {
        let severity = match level {
            Level::Warning => Severity::Warning,
            Level::Info | Level::Detail => Severity::Info,
        };
        log_job(severity, job, format!("job {}: {message}", job.id));
        self.push_log(job.id, level, message);
    }

    fn push_log(&self, job: u64, level: Level, message: String) {
        let push = Push::Log {
            job,
            level,
            message,
        };
        self.lock().push(&push);
    }

    fn follow(
        &self,
        mut job: Job,
        handle: JobHandle,
        full: bool,
        then: Option<Box<Work>>,
        measure: &Measure,
    ) {
        let mut told = Instant::now();
        // Whether there is news that waits for its time.
        let mut news = false;
        let mut phases = Phases::new();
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
            if let Event::Phase(phase) = &event {
                phases.push((phase_name(phase), Timestamp::now()));
            }
            match event {
                Event::Warning(warning) => {
                    job.warnings += 1;
                    self.say(&job, Level::Warning, warning.message);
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
                event => {
                    if let Event::PartUploaded { part, bytes } = &event {
                        let part = part.get(..12).unwrap_or(part);
                        let message = format!("stored part {part}, {bytes} bytes");
                        self.push_log(job.id, Level::Detail, message);
                    }
                    count(&mut job, event);
                }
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
            &job,
            match job.state {
                State::Failed | State::Partial => Level::Warning,
                _ => Level::Info,
            },
            message,
        );
        let traces = self.0.traces.lock().unwrap().clone();
        if let Some(url) = &traces {
            traces::send(&self.0.notifier, url, &job, &phases);
        }
        let mut inner = self.lock();
        // Before anybody hears of it, so that they find it in the history.
        let stopping = inner.stopping;
        self.record(&job, full, stopping);
        if let Some(entry) = inner.jobs.get_mut(&job.id) {
            entry.job.clone_from(&job);
            entry.stage = Stage::Ended;
        }
        inner.push(&Push::Job(Box::new(job.clone())));
        let ended: Vec<u64> = inner
            .jobs
            .iter()
            .filter(|(_, it)| matches!(it.stage, Stage::Ended))
            .map(|(&id, _)| id)
            .collect();
        for id in &ended[..ended.len().saturating_sub(ENDED)] {
            inner.jobs.remove(id);
        }
        self.advance(&mut inner);
        drop(inner);
        let last = then.is_none();
        if matches!(job.state, State::Succeeded | State::Partial)
            && let Some(then) = then
        {
            // Only a stop can refuse it, and the next backup makes up for it.
            let _ = self.add(*then, job.plan.clone(), job.scheduled);
        }
        // A prune comes next, or the size is known well enough.
        if last && matches!(job.state, State::Succeeded | State::Partial) {
            self.measure(measure, &job.kind);
        }
        let mut inner = self.lock();
        let awake = (inner.running() == 0).then(|| inner.awake.take());
        drop(inner);
        self.0.ended.notify_all();
        // This waits for a process, so nobody else should have to.
        drop(awake);
    }
}

/// What it takes to look into a repository again.
struct Measure {
    name: String,
    url: String,
    access: Access,
}

impl Jobs {
    fn measure(&self, what: &Measure, kind: &str) {
        let known = self.0.store.sizes().remove(&what.name);
        let time = known.and_then(|size| size.measured.parse::<Timestamp>().ok());
        let recent = time.is_some_and(|time| {
            let age = time.duration_until(Timestamp::now());
            !age.is_negative() && age.unsigned_abs() < MEASURE
        });
        if matches!(kind, "restore" | "dump" | "check" | "drill") || (recent && kind == "backup") {
            return;
        }
        match size(what) {
            Ok(size) => self.0.store.measured(&what.name, size),
            // Another job can have deleted something meanwhile. The next one measures again.
            Err(error) => log(
                Severity::Info,
                format!("cannot tell how big {} is: {error}", what.name),
            ),
        }
    }
}

fn size(what: &Measure) -> xb_core::job::Result<Size> {
    let access = &what.access;
    let repo = access.open(Path::new(&what.url), &mut |_| Ok(None))?;
    let all = snapshots::list(&repo, access.caches(&repo).ok().as_ref())?;
    let stats = stats::stats(&repo, &all, &|_, _| {})?;
    let every = stats.history.len().div_ceil(POINTS).max(1);
    // With the last one.
    let mut growth: Vec<_> = stats.history.iter().rev().step_by(every).collect();
    growth.reverse();
    Ok(Size {
        measured: Timestamp::now().to_string(),
        snapshots: stats.total.snapshots,
        restore_bytes: stats.total.restore_bytes,
        content_bytes: stats.total.content_bytes,
        stored_bytes: stats.total.stored_bytes,
        parts: stats.total.parts,
        encrypted: Some(repo.config().encryption != Encryption::Off),
        immutable: immutable(repo.config().object_lock),
        growth: growth
            .into_iter()
            .map(|it| (it.time.clone(), it.stored_bytes))
            .collect(),
    })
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
        Event::Drilled(report) => {
            let estimate = report.estimate().map(|time| time.as_millis() as u64);
            job.drill = Some(Drilled {
                full: report.full,
                files: report.files,
                bytes: report.bytes,
                millis: report.millis,
                estimate_millis: estimate,
            });
            job.snapshot = Some(report.snapshot);
        }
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
    job.snapshot = result.snapshot.or_else(|| job.snapshot.take());
    job.error = result.error.map(|error| error.message);
}

fn kind(request: &Request) -> &'static str {
    match request {
        Request::Backup { .. } => "backup",
        Request::Restore { .. } => "restore",
        Request::Dump { .. } => "dump",
        Request::Check { .. } => "check",
        Request::Drill { .. } => "drill",
        Request::Prune { .. } => "prune",
        Request::Retain { .. } => "retain",
        Request::ImportTar { .. } => "import_tar",
        Request::RepairIndex { .. } | Request::RepairSnapshots { .. } => "repair",
        Request::Rewrite { .. } | Request::Rekey { .. } => "rewrite",
        Request::Replicate { .. } => "replicate",
        _ => "other",
    }
}

/// Put the address of the repository in the place of its name.
pub(crate) fn resolve(config: &Config, mut request: Value) -> Result<(Repository, Request)> {
    let invalid = |message: String| failure(FailureKind::Invalid, message);
    let Some(Value::String(name)) = request.get("repo").cloned() else {
        return Err(invalid("the request names no repository".into()));
    };
    let repository = config.repository(&name)?;
    request["repo"] = repository.url.clone().into();
    if let Some(Value::String(name)) = request.get("destination").cloned() {
        request["destination"] = config.repository(&name)?.url.into();
    }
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
        Request::Restore { target, .. } | Request::Dump { target, .. } => paths.push(target),
        Request::ImportTar { tar, .. } => paths.push(tar),
        Request::Drill { options, .. } => paths.extend(&options.scratch),
        _ => {}
    }
    if let Some(path) = paths.iter().find(|path| !path.0.is_absolute()) {
        return Err(invalid(format!(
            "`{}` is not a path from the root",
            path.0.display()
        )));
    }
    if matches!(&request, Request::Replicate { every: Some(_), .. }) {
        return Err(invalid(
            "a job of the daemon ends, so it cannot replicate again and again".into(),
        ));
    }
    if input.is_some_and(|input| input.command.is_empty()) {
        return Err(invalid(
            "the daemon has no standard input to back up".into(),
        ));
    }
    Ok((repository, request))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner(most: usize) -> Inner {
        Inner {
            last: 0,
            jobs: BTreeMap::new(),
            subscribers: Vec::new(),
            awake: None,
            stopping: false,
            most,
        }
    }

    fn job(id: u64, scheduled: bool, state: State) -> Job {
        Job {
            id,
            kind: String::new(),
            repository: String::new(),
            plan: None,
            scheduled,
            state,
            started: String::new(),
            finished: None,
            progress: Progress::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        }
    }

    impl Inner {
        fn queue(&mut self, url: &str, using: Use, scheduled: bool) -> u64 {
            self.last += 1;
            let work = Work {
                name: String::new(),
                url: url.into(),
                request: Request::Unlock { repo: url.into() },
                access: Access::default(),
                full: false,
                then: None,
            };
            let entry = Entry {
                job: job(self.last, scheduled, State::Queued),
                url: url.into(),
                using,
                stage: Stage::Queued(Box::new(work)),
            };
            self.jobs.insert(self.last, entry);
            self.last
        }

        /// Start all that can start.
        fn begin(&mut self) -> Vec<u64> {
            let mut begun = Vec::new();
            while let Some(id) = self.next() {
                // This one is never cancelled or asked.
                let request = Request::Unlock { repo: "x".into() };
                let handle = xb_core::job::start(request, |_, _| Ok(())).unwrap();
                self.jobs.get_mut(&id).unwrap().stage = Stage::Running(handle.control());
                begun.push(id);
            }
            begun
        }

        fn end(&mut self, id: u64) {
            self.jobs.get_mut(&id).unwrap().stage = Stage::Ended;
        }
    }

    #[test]
    fn one_job_writes_and_a_prune_is_alone() {
        let mut inner = inner(10);
        let backup = inner.queue("a", Use::Write, true);
        let second = inner.queue("a", Use::Write, true);
        let other = inner.queue("b", Use::Write, true);
        let restore = inner.queue("a", Use::Read, false);
        assert_eq!(inner.begin(), [restore, backup, other]);
        let prune = inner.queue("a", Use::Alone, true);
        inner.end(backup);
        assert_eq!(inner.begin(), [second]);
        inner.end(second);
        // Later jobs must not keep prune from its turn.
        let check = inner.queue("a", Use::Read, true);
        assert_eq!(inner.begin(), [0; 0]);
        inner.end(restore);
        assert_eq!(inner.begin(), [prune]);
        let restore = inner.queue("a", Use::Read, false);
        assert_eq!(inner.begin(), [0; 0]);
        inner.end(prune);
        assert_eq!(inner.begin(), [restore, check]);
    }

    #[test]
    fn people_come_first_and_restores_wait_for_no_other_repository() {
        let mut inner = inner(1);
        let first = inner.queue("a", Use::Write, true);
        assert_eq!(inner.begin(), [first]);
        let scheduled = inner.queue("b", Use::Write, true);
        let asked = inner.queue("c", Use::Write, false);
        let restore = inner.queue("d", Use::Read, true);
        assert_eq!(inner.begin(), [restore]);
        inner.end(first);
        assert_eq!(inner.begin(), [asked]);
        inner.end(asked);
        assert_eq!(inner.begin(), [scheduled]);
    }
}
