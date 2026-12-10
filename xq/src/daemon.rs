//! The daemon (`xq daemon`): owns the ledger, starts jobs and answers clients on its socket.
//!
//! - **Threads.** The accept loop answers each client on a thread of its own. Starting jobs is the
//!   scheduler thread's alone. It wakes when a client changes something, when a job ends, or when
//!   a scheduled job's time comes. Each job has a waiter thread (its exit) and a log thread (its
//!   output).
//! - **Job processes.** A job runs in a session of its own, so that `kill` and `pause` reach
//!   everything it started. On Linux it is also told to end with the daemon (`PR_SET_PDEATHSIG`):
//!   a job whose daemon died is reported `interrupted`, never left running unseen.
//! - **Startup** (XQ-6). Jobs the ledger says were running are `interrupted`, or queued again when
//!   added with `--retry-interrupted`. A process group of theirs still alive is stopped first.

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::fd::FromRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::ledger::{Group, Job, Ledger, NewJob, State};
use crate::logs::{self, LogWriter};
use crate::paths::Paths;
use crate::proto::{self, HostLoad, Request, Response};
use crate::remote;

/// How long a job has to stop after SIGTERM (`xq kill`) before it gets SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(10);

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// A job with a process.
struct Running {
    /// The local process: the job, or for a remote job its ssh. A process group of its own.
    pid: i32,
    /// For a remote job: its host and its pid there, once the remote shell has said it.
    remote: Option<(x_hosts::Host, Option<i64>)>,
    /// `xq kill` asked: its end is `killed`, whatever it exited with.
    killing: bool,
}

struct Inner {
    ledger: Ledger,
    running: HashMap<i64, Running>,
    hosts: Vec<x_hosts::Host>,
    shutdown: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    paths: Paths,
    log_max: u64,
    /// systemd passed the socket: it is systemd's to remove.
    activated: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// `xq daemon`: runs until `xq shutdown` or a signal.
pub fn run(paths: Paths) -> Result<(), String> {
    std::fs::create_dir_all(&paths.state).map_err(|e| format!("{}: {e}", paths.state.display()))?;
    let (listener, activated) = listen(&paths)?;
    let mut ledger = Ledger::open(&paths.db())?;
    let hosts = load_hosts();
    recover(&mut ledger, &paths)?;
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            ledger,
            running: HashMap::new(),
            hosts,
            shutdown: false,
        }),
        wake: Condvar::new(),
        paths,
        log_max: logs::max(),
        activated,
    });
    let scheduler = {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("scheduler".into())
            .spawn(move || schedule_loop(&shared))
            .map_err(|e| e.to_string())?
    };
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let client = shared.clone();
        let _ = std::thread::Builder::new()
            .name("client".into())
            .spawn(move || serve(&client, stream));
        if shared.lock().shutdown {
            break;
        }
    }
    let _ = scheduler.join();
    Ok(())
}

fn load_hosts() -> Vec<x_hosts::Host> {
    match x_hosts::Hosts::load() {
        Ok(Some(hosts)) => hosts.iter().cloned().collect(),
        Ok(None) => Vec::new(),
        Err(e) => {
            eprintln!("xq: hosts.toml: {e}; jobs can run on this machine only");
            Vec::new()
        }
    }
}

/// The socket systemd passed (socket activation), or one of our own. A socket another daemon
/// answers on means this one is not needed.
fn listen(paths: &Paths) -> Result<(UnixListener, bool), String> {
    let ours = std::env::var("LISTEN_PID")
        .ok()
        .and_then(|p| p.parse::<u32>().ok())
        == Some(std::process::id());
    if ours
        && std::env::var("LISTEN_FDS")
            .ok()
            .and_then(|n| n.parse::<u32>().ok())
            .unwrap_or(0)
            >= 1
    {
        // SAFETY: systemd passed descriptor 3 to this process alone (LISTEN_PID).
        let listener = unsafe { UnixListener::from_raw_fd(3) };
        // SAFETY: the daemon is still one thread; jobs get their environment from the ledger.
        unsafe {
            for name in ["LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"] {
                std::env::remove_var(name);
            }
        }
        return Ok((listener, true));
    }
    if UnixStream::connect(&paths.socket).is_ok() {
        return Err(format!(
            "a daemon is already answering on {}",
            paths.socket.display()
        ));
    }
    if let Some(dir) = paths.socket.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let _ = std::fs::remove_file(&paths.socket);
    let listener = UnixListener::bind(&paths.socket)
        .map_err(|e| format!("{}: {e}", paths.socket.display()))?;
    Ok((listener, false))
}

