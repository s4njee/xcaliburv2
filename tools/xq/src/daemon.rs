//! The daemon (`xq daemon`): owns the ledger, starts jobs and answers clients on its socket.
//!
//! - **Threads.** The accept loop answers each client on a thread of its own. Starting jobs is the
//!   scheduler thread's alone. It wakes when a client changes something, when a job ends, or when
//!   a time comes (a job's `--at`, a retry's delay, a timeout). Each job has a waiter thread (its
//!   exit) and a log thread (its output). Hooks and notifications run on threads of their own.
//! - **Order.** Queued jobs start by priority (highest first), then by position: the order they
//!   were added in, unless `first`, `move` or `bump` changed it. Each group has its slots;
//!   `--now` jobs take none.
//! - **Job processes.** A job runs in a session of its own, so that `kill` and `pause` reach
//!   everything it started. It is also told to end when the daemon dies (`PR_SET_PDEATHSIG` on
//!   Linux, the guard process of `process.rs` on macOS): a job whose daemon died is reported
//!   `interrupted`, never left running unseen.
//! - **Ends.** An attempt's end is recorded (the `attempts` table); a failed or timed-out attempt
//!   with retries left is queued again after its delay. A job's final end goes to `xq events`
//!   subscribers, its hooks and notifications.
//! - **Startup** (XQ-6). Jobs the ledger says were running are `interrupted`, or queued again when
//!   added with `--retry-interrupted`. A process group of theirs still alive is stopped first.
//! - **Who may ask** (QI-3). The socket's folder is the user's alone, and the daemon also checks
//!   each client's uid.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cgroup;
use crate::config::{self, Config};
use crate::delegation::{self, Event as DelegationEvent};
use crate::ledger::Variables;
use crate::ledger::{self, Attempt, Delegation, End, Group, Job, Ledger, NewJob, State, Why};
use crate::logs::{self, LogWriter, Stream};
use crate::machine::{self, Machine};
use crate::notify;
use crate::paths::Paths;
use crate::process::{self, Guard, signal_group};
use crate::progress::{self, Progress};
use crate::proto::{self, DelegationAction, HostLoad, Request, Response, TimerAction};
use crate::remote;
use crate::spec::{self, Grant, Limits, Needs, Usage};
use crate::when;

mod apps;
mod far;
mod files;
mod hosts;
mod past;
mod share;
#[cfg(test)]
mod sim;
mod strain;
mod time;

/// How long a job has to stop after SIGTERM (`xq kill`, a timeout) before it gets SIGKILL.
const KILL_GRACE: Duration = Duration::from_secs(10);

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn short(ms: i64) -> String {
    if ms < 1000 {
        format!("{}ms", ms.max(0))
    } else {
        x_time::format_short(Duration::from_millis(ms as u64))
    }
}

/// Why xq is stopping a job: what its end is called, whatever it exits with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Kill,
    Timeout,
    /// Over its `--mem`, where no cgroup keeps it to that.
    Memory,
    /// To start again at once: `xq restart`, a changed file or definition.
    Restart,
    /// A service that failed its health checks.
    Unhealthy,
    /// A service that its project file no longer has.
    Remove,
}

enum Execution {
    /// Its process group, here.
    Process {
        pid: i32,
    },
    /// On another machine, over ssh (`far.rs`): its process there, once that is known, and the ssh
    /// that follows it.
    Far {
        host: x_hosts::Host,
        pid: Option<i64>,
        ssh: Option<i32>,
    },
    Delegated(mpsc::Sender<DelegationEvent>),
}

struct Running {
    execution: Execution,
    ending: Option<Ending>,
    started_ms: i64,
    /// When its `--timeout` runs out.
    deadline: Option<i64>,
    cgroup: Option<cgroup::Group>,
    /// What asks it to end, and how long it has then.
    stop: (i32, Duration),
    /// Whether it does its work: a service with health checks, once one passed.
    ready: bool,
    window: WindowState,
    /// Paused because the machine struggles.
    pressed: WindowState,
    progress: Option<Progress>,
    /// Whether it says itself that it was interrupted (QH-1).
    stopped: Option<bool>,
}

/// Where a running job is with its time window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum WindowState {
    #[default]
    In,
    /// Paused because the window closed.
    Paused,
    /// `xq resume` let it go on although it is closed.
    Over,
}

