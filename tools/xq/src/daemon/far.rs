//! Jobs on other machines over ssh (plan.md QG-1, QG-3). The job runs there in a session of its
//! own and writes to a file; an ssh session starts it, or finds it, and follows that file. When the
//! connection breaks, or this daemon goes away, the job goes on, and the next session takes up the
//! output where the last one was. `remote.rs` has the scripts.

use std::io::{BufRead, BufReader};

use super::*;
use crate::remote::{Errand, Frame};

/// Waits between tries to reach a machine again.
const AGAIN: [u64; 6] = [1, 2, 5, 10, 20, 30];
/// How often a first connection is tried before the job has failed.
const FIRST_TRIES: usize = 3;
/// How long a job that was told to end may take to say so, on a machine that does not answer.
const GIVE_UP: Duration = Duration::from_secs(20);

/// How one ssh session ended.
enum Session {
    /// The job ended with this code.
    Ended(i32),
    /// There is no such job there, or no longer: the machine was restarted.
    Gone,
    /// The connection broke, or never was: ssh's exit code and what it said.
    Lost(Option<i32>, String),
    /// It succeeded, but its files did not come back.
    Kept(String),
}

/// What the job's folder on the other machine is called: no other job of any queue has it.
fn key(ledger: &mut Ledger, job: &Job) -> Result<String, String> {
    let mine = match ledger.setting("instance")? {
        Some(mine) => mine,
        None => {
            let mut random = [0u8; 6];
            getrandom::fill(&mut random).map_err(|e| e.to_string())?;
            let mine: String = random.iter().map(|b| format!("{b:02x}")).collect();
            ledger.set_setting("instance", &mine)?;
            mine
        }
    };
    Ok(format!("{mine}-{}-{}", job.id, job.attempts))
}

pub(super) fn start(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    id: i64,
    host: x_hosts::Host,
    limits: &Limits,
    now: i64,
) -> Result<(), String> {
    inner
        .ledger
        .started(id, Some(&host.name), None, None, now)?;
    let _ = std::fs::remove_file(offset_file(shared, id));
    let Some(job) = inner.ledger.job(id)? else {
        return Ok(());
    };
    follow(shared, inner, job, host, Some(limits), now)
}

/// Takes up the jobs that ran on other machines when the last daemon ended.
pub(super) fn again(shared: &Arc<Shared>, inner: &mut Inner, job: Job) -> Result<(), String> {
    let id = job.id;
    let name = job.host.clone().unwrap_or_default();
    let Some(host) = inner.hosts.iter().find(|h| h.name == name).cloned() else {
        let text =
            format!("[xq: {name} is no longer in hosts.toml; the job may still run there]\n");
        note(shared, id, &text);
        return finish(shared, inner, id, &End::new(State::Interrupted));
    };
    let started = job.started_ms.unwrap_or_else(now_ms);
    let paused = job.state == State::Paused;
    follow(shared, inner, job, host, None, started)?;
    if paused {
        // As it was: the ledger still says so.
        inner.ledger.set_state(id, State::Paused)?;
    }
    Ok(())
}

fn follow(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: Job,
    host: x_hosts::Host,
    limits: Option<&Limits>,
    started_ms: i64,
) -> Result<(), String> {
    let id = job.id;
    let key = key(&mut inner.ledger, &job)?;
    let run = limits.map(|limits| remote::script(&job, limits));
    let timeout = inner.config.timeout_ms(&job);
    inner.running.insert(
        id,
        Running {
            execution: Execution::Far {
                host: host.clone(),
                pid: None,
                ssh: None,
            },
            ending: None,
            started_ms,
            deadline: timeout.map(|t| started_ms.saturating_add(t)),
            cgroup: None,
            stop: stop_rule(&job),
            ready: !apps::checked(&job),
            window: WindowState::In,
            pressed: WindowState::In,
            progress: None,
            stopped: None,
        },
    );
    apps::started(shared, inner, &job, started_ms);
    if run.is_some() {
        emit_id(shared, inner, id, "started");
    }
    let shared = shared.clone();
    std::thread::Builder::new()
        .name(format!("far-{id}"))
        .spawn(move || {
            let mut outcome = match send(&shared, &job, &host, &key, run.is_some()) {
                Ok(()) => attend(&shared, &job, &host, &key, run),
                Err(e) => Session::Lost(None, format!("its files did not get there: {e}")),
            };
            if matches!(outcome, Session::Ended(0))
                && let Err(e) = bring(&shared, &job, &host, &key)
            {
                outcome = Session::Kept(e);
            }
            // What it wrote stays there when it could not be brought.
            let kept = matches!(outcome, Session::Kept(_));
            over(&shared, &job, &host, outcome);
            if !kept {
                let _ = quiet(&shared, &host, &remote::forget(&key));
            }
        })
        .map(drop)
        .map_err(|e| e.to_string())
}