// ------------------------------------------------------------------------------------------ startup

/// XQ-6: jobs that were running when the daemon stopped.
fn recover(ledger: &mut Ledger, paths: &Paths) -> Result<(), String> {
    for job in ledger.jobs()?.into_iter().filter(|j| j.state.active()) {
        if let (None, Some(pid), Some(start)) = (&job.host, job.pid, job.pid_start)
            && process_start(pid as i32) == Some(start)
        {
            signal_group(pid as i32, libc::SIGKILL);
        }
        let note = if job.retry_interrupted {
            ledger.requeue(job.id)?;
            "\n[xq: interrupted when the daemon stopped; queued again (--retry-interrupted)]\n"
        } else {
            ledger.finished(job.id, State::Interrupted, None, None, now_ms())?;
            "\n[xq: interrupted when the daemon stopped]\n"
        };
        if let Ok(mut log) = LogWriter::open(&paths.log(job.id), logs::max()) {
            let _ = log.write(note.as_bytes());
        }
    }
    Ok(())
}

/// When process `pid` started (`/proc/PID/stat`'s field 22), to tell it from a later one that
/// reused its pid. Linux only.
fn process_start(pid: i32) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name, in parentheses, may hold spaces: count from after it.
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split(' ').nth(19)?.parse().ok()
}

fn signal_group(pid: i32, signal: i32) {
    // SAFETY: plain system calls; the job leads its own process group.
    unsafe {
        if libc::kill(-pid, signal) != 0 {
            libc::kill(pid, signal);
        }
    }
}

// ---------------------------------------------------------------------------------------- scheduler

fn schedule_loop(shared: &Arc<Shared>) {
    let mut inner = shared.lock();
    loop {
        if inner.shutdown {
            return;
        }
        let next = match schedule(shared, &mut inner) {
            Ok(next) => next,
            Err(e) => {
                eprintln!("xq: {e}");
                None
            }
        };
        // A scheduled job's time, or a minute: a client or a job's end wakes it sooner.
        let wait = next.map_or(Duration::from_secs(60), |at| {
            Duration::from_millis((at - now_ms()).clamp(1, 60_000) as u64)
        });
        inner = shared
            .wake
            .wait_timeout(inner, wait)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
}

/// What a queued job waits for.
#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    Ready,
    /// Its time (`--at`), in ms.
    Time(i64),
    /// A dependency that has not finished.
    After(i64),
    /// A dependency that did not succeed (or is gone), and the job did not say `--after-any`.
    Blocked(i64),
}

pub fn waits_for(job: &Job, jobs: &HashMap<i64, &Job>, now: i64) -> Wait {
    for dep in &job.after {
        match jobs.get(dep) {
            None if job.after_any => {}
            None => return Wait::Blocked(*dep),
            Some(d) if !d.state.finished() => return Wait::After(*dep),
            Some(d) if d.state != State::Succeeded && !job.after_any => return Wait::Blocked(*dep),
            Some(_) => {}
        }
    }
    match job.start_at_ms {
        Some(at) if at > now => Wait::Time(at),
        _ => Wait::Ready,
    }
}