struct Inner {
    ledger: Ledger,
    running: HashMap<i64, Running>,
    hosts: Vec<x_hosts::Host>,
    known: hosts::Hosts,
    /// xq.toml as last read, and which version of the file that was.
    config: Arc<Config>,
    config_stamp: Option<(SystemTime, u64)>,
    machine: Machine,
    /// Services' watched files: what is watched, and what ends the watching.
    watchers: HashMap<i64, apps::Watcher>,
    /// When services were last started by hand: crashes before that do not count.
    fresh: HashMap<i64, i64>,
    conditions: time::Conditions,
    /// When old jobs were last moved to the history.
    retired_ms: i64,
    strain: strain::Strain,
    share: share::Share,
    /// Jobs at once in all groups together; 0 for no limit.
    max_total: u32,
    shutdown: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    paths: Paths,
    log_rules: Mutex<logs::Rules>,
    samples: apps::Samples,
    sampling: AtomicBool,
    /// Where jobs get cgroups of their own (Linux with systemd).
    tree: Option<cgroup::Tree>,
    /// systemd or launchd passed the socket: it is theirs to remove.
    activated: bool,
    /// Stops the jobs if this process dies (macOS).
    guard: Guard,
    /// Set once the next daemon may take up the jobs on other machines: their output is its now.
    /// Held for reading while some of it goes to a log.
    handed_over: std::sync::RwLock<bool>,
    /// `xq events` clients.
    subscribers: Mutex<Vec<mpsc::Sender<String>>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn log_rules(&self) -> logs::Rules {
        self.log_rules
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// Takes xq.toml's settings: at the start, and when the file has changed since it was last read.
/// Its groups get their slots from it then; `xq -j` changes them until the next edit.
fn read_config(shared: &Shared, inner: &mut Inner, force: bool) -> Result<bool, String> {
    let stamp = config::stamp();
    if stamp == inner.config_stamp && !force {
        return Ok(false);
    }
    // A broken file is reported once, and the settings before it stay.
    inner.config_stamp = stamp;
    let config = config::load()?;
    for (name, group) in &config.groups {
        match group.slots {
            Some(slots) => inner.ledger.set_slots(name, slots)?,
            None => inner.ledger.add_group(name)?,
        }
    }
    if let Some(max) = config.queue.max_total {
        inner.ledger.set_setting("max_total", &max.to_string())?;
    }
    let max = inner.ledger.setting("max_total")?;
    inner.max_total = max.and_then(|n| n.parse().ok()).unwrap_or(0);
    inner.machine = Machine::detect(&config.machine);
    *shared.log_rules.lock().unwrap_or_else(|p| p.into_inner()) = logs::Rules::new(&config.log);
    inner.config = Arc::new(config);
    Ok(true)
}

/// `xq daemon`: runs until `xq shutdown` or a signal.
pub fn run(paths: Paths) -> Result<(), String> {
    logs::private_dir(&paths.state).map_err(|e| format!("{}: {e}", paths.state.display()))?;
    // First: it forks, which needs a process of one thread.
    let guard = Guard::new(KILL_GRACE).map_err(|e| format!("the guard process: {e}"))?;
    process::ready_to_fork();
    let (listener, activated) = listen(&paths)?;
    // Before any thread too: a process moves between cgroups as a whole.
    let tree = cgroup::Tree::open();
    let mut ledger = open_ledger(&paths)?;
    let hosts = load_hosts();
    let recovery = recover(&mut ledger, &paths)?;
    let known = hosts::Hosts::load(&ledger)?;
    let shared = Arc::new(Shared {
        inner: Mutex::new(Inner {
            ledger,
            running: HashMap::new(),
            hosts,
            known,
            config: Arc::default(),
            config_stamp: None,
            machine: Machine::detect(&config::MachineConfig::default()),
            watchers: HashMap::new(),
            fresh: HashMap::new(),
            conditions: Default::default(),
            retired_ms: 0,
            strain: Default::default(),
            share: Default::default(),
            max_total: 0,
            shutdown: false,
        }),
        wake: Condvar::new(),
        paths,
        log_rules: Mutex::default(),
        samples: Mutex::default(),
        sampling: AtomicBool::new(false),
        tree,
        activated,
        guard,
        handed_over: Default::default(),
        subscribers: Mutex::new(Vec::new()),
    });
    {
        let mut inner = shared.lock();
        if let Err(e) = read_config(&shared, &mut inner, true) {
            eprintln!("xq: {e}; using the defaults");
        }
        for id in recovery.interrupted {
            ended(&shared, &inner, id);
        }
        for job in recovery.far {
            far::again(&shared, &mut inner, job)?;
        }
        for (job, remote) in recovery.delegated {
            recover_delegated(&shared, &mut inner, job, remote)?;
        }
    }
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

/// The ledger, readable by its owner only (QI-2): it holds every job's environment.
fn open_ledger(paths: &Paths) -> Result<Ledger, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let db = paths.db();
    if !db.exists() {
        // SQLite gives its -wal and -shm files the database's mode.
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&db)
            .map_err(|e| format!("{}: {e}", db.display()))?;
    }
    let ledger = Ledger::open(&db)?;
    for suffix in ["", "-wal", "-shm"] {
        let mut path = db.clone().into_os_string();
        path.push(suffix);
        let _ =
            std::fs::set_permissions(PathBuf::from(path), std::fs::Permissions::from_mode(0o600));
    }
    Ok(ledger)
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

/// The socket launchd made for this agent (`xq service install`), when launchd started us.
#[cfg(target_os = "macos")]
fn launchd_socket() -> Option<UnixListener> {
    unsafe extern "C" {
        fn launch_activate_socket(
            name: *const libc::c_char,
            fds: *mut *mut libc::c_int,
            count: *mut libc::size_t,
        ) -> libc::c_int;
    }
    let (mut fds, mut count) = (std::ptr::null_mut(), 0);
    // SAFETY: on success launchd gives `count` descriptors that are this process's alone, in
    // memory to be freed. A process launchd does not manage gets an error and nothing else.
    unsafe {
        // The socket's name in the agent (service.rs).
        if launch_activate_socket(c"Listeners".as_ptr(), &mut fds, &mut count) != 0 || fds.is_null()
        {
            return None;
        }
        let first = (count > 0).then(|| *fds);
        libc::free(fds.cast());
        first.map(|fd| {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            UnixListener::from_raw_fd(fd)
        })
    }
}

/// The socket systemd or launchd passed (socket activation), or one of our own. A socket another
/// daemon answers on means this one is not needed.
fn listen(paths: &Paths) -> Result<(UnixListener, bool), String> {
    #[cfg(target_os = "macos")]
    if let Some(listener) = launchd_socket() {
        return Ok((listener, true));
    }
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
    paths.check_socket()?;
    if UnixStream::connect(&paths.socket).is_ok() {
        return Err(format!(
            "a daemon is already answering on {}",
            paths.socket.display()
        ));
    }
    if let Some(dir) = paths.socket.parent() {
        logs::private_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let _ = std::fs::remove_file(&paths.socket);
    let listener = UnixListener::bind(&paths.socket)
        .map_err(|e| format!("{}: {e}", paths.socket.display()))?;
    Ok((listener, false))
}

// ------------------------------------------------------------------------------------------ startup

#[derive(Default)]
struct RecoveredJobs {
    /// On other machines, over ssh.
    far: Vec<Job>,
    interrupted: Vec<i64>,
    delegated: Vec<(Job, Delegation)>,
}

/// XQ-6: jobs that were running when the daemon stopped.
fn recover(ledger: &mut Ledger, paths: &Paths) -> Result<RecoveredJobs, String> {
    let mut recovery = RecoveredJobs::default();
    for job in ledger.live()?.into_iter().filter(|j| j.state.active()) {
        if let Some(remote) = ledger.delegation(&job)? {
            recovery.delegated.push((job, remote));
            continue;
        }
        if job.host.is_some() {
            recovery.far.push(job);
            continue;
        }
        if let (None, Some(pid), Some(start)) = (&job.host, job.pid, job.pid_start)
            && process::started(pid as i32) == Some(start)
        {
            signal_group(pid as i32, libc::SIGKILL);
        }
        let note = if job.spec.service.is_some() {
            ledger.requeue(job.id, false)?;
            "\n[xq: the daemon stopped; starting again]\n"
        } else if job.retry_interrupted {
            ledger.requeue(job.id, false)?;
            "\n[xq: interrupted when the daemon stopped; queued again (--retry-interrupted)]\n"
        } else {
            ledger.finished(job.id, &End::new(State::Interrupted), now_ms())?;
            recovery.interrupted.push(job.id);
            "\n[xq: interrupted when the daemon stopped]\n"
        };
        if let Ok(mut log) = LogWriter::open(&paths.log(job.id), &logs::Rules::default()) {
            let _ = log.write(note.as_bytes());
        }
    }
    Ok(recovery)
}

// ------------------------------------------------------------------------------------------- events

/// Tells `xq events` clients about `job`.
fn emit(shared: &Shared, job: &Job, event: &str) {
    let mut subscribers = shared.subscribers.lock().unwrap_or_else(|p| p.into_inner());
    if subscribers.is_empty() {
        return;
    }
    let line = proto::job_event(job, event).to_string();
    subscribers.retain(|tx| tx.send(line.clone()).is_ok());
}

fn emit_id(shared: &Shared, inner: &Inner, id: i64, event: &str) {
    if let Ok(Some(job)) = inner.ledger.job(id) {
        emit(shared, &job, event);
    }
}

/// Job `id` has ended for good: its event, hooks and notifications.
fn ended(shared: &Shared, inner: &Inner, id: i64) {
    let Ok(Some(job)) = inner.ledger.job(id) else {
        return;
    };
    emit(shared, &job, "finished");
    notify::ended(job, shared.paths.log(id));
}

fn finish(shared: &Shared, inner: &mut Inner, id: i64, end: &End) -> Result<(), String> {
    inner.ledger.finished(id, end, now_ms())?;
    ended(shared, inner, id);
    Ok(())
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
        // The next time something is due, or a minute: a client or a job's end wakes it sooner.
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
    /// Its time (`--at`, a retry's delay), in ms.
    Time(i64),
    /// A dependency that has not finished.
    After(i64),
    /// A dependency that did not succeed (or is gone), and the job did not say `--after-any`.
    Blocked(i64),
}

/// Where the jobs are that others wait for, and the exit codes of those that ended.
pub type Deps = HashMap<i64, (State, Option<i32>)>;

/// `states`: the states of the job's dependencies (a removed one is missing).
pub fn waits_for(job: &Job, states: &Deps, now: i64) -> Wait {
    for dep in &job.after {
        let code = job.spec.after_exit.iter().find(|(id, _)| id == dep);
        let code = code.map(|(_, code)| code);
        match states.get(dep).map(|(state, code)| (state, code)) {
            Some((s, exit)) if s.finished() && code.is_some() => {
                if exit.as_ref() != code {
                    return Wait::Blocked(*dep);
                }
            }
            other => match other.map(|(state, _)| state) {
                None if job.after_any => {}
                None => return Wait::Blocked(*dep),
                Some(s) if !s.finished() => return Wait::After(*dep),
                Some(s) if *s != State::Succeeded && !job.after_any => return Wait::Blocked(*dep),
                Some(_) => {}
            },
        }
    }
    match job.start_at_ms {
        Some(at) if at > now => Wait::Time(at),
        _ => Wait::Ready,
    }
}

/// The states of the live jobs and of what the queued ones depend on (QI-6: never the whole
/// ledger). A service has no end to wait for: one that is ready counts as done.
fn dep_states(inner: &Inner, live: &[Job]) -> Result<Deps, String> {
    let ledger = &inner.ledger;
    let mut states: Deps = live
        .iter()
        .map(|j| {
            let ready = j.spec.service.is_some()
                && j.state == State::Running
                && inner.running.get(&j.id).is_some_and(|r| r.ready);
            let state = if ready { State::Succeeded } else { j.state };
            (j.id, (state, j.exit_code))
        })
        .collect();
    for job in live.iter().filter(|j| j.state == State::Queued) {
        for dep in &job.after {
            if !states.contains_key(dep)
                && let Some(d) = ledger.job(*dep)?
            {
                states.insert(*dep, (d.state, d.exit_code));
            }
        }
    }
    Ok(states)
}

struct Start {
    job: Job,
    host: Option<x_hosts::Host>,
    limits: Limits,
    grant: Grant,
}

/// What the scheduler would do now: what starts, why the rest waits.
#[derive(Default)]
struct Plan {
    starts: Vec<Start>,
    whys: HashMap<i64, Why>,
    /// Jobs that cannot start at all (`--on` a host that is gone).
    failed: Vec<(i64, String)>,
    /// The hosts to ask about themselves, each for a program too.
    ask: Vec<(x_hosts::Host, Option<String>)>,
    /// The next time something is due.
    next: Option<i64>,
}

/// The queued jobs in the order they are tried. With a limit for all groups together, groups with
/// jobs of the same priority take turns by weight (QB-10).
struct Order<'a> {
    /// By priority, highest first; there, by group, each in queue order.
    waiting: Vec<Vec<(&'a str, f64, std::collections::VecDeque<&'a Job>)>>,
}

impl<'a> Order<'a> {
    fn new(queued: &[&'a Job], weight: Option<&dyn Fn(&str) -> f64>) -> Order<'a> {
        let mut waiting: Vec<Vec<(&'a str, f64, std::collections::VecDeque<&'a Job>)>> = Vec::new();
        let mut priority = None;
        for job in queued {
            if priority != Some(job.priority) {
                priority = Some(job.priority);
                waiting.push(Vec::new());
            }
            // Without weights all groups are one line.
            let group = weight.map_or("", |_| job.group.as_str());
            let Some(level) = waiting.last_mut() else {
                continue;
            };
            match level.iter_mut().find(|(name, ..)| *name == group) {
                Some((_, _, line)) => line.push_back(job),
                None => level.push((group, weight.map_or(1.0, |w| w(group)), [*job].into())),
            }
        }
        waiting.reverse();
        Order { waiting }
    }

    /// The next to try; `busy`: how many jobs a group runs.
    fn next(&mut self, busy: impl Fn(&str) -> u32) -> Option<&'a Job> {
        loop {
            let level = self.waiting.last_mut()?;
            level.retain(|(_, _, line)| !line.is_empty());
            let share = |(name, weight, line): &(&str, f64, std::collections::VecDeque<&Job>)| {
                let first = line.front().map(|j| j.position);
                ((busy(name) + 1) as f64 / weight, first)
            };
            let best = level.iter_mut().min_by(|a, b| {
                let (a, b) = (share(a), share(b));
                a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
            });
            match best {
                Some((_, _, line)) => return line.pop_front(),
                None => {
                    self.waiting.pop();
                }
            }
        }
    }
}

fn plan(inner: &Inner, live: &[Job], states: &Deps, now: i64) -> Result<Plan, String> {
    let groups: HashMap<String, Group> = inner
        .ledger
        .groups()?
        .into_iter()
        .map(|g| (g.name.clone(), g))
        .collect();
    let mut busy: HashMap<&str, u32> = HashMap::new();
    let mut on_host: HashMap<String, u32> = HashMap::new();
    // What running jobs have of each machine ("" is this one), and which cores and GPUs here.
    let mut used: HashMap<String, Needs> = HashMap::new();
    let mut grants: Vec<Grant> = Vec::new();
    for j in live.iter().filter(|j| j.state.active()) {
        *busy.entry(j.group.as_str()).or_default() += 1;
        // Those here under no name.
        *on_host
            .entry(j.host.clone().unwrap_or_default())
            .or_default() += 1;
        if let Some(grant) = &j.granted {
            used.entry(j.host.clone().unwrap_or_default())
                .or_default()
                .add(&grant.needs);
            if j.host.is_none() {
                grants.push(grant.clone());
            }
        }
    }
    // What others on this machine reserved is as good as used.
    for grant in inner.share.fixed() {
        used.entry(String::new()).or_default().add(&grant.needs);
        grants.push(grant);
    }
    let mut queued: Vec<&Job> = live.iter().filter(|j| j.state == State::Queued).collect();
    queued.sort_by_key(|j| j.start_key());
    let mut plan = Plan::default();
    let mut waiting: HashMap<&str, u32> = HashMap::new();
    let services = |j: &&Job| j.state.active() && j.spec.service.is_none();
    let mut total = live.iter().filter(services).count() as u32;
    let weight = |group: &str| {
        let group = inner.config.groups.get(group);
        group.and_then(|g| g.weight).unwrap_or(1.0)
    };
    let mut order = Order::new(&queued, (inner.max_total > 0).then_some(&weight));
    while let Some(job) = order.next(|group| busy.get(group).copied().unwrap_or(0)) {
        let why = match waits_for(job, states, now) {
            Wait::Ready => None,
            Wait::Time(ledger::HELD) if job.spec.service.is_some() => Some(Why::Change),
            Wait::Time(at) => {
                plan.next = Some(plan.next.map_or(at, |n| n.min(at)));
                Some(if job.failures > 0 {
                    Why::Retry {
                        failure: job.failures,
                        of: job.retry.retries,
                        ms: at,
                    }
                } else {
                    Why::At { ms: at }
                })
            }
            Wait::After(id) | Wait::Blocked(id) => Some(Why::After { id }),
        };
        if let Some(why) = why {
            plan.whys.insert(job.id, why);
            continue;
        }
        if let Some((why, at)) = time::holds_back(inner, job, now) {
            plan.next = match (plan.next, at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            plan.whys.insert(job.id, why);
            continue;
        }
        let group = groups.get(&job.group);
        let slots = group.map_or(1, |g| g.slots);
        let running = busy.get(job.group.as_str()).copied().unwrap_or(0);
        if !job.immediate {
            if group.is_some_and(|g| g.paused) {
                plan.whys.insert(job.id, Why::GroupPaused);
                continue;
            }
            if running >= slots {
                let ahead = waiting.entry(job.group.as_str()).or_default();
                let why = if *ahead == 0 {
                    Why::GroupFull { running, slots }
                } else {
                    Why::Behind { ahead: *ahead }
                };
                *ahead += 1;
                plan.whys.insert(job.id, why);
                continue;
            }
            if inner.max_total > 0 && total >= inner.max_total {
                let why = Why::Total {
                    running: total,
                    max: inner.max_total,
                };
                plan.whys.insert(job.id, why);
                continue;
            }
        }
        let limits = inner.config.limits(job);
        let needs = machine::needs(&limits, &job.spec.needs);
        let free = |host: &x_hosts::Host| {
            let room = if host.is_local() {
                inner.machine.capacity()
            } else {
                spec::room(host.tool("xq"))
            };
            let name = if host.is_local() { "" } else { &host.name };
            room.minus(&used.get(name).copied().unwrap_or_default())
        };
        let host = match &job.on {
            None => None,
            Some(on) => {
                let candidates = match remote::candidates(&inner.hosts, on) {
                    Ok(candidates) => candidates,
                    Err(e) => {
                        plan.failed.push((job.id, e));
                        continue;
                    }
                };
                // One host is taken as it is; it fails the job when it does not answer.
                let choice = candidates.len() > 1;
                let program = hosts::program(job);
                let (mut asking, mut lacking, mut drained) = (false, 0, 0);
                let mut ranks: HashMap<&str, remote::Rank> = HashMap::new();
                for host in &candidates {
                    if inner.known.is_drained(&host.name) {
                        drained += 1;
                        continue;
                    }
                    if !choice {
                        ranks.insert(&host.name, remote::Rank::default());
                        continue;
                    }
                    plan.ask.push(((*host).clone(), program.map(String::from)));
                    match inner.known.judge(host, program) {
                        hosts::Use::Yes(rank) => {
                            ranks.insert(&host.name, rank);
                        }
                        hosts::Use::No => {}
                        hosts::Use::Ask => asking = true,
                        hosts::Use::Lacks => lacking += 1,
                    }
                }
                if lacking > 0 && ranks.is_empty() && !asking && drained == 0 {
                    let program = program.unwrap_or_default();
                    let e = format!("--on {on}: no host that answers has {program}");
                    plan.failed.push((job.id, e));
                    continue;
                }
                let picked = remote::pick(on, &inner.hosts, &on_host, |h| {
                    let strained = h.is_local() && choice && inner.strain.over.is_some();
                    let fits = !strained && needs.over(&free(h)).is_none();
                    ranks.get(h.name.as_str()).copied().filter(|_| fits)
                });
                match picked {
                    Ok(Some(host)) if !asking => Some(host),
                    Ok(_) => {
                        // Asked again after a while: one that was down may be back.
                        let again = now + if asking { 2_000 } else { 30_000 };
                        if choice {
                            plan.next = Some(plan.next.map_or(again, |n| n.min(again)));
                        }
                        let why = if drained == candidates.len() {
                            Why::HostsDrained
                        } else if asking {
                            Why::HostsAsked
                        } else {
                            Why::HostsFull
                        };
                        plan.whys.insert(job.id, why);
                        continue;
                    }
                    Err(e) => {
                        plan.failed.push((job.id, e));
                        continue;
                    }
                }
            }
        };
        let here = host.as_ref().is_none_or(|h| h.is_local());
        if here
            && !job.immediate
            && job.spec.service.is_none()
            && let Some(detail) = inner.strain.over.clone()
        {
            plan.whys.insert(job.id, Why::Pressure { detail });
            continue;
        }
        let place = host
            .as_ref()
            .filter(|_| !here)
            .map_or(String::new(), |h| h.name.clone());
        let grant = if here {
            let mut room = inner
                .machine
                .capacity()
                .minus(&used.get("").copied().unwrap_or_default());
            let kept = inner.share.kept_from(job.priority);
            room.cores = room.cores.saturating_sub(kept);
            let running: Vec<&Grant> = grants.iter().collect();
            match needs.over(&room) {
                Some(lacks) => Err(lacks),
                None => inner.machine.grant(&limits, &needs, &running),
            }
        } else {
            Ok(Grant {
                needs,
                ..Grant::default()
            })
        };
        // Taken, or kept for the job that waits: later ones must not starve it of what frees up.
        used.entry(place).or_default().add(&needs);
        let grant = match grant {
            Ok(grant) => grant,
            Err(lacks) => {
                plan.whys.insert(job.id, Why::Resources { lacks });
                continue;
            }
        };
        if here {
            grants.push(grant.clone());
        }
        *busy.entry(job.group.as_str()).or_default() += 1;
        if job.spec.service.is_none() {
            total += 1;
        }
        let name = host.as_ref().filter(|_| !here).map(|h| h.name.clone());
        *on_host.entry(name.unwrap_or_default()).or_default() += 1;
        plan.starts.push(Start {
            job: job.clone(),
            host,
            limits,
            grant,
        });
    }
    Ok(plan)
}

/// Stops what timed out, blocks what can no longer run, starts what can start; returns when
/// something is next due.
fn schedule(shared: &Arc<Shared>, inner: &mut Inner) -> Result<Option<i64>, String> {
    if let Err(e) = read_config(shared, inner, false) {
        eprintln!("xq: {e}; the settings before it stay");
    }
    let now = now_ms();
    let mut next: Option<i64> = time::fire(shared, inner)?;
    let mut due = Vec::new();
    for (id, running) in &inner.running {
        match running.deadline {
            Some(at) if running.ending.is_none() && at <= now => {
                due.push((*id, at - running.started_ms))
            }
            Some(at) if running.ending.is_none() => next = Some(next.map_or(at, |n| n.min(at))),
            _ => {}
        }
    }
    for (id, after) in due {
        note(
            shared,
            id,
            &format!("\n[xq: timed out after {}; told to stop]\n", short(after),),
        );
        stop_job(shared, inner, id, Ending::Timeout);
    }
    past::retire_old(shared, inner, now);
    // Blocking may block others in turn: repeat until nothing changes.
    let (live, states) = loop {
        let live = inner.ledger.live()?;
        let states = dep_states(inner, &live)?;
        let blocked: Vec<(i64, i64)> = live
            .iter()
            .filter(|j| j.state == State::Queued)
            .filter_map(|j| match waits_for(j, &states, now) {
                Wait::Blocked(dep) => Some((j.id, dep)),
                _ => None,
            })
            .collect();
        if blocked.is_empty() {
            break (live, states);
        }
        for (id, dep) in blocked {
            note(
                shared,
                id,
                &format!("[xq: blocked: job {dep} did not succeed]\n"),
            );
            finish(shared, inner, id, &End::new(State::Blocked))?;
        }
    };
    apps::sync_watchers(shared, inner, &live);
    if let Some(at) = time::sync_windows(shared, inner, &live)? {
        next = Some(next.map_or(at, |n| n.min(at)));
    }
    if let Some(at) = strain::sync(shared, inner, &live, now)? {
        next = Some(next.map_or(at, |n| n.min(at)));
    }
    time::sync_conditions(shared, inner, &live);
    inner.share.read(now);
    let plan = plan(inner, &live, &states, now)?;
    // Reserved before they start, so that nobody takes the cores in between.
    let here = |s: &&Start| s.host.as_ref().is_none_or(|h| h.is_local());
    let starting: Vec<(i64, i64, Grant)> = plan
        .starts
        .iter()
        .filter(here)
        .map(|s| (s.job.id, s.job.priority, s.grant.clone()))
        .collect();
    share::hold(inner, &live, &starting, now);
    let waits = |why: &Why| matches!(why, Why::Resources { .. });
    if let Some(at) = inner.share.next(now, plan.whys.values().any(waits)) {
        next = Some(next.map_or(at, |n| n.min(at)));
    }
    for (host, program) in plan.ask {
        hosts::ask(shared, inner, &host, program.as_deref());
    }
    for (id, e) in plan.failed {
        note(shared, id, &format!("[xq: {e}]\n"));
        finish(shared, inner, id, &End::new(State::Failed))?;
    }
    for ready in plan.starts {
        start(shared, inner, ready)?;
    }
    Ok(match (next, plan.next) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    })
}

/// A line in the job's log, from xq.
fn note(shared: &Shared, id: i64, text: &str) {
    if let Ok(mut log) = LogWriter::open(&shared.paths.log(id), &shared.log_rules()) {
        let _ = log.write(text.as_bytes());
    }
}

fn start(shared: &Arc<Shared>, inner: &mut Inner, ready: Start) -> Result<(), String> {
    let Start {
        job,
        host,
        limits,
        grant,
    } = ready;
    let id = job.id;
    let timeout = inner.config.timeout_ms(&job);
    let now = now_ms();
    if job.attempts > 0 {
        note(
            shared,
            id,
            &format!("\n[xq: started again (attempt {})]\n", job.attempts + 1),
        );
    }
    if let Some(host) = &host
        && host.transport == x_hosts::Transport::Xsh
    {
        inner.ledger.set_granted(id, &grant)?;
        return start_delegated(shared, inner, job, host.name.clone(), now, timeout);
    }
    if let Some(host) = host.filter(|h| !h.is_local()) {
        far::start(shared, inner, id, host, &limits, now)?;
        return inner.ledger.set_granted(id, &grant);
    }
    let progress = Some(&job)
        .filter(|job| job.spec.service.is_none())
        .and_then(|job| progress::Plan::of(job, true));
    let input = match input_of(shared, &job) {
        Ok(input) => input,
        Err(e) => {
            note(shared, id, &format!("[xq: its input: {e}]\n"));
            let end = End {
                reason: Some("its input".into()),
                ..End::new(State::Failed)
            };
            return finish(shared, inner, id, &end);
        }
    };
    // A service's stdout and stderr are kept apart; a job's go through one pipe, in order, unless
    // its stderr has the events of its progress.
    let apart = job.spec.service.is_some() || progress.as_ref().is_some_and(|p| p.apart());
    let pipes = io::pipe().and_then(|out| Ok((out, apart.then(io::pipe).transpose()?)));
    let ((reader, writer), errors) = match pipes {
        Ok(pipes) => pipes,
        Err(e) => {
            note(
                shared,
                id,
                &format!("[xq: could not make a pipe for its output: {e}]\n"),
            );
            return finish(shared, inner, id, &End::new(State::Failed));
        }
    };
    let mut group = None;
    let command: Result<Command, String> = match environment(&job, &inner.config).map(|mut env| {
        if share::covers(&grant) {
            env.push((x_hosts::leases::COVERED.into(), "xq".into()));
        }
        env
    }) {
        Err(e) => {
            note(shared, id, &format!("[xq: {e}]\n"));
            let reason = Some("its environment file".into());
            let end = End {
                reason,
                ..End::new(State::Failed)
            };
            return finish(shared, inner, id, &end);
        }
        Ok(env) => {
            let mut command = match &progress {
                Some(plan) => {
                    let mut asked = job.clone();
                    plan.arguments(&mut asked.argv);
                    let mut command = local_command(&asked, env);
                    if let Some((name, value)) = plan.variable {
                        command.env(name, value);
                    }
                    command
                }
                None => local_command(&job, env),
            };
            if !grant.gpus.is_empty() {
                let list: Vec<String> = grant.gpus.iter().map(u32::to_string).collect();
                for name in ["CUDA_VISIBLE_DEVICES", "ROCR_VISIBLE_DEVICES"] {
                    command.env(name, list.join(","));
                }
            }
            let mut unable: Vec<String> = Vec::new();
            match shared
                .tree
                .as_ref()
                .map(|tree| tree.job(&format!("job-{id}"), &limits))
            {
                Some(Ok((made, unset))) => {
                    unable.extend(unset.iter().map(|option| format!("set {option}")));
                    group = Some(made);
                }
                Some(Err(e)) => unable.push(format!("make a cgroup for it ({e})")),
                None => {
                    if limits.cpu.is_some() {
                        unable.push("limit its CPU time (--cpu needs cgroups)".into());
                    }
                    if limits.io_weight.is_some() {
                        unable.push("weigh its I/O (--io-weight needs cgroups)".into());
                    }
                    if limits.pids_max.is_some() {
                        unable.push("count its processes (--pids-max needs cgroups)".into());
                    }
                }
            }
            let procs = match group.as_ref().map(cgroup::Group::procs).transpose() {
                Ok(procs) => procs,
                Err(e) => {
                    unable.push(format!("put it in its cgroup ({e})"));
                    group = None;
                    None
                }
            };
            unable.extend(
                process::prepare(&mut command, &limits, &grant.cpus, procs)
                    .into_iter()
                    .map(String::from),
            );
            for what in unable {
                note(shared, id, &format!("[xq: this system cannot {what}]\n"));
            }
            Ok(command)
        }
    };
    let spawned = command.and_then(|mut command| {
        let (errors, err) = match errors {
            Some((reader, writer)) => (Some(reader), writer),
            None => (None, writer.try_clone().map_err(|e| e.to_string())?),
        };
        command.stdin(input).stdout(writer).stderr(err);
        let child = command.spawn().map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied && limits.nice.is_some_and(|n| n < 0) {
                format!("{e} (a --nice below 0 needs the right to it)")
            } else {
                e.to_string()
            }
        })?;
        Ok((child, errors))
    });
    let (child, errors) = match spawned {
        Ok(child) => child,
        Err(e) => {
            note(shared, id, &format!("[xq: could not start it: {e}]\n"));
            return finish(shared, inner, id, &End::new(State::Failed));
        }
    };
    let pid = child.id() as i32;
    shared.guard.watch(pid);
    inner
        .ledger
        .started(id, None, Some(pid as i64), process::started(pid), now)?;
    inner.ledger.set_granted(id, &grant)?;
    if let (None, Some(most)) = (&group, limits.mem_bytes()) {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("memory-{id}"))
            .spawn(move || watch_memory(&shared, id, pid, most));
    }
    inner.running.insert(
        id,
        Running {
            execution: Execution::Process { pid },
            ending: None,
            started_ms: now,
            deadline: timeout.map(|t| now.saturating_add(t)),
            cgroup: group,
            stop: stop_rule(&job),
            ready: !apps::checked(&job),
            window: WindowState::In,
            pressed: WindowState::In,
            progress: None,
            stopped: None,
        },
    );
    apps::started(shared, inner, &job, now);
    emit_id(shared, inner, id, "started");
    // The job's thread closes `ended` once the process is gone; the log's thread then says when all
    // that it wrote is in the log.
    let (over, ended) = io::pipe().map_or((None, None), |(r, w)| (Some(r), Some(w)));
    let (copied, all_copied) = mpsc::channel();
    {
        let shared = shared.clone();
        let watch = progress.map(|plan| plan.watch(now));
        let _ = std::thread::Builder::new()
            .name(format!("log-{id}"))
            .spawn(move || {
                let readers = std::iter::once((Stream::Out, reader))
                    .chain(errors.map(|errors| (Stream::Err, errors)))
                    .collect();
                copy_output(&shared, &job, readers, watch, over, &copied);
            });
    }
    {
        let shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("job-{id}"))
            .spawn(move || {
                let status = process::wait(child.id() as i32);
                drop(ended);
                // Bounded: a log on a disk that hangs must not keep the job running for ever.
                let _ = all_copied.recv_timeout(LAST_OUTPUT);
                wait_job(&shared, id, child, status);
            });
    }
    Ok(())
}