/// How often its files are tried to be sent or brought.
const FILE_TRIES: u32 = 4;

fn send(
    shared: &Shared,
    job: &Job,
    host: &x_hosts::Host,
    key: &str,
    new: bool,
) -> Result<(), String> {
    let files = &job.spec.files;
    if !new || files.is_empty() {
        return Ok(());
    }
    tried(shared, job.id, || {
        files::send(shared, job, files, host, key)
    })
}

fn bring(shared: &Shared, job: &Job, host: &x_hosts::Host, key: &str) -> Result<(), String> {
    let files = &job.spec.files;
    if files.bring.is_empty() && !files.changes {
        return Ok(());
    }
    tried(shared, job.id, || {
        files::bring(shared, job, files, host, key)
    })
}

fn tried(
    shared: &Shared,
    id: i64,
    mut attempt: impl FnMut() -> Result<(), files::Trouble>,
) -> Result<(), String> {
    let mut n = 0;
    loop {
        let result = attempt();
        let inner = shared.lock();
        if inner.shutdown {
            loop_for_ever(inner);
        }
        let ending = inner.running.get(&id).is_none_or(|r| r.ending.is_some());
        drop(inner);
        n += 1;
        match result {
            Ok(()) => return Ok(()),
            Err(files::Trouble::Connection(_)) if !ending && n < FILE_TRIES => {
                std::thread::sleep(Duration::from_secs(1 << n));
            }
            Err(files::Trouble::Connection(e) | files::Trouble::Final(e)) => return Err(e),
        }
    }
}

fn quiet(shared: &Shared, host: &x_hosts::Host, script: &str) -> Option<()> {
    let mut command = remote::shell(host, &shared.paths.ssh()).ok()?;
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.stdin(Stdio::piped()).spawn().ok()?;
    let _ = remote::send(child.stdin.take()?, script, None);
    child.wait().ok().map(drop)
}

/// Follows the job to its end, over as many sessions as that takes.
fn attend(
    shared: &Shared,
    job: &Job,
    host: &x_hosts::Host,
    key: &str,
    run: Option<String>,
) -> Session {
    let id = job.id;
    let mut failures = 0;
    let mut told = false;
    let mut ending_since = None;
    loop {
        let before = seen(shared, id);
        let mut known = false;
        let session = session(shared, job, host, key, run.as_deref(), &mut known);
        let (code, said) = match session {
            Session::Lost(code, said) => (code, said),
            session => return session,
        };
        if known || seen(shared, id) > before {
            failures = 0;
        }
        failures += 1;
        let (found, ending) = {
            let inner = shared.lock();
            if inner.shutdown {
                // The next daemon takes it up.
                loop_for_ever(inner);
            }
            inner.running.get(&id).map_or((false, true), |r| {
                let found = matches!(r.execution, Execution::Far { pid: Some(_), .. });
                (found, r.ending.is_some())
            })
        };
        // 255 is ssh's own; anything else is the far side's shell, which will not change its mind.
        let first = run.is_some() && !found;
        if first && (failures >= FIRST_TRIES || code.is_some_and(|c| c != 255) || ending) {
            return Session::Lost(code, said);
        }
        if ending && ending_since.get_or_insert_with(Instant::now).elapsed() > GIVE_UP {
            return Session::Lost(code, said);
        }
        if !told && !first {
            told = true;
            let said = said.trim();
            let why = if said.is_empty() {
                String::new()
            } else {
                format!(" ({said})")
            };
            let text = format!(
                "\n[xq: no connection to {}{why}; trying again]\n",
                host.name
            );
            note(shared, id, &text);
        }
        let wait = if first || ending {
            1
        } else {
            AGAIN[(failures - 1).min(AGAIN.len() - 1)]
        };
        std::thread::sleep(Duration::from_secs(wait));
    }
}