/// Starts what can start; returns the next scheduled time, if any.
fn schedule(shared: &Arc<Shared>, inner: &mut Inner) -> Result<Option<i64>, String> {
    // Blocking may block others in turn: repeat until nothing changes.
    loop {
        let jobs = inner.ledger.jobs()?;
        let by_id: HashMap<i64, &Job> = jobs.iter().map(|j| (j.id, j)).collect();
        let now = now_ms();
        let blocked: Vec<(i64, i64)> = jobs
            .iter()
            .filter(|j| j.state == State::Queued)
            .filter_map(|j| match waits_for(j, &by_id, now) {
                Wait::Blocked(dep) => Some((j.id, dep)),
                _ => None,
            })
            .collect();
        if blocked.is_empty() {
            break;
        }
        for (id, dep) in blocked {
            inner.ledger.finished(id, State::Blocked, None, None, now)?;
            note(
                shared,
                id,
                &format!("[xq: blocked: job {dep} did not succeed]\n"),
            );
        }
    }
    let jobs = inner.ledger.jobs()?;
    let groups: HashMap<String, Group> = inner
        .ledger
        .groups()?
        .into_iter()
        .map(|g| (g.name.clone(), g))
        .collect();
    let by_id: HashMap<i64, &Job> = jobs.iter().map(|j| (j.id, j)).collect();
    let now = now_ms();
    let mut busy: HashMap<&str, u32> = HashMap::new();
    let mut on_host: HashMap<String, u32> = HashMap::new();
    for j in jobs.iter().filter(|j| j.state.active()) {
        *busy.entry(j.group.as_str()).or_default() += 1;
        if let Some(h) = &j.host {
            *on_host.entry(h.clone()).or_default() += 1;
        }
    }
    let mut next: Option<i64> = None;
    let mut starts = Vec::new();
    for job in jobs.iter().filter(|j| j.state == State::Queued) {
        match waits_for(job, &by_id, now) {
            Wait::Ready => {}
            Wait::Time(at) => {
                next = Some(next.map_or(at, |n| n.min(at)));
                continue;
            }
            _ => continue,
        }
        let group = groups.get(&job.group);
        let slots = group.map_or(1, |g| g.slots);
        if group.is_some_and(|g| g.paused)
            || busy.get(job.group.as_str()).copied().unwrap_or(0) >= slots
        {
            continue;
        }
        let host = match &job.on {
            None => None,
            Some(on) => match remote::pick(on, &inner.hosts, &on_host) {
                Ok(Some(host)) => Some(host),
                // Every host it may use is full.
                Ok(None) => continue,
                Err(e) => {
                    inner
                        .ledger
                        .finished(job.id, State::Failed, None, None, now)?;
                    note(shared, job.id, &format!("[xq: {e}]\n"));
                    continue;
                }
            },
        };
        *busy.entry(job.group.as_str()).or_default() += 1;
        if let Some(h) = &host {
            *on_host.entry(h.name.clone()).or_default() += 1;
        }
        starts.push((job.clone(), host));
    }
    for (job, host) in starts {
        start(shared, inner, job, host)?;
    }
    Ok(next)
}

/// A line in the job's log, from xq.
fn note(shared: &Shared, id: i64, text: &str) {
    if let Ok(mut log) = LogWriter::open(&shared.paths.log(id), shared.log_max) {
        let _ = log.write(text.as_bytes());
    }
}

fn start(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: Job,
    host: Option<x_hosts::Host>,
) -> Result<(), String> {
    let id = job.id;
    let now = now_ms();
    if job.attempts > 0 {
        note(shared, id, "\n[xq: started again]\n");
    }
    let (reader, writer) = match io::pipe() {
        Ok(pair) => pair,
        Err(e) => {
            inner.ledger.finished(id, State::Failed, None, None, now)?;
            note(
                shared,
                id,
                &format!("[xq: could not make a pipe for its output: {e}]\n"),
            );
            return Ok(());
        }
    };
    let command = match &host {
        Some(h) if !h.is_local() => remote::command(&job, h, &shared.paths.ssh()),
        _ => Ok(local_command(&job)),
    };
    let spawned = command.and_then(|mut command| {
        let err = writer.try_clone().map_err(|e| e.to_string())?;
        command.stdin(Stdio::null()).stdout(writer).stderr(err);
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                #[cfg(target_os = "linux")]
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
                Ok(())
            });
        }
        command.spawn().map_err(|e| e.to_string())
    });
    let child = match spawned {
        Ok(child) => child,
        Err(e) => {
            inner.ledger.finished(id, State::Failed, None, None, now)?;
            note(shared, id, &format!("[xq: could not start it: {e}]\n"));
            return Ok(());
        }
    };
    let pid = child.id() as i32;
    let remote_host = host.filter(|h| !h.is_local());
    inner.ledger.started(
        id,
        remote_host.as_ref().map(|h| h.name.as_str()),
        Some(pid as i64),
        process_start(pid),
        now,
    )?;
    let is_remote = remote_host.is_some();
    inner.running.insert(
        id,
        Running {
            pid,
            remote: remote_host.map(|h| (h, None)),
            killing: false,
        },
    );
    {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("log-{id}"))
            .spawn(move || copy_output(&shared, id, reader, is_remote));
    }
    {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("job-{id}"))
            .spawn(move || wait_job(&shared, id, child));
    }
    Ok(())
}

