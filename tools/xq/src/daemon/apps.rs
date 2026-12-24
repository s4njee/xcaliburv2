//! Services (plan.md QD) in the daemon: defining, starting and stopping them, what happens when
//! one ends, health checks, watched files, rolling reloads, and the samples `xq ps` shows.
//!
//! A service is a job whose `spec.service` is set, one job for each instance. Its row stays while
//! it is defined. It is queued, running or paused while it should run, so that the ledger says
//! what to start after a crash or a reboot; and killed, failed or succeeded once it should not.

use std::collections::{BTreeMap, VecDeque};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::*;
use crate::proto::{Sample, ServiceView};
use crate::services::{self, Next};
use crate::spec::Watch;

type Fail = (String, i32);

/// How long a reload waits for an instance to be ready before it gives up on the others.
const READY_WAIT: Duration = Duration::from_secs(60);
/// How long an instance without health checks must stay up before the next is restarted.
const SETTLE_MS: i64 = 1_000;

fn app(job: &Job) -> &str {
    job.spec.service.as_ref().map_or("", |s| &s.app)
}

/// `web`, `web-2`, or a nameless one's id.
fn name(job: &Job) -> String {
    job.name
        .clone()
        .unwrap_or_else(|| format!("job {}", job.id))
}

pub(super) fn checked(job: &Job) -> bool {
    job.spec
        .service
        .as_ref()
        .is_some_and(|s| s.health.is_some())
}

// ------------------------------------------------------------------------------------------- defining

/// The variables given with `-e`: the only part of the environment that makes a definition new.
fn given(env: &[(Vec<u8>, Vec<u8>)]) -> Vec<&(Vec<u8>, Vec<u8>)> {
    let mut out: Vec<_> = env
        .iter()
        .filter(|(k, _)| k.starts_with(remote::PASS.as_bytes()))
        .collect();
    out.sort();
    out
}

fn same(old: &Job, new: &NewJob) -> bool {
    old.argv == new.argv
        && old.shell == new.shell
        && old.cwd == new.cwd
        && old.group == new.group
        && old.immediate == new.immediate
        && old.label == new.label
        && old.on == new.on
        && old.timeout_ms == new.timeout_ms
        && old.hooks == new.hooks
        && old.notify == new.notify
        && old.spec == new.spec
        // In a project file, `after` names entries, whose jobs change from one `up` to the next.
        && (new.spec.project.is_some() || old.after == new.after)
        && given(&old.env) == given(&new.env)
}