/// The daemon is about to exit; nothing more may be written about this job.
fn loop_for_ever(inner: MutexGuard<'_, Inner>) -> ! {
    drop(inner);
    loop {
        std::thread::park();
    }
}

fn offset_file(shared: &Shared, id: i64) -> PathBuf {
    shared.paths.log(id).with_extension("at")
}

/// How much of the job's output is in the log already.
fn seen(shared: &Shared, id: i64) -> u64 {
    std::fs::read_to_string(offset_file(shared, id))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

fn session(
    shared: &Shared,
    job: &Job,
    host: &x_hosts::Host,
    key: &str,
    run: Option<&str>,
    known: &mut bool,
) -> Session {
    let id = job.id;
    let lost = |text: String| Session::Lost(Some(1), text);
    let input = match (run, &job.spec.input, &job.spec.stdin) {
        (None, ..) | (_, None, None) => None,
        (_, Some(_), _) => Some(crate::input::of(&shared.paths.log(id))),
        (_, None, Some(path)) => Some(PathBuf::from(path)),
    };
    let input = match input.map(|path| (std::fs::File::open(&path), path)) {
        None => None,
        Some((Ok(file), _)) => Some(file),
        Some((Err(e), path)) => return lost(format!("its input: {}: {e}", path.display())),
    };
    let size = match input.as_ref().map(|f| f.metadata()).transpose() {
        Ok(meta) => meta.map(|m| m.len()),
        Err(e) => return lost(format!("its input: {e}")),
    };
    let mut offset = seen(shared, id);
    let script = remote::follow(&Errand {
        key,
        offset,
        run,
        input: size,
    });
    let spawned = remote::shell(host, &shared.paths.ssh()).and_then(|mut command| {
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        process::prepare(&mut command, &Limits::default(), &[], None);
        command.spawn().map_err(|e| e.to_string())
    });
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return lost(format!("ssh: {e}")),
    };
    let ssh = child.id() as i32;
    shared.guard.watch(ssh);
    if let Some(Running {
        execution: Execution::Far { ssh: slot, .. },
        ..
    }) = shared.lock().running.get_mut(&id)
    {
        *slot = Some(ssh);
    }
    let stdin = child.stdin.take();
    let _ = std::thread::spawn(move || {
        if let Some(stdin) = stdin {
            let _ = remote::send(stdin, &script, input);
        }
    });
    // Kept to say why, if the connection fails: the end of it.
    let errors = child.stderr.take();
    let said = std::thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(errors) = errors {
            let _ = errors.take(64 << 10).read_to_end(&mut text);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    let result = child
        .stdout
        .take()
        .map(|out| listen_to(shared, job, BufReader::new(out), &mut offset, known));
    if !matches!(result, Some(Ok(Some(_)))) {
        // It may hang on: nobody listens now.
        signal_group(ssh, libc::SIGTERM);
    }
    let code = child.wait().ok().and_then(|status| status.code());
    shared.guard.forget(ssh);
    match result {
        Some(Ok(Some(end))) => end,
        Some(Err(e)) => Session::Lost(Some(255), e),
        _ => Session::Lost(code, said.join().unwrap_or_default()),
    }
}

/// Reads what the script says until the job's end (`Some`) or the connection's.
fn listen_to(
    shared: &Shared,
    job: &Job,
    mut out: impl BufRead,
    offset: &mut u64,
    known: &mut bool,
) -> Result<Option<Session>, String> {
    let id = job.id;
    let mut log = LogWriter::open(&shared.paths.log(id), &shared.log_rules())
        .map_err(|e| format!("its log: {e}"))?;
    let mut watch = progress::Plan::of(job, false).map(|plan| {
        let started = job.started_ms.unwrap_or_else(now_ms);
        plan.watch(started)
    });
    let mut told: Option<Instant> = None;
    let at = offset_file(shared, id);
    let mut line = Vec::new();
    let mut buffer = vec![0u8; 64 << 10];
    loop {
        line.clear();
        let n = out
            .by_ref()
            .take(256)
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(None);
        }
        match Frame::parse(&line) {
            Some(Frame::Pid(pid)) => {
                *known = true;
                let mut inner = shared.lock();
                let _ = inner.ledger.set_pid(id, pid);
                if let Some(running) = inner.running.get_mut(&id) {
                    if let Execution::Far { pid: slot, .. } = &mut running.execution {
                        *slot = Some(pid);
                    }
                    // Told to end before it was known what to tell.
                    if running.ending.is_some() {
                        signal_job(running, running.stop.0);
                    }
                }
            }
            Some(Frame::Out(mut left)) => {
                while left > 0 {
                    let most = buffer
                        .len()
                        .min(usize::try_from(left).unwrap_or(usize::MAX));
                    let n = out.read(&mut buffer[..most]).map_err(|e| e.to_string())?;
                    if n == 0 {
                        return Ok(None);
                    }
                    let chunk = &buffer[..n];
                    if let Some(watch) = &mut watch {
                        watch.feed(Stream::Out, chunk, now_ms());
                    }
                    let handed_over = shared
                        .handed_over
                        .read()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if *handed_over {
                        drop(handed_over);
                        // The next daemon reads this for itself.
                        loop_for_ever(shared.lock());
                    }
                    log.write(chunk).map_err(|e| format!("its log: {e}"))?;
                    left -= n as u64;
                    *offset += n as u64;
                    // After the log: an end between the two repeats some output, and loses none.
                    let _ = std::fs::write(&at, offset.to_string());
                }
                if let Some(latest) = watch.as_ref().and_then(|w| w.latest.as_ref())
                    && told.is_none_or(|at| at.elapsed() >= TELL)
                {
                    told = Some(Instant::now());
                    tell_progress(shared, id, latest);
                }
            }
            Some(Frame::End(code)) => return Ok(Some(Session::Ended(code))),
            Some(Frame::Gone) => return Ok(Some(Session::Gone)),
            // A login script that prints something, before the job's own output.
            None if !*known => {}
            None => return Err("it sent something unexpected".into()),
        }
    }
}