/// Keeps a job without a cgroup to its `--mem`: looks at its process group a few times a second,
/// and ends it when it has more. A fast one can go over before it is seen.
fn watch_memory(shared: &Shared, id: i64, pid: i32, most: u64) {
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let memory = process::group_use(pid).1;
        let mut inner = shared.lock();
        let Some(running) = inner.running.get_mut(&id).filter(
            |r| matches!(r.execution, Execution::Process { pid: current, .. } if current == pid),
        ) else {
            return;
        };
        if memory > most {
            running.ending = Some(Ending::Memory);
            signal_job(running, libc::SIGKILL);
            return;
        }
    }
}

fn track_delegation(
    inner: &mut Inner,
    id: i64,
    now: i64,
    timeout: Option<i64>,
) -> (
    mpsc::Sender<DelegationEvent>,
    mpsc::Receiver<DelegationEvent>,
) {
    let (control, events) = mpsc::channel();
    inner.running.insert(
        id,
        Running {
            execution: Execution::Delegated(control.clone()),
            ending: None,
            started_ms: now,
            deadline: timeout
                .filter(|time| *time > 0)
                .map(|time| now.saturating_add(time)),
            cgroup: None,
            stop: (libc::SIGTERM, KILL_GRACE),
            ready: true,
            window: WindowState::In,
            pressed: WindowState::In,
            progress: None,
            stopped: None,
        },
    );
    (control, events)
}

