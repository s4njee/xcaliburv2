//! What the client and the daemon say to each other: one JSON request line, one JSON response line,
//! over the daemon's Unix socket. `events` is the exception: the daemon keeps writing a line per
//! change until the client goes away.
//!
//! Jobs are named by references (QA-2), which the daemon resolves: an id (`12`), a name
//! (`encode-a`), `last`, a range (`3-7`), a group (`@encode`), a batch (`%3`) or a job in one
//! (`%3/publish`).

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ledger::{Attempt, Batch, Cost, Group, Job, NewJob, Past, State, Variables};
use crate::spec::Needs;
use crate::timers::Timer;

/// Goes up when a request or a field of one is added. The protocol only grows: nothing is taken
/// away or changes its meaning, each new field has a default, and unknown ones are ignored.
/// 1 (phases 1 and 2) had no `Hello`.
pub const PROTOCOL: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Which protocol the daemon speaks.
    Hello,
    Ping,
    Add {
        job: Box<NewJob>,
    },
    /// The hosts and how they are; asks those that were not asked for a while.
    Hosts,
    /// No new jobs for a host, or jobs again.
    DrainHost {
        name: String,
        drain: bool,
    },
    /// Submit with the daemon's own environment and explicit client overrides.
    AddRemote {
        job: Box<NewJob>,
    },
    /// Submit one held attempt. Repeating the key returns the same job.
    Delegate {
        key: String,
        job: Box<NewJob>,
    },
    /// Change a delegated attempt. Cancelling a missing key prevents later submission.
    Delegation {
        key: String,
        action: DelegationAction,
    },
    /// Atomically submit a group's jobs and remember the result for retries with the same key.
    Submit {
        key: String,
        slots: u32,
        jobs: Vec<NewJob>,
    },
    /// The live jobs and those that ended since `since_ms`, with the rest counted by state; with
    /// `all`, every job.
    List {
        since_ms: Option<i64>,
        all: bool,
        /// Select only these jobs, keeping the group information.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ids: Option<Vec<i64>>,
    },
    /// One job, in detail; with `env`, its saved environment.
    Get {
        reference: String,
        env: bool,
    },
    /// Jobs by id, for `xq wait`.
    Jobs {
        ids: Vec<i64>,
    },
    /// References to ids.
    Resolve {
        refs: Vec<String>,
        /// For `--after`: a group means its jobs that have not finished.
        #[serde(default)]
        unfinished: bool,
    },
    /// Queues jobs as one batch, all or none. `spec.after` names earlier ones by `spec.task`, or
    /// jobs in the queue.
    AddBatch {
        name: String,
        /// The environment of the jobs that come without one.
        #[serde(default)]
        env: Variables,
        jobs: Vec<NewJob>,
    },
    AddTimer {
        timer: Box<Timer>,
    },
    Timers,
    Timer {
        names: Vec<String>,
        action: TimerAction,
    },
    /// Changes a job that has not started.
    Edit {
        id: i64,
        edited: Box<Edited>,
    },
    /// Jobs that left the queue.
    History {
        id: Option<i64>,
        pattern: Option<String>,
        folder: Option<String>,
        states: Vec<String>,
        since_ms: Option<i64>,
        limit: usize,
    },
    /// Looks through kept output; without `refs` all of it, and the history's.
    Grep {
        pattern: String,
        refs: Vec<String>,
        ignore_case: bool,
    },
    /// CPU and memory of what runs here, over the last minutes.
    Samples,
    /// Jobs at once in all groups together; 0 for no limit.
    MaxTotal {
        max: u32,
    },
    /// No refs: stop starting jobs in `group`, or in every group. Refs: SIGSTOP those jobs.
    Pause {
        refs: Vec<String>,
        group: Option<String>,
    },
    Resume {
        refs: Vec<String>,
        group: Option<String>,
    },
    Kill {
        refs: Vec<String>,
        all: bool,
    },
    Restart {
        refs: Vec<String>,
        /// Only those that did not succeed.
        #[serde(default)]
        failed: bool,
    },
    Remove {
        refs: Vec<String>,
    },
    /// Removes succeeded jobs, or with `all` every finished one.
    Clean {
        all: bool,
    },
    Parallel {
        group: String,
        slots: u32,
    },
    /// Defines a service, one job for each instance, and starts it. One that exists already is
    /// changed and restarted if anything about it differs.
    Start {
        jobs: Vec<NewJob>,
    },
    /// Starts stopped services again.
    StartAgain {
        refs: Vec<String>,
    },
    /// Stops services, or with `all` every one. They stay defined.
    Stop {
        refs: Vec<String>,
        all: bool,
    },
    Services,
    /// Restarts services one instance after another, each once the one before is ready; or sends
    /// their reload signal.
    ReloadServices {
        refs: Vec<String>,
    },
    Signal {
        refs: Vec<String>,
        signal: String,
    },
    /// The environment a job would start with now; first, variables to change in its saved one.
    Env {
        reference: String,
        set: Vec<(Vec<u8>, Vec<u8>)>,
    },
    /// Makes what a project file declares so (QD-3): entries in an order where each comes after
    /// what it starts after. An entry is a service's instances, or one job.
    Up {
        project: String,
        entries: Vec<Vec<NewJob>>,
    },
    /// Stops a project file's services.
    Down {
        project: String,
    },
    /// Reads xq.toml and hosts.toml again, and says what is wrong with them.
    Reload,
    /// What the attempts that ended since `since_ms` cost.
    Costs {
        since_ms: i64,
    },
    RemoveGroup {
        group: String,
    },
    /// Next to start: the highest priority in the queue, ahead of the rest of it.
    First {
        reference: String,
    },
    /// Just before or after another queued job (taking its priority).
    Move {
        reference: String,
        before: Option<String>,
        after: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
    },
    /// Sets the priority, or with `relative` adds to it.
    Priority {
        reference: String,
        value: i64,
        relative: bool,
    },
    /// Every change from now on, a line each ([`job_event`]).
    Events,
    Log {
        reference: String,
        follow: bool,
        lines: Option<usize>,
    },
    Shutdown {
        force: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerAction {
    Remove,
    Pause,
    Resume,
    /// A run now, beside its times.
    Run,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationAction {
    Run,
    Pause,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Response {
    Hosts {
        hosts: Vec<HostLoad>,
    },
    Hello {
        protocol: u32,
        version: String,
    },
    Pong {
        pid: u32,
        version: String,
    },
    Added {
        id: i64,
    },
    Submitted {
        ids: Vec<i64>,
    },
    Queue {
        jobs: Vec<Job>,
        groups: Vec<Group>,
        /// Groups with queued, running or paused jobs, including jobs left out of `jobs`.
        /// Absent when talking to a daemon that predates this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live_groups: Option<Vec<String>>,
        hosts: Vec<HostLoad>,
        logs: PathBuf,
        /// Jobs left out (ended before `since_ms`), by state.
        #[serde(default)]
        folded: BTreeMap<String, u64>,
        /// How many service instances there are of each status (`online`, `stopped`, …).
        #[serde(default)]
        services: BTreeMap<String, u64>,
        #[serde(default)]
        batches: Vec<Batch>,
        /// Jobs at once in all groups together; 0 for no limit.
        #[serde(default)]
        max_total: u32,
    },
    Batch {
        id: i64,
        ids: Vec<i64>,
    },
    Timers {
        timers: Vec<Timer>,
    },
    History {
        entries: Vec<Past>,
    },
    Found {
        found: Vec<Found>,
        /// There are more than these.
        more: bool,
    },
    Samples {
        samples: Vec<(i64, Vec<Sample>)>,
    },
    Services {
        services: Vec<ServiceView>,
    },
    Env {
        env: Vec<(Vec<u8>, Vec<u8>)>,
    },
    Job {
        job: Box<Job>,
        log: PathBuf,
        #[serde(default)]
        log_bytes: Option<u64>,
        attempts: Vec<Attempt>,
        /// Its dependencies and where they are (`None`: removed).
        deps: Vec<(i64, Option<State>)>,
    },
    Jobs {
        jobs: Vec<Job>,
    },
    Ids {
        ids: Vec<i64>,
    },
    Costs {
        costs: Vec<Cost>,
    },
    LogStart {
        id: i64,
        path: PathBuf,
    },
    LogData {
        bytes: Vec<u8>,
    },
    LogState {
        job: Box<Job>,
    },
    LogEnd {
        job: Box<Job>,
        code: i32,
    },
    /// Done; what happened, in a line each.
    Done {
        lines: Vec<String>,
    },
    Error {
        message: String,
        code: i32,
    },
}

/// One instance of a service, for `xq ps`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceView {
    pub job: Job,
    /// `online`, `starting`, `restarting`, `waiting`, `watching`, `paused`, `exited`, `stopped` or
    /// `errored`.
    pub status: String,
    /// CPU use over the last seconds, in percent of one CPU.
    pub cpu: Option<f64>,
    pub mem: Option<u64>,
    pub log: PathBuf,
}

/// What `xq edit` can change.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Edited {
    pub shell: bool,
    pub command: Vec<Vec<u8>>,
    pub folder: Vec<u8>,
    pub group: String,
    pub label: Option<String>,
    pub priority: i64,
}

/// A line of a job's output that matched.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Found {
    pub job: i64,
    /// Counted from the start of what is kept.
    pub line: u64,
    pub text: String,
}