/// Records how the job ended.
fn over(shared: &Arc<Shared>, job: &Job, host: &x_hosts::Host, outcome: Session) {
    let id = job.id;
    let mut inner = shared.lock();
    if inner.shutdown {
        // The next daemon needs to know how much of the output is here.
        loop_for_ever(inner);
    }
    let _ = std::fs::remove_file(offset_file(shared, id));
    let running = inner.running.remove(&id);
    let ending = running.as_ref().and_then(|r| r.ending);
    let (mut state, mut code, mut reason) = (State::Failed, None, None);
    // The last daemon ended before the job was there: it can start as if for the first time.
    let never_began = matches!(outcome, Session::Gone) && job.pid.is_none();
    match outcome {
        Session::Ended(0) => (state, code) = (State::Succeeded, Some(0)),
        Session::Ended(n) => {
            code = Some(n);
            if crate::xdis::is_run(&job.argv, job.shell) && crate::xdis::interrupted(code) {
                state = State::Interrupted;
            }
        }
        Session::Gone if never_began => state = State::Interrupted,
        Session::Gone => {
            state = State::Interrupted;
            let text = format!(
                "\n[xq: it no longer runs on {}, and left no result]\n",
                host.name
            );
            note(shared, id, &text);
        }
        Session::Kept(said) => {
            reason = Some("its files".to_string());
            let text = format!(
                "[xq: it succeeded, but not all of its files are back: {said}]\n[xq: they are kept \
                 on {} for a week, in ~/.local/state/xcalibur/xq/far]\n",
                host.name
            );
            note(shared, id, &text);
        }
        Session::Lost(ssh, said) => {
            code = ssh;
            let mut said = said.trim().to_string();
            if ending.is_some() {
                said += &format!(" ({} does not answer; it may still run there)", host.name);
            }
            note(
                shared,
                id,
                &format!("[xq: {}: {}]\n", host.name, said.trim()),
            );
        }
    }
    let state = match ending {
        Some(Ending::Kill | Ending::Restart | Ending::Remove) => State::Killed,
        Some(Ending::Timeout) => State::TimedOut,
        Some(Ending::Unhealthy) => State::Failed,
        _ => state,
    };
    let result = if state == State::Interrupted
        && (job.retry_interrupted || job.spec.service.is_some() || never_began)
    {
        inner.ledger.requeue(id, false)
    } else {
        let end = End {
            code,
            reason: match ending {
                Some(Ending::Unhealthy) => Some("unhealthy".into()),
                _ => reason,
            },
            ..End::new(state)
        };
        attempt_ended(shared, &mut inner, id, end, running.as_ref())
    };
    if let Err(e) = result {
        eprintln!("xq: job {id}: {e}");
    }
    drop(inner);
    shared.wake.notify_all();
}
