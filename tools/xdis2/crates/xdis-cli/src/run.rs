//! `xdis2 job run --local`: tasks from the ledger, leases with epochs, a memory gate on encodes,
//! results recorded as they come, and a publish at the end.
//!
//! Exit codes (plan.md G2.3): 0 published; 1 failed; 20 stopped by a signal (verified chunks
//! stay, and a rerun goes on from them); 66 no such job; 69 this host's FFmpeg differs.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use x_term::exit;
use xdis_agent::{Agent, CancelToken, Manifest, Progress, TaskError};
use xdis_core::naming::SceneName;
use xdis_core::{JobState, Spec, TaskKind, TaskState};
use xdis_pipeline::{Layout, ResolvedTools};
use xdis_sched::{Memory, RESERVATION_WINDOW};
use xdis_store::{Artifact, JobRow, Store, TaskRow};

use crate::cli::{Env, RunArgs};
use xdis_fleet::{
    publish,
    tasks::{keep_reading, task_for, task_list, with_corrections},
};

/// `S01E05`, or the output's name.
fn label(spec: &Spec) -> String {
    let stem = spec
        .source
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let n = SceneName::parse(&stem);
    match (n.season, n.episode) {
        (Some(s), Some(e)) => format!("{} S{s:02}E{e:02}", spec.title),
        _ => spec
            .output
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or(stem),
    }
}

fn hms(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    match (s / 3600, s % 3600 / 60, s % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m{s:02}s"),
        (h, m, _) => format!("{h}h{m:02}m"),
    }
}

fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let t = secs % 86_400;
    format!("{:02}:{:02}:{:02} UTC", t / 3600, t % 3600 / 60, t % 60)
}

/// The scratch folder: `--scratch`, `[fleet] coordinator_scratch`, or the cache.
fn scratch(env: &Env, args: &RunArgs) -> Result<PathBuf> {
    if let Some(s) = &args.scratch {
        return Ok(s.clone());
    }
    if let Some(s) = &env.config.fleet.coordinator_scratch {
        return Ok(xdis_pipeline::tools::expand(&s.to_string_lossy()));
    }
    env.cache()
        .context("no cache folder for scratch; pass --scratch")
}

struct Running {
    kind: TaskKind,
    cancel: CancelToken,
}

type Outcome = (i64, i64, Result<Option<Manifest>, TaskError>);