/// Makes a service of `jobs`, its instances: adds what is missing, changes and restarts what
/// differs, takes away instances there are too many of. Returns its jobs' ids and what happened.
pub(super) fn define(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    mut jobs: Vec<NewJob>,
) -> Result<(Vec<i64>, Vec<String>), Fail> {
    let first = jobs
        .first()
        .ok_or_else(|| usage("a service needs a command"))?;
    let service = first
        .spec
        .service
        .as_ref()
        .filter(|s| !s.app.is_empty())
        .ok_or_else(|| usage("a service needs a name"))?;
    let app = service.app.clone();
    ledger::valid_name(&app).map_err(usage)?;
    let existing = inner.ledger.service(&app).map_err(failed)?;
    if let Some(other) = existing
        .iter()
        .find(|j| j.spec.project != first.spec.project)
    {
        let of = match &other.spec.project {
            Some(file) => format!("a service of {file}"),
            None => "a service started with xq start".into(),
        };
        return Err((
            format!("{app} is already {of}; xq stop and xq remove it, or use another name"),
            x_term::exit::REFUSED,
        ));
    }
    if existing.is_empty()
        && let Some(job) = inner.ledger.job_by_name(&app).map_err(failed)?
        && !job.state.finished()
    {
        return Err((
            format!("job {} is already called {app}", job.id),
            x_term::exit::REFUSED,
        ));
    }
    for job in &mut jobs {
        validate_job(inner, job)?;
    }
    let mut ids = Vec::new();
    let mut lines = Vec::new();
    for job in &jobs {
        let instance = job.spec.service.as_ref().map_or(0, |s| s.instance);
        let title = job.name.clone().unwrap_or_default();
        let old = existing.iter().find(|j| {
            j.spec
                .service
                .as_ref()
                .is_some_and(|s| s.instance == instance)
        });
        let Some(old) = old else {
            let id = inner.ledger.add(job, now_ms()).map_err(add_failure)?;
            emit_id(shared, inner, id, "added");
            ids.push(id);
            lines.push(format!("{title} started (job {id})"));
            continue;
        };
        ids.push(old.id);
        let same = same(old, job);
        if same && !old.state.finished() {
            lines.push(format!("{title} is unchanged"));
            continue;
        }
        inner.ledger.redefine(old.id, job).map_err(add_failure)?;
        let old = inner
            .ledger
            .job(old.id)
            .map_err(failed)?
            .unwrap_or_default();
        if old.state.finished() {
            start_again(shared, inner, &old).map_err(add_failure)?;
            lines.push(format!("{title} started (job {})", old.id));
        } else {
            restart(shared, inner, &old).map_err(failed)?;
            lines.push(format!("{title} changed: restarting"));
        }
    }
    for old in existing.iter().filter(|j| !ids.contains(&j.id)) {
        remove(shared, inner, old).map_err(failed)?;
        lines.push(format!("{} removed", name(old)));
    }
    Ok((ids, lines))
}

/// Stops an instance and forgets it.
fn remove(shared: &Arc<Shared>, inner: &mut Inner, job: &Job) -> Result<(), String> {
    if stop_job(shared, inner, job.id, Ending::Remove) {
        return Ok(());
    }
    forget(shared, inner, job)
}

fn forget(shared: &Shared, inner: &mut Inner, job: &Job) -> Result<(), String> {
    emit(shared, job, "removed");
    inner.ledger.remove(job.id)?;
    logs::remove(&shared.paths.log(job.id));
    Ok(())
}

pub(super) fn start_again(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: &Job,
) -> Result<String, String> {
    if job.spec.service.is_none() {
        return Err(format!(
            "job {} is not a service; xq restart queues it again",
            job.title()
        ));
    }
    if job.state.active() {
        return Ok(format!("{} is already running", name(job)));
    }
    inner.fresh.insert(job.id, now_ms());
    if job.state == State::Queued {
        inner.ledger.start_now(job.id)?;
    } else {
        inner.ledger.requeue(job.id, true)?;
    }
    emit_id(shared, inner, job.id, "queued");
    Ok(format!("{} started", name(job)))
}

pub(super) fn restart(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: &Job,
) -> Result<String, String> {
    if !job.state.active() {
        return start_again(shared, inner, job);
    }
    inner.fresh.insert(job.id, now_ms());
    let stopping = inner.running.get(&job.id).and_then(|r| r.ending);
    // One that is already on its way out for another reason starts again all the same.
    if stopping.is_some() {
        if let Some(running) = inner.running.get_mut(&job.id) {
            running.ending = Some(Ending::Restart);
        }
    } else {
        stop_job(shared, inner, job.id, Ending::Restart);
    }
    Ok(format!("{} restarting", name(job)))
}

pub(super) fn stop(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    refs: Vec<String>,
    all: bool,
) -> Handled {
    let refs = if all {
        let services = inner.ledger.services().map_err(failed)?;
        let live = services.iter().filter(|j| !j.state.finished());
        live.map(|j| j.id.to_string()).collect()
    } else {
        refs
    };
    if refs.is_empty() {
        return done(vec!["no service is running".into()]);
    }
    each(inner, &refs, |inner, job| {
        if job.spec.service.is_none() {
            return Err(format!(
                "job {} is not a service; xq kill stops it",
                job.title()
            ));
        }
        stop_one(shared, inner, job)
    })
}