fn local_command(job: &Job) -> Command {
    use std::os::unix::ffi::OsStrExt;
    let os = |b: &[u8]| std::ffi::OsStr::from_bytes(b).to_os_string();
    let mut command = if job.shell {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(os(job.argv.first().map_or(&[][..], |a| a)));
        c
    } else {
        let mut c = Command::new(os(&job.argv[0]));
        c.args(job.argv[1..].iter().map(|a| os(a)));
        c
    };
    command.current_dir(os(&job.cwd)).env_clear();
    for (k, v) in job
        .env
        .iter()
        .filter(|(k, _)| !k.starts_with(remote::PASS.as_bytes()))
    {
        command.env(os(k), os(v));
    }
    command
}

/// Copies a job's output into its log. A remote job's first line is its pid there.
fn copy_output(shared: &Shared, id: i64, mut reader: io::PipeReader, remote: bool) {
    let Ok(mut log) = LogWriter::open(&shared.paths.log(id), shared.log_max) else {
        return;
    };
    let mut buffer = vec![0u8; 64 << 10];
    let mut head: Option<Vec<u8>> = remote.then(Vec::new);
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = &buffer[..n];
        if let Some(pending) = &mut head {
            pending.extend_from_slice(chunk);
            match remote::take_pid(pending) {
                remote::Head::More if pending.len() < 256 => continue,
                remote::Head::Pid(pid, rest) => {
                    let rest = rest.to_vec();
                    let mut inner = shared.lock();
                    if let Some(Running {
                        remote: Some((_, slot)),
                        ..
                    }) = inner.running.get_mut(&id)
                    {
                        *slot = Some(pid);
                    }
                    let _ = inner.ledger.set_pid(id, pid);
                    drop(inner);
                    let _ = log.write(&rest);
                    head = None;
                    continue;
                }
                _ => {
                    let all = std::mem::take(pending);
                    head = None;
                    let _ = log.write(&all);
                    continue;
                }
            }
        }
        if let Err(e) = log.write(chunk) {
            eprintln!("xq: job {id}'s log: {e}");
        }
    }
    if let Some(pending) = head.filter(|p| !p.is_empty()) {
        let _ = log.write(&pending);
    }
}

fn wait_job(shared: &Shared, id: i64, mut child: Child) {
    let status = child.wait();
    let mut inner = shared.lock();
    if inner.shutdown {
        // Stopping with the daemon: the ledger keeps it running, so the next start reports it
        // interrupted (or queues it again), as after a crash.
        return;
    }
    let running = inner.running.remove(&id);
    let killing = running.as_ref().is_some_and(|r| r.killing);
    let (code, signal) = match &status {
        Ok(s) => (s.code(), s.signal()),
        Err(_) => (None, None),
    };
    let state = if killing {
        State::Killed
    } else if code == Some(0) {
        State::Succeeded
    } else {
        State::Failed
    };
    if let Err(e) = inner.ledger.finished(id, state, code, signal, now_ms()) {
        eprintln!("xq: job {id}: {e}");
    }
    drop(inner);
    shared.wake.notify_all();
}

// ------------------------------------------------------------------------------------------ control

fn signal_job(running: &Running, signal: i32) {
    match &running.remote {
        Some((host, Some(pid))) => {
            let (host, pid) = (host.clone(), *pid);
            // The far side's process: through its own ssh, not this job's.
            let _ = std::thread::spawn(move || remote::signal(&host, pid, signal));
        }
        _ => signal_group(running.pid, signal),
    }
}