pub(crate) fn run(env: &Env, args: &RunArgs) -> Result<i32> {
    if std::os::unix::net::UnixStream::connect(env.socket()).is_ok() {
        eprintln!("xdis2: a fleet daemon is already running; attach without --local");
        return Ok(exit::REFUSED);
    }
    let database = std::path::absolute(env.database()?)?;
    let _ledger_lock = xdis_fleet::socket::lock_ledger(&database)?;
    let mut store = env.store()?;
    let job = match store.job(args.job) {
        Ok(j) => j,
        Err(xdis_store::Error::NotFound(..)) => {
            eprintln!("xdis2: no job {}", args.job);
            return Ok(exit::NO_INPUT);
        }
        Err(e) => return Err(e.into()),
    };
    if store.submission_pending(job.id)? {
        eprintln!(
            "xdis2: job {} is waiting for xq to confirm submission",
            job.id
        );
        return Ok(exit::TEMP_FAIL);
    }
    match publish::recover(&mut store, job.id) {
        Ok(Some(target)) => println!("{}", target.display()),
        Ok(None) => {}
        Err(e) => {
            eprintln!("xdis2: job {}: {e}", job.id);
            return Ok(exit::REFUSED);
        }
    }
    let job = store.job(job.id)?;
    if job.state == JobState::Published {
        return already_published(&store, &job);
    }
    if matches!(job.state, JobState::Withdrawn) {
        eprintln!("xdis2: job {} was withdrawn", job.id);
        return Ok(exit::REFUSED);
    }
    if store.has_remote_mux(job.id)? {
        eprintln!(
            "xdis2: job {} collects its inputs on a remote mux host; run it through the fleet",
            job.id
        );
        return Ok(exit::REFUSED);
    }
    let spec = Arc::new(job.spec.clone());
    let tools = ResolvedTools::resolve(&env.config.tools.overlaid(&spec.tools));
    let version = tools.ffmpeg_version().context("run ffmpeg -version")?;
    if version != spec.ffmpeg_version {
        eprintln!(
            "xdis2: this host's FFmpeg is {version}; job {} was planned with {}. Install that build, or point [tools] at it",
            job.id, spec.ffmpeg_version
        );
        return Ok(exit::UNAVAILABLE);
    }
    if let Err(e) = publish::source_unchanged(&spec) {
        store.set_job_state(job.id, JobState::Failed, Some(&e)).ok();
        eprintln!("xdis2: job {}: {e}", job.id);
        return Ok(exit::PARTIAL);
    }
    if spec.output.exists() && store.replaced(job.id)?.is_none() {
        eprintln!(
            "xdis2: job {}: {} exists; xdis2 never replaces a file",
            job.id,
            spec.output.display()
        );
        return Ok(exit::REFUSED);
    }
    let layout = Layout::new(&scratch(env, args)?);
    let host = xdis_agent::host_name().unwrap_or_else(|| "local".into());
    let agent = Arc::new(Agent::new(&host, tools, layout).context("prepare scratch")?);

    let tasks = task_list(&spec);
    store.ensure_tasks(
        job.id,
        &tasks.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
    )?;
    // Results the ledger counts as verified must still be on disk, unchanged.
    let mut lost = Vec::new();
    for t in store.tasks(job.id)? {
        if t.state == TaskState::Verified
            && let Some(a) = store.artifact(t.id)?
            && std::fs::metadata(&a.path).map_or(true, |m| m.len() != a.size)
        {
            lost.push(t.id);
        }
    }
    let retry = matches!(job.state, JobState::Failed | JobState::Stopped);
    store.replan(job.id, &lost, retry)?;
    if job.state != JobState::Open {
        store.set_job_state(job.id, JobState::Open, None)?;
    }
    let name = label(&spec);
    eprintln!(
        "[{}] {name}: {} frames in {} chunks on {host}, {} slot{}",
        now(),
        spec.decision.frames,
        spec.decision.chunks.len(),
        args.slots,
        if args.slots == 1 { "" } else { "s" }
    );

    let stop = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, stop.clone())?;
    }
    let (tx, rx) = mpsc::channel::<Outcome>();
    let progress: Arc<Mutex<HashMap<i64, Progress>>> = Arc::default();
    let mut running: BTreeMap<i64, Running> = BTreeMap::new();
    let mut recent: Vec<Instant> = Vec::new();
    let mut fatal: Option<String> = None;
    let mut draining = false;
    let mut last_status = Instant::now() - Duration::from_secs(args.every);
    let started = Instant::now();
    let reserve = spec.encode_memory_mib();

    loop {
        // Results.
        while let Ok((id, epoch, result)) = rx.try_recv() {
            let r = running.remove(&id);
            progress.lock().unwrap().remove(&id);
            let row = store.task(id)?;
            match result {
                Ok(manifest) => {
                    let artifact = manifest.map(|m| Artifact {
                        host: host.clone(),
                        path: m.path,
                        size: m.size,
                        xxh3: m.xxh3,
                    });
                    store.returned(id, epoch, artifact.as_ref())?;
                    store.verified(id, epoch)?;
                    if row.kind == TaskKind::Subs {
                        keep_reading(&store, &agent.layout, job.id, &spec, row.ordinal);
                    }
                    if row.kind == TaskKind::Encode {
                        eprintln!("[{}] {name}: chunk {} verified", now(), row.ordinal);
                    } else {
                        eprintln!("[{}] {name}: {} done", now(), describe(&row));
                    }
                }
                Err(TaskError::Cancelled) => store.release(id, epoch)?,
                Err(TaskError::Failed { class, message }) => {
                    let to = store.failed(id, epoch, class, &message)?;
                    eprintln!(
                        "[{}] {name}: {} failed ({class}): {message}",
                        now(),
                        describe(&row)
                    );
                    if to == TaskState::Failed {
                        fatal = Some(format!(
                            "{} failed {} times: {message}",
                            describe(&row),
                            row.attempts + 1
                        ));
                    }
                }
            }
            drop(r);
        }
        let stopping = stop.load(Ordering::SeqCst);
        if stopping || fatal.is_some() {
            // A signal cancels at once. A failure starts nothing new but lets running tasks
            // finish, so their results are kept for the next run.
            if stopping {
                for r in running.values() {
                    r.cancel.cancel();
                }
            } else if !draining && !running.is_empty() {
                draining = true;
                eprintln!(
                    "[{}] {name}: finishing {} running task(s) before failing",
                    now(),
                    running.len()
                );
            }
            if running.is_empty() {
                return Ok(if let Some(msg) = fatal {
                    store.set_job_state(job.id, JobState::Failed, Some(&msg))?;
                    eprintln!("xdis2: job {} failed: {msg}", job.id);
                    exit::PARTIAL
                } else {
                    store.set_job_state(job.id, JobState::Stopped, Some("stopped by a signal"))?;
                    eprintln!(
                        "[{}] {name}: stopped; verified work is kept for the next run",
                        now()
                    );
                    exit::INTERRUPTED
                });
            }
            wait(&rx, &tx, Duration::from_millis(200));
            continue;
        }

        let rows = store.tasks(job.id)?;
        let count = |kind: TaskKind, state: TaskState| {
            rows.iter()
                .filter(|t| t.kind == kind && t.state == state)
                .count()
        };
        let all_but_mux_done = rows
            .iter()
            .filter(|t| t.kind != TaskKind::Mux)
            .all(|t| t.state == TaskState::Verified);
        let mux = rows
            .iter()
            .find(|t| t.kind == TaskKind::Mux)
            .expect("every job has a mux task");
        if mux.state == TaskState::Verified {
            let mux_path = agent.layout.mux(job.id);
            return Ok(
                match publish::publish(&mut store, job.id, &spec, &mux_path) {
                    Ok(target) => {
                        cleanup(&store, &agent.layout, &job);
                        eprintln!(
                            "[{}] {name}: published in {}",
                            now(),
                            hms(started.elapsed().as_secs_f64())
                        );
                        println!("{}", target.display());
                        exit::OK
                    }
                    Err(e) => {
                        store.set_job_state(job.id, JobState::Failed, Some(&e))?;
                        eprintln!("xdis2: job {}: {e}", job.id);
                        exit::PARTIAL
                    }
                },
            );
        }

        // Starts.
        let index_ready = count(TaskKind::Index, TaskState::Verified) == 1;
        let mut wait_note = None;
        for row in rows.iter().filter(|t| t.state == TaskState::Planned) {
            let slots_used = busy(&running, TaskKind::Encode) + busy(&running, TaskKind::Index);
            let start = match row.kind {
                TaskKind::Index => slots_used < usize::from(args.slots),
                TaskKind::Audio => busy(&running, TaskKind::Audio) == 0,
                TaskKind::Subs => busy(&running, TaskKind::Subs) == 0,
                TaskKind::Mux => all_but_mux_done && running.is_empty(),
                TaskKind::Encode => {
                    if !index_ready || slots_used >= usize::from(args.slots) {
                        false
                    } else {
                        recent.retain(|t| t.elapsed() < RESERVATION_WINDOW);
                        let memory = Memory {
                            free_mib: xdis_agent::mem_available_mib(),
                            floor_mib: args.min_free_mib,
                            recent_mib: reserve * recent.len() as u64,
                        };
                        match memory.free_mib {
                            Some(_) if memory.allows(reserve) => true,
                            Some(free) => {
                                let need = memory.required(reserve);
                                wait_note = Some(format!(
                                    "waiting for memory ({free} MiB free, {need} MiB needed)"
                                ));
                                false
                            }
                            None => true,
                        }
                    }
                }
            };
            if !start {
                continue;
            }
            let given = if row.kind == TaskKind::Subs {
                Arc::new(with_corrections(&store, &spec)?)
            } else {
                spec.clone()
            };
            let Some(task) = task_for(&given, row) else {
                fatal = Some(format!("task {} does not match the job's spec", row.id));
                break;
            };
            if row.kind == TaskKind::Mux {
                // A join that is tried again is in this state already.
                if store.job(job.id)?.state != JobState::Muxing {
                    store.set_job_state(job.id, JobState::Muxing, None)?;
                }
                eprintln!("[{}] {name}: muxing", now());
            }
            if row.kind == TaskKind::Encode {
                recent.push(Instant::now());
            }
            let epoch = store.lease(row.id, &host)?;
            store.started(row.id, epoch)?;
            let cancel = CancelToken::new();
            running.insert(
                row.id,
                Running {
                    kind: row.kind,
                    cancel: cancel.clone(),
                },
            );
            let (agent, spec, tx, progress, id, job_id) = (
                agent.clone(),
                given,
                tx.clone(),
                progress.clone(),
                row.id,
                job.id,
            );
            std::thread::spawn(move || {
                let report = |p: &Progress| {
                    progress.lock().unwrap().insert(id, p.clone());
                };
                let result = agent.run(job_id, &spec, &task, &cancel, &report);
                let _ = tx.send((id, epoch, result));
            });
        }

        if last_status.elapsed() >= Duration::from_secs(args.every) {
            last_status = Instant::now();
            eprintln!(
                "[{}] {name}: {}",
                now(),
                status(
                    &spec,
                    &rows,
                    &running,
                    &progress.lock().unwrap(),
                    wait_note.as_deref()
                )
            );
            let _ = store.event(
                "job",
                Some(job.id),
                &serde_json::json!({"state": "open", "verified": count(TaskKind::Encode, TaskState::Verified)}),
            );
        }
        if running.is_empty()
            && !rows.iter().any(|t| t.state == TaskState::Planned)
            && fatal.is_none()
        {
            let stuck = rows.iter().find(|t| t.state != TaskState::Verified);
            fatal = Some(format!(
                "nothing left to run, but {:?} is not done",
                stuck.map(describe)
            ));
        }
        wait(&rx, &tx, Duration::from_millis(250));
    }
}