/// What a job had used by a time.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Sample {
    pub ms: i64,
    pub cpu_ms: u64,
    pub mem: u64,
}

/// A host from hosts.toml that xq may use, and how busy xq keeps it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostLoad {
    pub name: String,
    pub running: u32,
    pub slots: u32,
    /// It is this machine.
    #[serde(default)]
    pub here: bool,
    /// It gets no new jobs.
    #[serde(default)]
    pub drained: bool,
    /// What its jobs have reserved.
    #[serde(default)]
    pub taken: Needs,
    /// Whether it answers, once it was asked.
    #[serde(default)]
    pub up: Option<bool>,
    #[serde(default)]
    pub asking: bool,
    /// Its load for each CPU, and its hottest sensor in degrees Celsius.
    #[serde(default)]
    pub load: Option<f64>,
    #[serde(default)]
    pub temp: Option<f64>,
}

/// A job's change, as `xq events --json` prints it and webhooks receive it.
pub fn job_event(job: &Job, event: &str) -> serde_json::Value {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    serde_json::json!({
        "event": event,
        "ts": x_term::event::timestamp(ms),
        "id": job.id,
        "name": job.name,
        "state": job.state,
        "group": job.group,
        "command": job.command_line(),
        "cwd": String::from_utf8_lossy(&job.cwd),
        "attempt": job.attempts,
        "exit_code": job.exit_code,
        "signal": job.signal,
        "reason": job.reason,
        "started_ms": job.started_ms,
        "finished_ms": job.finished_ms,
        "host": job.host,
        "percent": job.progress.as_ref().map(|p| p.percent),
        "eta_ms": job.progress.as_ref().and_then(|p| p.eta_ms),
    })
}