fn kill_job(shared: &Arc<Shared>, inner: &mut Inner, id: i64) -> bool {
    let Some(running) = inner.running.get_mut(&id) else {
        return false;
    };
    running.killing = true;
    signal_job(running, libc::SIGTERM);
    // A stopped job handles SIGTERM only once it runs again.
    signal_job(running, libc::SIGCONT);
    let (pid, remote) = (running.pid, running.remote.is_some());
    let shared = shared.clone();
    let _ = std::thread::spawn(move || {
        std::thread::sleep(KILL_GRACE);
        let inner = shared.lock();
        if let Some(running) = inner.running.get(&id).filter(|r| r.pid == pid) {
            signal_job(running, libc::SIGKILL);
            if remote {
                // And the ssh carrying it, which ends the job's output.
                signal_group(pid, libc::SIGKILL);
            }
        }
    });
    true
}

fn reply(shared: &Arc<Shared>, request: Request) -> Response {
    let mut inner = shared.lock();
    let result = handle(shared, &mut inner, request);
    drop(inner);
    shared.wake.notify_all();
    match result {
        Ok(response) => response,
        Err((message, code)) => Response::Error { message, code },
    }
}

type Handled = Result<Response, (String, i32)>;

fn failed(message: impl Into<String>) -> (String, i32) {
    (message.into(), x_term::exit::SOFTWARE)
}

fn not_found(id: i64) -> (String, i32) {
    (format!("no job {id}"), x_term::exit::NO_INPUT)
}

fn done(lines: Vec<String>) -> Handled {
    Ok(Response::Done { lines })
}