fn stop_one(shared: &Arc<Shared>, inner: &mut Inner, job: &Job) -> Result<String, String> {
    if job.state == State::Queued {
        finish(shared, inner, job.id, &End::new(State::Killed))?;
        Ok(format!("{} stopped", name(job)))
    } else if stop_job(shared, inner, job.id, Ending::Kill) {
        Ok(format!("{} stopping", name(job)))
    } else {
        Ok(format!("{} is not running", name(job)))
    }
}

// ----------------------------------------------------------------------------------------- project files

pub(super) fn up(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    project: &str,
    entries: Vec<Vec<NewJob>>,
) -> Handled {
    let mut known: HashMap<String, Vec<i64>> = HashMap::new();
    let mut lines = Vec::new();
    let mut apps = HashSet::new();
    for mut jobs in entries {
        for job in &mut jobs {
            job.after.clear();
            for word in &job.spec.after {
                match known.get(word) {
                    Some(ids) => job.after.extend(ids),
                    None => {
                        let found = resolve(&inner.ledger, std::slice::from_ref(word))?;
                        job.after.extend(found.iter().map(|(id, _)| id));
                    }
                }
            }
        }
        let Some(first) = jobs.first() else { continue };
        if let Some(service) = &first.spec.service {
            let app = service.app.clone();
            let (ids, said) = define(shared, inner, jobs)?;
            lines.extend(said);
            apps.insert(app.clone());
            known.insert(app, ids);
            continue;
        }
        // A job runs at each `up`, unless the one from before has not finished.
        let title = first.name.clone().unwrap_or_default();
        let before = inner.ledger.job_by_name(&title).map_err(failed)?;
        if let Some(before) = before.filter(|j| !j.state.finished()) {
            if before.spec.project.as_deref() != Some(project) {
                return Err((
                    format!("job {} is already called {title}", before.id),
                    x_term::exit::REFUSED,
                ));
            }
            lines.push(format!("{title} has not finished (job {})", before.id));
            known.insert(title, vec![before.id]);
            continue;
        }
        for job in jobs {
            let Response::Added { id } = add(shared, inner, job)? else {
                continue;
            };
            lines.push(format!("{title} queued (job {id})"));
            known.entry(title.clone()).or_default().push(id);
        }
    }
    let services = inner.ledger.services().map_err(failed)?;
    for old in services
        .iter()
        .filter(|j| j.spec.project.as_deref() == Some(project) && !apps.contains(app(j)))
    {
        remove(shared, inner, old).map_err(failed)?;
        lines.push(format!("{} removed: it is not in the file now", name(old)));
    }
    done(lines)
}

pub(super) fn down(shared: &Arc<Shared>, inner: &mut Inner, project: &str) -> Handled {
    let mut services = inner.ledger.services().map_err(failed)?;
    services.retain(|j| j.spec.project.as_deref() == Some(project));
    if services.is_empty() {
        return Err((
            format!("no service came from {project}"),
            x_term::exit::NO_INPUT,
        ));
    }
    let mut lines = Vec::new();
    for job in services.iter().filter(|j| !j.state.finished()) {
        lines.push(stop_one(shared, inner, job).map_err(failed)?);
    }
    if lines.is_empty() {
        lines.push("its services are stopped already".into());
    }
    done(lines)
}

// --------------------------------------------------------------------------------------------- running

/// A process of a job started: its health checks, and the samples.
pub(super) fn started(shared: &Arc<Shared>, inner: &Inner, job: &Job, began_ms: i64) {
    if !shared.sampling.swap(true, Ordering::Relaxed) {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("samples".into())
            .spawn(move || sample(&shared));
    }
    if let Some(health) = job.spec.service.as_ref().and_then(|s| s.health.clone()) {
        let (shared, job, config) = (shared.clone(), job.clone(), inner.config.clone());
        let _ = std::thread::Builder::new()
            .name(format!("health-{}", job.id))
            .spawn(move || watch_health(&shared, &job, began_ms, &health, &config));
    }
}