pub fn send(stream: &mut impl Write, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

pub fn receive<T: for<'de> Deserialize<'de>>(stream: &mut impl Read) -> std::io::Result<T> {
    receive_line(&mut BufReader::new(stream))
}

pub(crate) fn receive_line<T: for<'de> Deserialize<'de>>(
    stream: &mut impl BufRead,
) -> std::io::Result<T> {
    let mut line = String::new();
    stream.read_line(&mut line)?;
    if line.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the daemon closed the connection",
        ));
    }
    serde_json::from_str(&line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What clients of protocol 1 send. These lines never change.
    #[test]
    fn requests_of_older_clients_are_understood() {
        for line in [
            r#"{"op":"list","since_ms":null,"all":true,"ids":null}"#,
            r#"{"op":"resolve","refs":["last"]}"#,
            r#"{"op":"restart","refs":["3"]}"#,
            r#"{"op":"clean","all":false}"#,
            r#"{"op":"shutdown","force":false,"from_the_future":[1]}"#,
        ] {
            let read = serde_json::from_str::<Request>(line);
            assert!(read.is_ok(), "{line}: {read:?}");
        }
        let line = concat!(
            r#"{"op":"add","job":{"group":"default","name":null,"label":null,"shell":false,"#,
            r#""argv":[[101,99,104,111],[104,105]],"cwd":[47],"env":[[[72,79,77,69],[47]]],"#,
            r#""start_at_ms":null,"after":[],"after_any":false,"retry_interrupted":false,"on":null,"#,
            r#""priority":0,"immediate":false,"timeout_ms":null,"#,
            r#""retry":{"retries":0,"delay_ms":0,"backoff":false,"on":null},"#,
            r#""hooks":{"on_failure":"true"},"notify":false,"spec":{"limits":{"nice":5}}}}"#
        );
        let read = serde_json::from_str::<Request>(line);
        assert!(read.is_ok(), "{read:?}");
    }
}