fn start_delegated(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: Job,
    peer: String,
    now: i64,
    timeout: Option<i64>,
) -> Result<(), String> {
    let remote = Delegation::new(peer)?;
    let id = job.id;
    inner.ledger.start_delegation(&job, &remote, now)?;
    let (notify, events) = track_delegation(inner, id, now, timeout);
    emit_id(shared, inner, id, "started");
    let worker = shared.clone();
    let started = std::thread::Builder::new()
        .name(format!("xq-delegate-{id}"))
        .spawn(move || {
            let result = delegation::run(
                &remote,
                delegation::job_for_peer(&job),
                worker.paths.log(id),
                worker.log_rules(),
                events,
                notify,
            );
            let mut inner = worker.lock();
            if !inner.shutdown {
                if let Err(error) = delegated_ended(&worker, &mut inner, id, result) {
                    eprintln!("xq: job {id}: {error}");
                }
                worker.wake.notify_all();
            }
        });
    if let Err(error) = started {
        delegated_ended(shared, inner, id, Err(error.to_string()))?;
    }
    Ok(())
}

fn delegated_ended(
    shared: &Shared,
    inner: &mut Inner,
    id: i64,
    result: Result<Job, String>,
) -> Result<(), String> {
    let Some(running) = inner.running.remove(&id) else {
        return Ok(());
    };
    let mut end = match result {
        Ok(job) => End {
            state: job.state,
            code: job.exit_code,
            signal: job.signal,
            usage: job.usage,
            reason: job.reason,
        },
        Err(error) => {
            note(shared, id, &format!("\n[xq: remote queue: {error}]\n"));
            End::new(State::Failed)
        }
    };
    match running.ending {
        Some(Ending::Kill) => end.state = State::Killed,
        Some(Ending::Timeout) => end.state = State::TimedOut,
        _ => {}
    }
    attempt_ended(shared, inner, id, end, Some(&running))
}

fn recover_delegated(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    job: Job,
    remote: Delegation,
) -> Result<(), String> {
    let id = job.id;
    note(
        shared,
        id,
        "\n[xq: settling the interrupted attempt on the remote queue]\n",
    );
    let (_, events) = track_delegation(inner, id, job.started_ms.unwrap_or_else(now_ms), None);
    let worker = shared.clone();
    std::thread::Builder::new()
        .name(format!("xq-recover-{id}"))
        .spawn(move || {
            let _events = events;
            let result = delegation::cancel(&remote);
            let mut inner = worker.lock();
            if inner.shutdown {
                return;
            }
            let killed = inner
                .running
                .get(&id)
                .is_some_and(|running| matches!(running.ending, Some(Ending::Kill)));
            let result = match result {
                Some(finished) if killed || finished.state == State::Succeeded => {
                    delegated_ended(&worker, &mut inner, id, Ok(finished))
                }
                None if killed => {
                    inner.running.remove(&id);
                    finish(&worker, &mut inner, id, &End::new(State::Killed))
                }
                _ => {
                    inner.running.remove(&id);
                    if job.retry_interrupted {
                        inner.ledger.requeue(id, false)
                    } else {
                        finish(&worker, &mut inner, id, &End::new(State::Interrupted))
                    }
                }
            };
            if let Err(error) = result {
                eprintln!("xq: recover job {id}: {error}");
            }
            worker.wake.notify_all();
        })
        .map_err(|error| format!("start recovery for job {id}: {error}"))?;
    Ok(())
}

/// What asks a job to end, and how long it has then before SIGKILL.
fn stop_rule(job: &Job) -> (i32, Duration) {
    let signal = job.spec.stop_signal.as_deref().and_then(spec::signal);
    let grace = job
        .spec
        .stop_timeout_ms
        .map(|ms| Duration::from_millis(ms.max(0) as u64));
    let own = if crate::xdis::is_run(&job.argv, job.shell) {
        crate::xdis::DRAIN
    } else {
        KILL_GRACE
    };
    (signal.unwrap_or(libc::SIGTERM), grace.unwrap_or(own))
}

/// What a job on this machine starts with. From weakest to strongest: its saved environment; what
/// is kept out of the ledger (`[env] exclude`, `--env-pass`), from the daemon's own; its
/// environment files; `-e`; and its name, with a service's number and port.
fn environment(job: &Job, config: &Config) -> Result<Variables, String> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let pass = remote::PASS.as_bytes();
    let mut env: std::collections::BTreeMap<Vec<u8>, Vec<u8>> = job
        .env
        .iter()
        .filter(|(k, _)| !k.starts_with(pass))
        .cloned()
        .collect();
    let passed = |name: &str| job.spec.env_pass.iter().any(|n| n == name);
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy();
        let excluded =
            config::matches_any(&config.env.exclude, &name) && !env.contains_key(k.as_bytes());
        if excluded || passed(&name) {
            env.insert(k.into_vec(), v.into_vec());
        }
    }
    let folder = std::path::Path::new(std::ffi::OsStr::from_bytes(&job.cwd));
    for (k, v) in crate::services::read_env(folder, &job.spec.env_files)? {
        env.insert(k.into_bytes(), v.into_bytes());
    }
    for (k, v) in &job.env {
        if let Some(k) = k.strip_prefix(pass) {
            env.insert(k.to_vec(), v.clone());
        }
    }
    if let Some(name) = &job.name {
        env.insert("XQ_NAME".into(), name.clone().into_bytes());
    }
    if let Some(service) = &job.spec.service {
        let mut set = |name: &str, value: String| env.insert(name.into(), value.into_bytes());
        set("XQ_INSTANCE", service.instance.to_string());
        if let Some(base) = service.port_base {
            set("PORT", (base as u32 + service.instance).to_string());
        }
    }
    Ok(env.into_iter().collect())
}

/// The job's command, in its folder.
fn local_command(job: &Job, env: Variables) -> Command {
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
    command
        .current_dir(os(&job.cwd))
        .env_clear()
        .envs(env.iter().map(|(k, v)| (os(k), os(v))));
    command
}

/// How long an ended job waits for its last output to be in its log.
const LAST_OUTPUT: Duration = Duration::from_secs(10);
/// More than its pipes hold: what comes after this much is not the ended process's own.
const PIPES_MOST: usize = 1 << 20;

/// Copies a job's output into its log. A remote job's first line is its pid there.
///
/// The pipes can stay open past the job's end, held by something it left running. So `over` is at
/// its end once the job's process is gone, and `copied` is told when all that it wrote is handled.
fn copy_output(
    shared: &Shared,
    job: &Job,
    mut readers: Vec<(Stream, io::PipeReader)>,
    mut watch: Option<progress::Watch>,
    mut over: Option<io::PipeReader>,
    copied: &mpsc::Sender<()>,
) {
    let id = job.id;
    let Ok(mut log) = LogWriter::open(&shared.paths.log(id), &shared.log_rules()) else {
        return;
    };
    let service = job.spec.service.as_ref();
    let mut journal = service.filter(|s| s.journal).and_then(|_| {
        let name = job.name.clone().unwrap_or_else(|| format!("xq-{id}"));
        match crate::services::Journal::open(&name) {
            Ok(journal) => {
                let _ = log.write(
                    format!("[xq: output goes to the journal: journalctl --user -t {name}]\n")
                        .as_bytes(),
                );
                Some(journal)
            }
            Err(e) => {
                let _ =
                    log.write(format!("[xq: no journal ({e}); output is kept here]\n").as_bytes());
                None
            }
        }
    });
    let mut buffer = vec![0u8; 64 << 10];
    // Bytes read since the process ended.
    let mut late = 0usize;
    let mut told: Option<(Instant, Progress)> = None;
    while !readers.is_empty() {
        let (at, ended) = readable(&readers, over.as_ref());
        // Looked at together: what an ended process wrote is in its pipes by then.
        if ended && (at.is_none() || late >= PIPES_MOST) {
            if let Some(watch) = &mut watch {
                let _ = log.write_from(Stream::Err, &watch.rest());
            }
            over = None;
            if let Some(stopped) = watch.as_ref().and_then(|w| w.stopped)
                && let Some(running) = shared.lock().running.get_mut(&id)
            {
                running.stopped = Some(stopped);
            }
            let _ = copied.send(());
        }
        let Some(at) = at else { continue };
        let n = match readers[at].1.read(&mut buffer) {
            Ok(0) | Err(_) => {
                readers.remove(at);
                continue;
            }
            Ok(n) => n,
        };
        if ended {
            late += n;
        }
        let stream = readers[at].0;
        let chunk = &buffer[..n];
        if let Some(journal) = &mut journal {
            journal.write(stream, chunk);
            continue;
        }
        let watched = watch.as_mut().map(|w| w.feed(stream, chunk, now_ms()));
        if let Err(e) = log.write_from(stream, watched.as_deref().unwrap_or(chunk)) {
            eprintln!("xq: job {id}'s log: {e}");
        }
        if let Some(latest) = watch.as_ref().and_then(|w| w.latest.as_ref())
            && told
                .as_ref()
                .is_none_or(|(at, before)| at.elapsed() >= TELL && before != latest)
        {
            told = Some((Instant::now(), latest.clone()));
            tell_progress(shared, id, latest);
        }
    }
    if let Some(watch) = &mut watch {
        let _ = log.write_from(Stream::Err, &watch.rest());
    }
}

/// The least time between two events about a job's progress.
const TELL: Duration = Duration::from_millis(500);

fn tell_progress(shared: &Shared, id: i64, latest: &Progress) {
    let mut inner = shared.lock();
    let Some(running) = inner.running.get_mut(&id) else {
        return;
    };
    running.progress = Some(latest.clone());
    let listeners = shared.subscribers.lock().unwrap_or_else(|p| p.into_inner());
    if listeners.is_empty() {
        return;
    }
    drop(listeners);
    if let Ok(Some(mut job)) = inner.ledger.job(id) {
        job.progress = Some(latest.clone());
        emit(shared, &job, "progress");
    }
}