/// The run of job `id` that began at `began_ms`, if it still runs.
fn running_since(inner: &mut Inner, id: i64, began_ms: i64) -> Option<&mut Running> {
    let running = inner.running.get_mut(&id);
    running.filter(|r| r.started_ms == began_ms)
}

/// Checks one process of a service until it ends (QD-7).
fn watch_health(
    shared: &Arc<Shared>,
    job: &Job,
    began_ms: i64,
    health: &crate::spec::Health,
    config: &Config,
) {
    let began = Instant::now();
    let (mut passed, mut failures) = (false, 0);
    loop {
        let every = Duration::from_millis(health.interval_ms.max(1) as u64);
        // Often until it is up: others may wait for it.
        let mut left = if passed {
            every
        } else {
            every.min(Duration::from_millis(500))
        };
        while !left.is_zero() {
            let slice = left.min(Duration::from_millis(500));
            std::thread::sleep(slice);
            left -= slice;
            let mut inner = shared.lock();
            if running_since(&mut inner, job.id, began_ms).is_none_or(|r| r.ending.is_some()) {
                return;
            }
        }
        let result = services::check(health, || {
            let mut shell = Command::new("/bin/sh");
            let env = environment(job, config).unwrap_or_default();
            let os = std::ffi::OsStr::from_bytes;
            shell
                .current_dir(os(&job.cwd))
                .env_clear()
                .envs(env.iter().map(|(k, v)| (os(k), os(v))));
            shell
        });
        let mut inner = shared.lock();
        let paused = inner
            .ledger
            .job(job.id)
            .is_ok_and(|j| j.is_none_or(|j| j.state == State::Paused));
        let Some(running) =
            running_since(&mut inner, job.id, began_ms).filter(|r| r.ending.is_none())
        else {
            return;
        };
        match result {
            Ok(()) => {
                failures = 0;
                if !passed {
                    passed = true;
                    running.ready = true;
                    emit_id(shared, &inner, job.id, "ready");
                    drop(inner);
                    shared.wake.notify_all();
                }
            }
            Err(e) if !paused => {
                if passed || began.elapsed().as_millis() as i64 >= health.start_ms {
                    failures += 1;
                }
                if failures >= health.failures {
                    note(
                        shared,
                        job.id,
                        &format!("\n[xq: unhealthy ({e}): restarting]\n"),
                    );
                    stop_job(shared, &mut inner, job.id, Ending::Unhealthy);
                    return;
                }
            }
            Err(_) => {}
        }
    }
}

/// What follows the end of a service's process.
pub(super) fn attempt_ended(
    shared: &Shared,
    inner: &mut Inner,
    job: &Job,
    end: End,
    ending: Option<Ending>,
    uptime_ms: i64,
) -> Result<(), String> {
    let id = job.id;
    let Some(service) = &job.spec.service else {
        return Ok(());
    };
    match ending {
        Some(Ending::Kill) => return finish(shared, inner, id, &end),
        Some(Ending::Remove) => return forget(shared, inner, job),
        Some(Ending::Restart) => {
            note(shared, id, "\n[xq: restarting]\n");
            inner.ledger.again(id, &end, None, 0)?;
            emit_id(shared, inner, id, "restarting");
            return Ok(());
        }
        _ => {}
    }
    let now = now_ms();
    let since = (now - service.within_ms).max(inner.fresh.get(&id).copied().unwrap_or(0));
    let ends = inner.ledger.ends_since(id, since)?;
    let how = match (end.state, end.code, end.signal, &end.reason) {
        (_, _, _, Some(reason)) => reason.clone(),
        (State::TimedOut, ..) => "timed out".into(),
        (_, Some(code), ..) => format!("exited with {code}"),
        (_, None, Some(signal), _) => format!("ended by signal {signal}"),
        _ => "ended".into(),
    };
    match services::next(service, end.state, uptime_ms, job.failures, ends) {
        Next::Again { delay_ms, failures } => {
            note(
                shared,
                id,
                &format!("\n[xq: {how}; starts again in {}]\n", short(delay_ms)),
            );
            inner
                .ledger
                .again(id, &end, Some(now + delay_ms), failures)?;
            emit_id(shared, inner, id, "restarting");
            Ok(())
        }
        Next::Change => {
            note(
                shared,
                id,
                &format!("\n[xq: {how}; runs again when a file changes]\n"),
            );
            inner.ledger.again(id, &end, Some(ledger::HELD), 0)?;
            emit_id(shared, inner, id, "waiting");
            Ok(())
        }
        Next::End => finish(shared, inner, id, &end),
        Next::Errored(reason) => {
            note(shared, id, &format!("\n[xq: {how}; {reason}: gave up]\n"));
            let end = End {
                state: State::Failed,
                reason: Some(reason),
                ..end
            };
            finish(shared, inner, id, &end)
        }
    }
}