fn handle(shared: &Arc<Shared>, inner: &mut Inner, request: Request) -> Handled {
    match request {
        Request::Ping => Ok(Response::Pong {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
        }),
        Request::Add { job } => add(inner, job),
        Request::List => {
            let jobs = inner.ledger.jobs().map_err(failed)?;
            let groups = inner.ledger.groups().map_err(failed)?;
            let mut busy: HashMap<&str, u32> = HashMap::new();
            for j in jobs.iter().filter(|j| j.state.active()) {
                if let Some(h) = &j.host {
                    *busy.entry(h.as_str()).or_default() += 1;
                }
            }
            let hosts = remote::candidates(&inner.hosts, "any")
                .unwrap_or_default()
                .into_iter()
                .filter(|h| !h.is_local())
                .map(|h| HostLoad {
                    name: h.name.clone(),
                    running: busy.get(h.name.as_str()).copied().unwrap_or(0),
                    slots: remote::slots(h),
                })
                .collect();
            Ok(Response::Queue {
                jobs: jobs.into_iter().map(without_env).collect(),
                groups,
                hosts,
                logs: shared.paths.logs(),
            })
        }
        Request::Get { id } => {
            let job = inner
                .ledger
                .job(id)
                .map_err(failed)?
                .ok_or_else(|| not_found(id))?;
            Ok(Response::Job {
                job: Box::new(without_env(job)),
                log: shared.paths.log(id),
            })
        }
        Request::Pause { ids, group } if ids.is_empty() => {
            let n = inner
                .ledger
                .set_paused(group.as_deref(), true)
                .map_err(failed)?;
            if n == 0 {
                return Err((
                    format!("no group {}", group.unwrap_or_default()),
                    x_term::exit::NO_INPUT,
                ));
            }
            done(vec![match group {
                Some(g) => format!("group {g} paused: no new jobs start in it"),
                None => {
                    "paused: no new jobs start (running ones go on; xq pause ID stops one)".into()
                }
            }])
        }
        Request::Resume { ids, group } if ids.is_empty() => {
            let n = inner
                .ledger
                .set_paused(group.as_deref(), false)
                .map_err(failed)?;
            if n == 0 {
                return Err((
                    format!("no group {}", group.unwrap_or_default()),
                    x_term::exit::NO_INPUT,
                ));
            }
            done(vec![match group {
                Some(g) => format!("group {g} resumed"),
                None => "resumed".into(),
            }])
        }
        Request::Pause { ids, .. } => each(inner, &ids, |inner, job| {
            if job.state != State::Running {
                return Err(format!(
                    "job {} is {}, not running",
                    job.id,
                    job.state.name()
                ));
            }
            signal_job(
                inner.running.get(&job.id).ok_or("it has no process")?,
                libc::SIGSTOP,
            );
            inner.ledger.set_state(job.id, State::Paused)?;
            Ok(format!("job {} paused", job.id))
        }),
        Request::Resume { ids, .. } => each(inner, &ids, |inner, job| {
            if job.state != State::Paused {
                return Err(format!(
                    "job {} is {}, not paused",
                    job.id,
                    job.state.name()
                ));
            }
            signal_job(
                inner.running.get(&job.id).ok_or("it has no process")?,
                libc::SIGCONT,
            );
            inner.ledger.set_state(job.id, State::Running)?;
            Ok(format!("job {} resumed", job.id))
        }),
        Request::Kill { ids, all } => {
            let ids = if all {
                inner.running.keys().copied().collect()
            } else {
                ids
            };
            if ids.is_empty() {
                return done(vec!["nothing is running".into()]);
            }
            let mut lines = Vec::new();
            for id in ids {
                let job = inner
                    .ledger
                    .job(id)
                    .map_err(failed)?
                    .ok_or_else(|| not_found(id))?;
                if job.state == State::Queued {
                    inner
                        .ledger
                        .finished(id, State::Killed, None, None, now_ms())
                        .map_err(failed)?;
                    lines.push(format!("job {id} will not run"));
                } else if kill_job(shared, inner, id) {
                    lines.push(format!(
                        "job {id}: sent SIGTERM (SIGKILL in {}s if it is still there)",
                        KILL_GRACE.as_secs()
                    ));
                } else {
                    lines.push(format!("job {id} is {}, not running", job.state.name()));
                }
            }
            done(lines)
        }
        Request::Restart { ids } => each(inner, &ids, |inner, job| {
            if !job.state.finished() {
                return Err(format!(
                    "job {} is {}; restart a finished job",
                    job.id,
                    job.state.name()
                ));
            }
            inner.ledger.requeue(job.id)?;
            Ok(format!("job {} queued again", job.id))
        }),
        Request::Remove { ids } => each(inner, &ids, |inner, job| {
            if job.state.active() {
                return Err(format!(
                    "job {} is {}; kill it first",
                    job.id,
                    job.state.name()
                ));
            }
            inner.ledger.remove(job.id)?;
            logs::remove(&shared.paths.log(job.id));
            Ok(format!("job {} removed", job.id))
        }),
        Request::Clean { all } => {
            let mut lines = Vec::new();
            for job in inner.ledger.jobs().map_err(failed)? {
                if job.state == State::Succeeded || (all && job.state.finished()) {
                    inner.ledger.remove(job.id).map_err(failed)?;
                    logs::remove(&shared.paths.log(job.id));
                    lines.push(job.id.to_string());
                }
            }
            done(vec![if lines.is_empty() {
                "nothing to remove".into()
            } else {
                format!("removed {}", lines.join(", "))
            }])
        }
        Request::Parallel { group, slots } => {
            inner.ledger.set_slots(&group, slots).map_err(failed)?;
            done(vec![format!("group {group}: {slots} at once")])
        }
        Request::Shutdown { force } => {
            if !inner.running.is_empty() && !force {
                return Err((
                    format!(
                        "{} job(s) running; xq shutdown --force stops them (they will be interrupted)",
                        inner.running.len()
                    ),
                    x_term::exit::REFUSED,
                ));
            }
            inner.shutdown = true;
            for running in inner.running.values() {
                match &running.remote {
                    // Before the daemon goes: a remote job does not end with its ssh.
                    Some((host, Some(pid))) => {
                        remote::signal(host, *pid, libc::SIGTERM);
                        remote::signal(host, *pid, libc::SIGCONT);
                        signal_group(running.pid, libc::SIGTERM);
                    }
                    _ => {
                        signal_job(running, libc::SIGTERM);
                        signal_job(running, libc::SIGCONT);
                    }
                }
            }
            // New clients start a new daemon rather than reach this one.
            if !shared.activated {
                let _ = std::fs::remove_file(&shared.paths.socket);
            }
            // Answer first, then go.
            let _ = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                std::process::exit(0);
            });
            done(vec!["the daemon is stopping".into()])
        }
    }
}