/// What a job reads: a file it was given, input saved with it, or nothing.
fn input_of(shared: &Shared, job: &Job) -> Result<Stdio, String> {
    let path = match (&job.spec.input, &job.spec.stdin) {
        (Some(_), _) => crate::input::of(&shared.paths.log(job.id)),
        (None, Some(path)) => PathBuf::from(path),
        (None, None) => return Ok(Stdio::null()),
    };
    std::fs::File::open(&path)
        .map(Stdio::from)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The first of `readers` with something to read (or at its end), and whether `over` is at its end.
/// Waits for one of them.
fn readable(
    readers: &[(Stream, io::PipeReader)],
    over: Option<&io::PipeReader>,
) -> (Option<usize>, bool) {
    let mut fds: Vec<libc::pollfd> = readers
        .iter()
        .map(|(_, reader)| reader)
        .chain(over)
        .map(|reader| libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    loop {
        // SAFETY: `fds` is an array of that many entries, for descriptors the readers keep open.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
        if n > 0 {
            let ready = |fd: &libc::pollfd| fd.revents != 0;
            let (readers, over) = fds.split_at(readers.len());
            return (readers.iter().position(ready), over.iter().any(ready));
        }
        if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return (Some(0), true);
        }
    }
}

fn wait_job(
    shared: &Arc<Shared>,
    id: i64,
    child: Child,
    status: io::Result<(std::process::ExitStatus, Usage)>,
) {
    let pid = child.id() as i32;
    shared.guard.forget(pid);
    let mut inner = shared.lock();
    if inner.shutdown {
        // Stopping with the daemon: the ledger keeps it running, so the next start reports it
        // interrupted (or queues it again), as after a crash.
        return;
    }
    let running = inner.running.remove(&id);
    let (code, signal, mut usage) = match &status {
        Ok((s, usage)) => (s.code(), s.signal(), Some(*usage)),
        Err(_) => (None, None, None),
    };
    let ending = running.as_ref().and_then(|r| r.ending);
    let mut out_of_memory = ending == Some(Ending::Memory);
    if let Some(group) = running.as_ref().and_then(|r| r.cgroup.as_ref()) {
        if ending.is_some() {
            // What double-forked its way out of the job's process group goes with it.
            group.signal(libc::SIGKILL);
        }
        out_of_memory |= code != Some(0) && group.out_of_memory();
        // The cgroup's account has the whole job; its peak may be missing on older kernels.
        if let (Some(all), Some(own)) = (group.usage(), &mut usage) {
            *own = Usage {
                mem_peak: all.mem_peak.max(own.mem_peak),
                // systemd does not hand down the I/O controller by default.
                read: all.read.or(own.read),
                written: all.written.or(own.written),
                ..all
            };
        }
        group.remove();
    }
    if let Some(tree) = &shared.tree {
        let running = &inner.running;
        tree.sweep(|name| {
            name.strip_prefix("job-")
                .and_then(|id| id.parse().ok())
                .is_some_and(|id: i64| running.contains_key(&id))
        });
    }
    let mut again = false;
    let state = match ending {
        Some(Ending::Kill | Ending::Restart | Ending::Remove) => State::Killed,
        Some(Ending::Timeout) => State::TimedOut,
        Some(Ending::Unhealthy) => State::Failed,
        _ if code == Some(0) => State::Succeeded,
        _ if out_of_memory => State::Failed,
        _ => match inner.ledger.job(id) {
            // Unfinished, and the same command goes on with it.
            Ok(Some(job))
                if crate::xdis::is_run(&job.argv, job.shell)
                    && running
                        .as_ref()
                        .and_then(|r| r.stopped)
                        .unwrap_or(crate::xdis::interrupted(code)) =>
            {
                again = job.retry_interrupted;
                State::Interrupted
            }
            _ => State::Failed,
        },
    };
    if out_of_memory {
        let job = inner.ledger.job(id).ok().flatten();
        note(
            shared,
            id,
            &match job.and_then(|job| inner.config.limits(&job).mem) {
                Some(most) => {
                    format!("\n[xq: ended for using more memory than its limit, {most}]\n")
                }
                None => "\n[xq: ended because the machine ran out of memory]\n".into(),
            },
        );
    }
    let end = End {
        state,
        code,
        signal,
        usage,
        reason: match ending {
            Some(Ending::Unhealthy) => Some("unhealthy".into()),
            _ => out_of_memory.then(|| "out of memory".into()),
        },
    };
    apps::forget_samples(shared, id);
    let ended = if again {
        let text = "\n[xq: interrupted; queued again (--retry-interrupted)]\n";
        note(shared, id, text);
        inner.ledger.requeue(id, false)
    } else {
        attempt_ended(shared, &mut inner, id, end, running.as_ref())
    };
    if let Err(e) = ended {
        eprintln!("xq: job {id}: {e}");
    }
    drop(inner);
    shared.wake.notify_all();
}

/// Records an attempt's end; then the job is queued again (retries left), or has ended.
fn attempt_ended(
    shared: &Shared,
    inner: &mut Inner,
    id: i64,
    end: End,
    running: Option<&Running>,
) -> Result<(), String> {
    let (state, code, signal) = (end.state, end.code, end.signal);
    let Some(job) = inner.ledger.job(id)? else {
        return Ok(());
    };
    let now = now_ms();
    let started = running
        .map(|r| r.started_ms)
        .or(job.started_ms)
        .unwrap_or(now);
    inner.ledger.record_attempt(
        id,
        &Attempt {
            n: job.attempts,
            started_ms: started,
            finished_ms: now,
            state,
            exit_code: code,
            signal,
            host: job.host.clone(),
            usage: end.usage,
            reason: end.reason.clone(),
        },
    )?;
    if job.spec.service.is_some() {
        let ending = running.and_then(|r| r.ending);
        return apps::attempt_ended(shared, inner, &job, end, ending, now - started);
    }
    if job.failures < job.retry.retries && job.retry.applies(state, code, signal) {
        let failure = job.failures + 1;
        let delay = job.retry.delay(failure);
        let how = match (state, code, signal) {
            (State::TimedOut, _, _) => "timed out".to_string(),
            (_, Some(code), _) => format!("exited with {code}"),
            (_, None, Some(sig)) => format!("ended by signal {sig}"),
            _ => "failed".to_string(),
        };
        let when = if delay > 0 {
            format!(" in {}", short(delay))
        } else {
            String::new()
        };
        note(
            shared,
            id,
            &format!(
                "\n[xq: attempt {} {how}; retry {failure} of {}{when}]\n",
                job.attempts, job.retry.retries
            ),
        );
        inner.ledger.retry(id, code, signal, now + delay)?;
        emit_id(shared, inner, id, "retrying");
        return Ok(());
    }
    finish(shared, inner, id, &end)
}

// ------------------------------------------------------------------------------------------ control

fn signal_job(running: &Running, signal: i32) {
    match &running.execution {
        Execution::Delegated(control) => {
            let action = match signal {
                libc::SIGSTOP => DelegationAction::Pause,
                libc::SIGCONT => DelegationAction::Run,
                _ => DelegationAction::Cancel,
            };
            let _ = control.send(DelegationEvent::Control(action));
        }
        // The other machine's process: through its own ssh, not the one that follows the job. Not
        // known yet: `far.rs` tells it once it is.
        Execution::Far { pid: None, .. } => {}
        Execution::Far {
            host,
            pid: Some(pid),
            ..
        } => {
            let (host, pid) = (host.clone(), *pid);
            let _ = std::thread::spawn(move || remote::signal(&host, pid, signal));
        }
        Execution::Process { pid } => {
            signal_group(*pid, signal);
            if let Some(group) = &running.cgroup {
                // And those that left the process group. They get a signal twice at worst.
                group.signal(signal);
            }
        }
    }
}

/// Its stop signal now, SIGKILL after its grace.
fn stop_job(shared: &Arc<Shared>, inner: &mut Inner, id: i64, ending: Ending) -> bool {
    let Some(running) = inner.running.get_mut(&id) else {
        return false;
    };
    running.ending = Some(ending);
    let (signal, grace) = running.stop;
    signal_job(running, signal);
    if matches!(running.execution, Execution::Delegated(_)) {
        return true;
    }
    let started = running.started_ms;
    // A stopped job handles SIGTERM only once it runs again.
    signal_job(running, libc::SIGCONT);
    let shared = shared.clone();
    let _ = std::thread::spawn(move || {
        std::thread::sleep(grace);
        let inner = shared.lock();
        // Not a later attempt.
        if let Some(running) = inner.running.get(&id).filter(|r| r.started_ms == started) {
            signal_job(running, libc::SIGKILL);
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

fn usage(message: impl Into<String>) -> (String, i32) {
    (message.into(), x_term::exit::USAGE)
}

/// What `xq kill` and `xq stop` say.
fn stopping(job: &Job) -> String {
    let (signal, grace) = stop_rule(job);
    let signal = match &job.spec.stop_signal {
        Some(name) if signal != libc::SIGTERM => name.as_str(),
        _ => "SIGTERM",
    };
    format!(
        "job {}: sent {signal} (SIGKILL in {} if it is still there)",
        job.title(),
        short(grace.as_millis() as i64)
    )
}

fn done(lines: Vec<String>) -> Handled {
    Ok(Response::Done { lines })
}

/// Job references (QA-2) to ids, each with whether it was named on its own: a job a range or a
/// group takes in, but which an action does not apply to, is passed over quietly.
fn resolve(ledger: &Ledger, refs: &[String]) -> Result<Vec<(i64, bool)>, (String, i32)> {
    let mut out: Vec<(i64, bool)> = Vec::new();
    let words = refs
        .iter()
        .flat_map(|r| r.split(','))
        .map(str::trim)
        .filter(|r| !r.is_empty());
    for word in words {
        if let Ok(id) = word.parse::<i64>() {
            out.push((id, true));
        } else if word == "last" {
            let id = ledger
                .last_id()
                .map_err(failed)?
                .ok_or_else(|| ("there are no jobs".to_string(), x_term::exit::NO_INPUT))?;
            out.push((id, true));
        } else if let Some(group) = word.strip_prefix('@') {
            out.extend(
                ledger
                    .ids_in_group(group)
                    .map_err(failed)?
                    .into_iter()
                    .map(|id| (id, false)),
            );
        } else if let Some(word) = word.strip_prefix('%') {
            let (batch, task) = match word.split_once('/') {
                Some((batch, task)) => (batch, Some(task)),
                None => (word, None),
            };
            let no = |what: String| (what, x_term::exit::NO_INPUT);
            let id = ledger
                .batch(batch)
                .map_err(failed)?
                .ok_or_else(|| no(format!("no batch %{batch}")))?;
            let jobs = ledger.batch_jobs(id).map_err(failed)?;
            match task {
                None => out.extend(jobs.iter().map(|j| (j.id, false))),
                Some(task) => {
                    let job = jobs.iter().find(|j| j.spec.task.as_deref() == Some(task));
                    let job = job.ok_or_else(|| no(format!("no {task} in batch %{batch}")))?;
                    out.push((job.id, true));
                }
            }
        } else if let Some((Ok(a), Ok(b))) = word
            .split_once('-')
            .map(|(a, b)| (a.parse::<i64>(), b.parse::<i64>()))
        {
            let ids = ledger.ids_between(a.min(b), a.max(b)).map_err(failed)?;
            out.extend(ids.into_iter().map(|id| (id, false)));
        } else {
            let instances = ledger.service(word).map_err(failed)?;
            if !instances.is_empty() {
                out.extend(instances.iter().map(|job| (job.id, true)));
                continue;
            }
            match ledger.job_by_name(word).map_err(failed)? {
                Some(job) => out.push((job.id, true)),
                None => return Err((format!("no job named {word}"), x_term::exit::NO_INPUT)),
            }
        }
    }
    let mut seen = HashSet::new();
    out.retain(|(id, _)| seen.insert(*id));
    Ok(out)
}

/// One job, by a reference that names exactly one.
fn resolve_one(ledger: &Ledger, reference: &str) -> Result<Job, (String, i32)> {
    let ids = resolve(ledger, &[reference.to_string()])?;
    let [(id, _)] = ids.as_slice() else {
        return Err(usage(format!(
            "{reference} names {} jobs; name one",
            ids.len()
        )));
    };
    ledger
        .job(*id)
        .map_err(failed)?
        .ok_or_else(|| (format!("no job {id}"), x_term::exit::NO_INPUT))
}

fn queued_in_order(ledger: &Ledger) -> Result<Vec<Job>, (String, i32)> {
    let mut queued: Vec<Job> = ledger
        .live()
        .map_err(failed)?
        .into_iter()
        .filter(|j| j.state == State::Queued)
        .collect();
    queued.sort_by_key(Job::start_key);
    Ok(queued)
}

/// Gives the queued jobs positions in this order (their priorities must already agree with it).
fn reorder(inner: &mut Inner, order: &[Job]) -> Result<(), (String, i32)> {
    let base = order.iter().map(|j| j.position).min().unwrap_or(1);
    let positions: Vec<(i64, i64)> = order
        .iter()
        .enumerate()
        .map(|(i, j)| (j.id, base + i as i64))
        .collect();
    inner.ledger.set_positions(&positions).map_err(failed)
}

fn must_be_queued(job: &Job) -> Result<(), (String, i32)> {
    if job.state == State::Queued {
        Ok(())
    } else {
        Err((
            format!("job {} is {}, not queued", job.title(), job.state.name()),
            x_term::exit::REFUSED,
        ))
    }
}

/// The view of a job a client gets: no environment, and why it waits.
fn view(inner: &Inner, mut job: Job, whys: &HashMap<i64, Why>) -> Job {
    job.env.clear();
    job.why = whys.get(&job.id).cloned();
    job.progress = inner.running.get(&job.id).and_then(|r| r.progress.clone());
    job
}

fn whys(inner: &Inner, live: &[Job]) -> Result<HashMap<i64, Why>, (String, i32)> {
    let states = dep_states(inner, live).map_err(failed)?;
    Ok(plan(inner, live, &states, now_ms()).map_err(failed)?.whys)
}

fn handle(shared: &Arc<Shared>, inner: &mut Inner, request: Request) -> Handled {
    match request {
        Request::Ping => Ok(Response::Pong {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
        }),
        Request::Add { job } => add(shared, inner, *job),
        Request::AddRemote { job } => add(shared, inner, remote_environment(*job)?),
        Request::Delegate { key, job } => delegate(shared, inner, &key, *job),
        Request::Delegation { key, action } => control_delegation(shared, inner, &key, action),
        Request::Submit { key, slots, jobs } => submit(shared, inner, key, slots, jobs),
        Request::List { since_ms, all, ids } => {
            let (jobs, folded) = match (ids, since_ms.filter(|_| !all)) {
                (Some(ids), _) => (
                    inner.ledger.jobs_by_ids(&ids).map_err(failed)?,
                    Default::default(),
                ),
                (None, Some(since)) => (
                    inner.ledger.recent(since).map_err(failed)?,
                    inner.ledger.ended_before(since).map_err(failed)?,
                ),
                (None, None) => (inner.ledger.jobs().map_err(failed)?, Default::default()),
            };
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
                    drained: inner.known.is_drained(&h.name),
                    ..HostLoad::default()
                })
                .collect();
            let live = inner.ledger.live().map_err(failed)?;
            let live_groups = live
                .iter()
                .map(|job| job.group.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let whys = whys(inner, &live)?;
            Ok(Response::Queue {
                jobs: jobs.into_iter().map(|j| view(inner, j, &whys)).collect(),
                groups,
                live_groups: Some(live_groups),
                hosts,
                logs: shared.paths.logs(),
                folded,
                services: apps::statuses(inner)?,
                batches: inner
                    .ledger
                    .batches(since_ms.filter(|_| !all).unwrap_or(0))
                    .map_err(failed)?,
                max_total: inner.max_total,
            })
        }
        Request::Hosts => {
            let live = inner.ledger.live().map_err(failed)?;
            let mut running: HashMap<&str, u32> = HashMap::new();
            let mut taken: HashMap<&str, Needs> = HashMap::new();
            for job in live.iter().filter(|j| j.state.active()) {
                let host = job.host.as_deref().unwrap_or_default();
                *running.entry(host).or_default() += 1;
                if let Some(grant) = &job.granted {
                    taken.entry(host).or_default().add(&grant.needs);
                }
            }
            let mut list = Vec::new();
            for host in inner.hosts.clone() {
                hosts::ask(shared, inner, &host, None);
                let name = if host.is_local() { "" } else { &host.name };
                let mut load = HostLoad {
                    name: host.name.clone(),
                    here: host.is_local(),
                    running: running.get(name).copied().unwrap_or(0),
                    slots: remote::slots(&host),
                    taken: taken.get(name).copied().unwrap_or_default(),
                    ..HostLoad::default()
                };
                inner.known.describe(&mut load);
                list.push(load);
            }
            Ok(Response::Hosts { hosts: list })
        }
        Request::DrainHost { name, drain } => {
            if !inner.hosts.iter().any(|h| h.name == name) {
                let text = format!("{name}: no such host in hosts.toml");
                return Err((text, x_term::exit::NO_INPUT));
            }
            let Inner { known, ledger, .. } = &mut *inner;
            let changed = known.drain(ledger, &name, drain).map_err(failed)?;
            shared.wake.notify_all();
            done(vec![match (changed, drain) {
                (true, true) => format!("{name} gets no new jobs; those it runs go on"),
                (true, false) => format!("{name} gets jobs again"),
                (false, true) => format!("{name} was drained already"),
                (false, false) => format!("{name} was not drained"),
            }])
        }
        Request::Get { reference, env } => {
            let job = resolve_one(&inner.ledger, &reference)?;
            let id = job.id;
            let attempts = inner.ledger.attempts(id).map_err(failed)?;
            let mut deps = Vec::new();
            for dep in &job.after {
                deps.push((
                    *dep,
                    inner.ledger.job(*dep).map_err(failed)?.map(|d| d.state),
                ));
            }
            let saved = env.then(|| job.env.clone());
            let live = inner.ledger.live().map_err(failed)?;
            let whys = whys(inner, &live)?;
            let mut job = view(inner, job, &whys);
            if let Some(saved) = saved {
                job.env = saved;
            }
            let log = shared.paths.log(id);
            let log_bytes = std::fs::metadata(&log).map_or(0, |meta| meta.len())
                + std::fs::metadata(logs::older(&log)).map_or(0, |meta| meta.len());
            Ok(Response::Job {
                job: Box::new(job),
                log,
                log_bytes: Some(log_bytes),
                attempts,
                deps,
            })
        }
        Request::Jobs { ids } => {
            let jobs = inner.ledger.jobs_by_ids(&ids).map_err(failed)?;
            let whys = HashMap::new();
            Ok(Response::Jobs {
                jobs: jobs.into_iter().map(|j| view(inner, j, &whys)).collect(),
            })
        }
        Request::Resolve { refs, unfinished } => {
            let mut ids = Vec::new();
            for word in &refs {
                for (id, explicit) in resolve(&inner.ledger, std::slice::from_ref(word))? {
                    let job = inner.ledger.job(id).map_err(failed)?;
                    if explicit && job.is_none() {
                        return Err((format!("no job {id}"), x_term::exit::NO_INPUT));
                    }
                    let over = unfinished
                        && word.starts_with('@')
                        && job.is_none_or(|j| j.state.finished());
                    if !over && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            Ok(Response::Ids { ids })
        }
        Request::Edit { id, edited } => past::edit(shared, inner, id, &edited),
        Request::History {
            id,
            pattern,
            folder,
            states,
            since_ms,
            limit,
        } => {
            let query = ledger::PastQuery {
                id,
                pattern,
                folder,
                states,
                since_ms,
                limit,
            };
            let entries = inner.ledger.history(&query).map_err(failed)?;
            Ok(Response::History { entries })
        }
        Request::Hello => Ok(Response::Hello {
            protocol: proto::PROTOCOL,
            version: env!("CARGO_PKG_VERSION").into(),
        }),
        Request::Grep { .. } => Err(usage("grep: a connection of its own")),
        Request::Samples => Ok(Response::Samples {
            samples: apps::samples(shared),
        }),
        Request::AddBatch { name, env, jobs } => add_batch(shared, inner, &name, &env, jobs),
        Request::AddTimer { timer } => time::add_timer(shared, inner, *timer),
        Request::Timers => Ok(Response::Timers {
            timers: inner
                .ledger
                .timers()
                .map_err(failed)?
                .into_iter()
                .map(|mut timer| {
                    timer.job.env.clear();
                    timer
                })
                .collect(),
        }),
        Request::Timer { names, action } => time::timer_action(shared, inner, &names, action),
        Request::MaxTotal { max } => {
            inner
                .ledger
                .set_setting("max_total", &max.to_string())
                .map_err(failed)?;
            inner.max_total = max;
            done(vec![match max {
                0 => "no limit for all groups together".into(),
                n => format!("{n} at once in all groups together"),
            }])
        }
        Request::Pause { refs, group } if refs.is_empty() => {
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
        Request::Resume { refs, group } if refs.is_empty() => {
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
        Request::Pause { refs, .. } => each(inner, &refs, |inner, job| {
            if job.state != State::Running {
                return Err(format!(
                    "job {} is {}, not running",
                    job.title(),
                    job.state.name()
                ));
            }
            signal_job(
                inner.running.get(&job.id).ok_or("it has no process")?,
                libc::SIGSTOP,
            );
            inner.ledger.set_state(job.id, State::Paused)?;
            emit_id(shared, inner, job.id, "paused");
            Ok(format!("job {} paused", job.title()))
        }),
        Request::Resume { refs, .. } => each(inner, &refs, |inner, job| {
            if job.state != State::Paused {
                return Err(format!(
                    "job {} is {}, not paused",
                    job.title(),
                    job.state.name()
                ));
            }
            let running = inner.running.get_mut(&job.id).ok_or("it has no process")?;
            if running.window == WindowState::Paused {
                running.window = WindowState::Over;
            }
            if running.pressed == WindowState::Paused {
                running.pressed = WindowState::Over;
            }
            signal_job(running, libc::SIGCONT);
            inner.ledger.set_state(job.id, State::Running)?;
            emit_id(shared, inner, job.id, "resumed");
            Ok(format!("job {} resumed", job.title()))
        }),
        Request::Kill { refs, all } => {
            let refs: Vec<String> = if all {
                let services = inner.ledger.services().map_err(failed)?;
                let mut ids: Vec<i64> = inner.running.keys().copied().collect();
                ids.retain(|id| !services.iter().any(|s| s.id == *id));
                ids.sort_unstable();
                ids.iter().map(i64::to_string).collect()
            } else {
                refs
            };
            if refs.is_empty() {
                return done(vec!["nothing is running".into()]);
            }
            each(inner, &refs, |inner, job| {
                if job.state == State::Queued {
                    inner
                        .ledger
                        .finished(job.id, &End::new(State::Killed), now_ms())?;
                    ended(shared, inner, job.id);
                    Ok(format!("job {} will not run", job.title()))
                } else if stop_job(shared, inner, job.id, Ending::Kill) {
                    Ok(stopping(job))
                } else {
                    Err(format!(
                        "job {} is {}, not running",
                        job.title(),
                        job.state.name()
                    ))
                }
            })
        }
        Request::Restart { refs, failed: bad } => each(inner, &refs, |inner, job| {
            if bad && !job.state.bad() && job.state != State::Killed {
                return Err(format!("job {} is {}", job.title(), job.state.name()));
            }
            if job.spec.service.is_some() {
                return apps::restart(shared, inner, job);
            }
            if !job.state.finished() {
                return Err(format!(
                    "job {} is {}; restart a finished job",
                    job.title(),
                    job.state.name()
                ));
            }
            inner.ledger.requeue(job.id, true)?;
            emit_id(shared, inner, job.id, "queued");
            Ok(format!("job {} queued again", job.title()))
        }),
        Request::Remove { refs } => each(inner, &refs, |inner, job| {
            if job.state.active() {
                return Err(format!(
                    "job {} is {}; kill it first",
                    job.title(),
                    job.state.name()
                ));
            }
            emit(shared, job, "removed");
            inner.ledger.remove(job.id)?;
            logs::remove(&shared.paths.log(job.id));
            inner.ledger.sweep_batches()?;
            Ok(format!("job {} removed", job.title()))
        }),
        Request::Clean { all } => {
            let ids = inner.ledger.ended_ids(all).map_err(failed)?;
            past::retire(shared, inner, &ids).map_err(failed)?;
            done(vec![match ids.len() {
                0 => "nothing to remove".into(),
                1..=20 => format!(
                    "removed {}",
                    ids.iter()
                        .map(i64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                n => format!("removed {n} jobs"),
            }])
        }
        Request::Parallel { group, slots } => {
            inner.ledger.set_slots(&group, slots).map_err(failed)?;
            done(vec![format!("group {group}: {slots} at once")])
        }
        Request::Start { jobs } => done(apps::define(shared, inner, jobs)?.1),
        Request::StartAgain { refs } => each(inner, &refs, |inner, job| {
            apps::start_again(shared, inner, job)
        }),
        Request::Stop { refs, all } => apps::stop(shared, inner, refs, all),
        Request::Services => apps::list(shared, inner),
        Request::ReloadServices { .. } => Err(usage("reload: a connection of its own")),
        Request::Signal { refs, signal } => {
            let number = spec::signal(&signal)
                .ok_or_else(|| usage(format!("{signal}: not a signal's name")))?;
            each(inner, &refs, |inner, job| {
                let running = inner.running.get(&job.id).ok_or_else(|| {
                    format!("job {} is {}, not running", job.title(), job.state.name())
                })?;
                if matches!(running.execution, Execution::Delegated(_)) {
                    return Err(format!("job {} runs on another queue", job.title()));
                }
                signal_job(running, number);
                Ok(format!("job {}: sent {signal}", job.title()))
            })
        }
        Request::Env { reference, set } => apps::env(shared, inner, &reference, set),
        Request::Up { project, entries } => apps::up(shared, inner, &project, entries),
        Request::Down { project } => apps::down(shared, inner, &project),
        Request::Reload => {
            read_config(shared, inner, true).map_err(|e| (e, x_term::exit::CONFIG))?;
            inner.hosts = load_hosts();
            done(vec!["settings read again".into()])
        }
        Request::Costs { since_ms } => Ok(Response::Costs {
            costs: inner.ledger.costs(since_ms).map_err(failed)?,
        }),
        Request::RemoveGroup { group } => {
            inner
                .ledger
                .remove_group(&group)
                .map_err(|reason| (reason, x_term::exit::REFUSED))?;
            done(vec![format!("removed group {group}")])
        }
        Request::First { reference } => {
            let job = resolve_one(&inner.ledger, &reference)?;
            must_be_queued(&job)?;
            let mut order = queued_in_order(&inner.ledger)?;
            let top = order.iter().map(|j| j.priority).max().unwrap_or(0);
            if job.priority < top {
                inner.ledger.set_priority(job.id, top).map_err(failed)?;
            }
            order.retain(|j| j.id != job.id);
            order.insert(0, job.clone());
            reorder(inner, &order)?;
            done(vec![format!("job {} starts next", job.title())])
        }
        Request::Move {
            reference,
            before,
            after,
            group,
        } => {
            let job = resolve_one(&inner.ledger, &reference)?;
            must_be_queued(&job)?;
            if let Some(group) = group {
                if group.is_empty() || before.is_some() || after.is_some() {
                    return Err(usage(
                        "--group takes a group name without --before or --after",
                    ));
                }
                inner.ledger.move_group(job.id, &group).map_err(failed)?;
                emit_id(shared, inner, job.id, "moved");
                return done(vec![format!("job {} moved to group {group}", job.title())]);
            }
            let mut order = queued_in_order(&inner.ledger)?;
            let at = order.iter().position(|j| j.id == job.id).unwrap_or(0);
            let (other, after_it) = match (before, after) {
                (Some(r), None) => (resolve_one(&inner.ledger, &r)?, false),
                (None, Some(r)) => (resolve_one(&inner.ledger, &r)?, true),
                (None, None) if at == 0 => {
                    return done(vec![format!("job {} is already first", job.title())]);
                }
                // `bump`: one place up.
                (None, None) => (order[at - 1].clone(), false),
                (Some(_), Some(_)) => return Err(usage("--before or --after, not both")),
            };
            must_be_queued(&other)?;
            if other.id == job.id {
                return Err(usage("move a job next to another job"));
            }
            inner
                .ledger
                .set_priority(job.id, other.priority)
                .map_err(failed)?;
            order.retain(|j| j.id != job.id);
            let to =
                order.iter().position(|j| j.id == other.id).unwrap_or(0) + usize::from(after_it);
            order.insert(to, job.clone());
            reorder(inner, &order)?;
            emit_id(shared, inner, job.id, "moved");
            done(vec![format!(
                "job {} now starts {} job {}",
                job.title(),
                if after_it { "after" } else { "before" },
                other.title()
            )])
        }
        Request::Priority {
            reference,
            value,
            relative,
        } => {
            let job = resolve_one(&inner.ledger, &reference)?;
            if job.state.finished() {
                return Err((
                    format!("job {} has finished", job.title()),
                    x_term::exit::REFUSED,
                ));
            }
            let priority = if relative {
                job.priority.saturating_add(value)
            } else {
                value
            };
            inner
                .ledger
                .set_priority(job.id, priority)
                .map_err(failed)?;
            done(vec![format!("job {}: priority {priority}", job.title())])
        }
        Request::Events => Err(usage("events: a connection of its own")),
        Request::Log { .. } => Err(usage("log: a connection of its own")),
        Request::Shutdown { force } => {
            // Services start again with the next daemon; jobs may not.
            let services = inner.ledger.services().map_err(failed)?;
            let far = |r: &Running| matches!(r.execution, Execution::Far { .. });
            let jobs = inner
                .running
                .iter()
                .filter(|(id, r)| !far(r) && !services.iter().any(|s| s.id == **id))
                .count();
            if jobs > 0 && !force {
                return Err((
                    format!(
                        "{jobs} job(s) running; xq shutdown --force stops them (they will be interrupted)"
                    ),
                    x_term::exit::REFUSED,
                ));
            }
            inner.shutdown = true;
            for running in inner.running.values() {
                match &running.execution {
                    Execution::Delegated(_) => signal_job(running, libc::SIGTERM),
                    // It goes on there, and the next daemon takes it up.
                    Execution::Far { .. } => {}
                    _ => {
                        signal_job(running, libc::SIGTERM);
                        signal_job(running, libc::SIGCONT);
                    }
                }
            }
            *shared
                .handed_over
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
            // New clients start a new daemon rather than reach this one.
            if !shared.activated {
                let _ = std::fs::remove_file(&shared.paths.socket);
            }
            // Answer first, then go.
            let _ = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                std::process::exit(0);
            });
            let mut lines = vec!["the daemon is stopping".to_string()];
            match inner.running.values().filter(|r| far(r)).count() {
                0 => {}
                n => lines.push(format!(
                    "{n} job(s) go on on other machines; the next daemon takes them up"
                )),
            }
            done(lines)
        }
    }
}

/// Applies `f` to each job `refs` names. A job named on its own that `f` refuses is an error; one
/// a range or group took in is passed over.
fn each(
    inner: &mut Inner,
    refs: &[String],
    mut f: impl FnMut(&mut Inner, &Job) -> Result<String, String>,
) -> Handled {
    if refs.is_empty() {
        return Err(usage("name at least one job"));
    }
    let targets = resolve(&inner.ledger, refs)?;
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    for (id, explicit) in targets {
        match inner.ledger.job(id) {
            Ok(Some(job)) => match f(inner, &job) {
                Ok(line) => lines.push(line),
                Err(e) if explicit => errors.push(e),
                Err(_) => {}
            },
            Ok(None) if explicit => errors.push(format!("no job {id}")),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        if lines.is_empty() {
            lines.push("nothing to do".into());
        }
        done(lines)
    } else {
        lines.extend(errors.iter().map(|e| format!("error: {e}")));
        Err((lines.join("\n"), x_term::exit::PARTIAL))
    }
}

fn validate_job(inner: &Inner, job: &mut NewJob) -> Result<(), (String, i32)> {
    let (config, here) = rules()?;
    validate_with(inner, job, &config, &here)
}

/// What a new job is checked against: the settings, and what this machine has.
fn rules() -> Result<(Config, Needs), (String, i32)> {
    // A broken xq.toml stops the job here rather than running it with other settings.
    let config = config::load().map_err(|e| (e, x_term::exit::CONFIG))?;
    let here = Machine::detect(&config.machine).capacity();
    Ok((config, here))
}

fn validate_with(
    inner: &Inner,
    job: &mut NewJob,
    config: &Config,
    here: &Needs,
) -> Result<(), (String, i32)> {
    if job.argv.is_empty() || job.argv[0].is_empty() {
        return Err(usage("no command: xq add -- COMMAND [ARGS...]"));
    }
    if job.group.is_empty() {
        return Err(usage("a group needs a name"));
    }
    if let Some(name) = &job.name {
        ledger::valid_name(name).map_err(usage)?;
        let app = job.spec.service.as_ref().map(|s| s.app.as_str());
        if app != Some(name) && !inner.ledger.service(name).map_err(failed)?.is_empty() {
            return Err((
                format!("{name} is a service (xq ps); give another name"),
                x_term::exit::REFUSED,
            ));
        }
        if let Some(other) = inner.ledger.job_by_name(name).map_err(failed)?
            && !other.state.finished()
            // An instance's own row.
            && (app.is_none() || other.spec.service.as_ref().map(|s| s.app.as_str()) != app)
        {
            return Err((
                format!("job {} is already called {name}", other.id),
                x_term::exit::REFUSED,
            ));
        }
    }
    if job.timeout_ms.is_some_and(|t| t <= 0) {
        return Err(usage("--timeout: give a duration above zero"));
    }
    for dep in &job.after {
        if inner.ledger.job(*dep).map_err(failed)?.is_none() {
            return Err(usage(format!("--after {dep}: no such job")));
        }
    }
    // Never stored: they come from the daemon's own environment at each start.
    for name in &job.spec.env_pass {
        let marker = [remote::PASS, name].concat();
        job.env
            .retain(|(k, _)| k != name.as_bytes() && k != marker.as_bytes());
    }
    job.spec.check().map_err(|e| usage(format!("--{e}")))?;
    let when = job.spec.when.iter();
    if let Some(why) = when
        .flat_map(|c| when::Condition::parse(c))
        .find_map(|c| c.never())
    {
        return Err((format!("--when {why}"), x_term::exit::REFUSED));
    }
    let group = config.groups.get(&job.group);
    if job.priority == 0 {
        job.priority = group.and_then(|g| g.priority).unwrap_or(0);
    }
    let limits = match group {
        Some(group) => job.spec.limits.or(&group.limits),
        None => job.spec.limits.clone(),
    };
    let needs = machine::needs(&limits, &job.spec.needs);
    let refuse = |lacks: String| {
        (
            format!("it needs {lacks}: no machine it may use has that much"),
            x_term::exit::REFUSED,
        )
    };
    match &job.on {
        None => {
            if let Some(lacks) = needs.over(here) {
                return Err(refuse(lacks.replace("free)", "in all)")));
            }
        }
        Some(on) => {
            let hosts = remote::candidates(&inner.hosts, on).map_err(usage)?;
            let xsh = |h: &&x_hosts::Host| h.transport == x_hosts::Transport::Xsh;
            if (job.spec.stdin.is_some() || job.spec.input.is_some())
                && let Some(host) = hosts.iter().find(|h| xsh(&&***h))
            {
                return Err(usage(format!(
                    "--stdin does not reach {} (xsh); it goes to hosts over ssh",
                    host.name
                )));
            }
            if !job.spec.files.is_empty()
                && let Some(host) = hosts.iter().find(|h| xsh(&&***h))
            {
                return Err(usage(format!(
                    "--in, --out and --changes do not reach {} (xsh), only hosts over ssh",
                    host.name
                )));
            }
            let fits = hosts.iter().any(|host| {
                let room = if host.is_local() {
                    *here
                } else {
                    spec::room(host.tool("xq"))
                };
                needs.over(&room).is_none()
            });
            if !fits {
                return Err(refuse(needs.describe()));
            }
        }
    }
    // QI-2: what xq.toml keeps out of the ledger, unless given with -e.
    if !config.env.exclude.is_empty() {
        let pass = remote::PASS.as_bytes();
        let given: HashSet<Vec<u8>> = job
            .env
            .iter()
            .filter_map(|(k, _)| k.strip_prefix(pass).map(<[u8]>::to_vec))
            .collect();
        job.env.retain(|(k, _)| {
            k.starts_with(pass)
                || given.contains(k)
                || !config::matches_any(&config.env.exclude, &String::from_utf8_lossy(k))
        });
    }
    Ok(())
}

fn add_failure(e: String) -> (String, i32) {
    if e.contains("UNIQUE") {
        (
            "a live job already has that name".to_string(),
            x_term::exit::REFUSED,
        )
    } else {
        failed(e)
    }
}

fn add(shared: &Shared, inner: &mut Inner, mut job: NewJob) -> Handled {
    validate_job(inner, &mut job)?;
    let id = inner.ledger.add(&job, now_ms()).map_err(add_failure)?;
    if let Some(saved) = &job.spec.input {
        let taken = crate::input::valid(saved)
            .then(|| logs::private_dir(&shared.paths.logs()).ok())
            .flatten()
            .map(|()| {
                let to = crate::input::of(&shared.paths.log(id));
                std::fs::rename(shared.paths.inputs().join(saved), to)
            });
        if !matches!(taken, Some(Ok(()))) {
            inner.ledger.remove(id).map_err(failed)?;
            return Err(failed("the job's saved input is not there"));
        }
    }
    emit_id(shared, inner, id, "added");
    Ok(Response::Added { id })
}

/// Queues a batch: every job is checked first, then all are added at once.
fn add_batch(
    shared: &Shared,
    inner: &mut Inner,
    name: &str,
    env: &ledger::Variables,
    jobs: Vec<NewJob>,
) -> Handled {
    if jobs.is_empty() {
        return Err(usage("a batch needs jobs"));
    }
    if name.contains(['/', ',']) || name.contains(char::is_whitespace) {
        return Err(usage(format!("{name:?} cannot name a batch")));
    }
    let (config, here) = rules()?;
    let mut tasks: HashMap<String, usize> = HashMap::new();
    let mut ready: Vec<(NewJob, Vec<usize>)> = Vec::new();
    for (at, mut job) in jobs.into_iter().enumerate() {
        if job.env.is_empty() {
            job.env = env.clone();
        }
        validate_with(inner, &mut job, &config, &here)?;
        let mut after = Vec::new();
        for word in &job.spec.after {
            match tasks.get(word) {
                Some(earlier) => after.push(*earlier),
                None => {
                    let found = resolve(&inner.ledger, std::slice::from_ref(word))?;
                    job.after.extend(found.iter().map(|(id, _)| id));
                }
            }
        }
        if let Some(task) = &job.spec.task {
            tasks.insert(task.clone(), at);
        }
        ready.push((job, after));
    }
    let (id, ids) = inner
        .ledger
        .add_batch(name, ready, now_ms())
        .map_err(add_failure)?;
    for &id in &ids {
        emit_id(shared, inner, id, "added");
    }
    Ok(Response::Batch { id, ids })
}

fn remote_environment(mut job: NewJob) -> Result<NewJob, (String, i32)> {
    if job.on.is_some() {
        return Err(usage(
            "a remote queue submission must run on the queue host",
        ));
    }
    let mut env = crate::job_environment();
    for (name, value) in std::mem::take(&mut job.env) {
        let marker = [remote::PASS.as_bytes(), name.as_slice()].concat();
        env.retain(|(key, _)| *key != name && *key != marker);
        env.push((marker, value.clone()));
        env.push((name, value));
    }
    job.env = env;
    Ok(job)
}

fn delegation_key(key: &str) -> Result<String, (String, i32)> {
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(usage("invalid delegation key"));
    }
    Ok(format!("delegation:{key}"))
}

fn delegate(shared: &Shared, inner: &mut Inner, key: &str, job: NewJob) -> Handled {
    let key = delegation_key(key)?;
    if let Some(ids) = inner.ledger.submission(&key).map_err(failed)? {
        return Ok(Response::Submitted { ids });
    }
    let mut job = remote_environment(job)?;
    job.start_at_ms = Some(ledger::HELD);
    validate_job(inner, &mut job)?;
    let group = job.group.clone();
    let ids = inner
        .ledger
        .submit(&key, &group, 1, &[job], now_ms())
        .map_err(add_failure)?;
    emit_id(shared, inner, ids[0], "added");
    Ok(Response::Submitted { ids })
}

fn control_delegation(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    key: &str,
    action: DelegationAction,
) -> Handled {
    let key = delegation_key(key)?;
    let Some(id) = inner
        .ledger
        .submission(&key)
        .map_err(failed)?
        .and_then(|ids| ids.first().copied())
    else {
        if matches!(action, DelegationAction::Cancel) {
            inner.ledger.cancel_unsubmitted(&key).map_err(failed)?;
        }
        return Ok(Response::Jobs { jobs: Vec::new() });
    };
    let Some(job) = inner.ledger.job(id).map_err(failed)? else {
        return Ok(Response::Jobs { jobs: Vec::new() });
    };
    if !job.state.finished() {
        match (action, job.state) {
            (DelegationAction::Run, State::Queued) if job.start_at_ms == Some(ledger::HELD) => {
                inner
                    .ledger
                    .set_delegation_hold(id, false)
                    .map_err(failed)?;
            }
            (DelegationAction::Run, State::Paused) => {
                handle(
                    shared,
                    inner,
                    Request::Resume {
                        refs: vec![id.to_string()],
                        group: None,
                    },
                )?;
            }
            (DelegationAction::Pause, State::Queued) => {
                inner.ledger.set_delegation_hold(id, true).map_err(failed)?;
            }
            (DelegationAction::Pause, State::Running) => {
                handle(
                    shared,
                    inner,
                    Request::Pause {
                        refs: vec![id.to_string()],
                        group: None,
                    },
                )?;
            }
            (DelegationAction::Cancel, _)
                if inner
                    .running
                    .get(&id)
                    .is_none_or(|running| running.ending.is_none()) =>
            {
                handle(
                    shared,
                    inner,
                    Request::Kill {
                        refs: vec![id.to_string()],
                        all: false,
                    },
                )?;
            }
            _ => {}
        }
    }
    handle(shared, inner, Request::Jobs { ids: vec![id] })
}

fn submit(
    shared: &Shared,
    inner: &mut Inner,
    key: String,
    slots: u32,
    mut jobs: Vec<NewJob>,
) -> Handled {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(usage("invalid submission key"));
    }
    if let Some(ids) = inner.ledger.submission(&key).map_err(failed)? {
        return Ok(Response::Submitted { ids });
    }
    let group = jobs
        .first()
        .ok_or_else(|| usage("a submission needs jobs"))?
        .group
        .clone();
    if slots == 0 || jobs.iter().any(|job| job.group != group) {
        return Err(usage("a submission needs one group and at least one slot"));
    }
    for job in &mut jobs {
        validate_job(inner, job)?;
    }
    let ids = inner
        .ledger
        .submit(&key, &group, slots, &jobs, now_ms())
        .map_err(add_failure)?;
    for &id in &ids {
        emit_id(shared, inner, id, "added");
    }
    Ok(Response::Submitted { ids })
}

/// The uid of the process at the other end of `stream`.
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let fd = stream.as_raw_fd();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: getsockopt writes at most `len` bytes into `cred`.
        unsafe {
            let mut cred: libc::ucred = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let rc = libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            );
            (rc == 0).then_some(cred.uid)
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: a plain system call on a socket this process owns.
        let rc = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
        (rc == 0).then_some(uid)
    }
}

fn serve(shared: &Arc<Shared>, mut stream: UnixStream) {
    // SAFETY: a plain system call.
    let me = unsafe { libc::geteuid() };
    if peer_uid(&stream) != Some(me) {
        let _ = proto::send(
            &mut stream,
            &Response::Error {
                message: "this daemon answers its own user only".into(),
                code: x_term::exit::REFUSED,
            },
        );
        return;
    }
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
    match request {
        Request::Events => events(shared, stream),
        // Takes as long as the services need: without the lock.
        Request::ReloadServices { refs } => {
            let response = match apps::reload(shared, &refs) {
                Ok(lines) => Response::Done { lines },
                Err((message, code)) => Response::Error { message, code },
            };
            let _ = proto::send(&mut stream, &response);
        }
        Request::Grep {
            pattern,
            refs,
            ignore_case,
        } => {
            let response = match past::grep(shared, &pattern, &refs, ignore_case) {
                Ok(response) => response,
                Err((message, code)) => Response::Error { message, code },
            };
            let _ = proto::send(&mut stream, &response);
        }
        Request::Log {
            reference,
            follow,
            lines,
        } => {
            if let Err(error) = serve_log(shared, &mut stream, reference, follow, lines) {
                let _ = proto::send(
                    &mut stream,
                    &Response::Error {
                        message: error.to_string(),
                        code: x_term::exit::IO_ERR,
                    },
                );
            }
        }
        request => {
            let response = reply(shared, request);
            let _ = proto::send(&mut stream, &response);
        }
    }
}

fn serve_log(
    shared: &Arc<Shared>,
    stream: &mut UnixStream,
    reference: String,
    follow: bool,
    lines: Option<usize>,
) -> io::Result<()> {
    let response = reply(
        shared,
        Request::Get {
            reference,
            env: false,
        },
    );
    let Response::Job {
        mut job, log: path, ..
    } = response
    else {
        return proto::send(stream, &response);
    };
    let (data, mut follower) = if follow {
        let (data, follower) = logs::read_and_follow(&path)?;
        (data, Some(follower))
    } else {
        (logs::read(&path)?, None)
    };
    let shown = lines.map_or(data.as_slice(), |n| logs::tail(&data, n));
    let send_data = |stream: &mut UnixStream, bytes: &[u8]| -> io::Result<()> {
        for chunk in bytes.chunks(16 * 1024) {
            proto::send(
                stream,
                &Response::LogData {
                    bytes: chunk.to_vec(),
                },
            )?;
        }
        Ok(())
    };
    proto::send(stream, &Response::LogStart { id: job.id, path })?;
    send_data(stream, shown)?;
    let Some(follower) = &mut follower else {
        return proto::send(stream, &Response::LogEnd { job, code: 0 });
    };
    loop {
        send_data(stream, &follower.more()?)?;
        if job.state.finished() {
            send_data(stream, &follower.more()?)?;
            let code = crate::job_exit(&job);
            return proto::send(stream, &Response::LogEnd { job, code });
        }
        if gone(stream) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
        let response = reply(shared, Request::Jobs { ids: vec![job.id] });
        let Response::Jobs { jobs } = response else {
            return proto::send(stream, &response);
        };
        let next = jobs
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no job {}", job.id)))?;
        let changed = job.state != next.state;
        *job = next;
        if changed {
            proto::send(stream, &Response::LogState { job: job.clone() })?;
        }
    }
}

/// `xq events`: a line per change, until the client goes.
fn events(shared: &Shared, mut stream: UnixStream) {
    let (tx, rx) = mpsc::channel();
    shared
        .subscribers
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(tx);
    // Subscribed: from here on nothing is missed.
    if proto::send(&mut stream, &Response::Done { lines: Vec::new() }).is_err() {
        return;
    }
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(mut line) => {
                line.push('\n');
                if stream.write_all(line.as_bytes()).is_err() {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if gone(&stream) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// Whether the other end of `stream` has closed it.
fn gone(stream: &UnixStream) -> bool {
    let mut byte = [0u8; 1];
    // SAFETY: recv reads at most one byte into `byte`, and with MSG_PEEK takes nothing.
    let n = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            byte.as_mut_ptr().cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    n == 0 || (n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: i64, after: &[i64], after_any: bool, start_at_ms: Option<i64>) -> Job {
        Job {
            id,
            group: "default".into(),
            argv: vec![b"true".to_vec()],
            cwd: b"/".to_vec(),
            start_at_ms,
            after: after.to_vec(),
            after_any,
            position: id,
            ..Job::default()
        }
    }

    #[test]
    fn what_a_queued_job_waits_for() {
        let states: Deps = [
            (1, (State::Succeeded, Some(0))),
            (2, (State::Failed, Some(2))),
            (3, (State::Running, None)),
        ]
        .into();
        let coded = |dep: i64, code: i32| {
            let mut job = job(9, &[dep], false, None);
            job.spec.after_exit = vec![(dep, code)];
            waits_for(&job, &states, 100)
        };
        assert_eq!(coded(2, 2), Wait::Ready);
        assert_eq!(coded(1, 2), Wait::Blocked(1));
        assert_eq!(coded(3, 2), Wait::After(3));
        let wait = |after: &[i64], any: bool, at: Option<i64>| {
            waits_for(&job(9, after, any, at), &states, 100)
        };
        assert_eq!(wait(&[1], false, None), Wait::Ready);
        assert_eq!(wait(&[1, 3], false, None), Wait::After(3));
        assert_eq!(wait(&[2], false, None), Wait::Blocked(2));
        assert_eq!(wait(&[2], true, None), Wait::Ready);
        assert_eq!(wait(&[7], false, None), Wait::Blocked(7));
        assert_eq!(wait(&[1], false, Some(500)), Wait::Time(500));
        assert_eq!(wait(&[], false, Some(50)), Wait::Ready);
    }

    #[test]
    fn a_client_is_known_by_its_uid_and_its_leaving_is_seen() {
        let (a, b) = UnixStream::pair().unwrap();
        // SAFETY: a plain system call.
        assert_eq!(peer_uid(&a), Some(unsafe { libc::geteuid() }));
        assert!(!gone(&a));
        drop(b);
        // A process that another test starts at this moment has a copy of `b` until its program runs.
        let deadline = Instant::now() + Duration::from_secs(20);
        while !gone(&a) {
            assert!(Instant::now() < deadline, "its leaving is not seen");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn references_name_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = Ledger::open(&dir.path().join("xq.db")).unwrap();
        let new = |group: &str, name: Option<&str>| NewJob {
            group: group.into(),
            name: name.map(Into::into),
            argv: vec![b"true".to_vec()],
            ..NewJob::default()
        };
        let a = ledger.add(&new("default", Some("enc")), 1).unwrap();
        let b = ledger.add(&new("web", None), 2).unwrap();
        let c = ledger.add(&new("web", None), 3).unwrap();
        let ids = |refs: &[&str]| {
            resolve(
                &ledger,
                &refs.iter().map(|r| r.to_string()).collect::<Vec<_>>(),
            )
            .map(|v| v.into_iter().map(|(id, _)| id).collect::<Vec<_>>())
        };
        assert_eq!(ids(&["enc"]).unwrap(), [a]);
        assert_eq!(ids(&["last"]).unwrap(), [c]);
        assert_eq!(ids(&["@web"]).unwrap(), [b, c]);
        assert_eq!(ids(&[&format!("{c}-{a}")]).unwrap(), [a, b, c]);
        assert_eq!(ids(&[&format!("{b},enc,{b}")]).unwrap(), [b, a]);
        assert!(ids(&["nope"]).is_err());
        assert!(resolve_one(&ledger, "@web").is_err());
        assert_eq!(resolve_one(&ledger, "enc").unwrap().id, a);
    }
}