// --------------------------------------------------------------------------------------------- watching

pub(super) struct Watcher {
    what: (Vec<u8>, Watch),
    /// Dropping it ends the thread.
    _stop: mpsc::Sender<()>,
}

/// Watches the files of each service that should run, and no others (QD-4).
pub(super) fn sync_watchers(shared: &Arc<Shared>, inner: &mut Inner, live: &[Job]) {
    let wanted: HashMap<i64, (Vec<u8>, Watch)> = live
        .iter()
        .filter_map(|j| {
            let watch = j.spec.service.as_ref()?.watch.clone()?;
            Some((j.id, (j.cwd.clone(), watch)))
        })
        .collect();
    inner
        .watchers
        .retain(|id, watcher| wanted.get(id) == Some(&watcher.what));
    for (id, what) in wanted {
        if inner.watchers.contains_key(&id) {
            continue;
        }
        let (stop, stopped) = mpsc::channel();
        let (thread, (folder, watch)) = (shared.clone(), what.clone());
        let _ = std::thread::Builder::new()
            .name(format!("watch-{id}"))
            .spawn(move || {
                let folder = PathBuf::from(std::ffi::OsStr::from_bytes(&folder));
                let result = services::watch(&folder, &watch, &stopped, |path| {
                    changed(&thread, id, &folder, path);
                });
                if let Err(e) = result {
                    note(&thread, id, &format!("\n[xq: {e}: not watched]\n"));
                }
            });
        inner.watchers.insert(id, Watcher { what, _stop: stop });
    }
}

fn changed(shared: &Arc<Shared>, id: i64, folder: &Path, path: &Path) {
    let folder = folder.canonicalize().unwrap_or_else(|_| folder.into());
    let shown = path.strip_prefix(&folder).unwrap_or(path).display();
    let mut inner = shared.lock();
    let Ok(Some(job)) = inner.ledger.job(id) else {
        return;
    };
    let waiting = job.state == State::Queued && job.start_at_ms == Some(ledger::HELD);
    let running = inner.running.get(&id).is_some_and(|r| r.ending.is_none());
    if !waiting && !running {
        // About to start as it is.
        return;
    }
    note(shared, id, &format!("\n[xq: {shown} changed]\n"));
    if let Err(e) = restart(shared, &mut inner, &job) {
        eprintln!("xq: job {id}: {e}");
    }
    drop(inner);
    shared.wake.notify_all();
}

// ---------------------------------------------------------------------------------------------- reload

