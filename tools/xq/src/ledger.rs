//! The queue's ledger: one SQLite database kept by xdis-ledger's rules (WAL, `synchronous=FULL`,
//! migrations in `user_version`). Only the daemon writes it; every change is one statement or one
//! transaction, so a crash leaves it consistent.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::progress::Progress;
use crate::proto::Edited;
use crate::spec::{Grant, Spec, Usage};
use crate::timers::Timer;

/// Never edit a released migration: append one.
const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8];

const V1: &str = r#"
CREATE TABLE groups (
    name   TEXT PRIMARY KEY,
    slots  INTEGER NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO groups (name, slots) VALUES ('default', 1);
CREATE TABLE jobs (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    grp               TEXT NOT NULL,
    label             TEXT,
    shell             INTEGER NOT NULL,
    argv              BLOB NOT NULL,
    cwd               BLOB NOT NULL,
    env               BLOB NOT NULL,
    state             TEXT NOT NULL,
    added_ms          INTEGER NOT NULL,
    start_at_ms       INTEGER,
    started_ms        INTEGER,
    finished_ms       INTEGER,
    exit_code         INTEGER,
    signal            INTEGER,
    after             TEXT NOT NULL,
    after_any         INTEGER NOT NULL,
    retry_interrupted INTEGER NOT NULL,
    on_host           TEXT,
    host              TEXT,
    pid               INTEGER,
    pid_start         INTEGER,
    attempts          INTEGER NOT NULL DEFAULT 0
) STRICT;
"#;

/// Phase 1 (tools/xq/plan.md): names, priority and order, timeouts, retries, hooks, notifications,
/// each attempt's end, and indexes so that the scheduler reads only the live jobs.
const V2: &str = r#"
ALTER TABLE jobs ADD COLUMN name TEXT;
ALTER TABLE jobs ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
UPDATE jobs SET position = id;
ALTER TABLE jobs ADD COLUMN immediate INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN timeout_ms INTEGER;
ALTER TABLE jobs ADD COLUMN retries INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN retry_delay_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN backoff INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN retry_on TEXT;
ALTER TABLE jobs ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN hooks TEXT NOT NULL DEFAULT '{}';
ALTER TABLE jobs ADD COLUMN notify INTEGER NOT NULL DEFAULT 0;
CREATE INDEX jobs_state ON jobs (state);
CREATE INDEX jobs_finished ON jobs (finished_ms);
CREATE INDEX jobs_group ON jobs (grp);
CREATE UNIQUE INDEX jobs_live_name ON jobs (name)
    WHERE name IS NOT NULL AND state IN ('queued', 'running', 'paused');
CREATE TABLE attempts (
    job         INTEGER NOT NULL REFERENCES jobs (id) ON DELETE CASCADE,
    n           INTEGER NOT NULL,
    started_ms  INTEGER NOT NULL,
    finished_ms INTEGER NOT NULL,
    state       TEXT NOT NULL,
    exit_code   INTEGER,
    signal      INTEGER,
    host        TEXT,
    PRIMARY KEY (job, n)
) STRICT;
"#;

const V3: &str = r#"
CREATE TABLE submissions (
    key TEXT PRIMARY KEY,
    ids TEXT NOT NULL
) STRICT;
"#;

const V4: &str = r#"
CREATE TABLE delegated_attempts (
    job INTEGER PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    attempt INTEGER NOT NULL,
    peer TEXT NOT NULL,
    key TEXT NOT NULL
) STRICT;
"#;

/// Phase 2: what a job may use and needs, what it was given, what it cost, and why it ended.
const V5: &str = r#"
ALTER TABLE jobs ADD COLUMN spec TEXT NOT NULL DEFAULT '{}';
ALTER TABLE jobs ADD COLUMN granted TEXT;
ALTER TABLE jobs ADD COLUMN usage TEXT;
ALTER TABLE jobs ADD COLUMN reason TEXT;
ALTER TABLE attempts ADD COLUMN usage TEXT;
ALTER TABLE attempts ADD COLUMN reason TEXT;
"#;

/// Phase 3: services are jobs too, but not in the queue's lists. The column is the service's name.
const V6: &str = r#"
ALTER TABLE jobs ADD COLUMN service TEXT;
CREATE INDEX jobs_service ON jobs (service) WHERE service IS NOT NULL;
"#;

/// Phase 4: recurring jobs, batches, and settings that `xq` changes.
const V7: &str = r#"
CREATE TABLE timers (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    name     TEXT NOT NULL UNIQUE,
    rule     TEXT NOT NULL,
    job      TEXT NOT NULL,
    next_ms  INTEGER,
    paused   INTEGER NOT NULL DEFAULT 0,
    last_ms  INTEGER,
    last_job INTEGER
) STRICT;
CREATE TABLE batches (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    name     TEXT NOT NULL,
    added_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE settings (
    name  TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
ALTER TABLE jobs ADD COLUMN batch INTEGER;
CREATE INDEX jobs_batch ON jobs (batch) WHERE batch IS NOT NULL;
"#;

/// Phase 5: what is kept of jobs that left the queue. `job` has no environment.
const V8: &str = r#"
CREATE TABLE history (
    id       INTEGER PRIMARY KEY,
    command  TEXT NOT NULL,
    name     TEXT NOT NULL,
    cwd      TEXT NOT NULL,
    state    TEXT NOT NULL,
    ended_ms INTEGER NOT NULL,
    job      TEXT NOT NULL,
    tail     BLOB NOT NULL
) STRICT;
CREATE INDEX history_ended ON history (ended_ms);
"#;

/// The attempts kept for a service, which may restart for years.
const SERVICE_ATTEMPTS: i64 = 100;

/// A delegated job is added held so the scheduler can safely cancel or release it.
pub(crate) const HELD: i64 = i64::MAX;

#[derive(Debug, Clone)]
pub(crate) struct Delegation {
    pub peer: String,
    pub key: String,
}

/// Where a job is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for a slot, its time (`--at`, a retry's delay) or its dependencies (`--after`).
    #[default]
    Queued,
    Running,
    /// Stopped with SIGSTOP (`xq pause ID`).
    Paused,
    Succeeded,
    /// Exited with a code other than 0, or a signal it was not sent by xq.
    Failed,
    /// Stopped after its `--timeout`.
    TimedOut,
    /// Stopped by `xq kill`.
    Killed,
    /// A dependency did not succeed, and the job did not say `--after-any`.
    Blocked,
    /// Running when the daemon stopped (a crash, a reboot), and not set to `--retry-interrupted`.
    Interrupted,
}

impl State {
    pub const ALL: [State; 9] = [
        State::Queued,
        State::Running,
        State::Paused,
        State::Succeeded,
        State::Failed,
        State::TimedOut,
        State::Killed,
        State::Blocked,
        State::Interrupted,
    ];

    pub fn name(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Running => "running",
            State::Paused => "paused",
            State::Succeeded => "succeeded",
            State::Failed => "failed",
            State::TimedOut => "timed_out",
            State::Killed => "killed",
            State::Blocked => "blocked",
            State::Interrupted => "interrupted",
        }
    }

    pub fn parse(text: &str) -> Option<State> {
        State::ALL.into_iter().find(|s| s.name() == text)
    }

    /// Whether it has ended: it will not run again unless restarted.
    pub fn finished(self) -> bool {
        !matches!(self, State::Queued | State::Running | State::Paused)
    }

    /// Whether it has a process.
    pub fn active(self) -> bool {
        matches!(self, State::Running | State::Paused)
    }

    /// Whether it ended badly (for `on-failure` hooks and notifications).
    pub fn bad(self) -> bool {
        matches!(
            self,
            State::Failed | State::TimedOut | State::Blocked | State::Interrupted
        )
    }
}

/// Shell lines run when a job ends (QE-3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hooks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_success: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_finish: Option<String>,
}