fn without_env(mut job: Job) -> Job {
    job.env.clear();
    job
}

fn each(
    inner: &mut Inner,
    ids: &[i64],
    mut f: impl FnMut(&mut Inner, &Job) -> Result<String, String>,
) -> Handled {
    if ids.is_empty() {
        return Err(("name at least one job".into(), x_term::exit::USAGE));
    }
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    for &id in ids {
        match inner.ledger.job(id) {
            Ok(Some(job)) => match f(inner, &job) {
                Ok(line) => lines.push(line),
                Err(e) => errors.push(e),
            },
            Ok(None) => errors.push(format!("no job {id}")),
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        done(lines)
    } else {
        lines.extend(errors.iter().map(|e| format!("error: {e}")));
        Err((lines.join("\n"), x_term::exit::PARTIAL))
    }
}

fn add(inner: &mut Inner, job: NewJob) -> Handled {
    if job.argv.is_empty() || job.argv[0].is_empty() {
        return Err((
            "no command: xq add -- COMMAND [ARGS...]".into(),
            x_term::exit::USAGE,
        ));
    }
    if job.group.is_empty() {
        return Err(("a group needs a name".into(), x_term::exit::USAGE));
    }
    for dep in &job.after {
        if inner.ledger.job(*dep).map_err(failed)?.is_none() {
            return Err((format!("--after {dep}: no such job"), x_term::exit::USAGE));
        }
    }
    if let Some(on) = &job.on {
        remote::candidates(&inner.hosts, on).map_err(|e| (e, x_term::exit::USAGE))?;
    }
    let id = inner.ledger.add(&job, now_ms()).map_err(failed)?;
    Ok(Response::Added { id })
}

fn serve(shared: &Arc<Shared>, mut stream: UnixStream) {
    let request: Request = match proto::receive(&mut stream) {
        Ok(r) => r,
        Err(e) => {
            let _ = proto::send(
                &mut stream,
                &Response::Error {
                    message: format!("bad request: {e}"),
                    code: x_term::exit::PROTOCOL,
                },
            );
            return;
        }
    };
    let response = reply(shared, request);
    let _ = proto::send(&mut stream, &response);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: i64, state: State, after: &[i64], after_any: bool, start_at_ms: Option<i64>) -> Job {
        Job {
            id,
            group: "default".into(),
            label: None,
            shell: false,
            argv: vec![b"true".to_vec()],
            cwd: b"/".to_vec(),
            env: Vec::new(),
            state,
            added_ms: 0,
            start_at_ms,
            started_ms: None,
            finished_ms: None,
            exit_code: None,
            signal: None,
            after: after.to_vec(),
            after_any,
            retry_interrupted: false,
            on: None,
            host: None,
            pid: None,
            pid_start: None,
            attempts: 0,
        }
    }

    #[test]
    fn what_a_queued_job_waits_for() {
        let jobs = [
            job(1, State::Succeeded, &[], false, None),
            job(2, State::Failed, &[], false, None),
            job(3, State::Running, &[], false, None),
        ];
        let by_id: HashMap<i64, &Job> = jobs.iter().map(|j| (j.id, j)).collect();
        assert_eq!(
            waits_for(&job(9, State::Queued, &[1], false, None), &by_id, 100),
            Wait::Ready
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[1, 3], false, None), &by_id, 100),
            Wait::After(3)
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[2], false, None), &by_id, 100),
            Wait::Blocked(2)
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[2], true, None), &by_id, 100),
            Wait::Ready
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[7], false, None), &by_id, 100),
            Wait::Blocked(7)
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[1], false, Some(500)), &by_id, 100),
            Wait::Time(500)
        );
        assert_eq!(
            waits_for(&job(9, State::Queued, &[], false, Some(50)), &by_id, 100),
            Wait::Ready
        );
    }

    #[test]
    fn a_process_start_time_tells_this_process_from_a_reused_pid() {
        if cfg!(target_os = "linux") {
            let me = std::process::id() as i32;
            assert!(process_start(me).is_some());
            assert_eq!(process_start(me), process_start(me));
        }
    }
}