/// Restarts services one instance after another (QD-6): the next one only once the one before is
/// ready, so that a service with several never goes away. One with a reload signal gets that.
pub(super) fn reload(shared: &Arc<Shared>, refs: &[String]) -> Result<Vec<String>, Fail> {
    let ids: Vec<i64> = {
        let inner = shared.lock();
        let targets = resolve(&inner.ledger, refs)?;
        targets.into_iter().map(|(id, _)| id).collect()
    };
    let mut lines = Vec::new();
    for id in ids {
        let before = {
            let mut inner = shared.lock();
            let job = inner
                .ledger
                .job(id)
                .map_err(failed)?
                .ok_or_else(|| (format!("no job {id}"), x_term::exit::NO_INPUT))?;
            let Some(service) = &job.spec.service else {
                return Err(usage(format!("job {} is not a service", job.title())));
            };
            if !job.state.active() {
                return Err((
                    format!("{} is not running; xq start starts it", name(&job)),
                    x_term::exit::REFUSED,
                ));
            }
            if let (Some(signal), Some(running)) = (&service.reload_signal, inner.running.get(&id))
            {
                signal_job(running, spec::signal(signal).unwrap_or(libc::SIGHUP));
                lines.push(format!("{}: sent {signal}", name(&job)));
                continue;
            }
            restart(shared, &mut inner, &job).map_err(failed)?;
            job.attempts
        };
        shared.wake.notify_all();
        let deadline = Instant::now() + READY_WAIT;
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let inner = shared.lock();
            if inner.shutdown {
                return Err(failed("the daemon is stopping"));
            }
            let Some(job) = inner.ledger.job(id).map_err(failed)? else {
                return Err(failed("it was removed meanwhile"));
            };
            let title = name(&job);
            let up = now_ms() - job.started_ms.unwrap_or(i64::MAX);
            let ready = job.attempts > before
                && job.state == State::Running
                && inner.running.get(&id).is_some_and(|r| r.ready)
                && (checked(&job) || up >= SETTLE_MS);
            if ready {
                lines.push(format!("{title} reloaded"));
                break;
            }
            // It started and ended again: going on would take the others down too.
            let crashed = job.attempts > before && job.failures > 0;
            if job.state.finished() || crashed || Instant::now() > deadline {
                lines.push(format!(
                    "error: {title} did not come up; the rest were left as they are (xq log {title})"
                ));
                return Err((lines.join("\n"), x_term::exit::PARTIAL));
            }
        }
    }
    Ok(lines)
}

// ------------------------------------------------------------------------------------------- what runs

/// The last minutes of each running job (QD-11).
pub(super) type Samples = Mutex<HashMap<i64, VecDeque<Sample>>>;

const EVERY: Duration = Duration::from_secs(2);
const KEPT: usize = 150;

pub(super) fn forget_samples(shared: &Shared, id: i64) {
    let mut samples = shared.samples.lock().unwrap_or_else(|p| p.into_inner());
    samples.remove(&id);
}

/// Looks at every job on this machine, while there are any.
fn sample(shared: &Shared) {
    loop {
        let jobs: Vec<(i64, i32, Option<cgroup::Group>)> = {
            let inner = shared.lock();
            if inner.running.is_empty() || inner.shutdown {
                shared.sampling.store(false, Ordering::Relaxed);
                return;
            }
            let here = inner
                .running
                .iter()
                .filter_map(|(id, r)| match r.execution {
                    Execution::Process { pid } => Some((*id, pid, r.cgroup.clone())),
                    _ => None,
                });
            here.collect()
        };
        let now = now_ms();
        for (id, pid, group) in jobs {
            let from_group = group.and_then(|g| Some((g.usage()?.cpu_ms, g.memory()?)));
            let (cpu_ms, mem) = from_group.unwrap_or_else(|| process::group_use(pid));
            let mut samples = shared.samples.lock().unwrap_or_else(|p| p.into_inner());
            let kept = samples.entry(id).or_default();
            kept.push_back(Sample {
                ms: now,
                cpu_ms,
                mem,
            });
            if kept.len() > KEPT {
                kept.pop_front();
            }
        }
        std::thread::sleep(EVERY);
    }
}