/// How a job is retried (QB-3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retry {
    /// Attempts after the first.
    pub retries: u32,
    pub delay_ms: i64,
    /// Double the delay after each failure, up to an hour.
    pub backoff: bool,
    /// Which ends retry: exit codes, `signal`, `timeout`. `None`: every failure and timeout.
    pub on: Option<String>,
}

impl Retry {
    /// Whether an attempt that ended so is retried (the count aside).
    pub fn applies(&self, state: State, code: Option<i32>, signal: Option<i32>) -> bool {
        if !matches!(state, State::Failed | State::TimedOut) {
            return false;
        }
        let Some(on) = &self.on else { return true };
        on.split(',').map(str::trim).any(|word| match word {
            "timeout" => state == State::TimedOut,
            "signal" => state == State::Failed && signal.is_some(),
            n => state == State::Failed && code.is_some() && n.parse::<i32>().ok() == code,
        })
    }

    /// The wait before the attempt after failure number `failures` (from 1).
    pub fn delay(&self, failures: u32) -> i64 {
        if !self.backoff {
            return self.delay_ms;
        }
        let factor = 1i64 << failures.saturating_sub(1).min(20);
        self.delay_ms
            .max(1000)
            .saturating_mul(factor)
            .min(3_600_000)
    }
}

/// Environment variables: names and values.
pub type Variables = Vec<(Vec<u8>, Vec<u8>)>;

/// A job as `xq add` asks for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewJob {
    pub group: String,
    #[serde(default)]
    pub name: Option<String>,
    pub label: Option<String>,
    /// `argv` is one command line for `sh -c`.
    pub shell: bool,
    pub argv: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    pub env: Vec<(Vec<u8>, Vec<u8>)>,
    pub start_at_ms: Option<i64>,
    pub after: Vec<i64>,
    pub after_any: bool,
    pub retry_interrupted: bool,
    /// `--on`: a host's name from hosts.toml, or `any`.
    pub on: Option<String>,
    #[serde(default)]
    pub priority: i64,
    /// `--now`: past its group's slots and pause.
    #[serde(default)]
    pub immediate: bool,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub retry: Retry,
    #[serde(default)]
    pub hooks: Hooks,
    #[serde(default)]
    pub notify: bool,
    #[serde(default)]
    pub spec: Spec,
}

/// Why a queued job has not started (computed by the daemon, never stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum Why {
    /// A dependency that has not finished.
    After {
        id: i64,
    },
    /// Its `--at` time.
    At {
        ms: i64,
    },
    /// A retry's delay.
    Retry {
        failure: u32,
        of: u32,
        ms: i64,
    },
    GroupPaused,
    GroupFull {
        running: u32,
        slots: u32,
    },
    /// Every host it may use is full.
    HostsFull,
    /// Every host it may use gets no new jobs (`xq hosts drain`).
    HostsDrained,
    /// The hosts it may use are asked how they are.
    HostsAsked,
    /// As many jobs run as may in all (`xq --max-total`).
    Total {
        running: u32,
        max: u32,
    },
    /// Its time window opens then.
    Window {
        ms: i64,
    },
    /// Something about the machine, and how that is now.
    When {
        condition: String,
        detail: String,
    },
    /// A watched file (`xq --watch`).
    Change,
    /// Cores, memory or GPUs that other jobs have: what it lacks, in words.
    Resources {
        lacks: String,
    },
    /// The machine struggles (`[pressure]` in xq.toml).
    Pressure {
        detail: String,
    },
    /// Jobs ahead of it in its group.
    Behind {
        ahead: u32,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub group: String,
    pub name: Option<String>,
    pub label: Option<String>,
    pub shell: bool,
    pub argv: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    /// Left out of what the daemon sends to clients, unless asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(Vec<u8>, Vec<u8>)>,
    pub state: State,
    pub added_ms: i64,
    pub start_at_ms: Option<i64>,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub after: Vec<i64>,
    pub after_any: bool,
    pub retry_interrupted: bool,
    pub on: Option<String>,
    /// Where it runs or ran: a host's name, or `None` for this machine.
    pub host: Option<String>,
    pub pid: Option<i64>,
    pub pid_start: Option<i64>,
    pub attempts: i64,
    pub priority: i64,
    /// Order within its priority: lower starts first.
    pub position: i64,
    pub immediate: bool,
    pub timeout_ms: Option<i64>,
    pub retry: Retry,
    /// Failed attempts that were retried.
    pub failures: u32,
    pub hooks: Hooks,
    pub notify: bool,
    #[serde(default)]
    pub spec: Spec,
    /// What it has of the machine while it runs, and had when it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<Grant>,
    /// What its last attempt used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// Why it ended, when its state does not say: `out of memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
    /// While it runs, if it can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
}

/// A job that left the queue, and the end of its output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Past {
    pub job: Job,
    pub tail: Vec<u8>,
}

/// Which jobs of the history to look for.
#[derive(Debug, Clone, Default)]
pub struct PastQuery {
    pub id: Option<i64>,
    pub pattern: Option<String>,
    pub folder: Option<String>,
    pub states: Vec<String>,
    pub since_ms: Option<i64>,
    pub limit: usize,
}