fn busy(running: &BTreeMap<i64, Running>, kind: TaskKind) -> usize {
    running.values().filter(|r| r.kind == kind).count()
}

/// Sleeps until a result comes or `timeout` passes, without taking the result.
fn wait(rx: &mpsc::Receiver<Outcome>, tx: &mpsc::Sender<Outcome>, timeout: Duration) {
    if let Ok(o) = rx.recv_timeout(timeout) {
        let _ = tx.send(o);
    }
}

fn describe(t: &TaskRow) -> String {
    match t.kind {
        TaskKind::Encode => format!("chunk {}", t.ordinal),
        TaskKind::Subs => format!("subtitle track {}", t.ordinal),
        other => other.to_string(),
    }
}

fn status(
    spec: &Spec,
    rows: &[TaskRow],
    running: &BTreeMap<i64, Running>,
    progress: &HashMap<i64, Progress>,
    note: Option<&str>,
) -> String {
    let d = &spec.decision;
    let chunks: Vec<&TaskRow> = rows.iter().filter(|t| t.kind == TaskKind::Encode).collect();
    let verified: u64 = chunks
        .iter()
        .filter(|t| t.state == TaskState::Verified)
        .filter_map(|t| t.frames)
        .sum();
    let encoding: Vec<&i64> = running
        .iter()
        .filter(|(_, r)| r.kind == TaskKind::Encode)
        .map(|(id, _)| id)
        .collect();
    let partial: u64 = encoding
        .iter()
        .filter_map(|id| progress.get(id))
        .map(|p| p.frames)
        .sum();
    let fps: f64 = encoding
        .iter()
        .filter_map(|id| progress.get(id))
        .map(|p| p.fps)
        .sum();
    let done = verified + partial;
    let mut parts = vec![format!(
        "{}/{} chunks, {:.1}% of {} frames",
        chunks
            .iter()
            .filter(|t| t.state == TaskState::Verified)
            .count(),
        chunks.len(),
        100.0 * done as f64 / d.frames.max(1) as f64,
        d.frames
    )];
    if !encoding.is_empty() {
        let eta = if fps > 0.0 {
            format!(
                ", ETA {}",
                hms((d.frames - done.min(d.frames)) as f64 / fps)
            )
        } else {
            String::new()
        };
        parts.push(format!("{} encoding at {fps:.1} fps{eta}", encoding.len()));
    }
    for kind in [TaskKind::Index, TaskKind::Audio, TaskKind::Subs] {
        let of: Vec<&TaskRow> = rows.iter().filter(|t| t.kind == kind).collect();
        if of.is_empty() {
            continue;
        }
        let v = of.iter().filter(|t| t.state == TaskState::Verified).count();
        let word = if v == of.len() {
            "done".to_string()
        } else if of.len() > 1 {
            format!("{v}/{}", of.len())
        } else {
            "running".into()
        };
        if !(kind == TaskKind::Index && v == of.len()) {
            parts.push(format!("{kind} {word}"));
        }
    }
    if let Some(n) = note {
        parts.push(n.to_string());
    }
    parts.join(" · ")
}

/// A published job: its file must still be there, as published.
fn already_published(store: &Store, job: &JobRow) -> Result<i32> {
    let receipt = store.receipt(job.id)?;
    match (receipt, std::fs::metadata(&job.spec.output)) {
        (Some((size, _)), Ok(m)) if m.len() == size => {
            println!("{}", job.spec.output.display());
            Ok(exit::OK)
        }
        _ => {
            eprintln!(
                "xdis2: job {} was published, but {} is gone or changed",
                job.id,
                job.spec.output.display()
            );
            Ok(exit::PARTIAL)
        }
    }
}

/// Removes a published job's scratch, and its source's index when no other unfinished job of
/// the ledger reads the same source.
fn cleanup(store: &Store, layout: &Layout, job: &JobRow) {
    let _ = std::fs::remove_dir_all(layout.job_dir(job.id));
    let key = job.spec.source_key();
    let shared = store
        .jobs(None)
        .unwrap_or_default()
        .iter()
        .any(|j| j.id != job.id && !j.state.is_final() && j.spec.source_key() == key);
    if !shared {
        let _ = std::fs::remove_dir_all(layout.source_dir(&key));
    }
}