/// CPU use in percent of one CPU, over the last two samples; and memory.
fn latest(shared: &Shared, id: i64) -> (Option<f64>, Option<u64>) {
    let samples = shared.samples.lock().unwrap_or_else(|p| p.into_inner());
    let Some(kept) = samples.get(&id) else {
        return (None, None);
    };
    let last = kept.back();
    let cpu = last.zip(kept.iter().rev().nth(1)).map(|(b, a)| {
        let wall = (b.ms - a.ms).max(1) as f64;
        b.cpu_ms.saturating_sub(a.cpu_ms) as f64 / wall * 100.0
    });
    (cpu, last.map(|s| s.mem))
}

/// The samples of every job there are some of.
pub(super) fn samples(shared: &Shared) -> Vec<(i64, Vec<Sample>)> {
    let samples = shared.samples.lock().unwrap_or_else(|p| p.into_inner());
    let kept = samples.iter();
    kept.map(|(id, kept)| (*id, kept.iter().copied().collect()))
        .collect()
}

fn status(inner: &Inner, job: &Job) -> &'static str {
    match job.state {
        State::Running if inner.running.get(&job.id).is_some_and(|r| r.ready) => "online",
        State::Running => "starting",
        State::Paused => "paused",
        State::Queued if job.start_at_ms == Some(ledger::HELD) => "watching",
        State::Queued if job.attempts > 0 && job.start_at_ms.is_some() => "restarting",
        State::Queued => "waiting",
        State::Succeeded => "exited",
        State::Killed | State::Interrupted => "stopped",
        State::Failed | State::TimedOut | State::Blocked => "errored",
    }
}

pub(super) fn statuses(inner: &Inner) -> Result<BTreeMap<String, u64>, Fail> {
    let mut out = BTreeMap::new();
    for job in inner.ledger.services().map_err(failed)? {
        *out.entry(status(inner, &job).to_string()).or_default() += 1;
    }
    Ok(out)
}

pub(super) fn list(shared: &Shared, inner: &mut Inner) -> Handled {
    let live = inner.ledger.live().map_err(failed)?;
    let whys = whys(inner, &live)?;
    let services = inner.ledger.services().map_err(failed)?;
    let services = services
        .into_iter()
        .map(|job| {
            let (cpu, mem) = latest(shared, job.id);
            ServiceView {
                status: status(inner, &job).into(),
                cpu,
                mem,
                log: shared.paths.log(job.id),
                job: view(inner, job, &whys),
            }
        })
        .collect();
    Ok(Response::Services { services })
}

/// `xq env`: the environment a job would start with, after changing its saved one.
pub(super) fn env(
    shared: &Shared,
    inner: &mut Inner,
    reference: &str,
    set: Vec<(Vec<u8>, Vec<u8>)>,
) -> Handled {
    let ids = resolve(&inner.ledger, &[reference.to_string()])?;
    let mut shown = None;
    for (id, _) in ids {
        let mut job = inner
            .ledger
            .job(id)
            .map_err(failed)?
            .ok_or_else(|| (format!("no job {id}"), x_term::exit::NO_INPUT))?;
        if !set.is_empty() {
            if job.state.active() && job.spec.service.is_none() {
                return Err((
                    format!("job {} has started; its environment is fixed", job.title()),
                    x_term::exit::REFUSED,
                ));
            }
            for (name, value) in &set {
                // As `-e` does: kept even if excluded, and passed to another host.
                let marker = [remote::PASS.as_bytes(), name].concat();
                job.env.retain(|(k, _)| k != name && *k != marker);
                job.env.push((name.clone(), value.clone()));
                job.env.push((marker, value.clone()));
            }
            inner.ledger.set_env(id, &job.env).map_err(failed)?;
            emit_id(shared, inner, id, "edited");
        }
        shown.get_or_insert(job);
    }
    let job = shown.ok_or_else(|| usage(format!("{reference} names no job")))?;
    let env = environment(&job, &inner.config).map_err(|e| (e, x_term::exit::NO_INPUT))?;
    Ok(Response::Env { env })
}