impl Job {
    /// The command as one line, for the queue's table.
    pub fn command_line(&self) -> String {
        if self.shell {
            return self
                .argv
                .first()
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .unwrap_or_default();
        }
        self.argv
            .iter()
            .map(|word| {
                let text = String::from_utf8_lossy(word);
                if !text.is_empty()
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b))
                {
                    text.into_owned()
                } else {
                    format!("'{}'", text.replace('\'', r"'\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// How a job is named in messages: `4`, or `4 (encode-a)`.
    pub fn title(&self) -> String {
        match &self.name {
            Some(name) => format!("{} ({name})", self.id),
            None => self.id.to_string(),
        }
    }

    /// The order queued jobs start in: higher priority first, then lower position.
    pub fn start_key(&self) -> (std::cmp::Reverse<i64>, i64, i64) {
        (std::cmp::Reverse(self.priority), self.position, self.id)
    }
}

/// One attempt's end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub n: i64,
    pub started_ms: i64,
    pub finished_ms: i64,
    pub state: State,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// How an attempt ended.
#[derive(Debug, Clone, Default)]
pub struct End {
    pub state: State,
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub usage: Option<Usage>,
    pub reason: Option<String>,
}

impl End {
    pub fn new(state: State) -> End {
        End {
            state,
            ..End::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub slots: u32,
    pub paused: bool,
}

/// Jobs added together (`xq run`, `xq --each`), and how many are where.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Batch {
    pub id: i64,
    pub name: String,
    pub added_ms: i64,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub counts: BTreeMap<String, u64>,
}

pub type Result<T> = std::result::Result<T, String>;

fn sql(e: rusqlite::Error) -> String {
    format!("ledger: {e}")
}

/// One attempt's part of `xq stats`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cost {
    pub group: String,
    pub command: String,
    pub started_ms: i64,
    pub finished_ms: i64,
    pub usage: Option<Usage>,
}

/// Words, each followed by a NUL: how argv and the environment are stored (bytes, never text).
fn join(words: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for word in words {
        out.extend_from_slice(word);
        out.push(0);
    }
    out
}

fn split(blob: &[u8]) -> Vec<Vec<u8>> {
    let mut words: Vec<Vec<u8>> = blob.split(|&b| b == 0).map(<[u8]>::to_vec).collect();
    words.pop();
    words
}

fn env_split(blob: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    split(blob)
        .into_iter()
        .filter_map(|pair| {
            let at = pair.iter().position(|&b| b == b'=')?;
            Some((pair[..at].to_vec(), pair[at + 1..].to_vec()))
        })
        .collect()
}

fn env_join(env: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let pairs: Vec<Vec<u8>> = env
        .iter()
        .map(|(k, v)| [k.as_slice(), b"=", v.as_slice()].concat())
        .collect();
    join(&pairs)
}

fn from_json<T: for<'de> Deserialize<'de>>(text: Option<String>) -> Option<T> {
    serde_json::from_str(&text?).ok()
}

fn to_json(value: Option<&impl Serialize>) -> Option<String> {
    serde_json::to_string(value?).ok()
}

fn ids_text(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

fn ids_parse(text: &str) -> Vec<i64> {
    text.split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

const COLUMNS: &str = "id, grp, label, shell, argv, cwd, env, state, added_ms, start_at_ms, \
                       started_ms, finished_ms, exit_code, signal, after, after_any, \
                       retry_interrupted, on_host, host, pid, pid_start, attempts, name, priority, \
                       position, immediate, timeout_ms, retries, retry_delay_ms, backoff, \
                       retry_on, failures, hooks, notify, spec, granted, usage, \
                       reason";

const LIVE: &str = "state IN ('queued', 'running', 'paused')";

fn job_from(row: &Row<'_>) -> rusqlite::Result<Job> {
    let state: String = row.get(7)?;
    let hooks: String = row.get(32)?;
    Ok(Job {
        id: row.get(0)?,
        group: row.get(1)?,
        label: row.get(2)?,
        shell: row.get(3)?,
        argv: split(&row.get::<_, Vec<u8>>(4)?),
        cwd: row.get(5)?,
        env: env_split(&row.get::<_, Vec<u8>>(6)?),
        state: State::parse(&state).unwrap_or(State::Failed),
        added_ms: row.get(8)?,
        start_at_ms: row.get(9)?,
        started_ms: row.get(10)?,
        finished_ms: row.get(11)?,
        exit_code: row.get(12)?,
        signal: row.get(13)?,
        after: ids_parse(&row.get::<_, String>(14)?),
        after_any: row.get(15)?,
        retry_interrupted: row.get(16)?,
        on: row.get(17)?,
        host: row.get(18)?,
        pid: row.get(19)?,
        pid_start: row.get(20)?,
        attempts: row.get(21)?,
        name: row.get(22)?,
        priority: row.get(23)?,
        position: row.get(24)?,
        immediate: row.get(25)?,
        timeout_ms: row.get(26)?,
        retry: Retry {
            retries: row.get::<_, i64>(27)?.max(0) as u32,
            delay_ms: row.get(28)?,
            backoff: row.get(29)?,
            on: row.get(30)?,
        },
        failures: row.get::<_, i64>(31)?.max(0) as u32,
        hooks: serde_json::from_str(&hooks).unwrap_or_default(),
        notify: row.get(33)?,
        spec: serde_json::from_str(&row.get::<_, String>(34)?).unwrap_or_default(),
        granted: from_json(row.get(35)?),
        usage: from_json(row.get(36)?),
        reason: row.get(37)?,
        why: None,
        progress: None,
    })
}

/// Whether `name` can name a job: not a number, a range, `last`, `@group` or an option.
pub fn valid_name(name: &str) -> std::result::Result<(), String> {
    let bad = name.is_empty()
        || name == "last"
        || name.starts_with(['@', '-', '%'])
        || name.contains(|c: char| c.is_whitespace() || c == ',')
        || name.bytes().all(|b| b.is_ascii_digit() || b == b'-');
    if bad {
        Err(format!(
            "{name:?} cannot name a job: not only digits, not `last`, no leading @, % or -, no spaces or commas"
        ))
    } else {
        Ok(())
    }
}

pub struct Ledger {
    conn: Connection,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Ledger> {
        let conn = xdis_ledger::open_database(path, MIGRATIONS)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Ledger { conn })
    }

    pub fn add(&mut self, job: &NewJob, now_ms: i64) -> Result<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::ensure_group(&tx, &job.group, 1)?;
        let id = Self::insert_job(&tx, job, now_ms)?;
        tx.commit().map_err(sql)?;
        Ok(id)
    }

    pub fn submission(&self, key: &str) -> Result<Option<Vec<i64>>> {
        let ids: Option<String> = self
            .conn
            .query_row("SELECT ids FROM submissions WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql)?;
        ids.map(|ids| serde_json::from_str(&ids).map_err(|error| error.to_string()))
            .transpose()
    }

    pub(crate) fn cancel_unsubmitted(&mut self, key: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO submissions (key, ids) VALUES (?1, '[]')",
                [key],
            )
            .map(drop)
            .map_err(sql)
    }

    pub(crate) fn set_delegation_hold(&mut self, id: i64, held: bool) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET start_at_ms = ?2 WHERE id = ?1 AND state = 'queued'",
                params![id, held.then_some(HELD)],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn submit(
        &mut self,
        key: &str,
        group: &str,
        slots: u32,
        jobs: &[NewJob],
        now_ms: i64,
    ) -> Result<Vec<i64>> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::ensure_group(&tx, group, slots)?;
        let ids = jobs
            .iter()
            .map(|job| Self::insert_job(&tx, job, now_ms))
            .collect::<Result<Vec<_>>>()?;
        tx.execute(
            "INSERT INTO submissions (key, ids) VALUES (?1, ?2)",
            params![
                key,
                serde_json::to_string(&ids).map_err(|error| error.to_string())?
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(ids)
    }

    fn ensure_group(conn: &Connection, group: &str, slots: u32) -> Result<()> {
        // A new group is paused when every group is paused.
        conn.execute(
            "INSERT OR IGNORE INTO groups (name, slots, paused) \
             VALUES (?1, ?2, (SELECT coalesce(min(paused), 0) FROM groups))",
            params![group, slots],
        )
        .map_err(sql)?;
        Ok(())
    }

    fn insert_job(tx: &Connection, job: &NewJob, now_ms: i64) -> Result<i64> {
        let position: i64 = tx
            .query_row("SELECT coalesce(max(position), 0) + 1 FROM jobs", [], |r| {
                r.get(0)
            })
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO jobs (grp, label, shell, argv, cwd, env, state, added_ms, start_at_ms, \
             after, after_any, retry_interrupted, on_host, name, priority, position, immediate, \
             timeout_ms, retries, retry_delay_ms, backoff, retry_on, hooks, notify, spec, service, batch) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, \
             ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
            params![
                job.group,
                job.label,
                job.shell,
                join(&job.argv),
                job.cwd,
                env_join(&job.env),
                now_ms,
                job.start_at_ms,
                ids_text(&job.after),
                job.after_any,
                job.retry_interrupted,
                job.on,
                job.name,
                job.priority,
                position,
                job.immediate,
                job.timeout_ms,
                job.retry.retries,
                job.retry.delay_ms,
                job.retry.backoff,
                job.retry.on,
                serde_json::to_string(&job.hooks).unwrap_or_else(|_| "{}".into()),
                job.notify,
                serde_json::to_string(&job.spec).unwrap_or_else(|_| "{}".into()),
                job.spec.service.as_ref().map(|s| &s.app),
                job.spec.batch,
            ],
        )
        .map_err(sql)?;
        Ok(tx.last_insert_rowid())
    }

    fn select(&self, clause: &str, args: impl rusqlite::Params) -> Result<Vec<Job>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("SELECT {COLUMNS} FROM jobs {clause}"))
            .map_err(sql)?;
        let rows = stmt.query_map(args, job_from).map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    /// Every job but services, oldest first.
    pub fn jobs(&self) -> Result<Vec<Job>> {
        self.select("WHERE service IS NULL ORDER BY id", [])
    }

    /// Every service's instances.
    pub fn services(&self) -> Result<Vec<Job>> {
        self.select("WHERE service IS NOT NULL ORDER BY service, id", [])
    }

    /// The instances of the service called `app`, in their order.
    pub fn service(&self, app: &str) -> Result<Vec<Job>> {
        self.select("WHERE service = ?1 AND service != '' ORDER BY id", [app])
    }

    /// Changes what job `id` runs, and how, from its next start.
    pub fn redefine(&mut self, id: i64, job: &NewJob) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::ensure_group(&tx, &job.group, 1)?;
        tx.execute(
            "UPDATE jobs SET grp = ?2, label = ?3, shell = ?4, argv = ?5, cwd = ?6, env = ?7, \
             after = ?8, after_any = ?9, on_host = ?10, name = ?11, priority = ?12, \
             immediate = ?13, timeout_ms = ?14, hooks = ?15, notify = ?16, spec = ?17, \
             service = ?18 WHERE id = ?1",
            params![
                id,
                job.group,
                job.label,
                job.shell,
                join(&job.argv),
                job.cwd,
                env_join(&job.env),
                ids_text(&job.after),
                job.after_any,
                job.on,
                job.name,
                job.priority,
                job.immediate,
                job.timeout_ms,
                serde_json::to_string(&job.hooks).unwrap_or_else(|_| "{}".into()),
                job.notify,
                serde_json::to_string(&job.spec).unwrap_or_else(|_| "{}".into()),
                job.spec.service.as_ref().map(|s| &s.app),
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Adds jobs as one batch, all or none. Each comes with the places in the batch of those it
    /// starts after.
    pub fn add_batch(
        &mut self,
        name: &str,
        jobs: Vec<(NewJob, Vec<usize>)>,
        now_ms: i64,
    ) -> Result<(i64, Vec<i64>)> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO batches (name, added_ms) VALUES (?1, ?2)",
            params![name, now_ms],
        )
        .map_err(sql)?;
        let batch = tx.last_insert_rowid();
        let mut ids: Vec<i64> = Vec::new();
        for (mut job, after) in jobs {
            Self::ensure_group(&tx, &job.group, 1)?;
            for at in after {
                job.after.push(*ids.get(at).ok_or("a batch out of order")?);
            }
            job.spec.batch = Some(batch);
            ids.push(Self::insert_job(&tx, &job, now_ms)?);
        }
        tx.commit().map_err(sql)?;
        Ok((batch, ids))
    }

    /// The batch `%3` or `%name` (the newest of that name) means.
    pub fn batch(&self, reference: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM batches WHERE id = ?1 OR name = ?2 \
                 ORDER BY id = ?1 DESC, id DESC LIMIT 1",
                params![reference.parse::<i64>().unwrap_or(-1), reference],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)
    }

    pub fn batch_jobs(&self, batch: i64) -> Result<Vec<Job>> {
        self.select("WHERE batch = ?1 ORDER BY id", [batch])
    }

    /// The batches with jobs that have not ended, or ended (or were added) since `since_ms`.
    pub fn batches(&self, since_ms: i64) -> Result<Vec<Batch>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!(
                "SELECT b.id, b.name, b.added_ms, j.state, count(*), min(j.started_ms), \
                 max(j.finished_ms) FROM batches b JOIN jobs j ON j.batch = b.id \
                 WHERE b.id IN (SELECT batch FROM jobs WHERE batch IS NOT NULL AND ({LIVE} \
                 OR finished_ms >= ?1 OR added_ms >= ?1)) \
                 GROUP BY b.id, j.state ORDER BY b.id"
            ))
            .map_err(sql)?;
        let mut rows = stmt.query([since_ms]).map_err(sql)?;
        let mut out: Vec<Batch> = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let id: i64 = row.get(0).map_err(sql)?;
            if out.last().is_none_or(|b| b.id != id) {
                out.push(Batch {
                    id,
                    name: row.get(1).map_err(sql)?,
                    added_ms: row.get(2).map_err(sql)?,
                    ..Batch::default()
                });
            }
            let Some(batch) = out.last_mut() else {
                continue;
            };
            let state: String = row.get(3).map_err(sql)?;
            let n: i64 = row.get(4).map_err(sql)?;
            batch.counts.insert(state, n.max(0) as u64);
            let started: Option<i64> = row.get(5).map_err(sql)?;
            batch.started_ms = match (batch.started_ms, started) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let finished: Option<i64> = row.get(6).map_err(sql)?;
            batch.finished_ms = batch.finished_ms.max(finished);
        }
        Ok(out)
    }

    /// Forgets batches whose jobs are all gone.
    pub fn sweep_batches(&mut self) -> Result<()> {
        self.conn
            .execute(
                "DELETE FROM batches WHERE NOT EXISTS (SELECT 1 FROM jobs WHERE batch = batches.id)",
                [],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn timers(&self) -> Result<Vec<Timer>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, name, rule, job, next_ms, paused, last_ms, last_job FROM timers \
                 ORDER BY id",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Timer {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    rule: from_json(r.get(2)?).unwrap_or_default(),
                    job: from_json(r.get(3)?).unwrap_or_default(),
                    next_ms: r.get(4)?,
                    paused: r.get(5)?,
                    last_ms: r.get(6)?,
                    last_job: r.get(7)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn add_timer(&mut self, timer: &Timer) -> Result<Timer> {
        self.conn
            .execute(
                "INSERT INTO timers (name, rule, job, next_ms) VALUES (?1, ?2, ?3, ?4)",
                params![
                    timer.name,
                    to_json(Some(&timer.rule)),
                    to_json(Some(&timer.job)),
                    timer.next_ms,
                ],
            )
            .map_err(sql)?;
        Ok(Timer {
            id: self.conn.last_insert_rowid(),
            ..timer.clone()
        })
    }

    pub fn set_timer_next(&mut self, id: i64, next_ms: Option<i64>) -> Result<()> {
        self.conn
            .execute(
                "UPDATE timers SET next_ms = ?2 WHERE id = ?1",
                params![id, next_ms],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn set_timer_last(&mut self, id: i64, ms: i64, job: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE timers SET last_ms = ?2, last_job = ?3 WHERE id = ?1",
                [id, ms, job],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn pause_timer(&mut self, id: i64, paused: bool) -> Result<()> {
        self.conn
            .execute(
                "UPDATE timers SET paused = ?2 WHERE id = ?1",
                params![id, paused],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn remove_timer(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM timers WHERE id = ?1", [id])
            .map(drop)
            .map_err(sql)
    }

    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .optional()
            .map_err(sql)
    }

    pub fn set_setting(&mut self, name: &str, value: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO settings (name, value) VALUES (?1, ?2)",
                [name, value],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Every job and service there is.
    pub fn job_ids(&self) -> Result<Vec<i64>> {
        self.ids("SELECT id FROM jobs ORDER BY id", [])
    }

    /// Jobs that ended before `ms` and that nothing in the queue still names.
    pub fn retired(&self, ms: i64) -> Result<Vec<i64>> {
        let named: std::collections::HashSet<i64> =
            self.live()?.into_iter().flat_map(|j| j.after).collect();
        let ids = self.ids(
            &format!(
                "SELECT id FROM jobs WHERE NOT ({LIVE}) AND service IS NULL AND finished_ms < ?1 \
                 ORDER BY id"
            ),
            [ms],
        )?;
        Ok(ids.into_iter().filter(|id| !named.contains(id)).collect())
    }

    /// Moves a finished job from the queue to the history.
    pub fn retire(&mut self, job: &Job, tail: &[u8]) -> Result<()> {
        let kept = Job {
            env: Vec::new(),
            ..job.clone()
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        tx.execute(
            "INSERT OR REPLACE INTO history (id, command, name, cwd, state, ended_ms, job, tail) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                job.id,
                job.command_line(),
                job.name.as_ref().or(job.label.as_ref()).map_or("", |n| n),
                String::from_utf8_lossy(&job.cwd),
                job.state.name(),
                job.finished_ms.unwrap_or(job.added_ms),
                to_json(Some(&kept)),
                tail,
            ],
        )
        .map_err(sql)?;
        tx.execute("DELETE FROM jobs WHERE id = ?1", [job.id])
            .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// The history, the last to end first.
    pub fn history(&self, query: &PastQuery) -> Result<Vec<Past>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT state, job, tail FROM history WHERE (?1 IS NULL OR id = ?1) \
                 AND (?2 IS NULL OR instr(lower(command), lower(?2)) > 0 \
                      OR instr(lower(name), lower(?2)) > 0) \
                 AND (?3 IS NULL OR cwd = ?3 OR substr(cwd, 1, length(?3) + 1) = ?3 || '/') \
                 AND ended_ms >= coalesce(?4, 0) ORDER BY ended_ms DESC, id DESC",
            )
            .map_err(sql)?;
        let folder = query.folder.as_ref().map(|f| f.trim_end_matches('/'));
        let mut rows = stmt
            .query(params![query.id, query.pattern, folder, query.since_ms])
            .map_err(sql)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            if out.len() >= query.limit {
                break;
            }
            let state: String = row.get(0).map_err(sql)?;
            if !query.states.is_empty() && !query.states.contains(&state) {
                continue;
            }
            out.push(Past {
                job: from_json(row.get(1).map_err(sql)?).unwrap_or_default(),
                tail: row.get(2).map_err(sql)?,
            });
        }
        Ok(out)
    }

    /// Changes a job that has not started (`xq edit`).
    pub fn edit(&mut self, id: i64, to: &Edited) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::ensure_group(&tx, &to.group, 1)?;
        tx.execute(
            "UPDATE jobs SET shell = ?2, argv = ?3, cwd = ?4, grp = ?5, label = ?6, priority = ?7 \
             WHERE id = ?1",
            params![
                id,
                to.shell,
                join(&to.command),
                to.folder,
                to.group,
                to.label,
                to.priority
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    pub fn set_env(&mut self, id: i64, env: &[(Vec<u8>, Vec<u8>)]) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET env = ?2 WHERE id = ?1",
                params![id, env_join(env)],
            )
            .map(drop)
            .map_err(sql)
    }

    /// A service's next start, at `at_ms`, after an attempt that ended so.
    pub fn again(&mut self, id: i64, end: &End, at_ms: Option<i64>, failures: u32) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'queued', start_at_ms = ?4, failures = ?5, \
                 exit_code = ?2, signal = ?3, usage = ?6, reason = ?7, started_ms = NULL, \
                 granted = NULL, pid = NULL, pid_start = NULL, host = NULL WHERE id = ?1",
                params![
                    id,
                    end.code,
                    end.signal,
                    at_ms,
                    failures,
                    to_json(end.usage.as_ref()),
                    end.reason,
                ],
            )
            .map(drop)
            .map_err(sql)?;
        self.conn
            .execute(
                "DELETE FROM attempts WHERE job = ?1 AND n <= \
                 (SELECT max(n) FROM attempts WHERE job = ?1) - ?2",
                params![id, SERVICE_ATTEMPTS],
            )
            .map(drop)
            .map_err(sql)
    }

    /// How many attempts of `id` ended on their own since `since_ms`.
    pub fn ends_since(&self, id: i64, since_ms: i64) -> Result<u32> {
        self.conn
            .query_row(
                "SELECT count(*) FROM attempts WHERE job = ?1 AND finished_ms >= ?2 \
                 AND state != 'killed'",
                [id, since_ms],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n.max(0) as u32)
            .map_err(sql)
    }

    /// A queued job that waits for a time (or a change) starts now.
    pub fn start_now(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET start_at_ms = NULL WHERE id = ?1 AND state = 'queued'",
                [id],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Queued, running and paused jobs, through the state index.
    pub fn live(&self) -> Result<Vec<Job>> {
        self.select(&format!("WHERE {LIVE} ORDER BY id"), [])
    }

    /// The live jobs and those that ended (or were added) at or after `since_ms`.
    pub fn recent(&self, since_ms: i64) -> Result<Vec<Job>> {
        self.select(
            &format!(
                "WHERE service IS NULL AND ({LIVE} OR finished_ms >= ?1 \
                 OR (finished_ms IS NULL AND added_ms >= ?1)) ORDER BY id"
            ),
            [since_ms],
        )
    }

    /// How many jobs ended before `since_ms`, by state.
    pub fn ended_before(&self, since_ms: i64) -> Result<BTreeMap<String, u64>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT state, count(*) FROM jobs WHERE finished_ms < ?1 AND service IS NULL \
                 GROUP BY state",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([since_ms], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn job(&self, id: i64) -> Result<Option<Job>> {
        Ok(self.select("WHERE id = ?1", [id])?.pop())
    }

    pub fn jobs_by_ids(&self, ids: &[i64]) -> Result<Vec<Job>> {
        let mut out = Vec::new();
        for id in ids {
            out.extend(self.job(*id)?);
        }
        Ok(out)
    }

    /// The job called `name`: the live one, else the newest.
    pub fn job_by_name(&self, name: &str) -> Result<Option<Job>> {
        Ok(self
            .select(
                &format!("WHERE name = ?1 ORDER BY {LIVE} DESC, id DESC LIMIT 1"),
                [name],
            )?
            .pop())
    }

    pub fn last_id(&self) -> Result<Option<i64>> {
        self.conn
            .query_row("SELECT max(id) FROM jobs", [], |r| r.get(0))
            .map_err(sql)
    }

    fn ids(&self, query: &str, args: impl rusqlite::Params) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare_cached(query).map_err(sql)?;
        let rows = stmt.query_map(args, |r| r.get(0)).map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn ids_between(&self, low: i64, high: i64) -> Result<Vec<i64>> {
        self.ids(
            "SELECT id FROM jobs WHERE id BETWEEN ?1 AND ?2 ORDER BY id",
            [low, high],
        )
    }

    pub fn ids_in_group(&self, group: &str) -> Result<Vec<i64>> {
        self.ids("SELECT id FROM jobs WHERE grp = ?1 ORDER BY id", [group])
    }

    /// Finished jobs: every one with `all`, else the succeeded ones (`xq clean`).
    pub fn ended_ids(&self, all: bool) -> Result<Vec<i64>> {
        if all {
            self.ids(
                &format!("SELECT id FROM jobs WHERE NOT ({LIVE}) AND service IS NULL ORDER BY id"),
                [],
            )
        } else {
            self.ids(
                "SELECT id FROM jobs WHERE state = 'succeeded' AND service IS NULL ORDER BY id",
                [],
            )
        }
    }

    pub fn attempts(&self, id: i64) -> Result<Vec<Attempt>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT n, started_ms, finished_ms, state, exit_code, signal, host, usage, reason \
                 FROM attempts \
                 WHERE job = ?1 ORDER BY n",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([id], |r| {
                Ok(Attempt {
                    n: r.get(0)?,
                    started_ms: r.get(1)?,
                    finished_ms: r.get(2)?,
                    state: State::parse(&r.get::<_, String>(3)?).unwrap_or(State::Failed),
                    exit_code: r.get(4)?,
                    signal: r.get(5)?,
                    host: r.get(6)?,
                    usage: from_json(r.get(7)?),
                    reason: r.get(8)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn record_attempt(&mut self, id: i64, attempt: &Attempt) -> Result<()> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO attempts (job, n, started_ms, finished_ms, state, \
                 exit_code, signal, host, usage, reason) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    id,
                    attempt.n,
                    attempt.started_ms,
                    attempt.finished_ms,
                    attempt.state.name(),
                    attempt.exit_code,
                    attempt.signal,
                    attempt.host,
                    to_json(attempt.usage.as_ref()),
                    attempt.reason,
                ],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT name, slots, paused FROM groups ORDER BY name = 'default' DESC, name",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Group {
                    name: r.get(0)?,
                    slots: r.get::<_, i64>(1)?.max(0) as u32,
                    paused: r.get(2)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn set_slots(&mut self, group: &str, slots: u32) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO groups (name, slots) VALUES (?1, ?2) \
                 ON CONFLICT (name) DO UPDATE SET slots = ?2",
                params![group, slots],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Makes sure there is a group of this name.
    pub fn add_group(&mut self, group: &str) -> Result<()> {
        Self::ensure_group(&self.conn, group, 1)
    }

    pub fn remove_group(&mut self, group: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        let occupied: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE grp = ?1)",
                [group],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if occupied {
            return Err(format!("group {group} still contains jobs"));
        }
        tx.execute("DELETE FROM groups WHERE name = ?1", [group])
            .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    pub fn move_group(&mut self, id: i64, group: &str) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::ensure_group(&tx, group, 1)?;
        tx.execute(
            "UPDATE jobs SET grp = ?2, position = (SELECT coalesce(max(position),0) + 1 FROM jobs)
             WHERE id = ?1 AND state = 'queued'",
            params![id, group],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)
    }

    /// Pauses or resumes `group`, or every group.
    pub fn set_paused(&mut self, group: Option<&str>, paused: bool) -> Result<usize> {
        match group {
            Some(g) => self.conn.execute(
                "UPDATE groups SET paused = ?2 WHERE name = ?1",
                params![g, paused],
            ),
            None => self
                .conn
                .execute("UPDATE groups SET paused = ?1", params![paused]),
        }
        .map_err(sql)
    }

    pub fn started(
        &mut self,
        id: i64,
        host: Option<&str>,
        pid: Option<i64>,
        pid_start: Option<i64>,
        now_ms: i64,
    ) -> Result<()> {
        Self::start_row(&self.conn, id, host, pid, pid_start, now_ms)
    }

    fn start_row(
        conn: &Connection,
        id: i64,
        host: Option<&str>,
        pid: Option<i64>,
        pid_start: Option<i64>,
        now_ms: i64,
    ) -> Result<()> {
        conn.execute(
            "UPDATE jobs SET state = 'running', host = ?2, pid = ?3, pid_start = ?4, \
                 started_ms = ?5, finished_ms = NULL, exit_code = NULL, signal = NULL, \
                 attempts = attempts + 1 WHERE id = ?1",
            params![id, host, pid, pid_start, now_ms],
        )
        .map(drop)
        .map_err(sql)
    }

    pub(crate) fn start_delegation(
        &mut self,
        job: &Job,
        remote: &Delegation,
        now_ms: i64,
    ) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        Self::start_row(&tx, job.id, Some(&remote.peer), None, None, now_ms)?;
        tx.execute(
            "INSERT INTO delegated_attempts (job, attempt, peer, key) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(job) DO UPDATE SET attempt=excluded.attempt, peer=excluded.peer, key=excluded.key",
            params![job.id, job.attempts + 1, remote.peer, remote.key],
        ).map_err(sql)?;
        tx.commit().map_err(sql)
    }

    pub(crate) fn delegation(&self, job: &Job) -> Result<Option<Delegation>> {
        self.conn
            .query_row(
                "SELECT peer, key FROM delegated_attempts WHERE job = ?1 AND attempt = ?2",
                params![job.id, job.attempts],
                |row| {
                    Ok(Delegation {
                        peer: row.get(0)?,
                        key: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(sql)
    }

    /// What running job `id` has of the machine.
    pub fn set_granted(&mut self, id: i64, grant: &Grant) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET granted = ?2 WHERE id = ?1",
                params![id, to_json(Some(grant))],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Every ended attempt's cost, with what `xq stats` groups by.
    pub fn costs(&self, since_ms: i64) -> Result<Vec<Cost>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT j.grp, j.shell, j.argv, a.started_ms, a.finished_ms, a.usage \
                 FROM attempts a JOIN jobs j ON j.id = a.job WHERE a.finished_ms >= ?1",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([since_ms], |r| {
                Ok(Cost {
                    group: r.get(0)?,
                    command: Job {
                        shell: r.get(1)?,
                        argv: split(&r.get::<_, Vec<u8>>(2)?),
                        ..Job::default()
                    }
                    .command_line(),
                    started_ms: r.get(3)?,
                    finished_ms: r.get(4)?,
                    usage: from_json(r.get(5)?),
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn set_pid(&mut self, id: i64, pid: i64) -> Result<()> {
        self.conn
            .execute("UPDATE jobs SET pid = ?2 WHERE id = ?1", params![id, pid])
            .map(drop)
            .map_err(sql)
    }

    pub fn set_state(&mut self, id: i64, state: State) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2 WHERE id = ?1",
                params![id, state.name()],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn finished(&mut self, id: i64, end: &End, now_ms: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2, exit_code = ?3, signal = ?4, finished_ms = ?5, \
                 usage = ?6, reason = ?7 WHERE id = ?1",
                params![
                    id,
                    end.state.name(),
                    end.code,
                    end.signal,
                    now_ms,
                    to_json(end.usage.as_ref()),
                    end.reason,
                ],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Back in the queue, as if just added (its log and attempts stay). `fresh` (a restart)
    /// also forgets its failed attempts, so its retries count again.
    pub fn requeue(&mut self, id: i64, fresh: bool) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'queued', started_ms = NULL, finished_ms = NULL, \
                 granted = NULL, usage = NULL, reason = NULL, \
                 start_at_ms = CASE WHEN service IS NULL THEN start_at_ms END, \
                 exit_code = NULL, signal = NULL, pid = NULL, pid_start = NULL, host = NULL, \
                 failures = CASE WHEN ?2 THEN 0 ELSE failures END WHERE id = ?1",
                params![id, fresh],
            )
            .map(drop)
            .map_err(|e| {
                if e.to_string().contains("UNIQUE") {
                    "a live job already has its name".to_string()
                } else {
                    sql(e)
                }
            })
    }

    /// Queued again after a failed attempt (which ended with `exit_code` or `signal`), not
    /// before `at_ms`.
    pub fn retry(
        &mut self,
        id: i64,
        exit_code: Option<i32>,
        signal: Option<i32>,
        at_ms: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'queued', start_at_ms = ?4, failures = failures + 1, \
                 exit_code = ?2, signal = ?3, started_ms = NULL, granted = NULL, pid = NULL, pid_start = NULL, \
                 host = NULL WHERE id = ?1",
                params![id, exit_code, signal, at_ms],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn set_priority(&mut self, id: i64, priority: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET priority = ?2 WHERE id = ?1",
                params![id, priority],
            )
            .map(drop)
            .map_err(sql)
    }

    /// New positions for queued jobs, in one transaction.
    pub fn set_positions(&mut self, order: &[(i64, i64)]) -> Result<()> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        for (id, position) in order {
            tx.execute(
                "UPDATE jobs SET position = ?2 WHERE id = ?1",
                params![id, position],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    pub fn remove(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM jobs WHERE id = ?1", [id])
            .map(drop)
            .map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(argv: &[&[u8]]) -> NewJob {
        NewJob {
            group: "default".into(),
            argv: argv.iter().map(|a| a.to_vec()).collect(),
            cwd: b"/tmp".to_vec(),
            env: vec![
                (b"A".to_vec(), b"1=2".to_vec()),
                (b"\xff".to_vec(), b"".to_vec()),
            ],
            after: vec![3, 4],
            ..NewJob::default()
        }
    }

    #[test]
    fn jobs_keep_bytes_and_move_through_their_states() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = Ledger::open(&dir.path().join("xq.db")).unwrap();
        let id = ledger.add(&job(&[b"echo", b"a\xffb", b""]), 1000).unwrap();
        let mut new = job(&[b"true"]);
        new.group = "encode".into();
        new.name = Some("second".into());
        new.hooks.on_failure = Some("echo x".into());
        new.retry = Retry {
            retries: 2,
            delay_ms: 5,
            backoff: false,
            on: Some("3".into()),
        };
        let second = ledger.add(&new, 1001).unwrap();
        assert!(second > id);
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(got.argv, [b"echo".to_vec(), b"a\xffb".to_vec(), Vec::new()]);
        assert_eq!(got.env, job(&[]).env);
        assert_eq!(
            (got.state, got.after.as_slice(), got.added_ms),
            (State::Queued, &[3, 4][..], 1000)
        );
        assert_eq!(got.command_line(), "echo 'a\u{fffd}b' ''");
        let got2 = ledger.job(second).unwrap().unwrap();
        assert_eq!(
            (got2.name.as_deref(), got2.position),
            (Some("second"), got.position + 1)
        );
        assert_eq!(got2.hooks.on_failure.as_deref(), Some("echo x"));
        assert_eq!(got2.retry.retries, 2);
        assert_eq!(ledger.job_by_name("second").unwrap().unwrap().id, second);
        // A second live job cannot take the name.
        assert!(ledger.add(&new, 1002).is_err());

        ledger.started(id, None, Some(42), Some(7), 2000).unwrap();
        ledger
            .finished(
                id,
                &End {
                    code: Some(3),
                    ..End::new(State::Failed)
                },
                3000,
            )
            .unwrap();
        ledger
            .record_attempt(
                id,
                &Attempt {
                    n: 1,
                    started_ms: 2000,
                    finished_ms: 3000,
                    state: State::Failed,
                    exit_code: Some(3),
                    signal: None,
                    host: None,
                    usage: Some(Usage {
                        cpu_ms: 7,
                        ..Usage::default()
                    }),
                    reason: None,
                },
            )
            .unwrap();
        assert_eq!(ledger.costs(0).unwrap()[0].usage.unwrap().cpu_ms, 7);
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(
            (got.state, got.exit_code, got.attempts, got.finished_ms),
            (State::Failed, Some(3), 1, Some(3000))
        );
        assert_eq!(ledger.attempts(id).unwrap().len(), 1);
        assert_eq!(ledger.ended_before(5000).unwrap().get("failed"), Some(&1));
        assert_eq!(ledger.recent(5000).unwrap().len(), 1);
        assert_eq!(ledger.live().unwrap().len(), 1);
        ledger.retry(id, Some(3), None, 9000).unwrap();
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(
            (got.state, got.failures, got.start_at_ms),
            (State::Queued, 1, Some(9000))
        );
        ledger.requeue(id, true).unwrap();
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(
            (got.state, got.exit_code, got.attempts, got.failures),
            (State::Queued, None, 1, 0)
        );

        let groups = ledger.groups().unwrap();
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["default", "encode"]
        );
        ledger.set_slots("encode", 4).unwrap();
        ledger.set_paused(None, true).unwrap();
        assert!(ledger.groups().unwrap().iter().all(|g| g.paused));
        assert_eq!(ledger.groups().unwrap()[1].slots, 4);
        assert_eq!(ledger.ids_in_group("encode").unwrap(), [second]);
        assert_eq!(ledger.ids_between(0, 100).unwrap(), [id, second]);
        assert_eq!(ledger.last_id().unwrap(), Some(second));

        ledger.remove(id).unwrap();
        assert!(ledger.job(id).unwrap().is_none());
        assert!(ledger.attempts(id).unwrap().is_empty());
        // Ids are never reused.
        assert!(ledger.add(&job(&[b"x"]), 4000).unwrap() > second);
    }

    #[test]
    fn retries_follow_their_rules() {
        let any = Retry {
            retries: 3,
            delay_ms: 2000,
            backoff: false,
            on: None,
        };
        assert!(any.applies(State::Failed, Some(1), None));
        assert!(any.applies(State::TimedOut, None, Some(15)));
        assert!(!any.applies(State::Killed, None, Some(15)));
        let some = Retry {
            on: Some("75, signal".into()),
            ..any.clone()
        };
        assert!(some.applies(State::Failed, Some(75), None));
        assert!(some.applies(State::Failed, None, Some(9)));
        assert!(!some.applies(State::Failed, Some(1), None));
        assert!(!some.applies(State::TimedOut, None, None));
        assert_eq!(any.delay(3), 2000);
        let backoff = Retry {
            backoff: true,
            ..any
        };
        assert_eq!(
            [backoff.delay(1), backoff.delay(2), backoff.delay(3)],
            [2000, 4000, 8000]
        );
        assert_eq!(backoff.delay(30), 3_600_000);
    }

    #[test]
    fn names_are_checked() {
        for good in ["encode-a", "nightly", "a1", "x.y"] {
            assert!(valid_name(good).is_ok(), "{good}");
        }
        for bad in ["", "12", "3-7", "last", "@g", "-x", "a b", "a,b"] {
            assert!(valid_name(bad).is_err(), "{bad}");
        }
    }
}
