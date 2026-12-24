//! The fleet ledger, `fleet.db` (plan.md §4.3): queues, titles, jobs, tasks, artifacts, hosts,
//! staged sources, commit intents and recent events, in one SQLite database kept by xdis-ledger's
//! rules (WAL, `synchronous=FULL`, foreign keys, numbered migrations).
//!
//! Every state change is one `IMMEDIATE` transaction that checks the move is allowed
//! (xdis-core's state machines), so a crash between any two statements leaves a ledger that opens
//! and makes sense. Paths are stored as bytes.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use xdis_core::{Correction, FailureClass, JobState, QueuePolicy, Spec, TaskKind, TaskState};

mod backup;
mod departures;
mod fleet;
mod moves;
mod notifications;
mod queues;
mod report;
mod schema;
mod watched;
pub use backup::{Backups, Copy, Receipt, age, when};
pub use departures::Departure;
pub use fleet::{
    CapabilityFailures, ForgottenHost, HostEdit, HostRow, HostSetting, PieceRow, SourceRow,
};
pub use moves::{Arrival, Kept, Moved};
pub use notifications::HostSpeed;
pub use queues::{EncodedJob, LegacyPublication, NewFile, SubmissionBuilder};
pub use report::{Encoded, FailedTask, HostChange, Oversize, TaskTimes, Usage, Used};
pub use watched::{Seen, Watched};
pub use xdis_ledger::format_utc_ms;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Ledger(#[from] xdis_ledger::Error),
    #[error("ledger: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("{what} {id} cannot go from {from} to {to}")]
    Move {
        what: &'static str,
        id: i64,
        from: String,
        to: String,
    },
    #[error("task {task} has moved on (epoch {held}, now {now})")]
    Stale { task: i64, held: i64, now: i64 },
    #[error("no {0} {1}")]
    NotFound(&'static str, i64),
    #[error("{0}")]
    Conflict(String),
    #[error("ledger row has an invalid value: {0}")]
    Corrupt(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub fn now_ms() -> i64 {
    xdis_ledger::now_ms()
}

fn bytes(p: &Path) -> &[u8] {
    p.as_os_str().as_bytes()
}

fn path(b: Vec<u8>) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(&b))
}

fn parse<T: std::str::FromStr<Err = String>>(text: String) -> Result<T> {
    text.parse().map_err(Error::Corrupt)
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobRow {
    pub id: i64,
    pub title_id: i64,
    pub title: String,
    pub queue: String,
    pub state: JobState,
    pub identity: String,
    pub video_key: String,
    pub spec: Spec,
    pub xq_id: Option<i64>,
    pub xq_socket: Option<PathBuf>,
    pub error: Option<String>,
    pub published_size: Option<u64>,
    pub added_ms: i64,
    pub started_ms: Option<i64>,
    pub ended_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTask {
    pub kind: TaskKind,
    /// The chunk's index, the subtitle track's ordinal, or 0.
    pub ordinal: u32,
    pub start_frame: Option<u64>,
    pub frames: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub id: i64,
    pub job: i64,
    pub kind: TaskKind,
    pub ordinal: u32,
    pub start_frame: Option<u64>,
    pub frames: Option<u64>,
    pub state: TaskState,
    pub host: Option<String>,
    pub epoch: i64,
    pub attempts: u32,
    pub failure: Option<(FailureClass, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub host: String,
    pub path: PathBuf,
    pub size: u64,
    pub xxh3: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    pub job: i64,
    pub part: PathBuf,
    pub target: PathBuf,
    pub size: u64,
    pub xxh3: String,
}

/// The published file that a job takes the place of (G22.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
    pub job: i64,
    pub size: u64,
    pub xxh3: String,
    /// The folder that the old file goes to. `None`: the trash.
    pub keep: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Added {
    New(i64),
    /// A live job with the same identity: adding it again changes nothing.
    Existing(i64),
}

impl Added {
    pub fn id(&self) -> i64 {
        match self {
            Added::New(id) | Added::Existing(id) => *id,
        }
    }
}

pub struct Store {
    conn: Connection,
    backups: Option<Backups>,
}

const JOB_COLUMNS: &str =
    "j.id, j.title, t.name, COALESCE(j.queue_override, t.queue), j.state, j.identity, j.video_key, j.spec, j.xq_id, j.error,
     j.published_size, j.added_ms, j.started_ms, j.ended_ms, j.xq_socket";

const TASK_COLUMNS: &str = "id, job, kind, ordinal, start_frame, frames, state, host, epoch, attempts, failure_class, error";

/// One entry of the event stream.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Event {
    pub seq: i64,
    pub at_ms: i64,
    pub kind: String,
    pub job: Option<i64>,
    pub body: serde_json::Value,
}

type JobText = (i64, i64, String, String, String, String, String, String);
type JobNumbers = (
    Option<i64>,
    Option<String>,
    Option<i64>,
    i64,
    Option<i64>,
    Option<i64>,
);

/// A job's columns before the state and spec are parsed.
struct RawJob {
    row: JobText,
    rest: JobNumbers,
    xq_socket: Option<Vec<u8>>,
}

fn job_row(r: &Row) -> rusqlite::Result<RawJob> {
    Ok(RawJob {
        row: (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
        ),
        rest: (
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
            r.get(11)?,
            r.get(12)?,
            r.get(13)?,
        ),
        xq_socket: r.get(14)?,
    })
}

fn finish_job(raw: RawJob) -> Result<JobRow> {
    let (id, title_id, title, queue, state, identity, video_key, spec) = raw.row;
    let (xq_id, error, published_size, added_ms, started_ms, ended_ms) = raw.rest;
    Ok(JobRow {
        id,
        title_id,
        title,
        queue,
        state: parse(state)?,
        identity,
        video_key,
        spec: serde_json::from_str(&spec)
            .map_err(|e| Error::Corrupt(format!("job {id} spec: {e}")))?,
        xq_id,
        xq_socket: raw.xq_socket.map(path),
        error,
        published_size: published_size.map(|n| n as u64),
        added_ms,
        started_ms,
        ended_ms,
    })
}

/// A task's columns before the kind, state and failure are parsed.
type RawTask = (
    i64,
    i64,
    String,
    i64,
    Option<i64>,
    Option<i64>,
    String,
    Option<String>,
    i64,
    i64,
    Option<String>,
    Option<String>,
);

fn task_row(r: &Row) -> rusqlite::Result<RawTask> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
        r.get(9)?,
        r.get(10)?,
        r.get(11)?,
    ))
}

fn finish_task(raw: RawTask) -> Result<TaskRow> {
    let (id, job, kind, ordinal, start_frame, frames, state, host, epoch, attempts, class, error) =
        raw;
    Ok(TaskRow {
        id,
        job,
        kind: parse(kind)?,
        ordinal: ordinal as u32,
        start_frame: start_frame.map(|n| n as u64),
        frames: frames.map(|n| n as u64),
        state: parse(state)?,
        host,
        epoch,
        attempts: attempts as u32,
        failure: match class {
            Some(c) => Some((parse(c)?, error.unwrap_or_default())),
            None => None,
        },
    })
}

fn self_replaces(tx: &Transaction<'_>, job: i64) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT replaces IS NOT NULL FROM jobs WHERE id = ?1",
        [job],
        |r| r.get(0),
    )?)
}

/// The identity of a job that makes a part of `old`'s file again. It becomes `old`'s own when the
/// new file has the name.
pub fn redo_identity(identity: &str, old: i64) -> String {
    format!("redo/{old}/{identity}")
}

impl Store {
    /// Opens (creating and migrating) the ledger at `path`, with its copies beside it.
    pub fn open(path: &Path) -> Result<Store> {
        Self::open_with(Backups::new(path, None), path)
    }

    /// Like [`Store::open`], with the copies where `backups` says.
    pub fn open_with(backups: Backups, path: &Path) -> Result<Store> {
        let store = Self::open_moved(backups, path)?;
        store.require_here()?;
        Ok(store)
    }

    /// Also a ledger that has moved to another machine: only for that move itself.
    pub fn open_moved(backups: Backups, path: &Path) -> Result<Store> {
        backups.before_migration()?;
        Ok(Store {
            conn: xdis_ledger::open_database(path, schema::MIGRATIONS)?,
            backups: Some(backups),
        })
    }

    /// Keeps the right text of a line of the source's track, in place of an earlier one.
    pub fn correct(&mut self, spec: &Spec, track: u32, right: &Correction) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO corrections (source, track, start_ms, end_ms, text)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                spec.reading_key(),
                track,
                right.start_ms,
                right.end_ms,
                right.text
            ],
        )?;
        Ok(())
    }

    pub fn corrections(&self, spec: &Spec, track: u32) -> Result<Vec<Correction>> {
        let mut statement = self.conn.prepare(
            "SELECT start_ms, end_ms, text FROM corrections
             WHERE source = ?1 AND track = ?2 ORDER BY start_ms",
        )?;
        let rows = statement.query_map(params![spec.reading_key(), track], |r| {
            Ok(Correction {
                start_ms: r.get(0)?,
                end_ms: r.get(1)?,
                text: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Where the ledger is, unless it was opened only to read.
    pub fn place(&self) -> Option<&Path> {
        self.backups.as_ref().map(Backups::ledger)
    }

    /// Where the copies go from now on.
    pub fn set_backups(&mut self, backups: Backups) {
        self.backups = Some(backups);
    }

    /// The ledger of a running coordinator, for a reader that must not create or migrate it.
    pub fn open_read_only(path: &Path) -> Result<Store> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(std::time::Duration::from_secs(1))?;
        Ok(Store {
            conn,
            backups: None,
        })
    }

    /// `~/.local/state/xcalibur/xdis2/fleet.db`, or `$XCAL_XDIS2_DB`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = x_config::var("xdis2", "db", &[]) {
            return Some(PathBuf::from(p));
        }
        Some(x_config::Dirs::new()?.state("xdis2").join("fleet.db"))
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    fn write(&mut self) -> Result<Transaction<'_>> {
        Ok(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?)
    }

    // ---------------------------------------------------------------- queues and titles

    /// Makes the queue if it is new, with `policy`. An existing queue keeps its own.
    pub fn ensure_queue(&mut self, name: &str, policy: &QueuePolicy) -> Result<()> {
        self.conn.execute(
            "INSERT INTO queues (name, priority, weight, open, prepare_ahead, hosts, profile)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (name) DO UPDATE SET priority = excluded.priority, weight = excluded.weight,
                open = excluded.open, prepare_ahead = excluded.prepare_ahead, hosts = excluded.hosts,
                profile = excluded.profile, removed = 0 WHERE queues.removed = 1",
            params![
                name,
                policy.priority,
                policy.weight,
                policy.open,
                policy.prepare_ahead,
                policy.hosts.as_ref().map(|h| h.join(",")),
                policy.profile,
            ],
        )?;
        Ok(())
    }

    pub fn queue(&self, name: &str) -> Result<Option<QueuePolicy>> {
        Ok(self
            .conn
            .query_row(
                "SELECT priority, weight, open, prepare_ahead, hosts, profile FROM queues WHERE name = ?1 AND removed = 0",
                [name],
                |r| {
                    Ok(QueuePolicy {
                        priority: r.get(0)?,
                        weight: r.get(1)?,
                        open: r.get(2)?,
                        prepare_ahead: r.get(3)?,
                        hosts: r.get::<_, Option<String>>(4)?.map(|h| h.split(',').map(String::from).collect()),
                        profile: r.get(5)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn add_title(&mut self, name: &str, queue: &str, recipe: Option<&str>) -> Result<i64> {
        self.ensure_queue(queue, &QueuePolicy::default())?;
        self.conn.execute(
            "INSERT INTO titles (name, queue, recipe, added_ms) VALUES (?1, ?2, ?3, ?4)",
            params![name, queue, recipe, now_ms()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    // ---------------------------------------------------------------- jobs

    /// Adds a job, or finds the live one with the same identity. A different live job that
    /// would publish to the same file is a conflict.
    pub fn add_job(
        &mut self,
        title: i64,
        spec: &Spec,
        identity: &str,
        video_key: &str,
    ) -> Result<Added> {
        let tx = self.write()?;
        let added = Self::insert_job(&tx, title, spec, identity, video_key, None)?;
        tx.commit()?;
        Ok(added)
    }

    fn insert_job(
        tx: &Transaction<'_>,
        title: i64,
        spec: &Spec,
        identity: &str,
        video_key: &str,
        replace: Option<&Replaced>,
    ) -> Result<Added> {
        if let Some(id) = tx
            .query_row(
                "SELECT id FROM jobs WHERE identity = ?1 AND state != 'withdrawn'",
                [identity],
                |r| r.get(0),
            )
            .optional()?
        {
            return Ok(Added::Existing(id));
        }
        match replace {
            None => Self::reserve_output(tx, &spec.output)?,
            Some(old) => Self::reserve_replacement(tx, old.job, &spec.output)?,
        }
        let json = serde_json::to_string(spec).map_err(|e| Error::Corrupt(e.to_string()))?;
        tx.execute(
            "INSERT INTO jobs (id, title, identity, video_key, spec, source, output, state, added_ms,
                               replaces, old_to)
             VALUES (MAX(COALESCE((SELECT MAX(id) FROM jobs), 0),
                         COALESCE((SELECT last FROM job_numbers), 0)) + 1,
                     ?1, ?2, ?3, ?4, ?5, ?6, 'added', ?7, ?8, ?9)",
            params![
                title,
                identity,
                video_key,
                json,
                bytes(&spec.source),
                bytes(&spec.output),
                now_ms(),
                replace.map(|old| old.job),
                replace.and_then(|old| old.keep.as_deref()).map(bytes),
            ],
        )?;
        Ok(Added::New(tx.last_insert_rowid()))
    }

    /// The old job must still be the published one, and no other may be on its way to replace it.
    fn reserve_replacement(tx: &Transaction<'_>, old: i64, output: &Path) -> Result<()> {
        let (published, other): (bool, Option<i64>) = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE id = ?1 AND output = ?2
                            AND state = 'published' AND published_xxh3 IS NOT NULL),
                (SELECT id FROM jobs WHERE replaces = ?1 AND state != 'withdrawn')",
            params![old, bytes(output)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if let Some(other) = other {
            return Err(Error::Conflict(format!(
                "job {other} already replaces {}",
                output.display()
            )));
        }
        if !published {
            return Err(Error::Conflict(format!(
                "job {old} no longer has {}",
                output.display()
            )));
        }
        Ok(())
    }

    /// The unfinished job that is to replace the file of `job`.
    pub fn replacement(&self, job: i64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id FROM jobs WHERE replaces = ?1 AND state != 'withdrawn'",
                [job],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The file that `job` is to take the place of.
    pub fn replaced(&self, job: i64) -> Result<Option<Replaced>> {
        Ok(self
            .conn
            .query_row(
                "SELECT o.id, o.published_size, o.published_xxh3, j.old_to
                 FROM jobs j JOIN jobs o ON o.id = j.replaces
                 WHERE j.id = ?1 AND o.state = 'published'",
                [job],
                |r| {
                    Ok(Replaced {
                        job: r.get(0)?,
                        size: r.get::<_, i64>(1)? as u64,
                        xxh3: r.get(2)?,
                        keep: r.get::<_, Option<Vec<u8>>>(3)?.map(path),
                    })
                },
            )
            .optional()?)
    }

    /// `job` has the name now, and the job that it replaced only its history.
    fn settle_replacement(tx: &Transaction<'_>, job: i64, at_ms: i64) -> Result<()> {
        let old: Option<i64> =
            tx.query_row("SELECT replaces FROM jobs WHERE id = ?1", [job], |r| {
                r.get(0)
            })?;
        let Some(old) = old else {
            return Ok(());
        };
        tx.execute(
            "UPDATE jobs SET state = 'withdrawn', error = ?2 WHERE id = ?1",
            params![old, format!("replaced by job {job}")],
        )?;
        // One that only redid a part is now what the old one was.
        tx.execute(
            "UPDATE jobs SET replaces = NULL, identity = CASE
                 WHEN identity = 'redo/' || ?2 || '/' || (SELECT identity FROM jobs WHERE id = ?2)
                 THEN (SELECT identity FROM jobs WHERE id = ?2) ELSE identity END
             WHERE id = ?1",
            params![job, old],
        )?;
        let body = serde_json::json!({"state": "withdrawn", "replaced_by": job});
        Self::write_events(tx, at_ms, [("job", Some(old), &body)])?;
        Ok(())
    }

    fn reserve_output(tx: &Transaction<'_>, output: &Path) -> Result<()> {
        let owner = tx
            .query_row::<i64, _, _>(
                "SELECT id FROM jobs WHERE output = ?1 AND state != 'withdrawn'",
                [bytes(output)],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = owner {
            return Err(Error::Conflict(format!(
                "job {id} already publishes to {}; remove it first or choose another name",
                output.display()
            )));
        }
        Ok(())
    }

    /// Changes only the filename of an unopened or stopped job. Its identity and checked
    /// artifacts still describe the same encode.
    pub fn rename_output(&mut self, id: i64, name: &str) -> Result<PathBuf> {
        xdis_core::naming::check_output_name(name).map_err(Error::Conflict)?;
        let tx = self.write()?;
        let sql = format!(
            "SELECT {JOB_COLUMNS} FROM jobs j JOIN titles t ON t.id = j.title WHERE j.id = ?1"
        );
        let mut job = finish_job(
            tx.query_row(&sql, [id], job_row)
                .optional()?
                .ok_or(Error::NotFound("job", id))?,
        )?;
        let output = job.spec.output.with_file_name(name);
        if output == job.spec.output {
            return Ok(output);
        }
        let busy = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM intents WHERE job = ?1)
                 OR EXISTS (SELECT 1 FROM queue_submission_jobs WHERE job = ?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )?;
        if self_replaces(&tx, id)? {
            return Err(Error::Conflict(format!(
                "job {id} replaces {} and keeps its name",
                job.spec.output.display()
            )));
        }
        if busy
            || matches!(
                job.state,
                JobState::Open | JobState::Muxing | JobState::Published | JobState::Withdrawn
            )
        {
            return Err(Error::Conflict(format!(
                "job {id} cannot be renamed in state {}",
                job.state
            )));
        }
        match std::fs::symlink_metadata(&output) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(Error::Conflict(format!(
                    "{} already exists",
                    output.display()
                )));
            }
            Err(error) => return Err(Error::Conflict(format!("{}: {error}", output.display()))),
        }
        Self::reserve_output(&tx, &output)?;
        job.spec.output = output.clone();
        let spec = serde_json::to_string(&job.spec).map_err(|e| Error::Corrupt(e.to_string()))?;
        tx.execute(
            "UPDATE jobs SET output = ?2, spec = ?3 WHERE id = ?1",
            params![id, bytes(&output), spec],
        )?;
        tx.commit()?;
        Ok(output)
    }

    pub fn job(&self, id: i64) -> Result<JobRow> {
        let sql = format!(
            "SELECT {JOB_COLUMNS} FROM jobs j JOIN titles t ON t.id = j.title WHERE j.id = ?1"
        );
        let row = self
            .conn
            .query_row(&sql, [id], job_row)
            .optional()?
            .ok_or(Error::NotFound("job", id))?;
        finish_job(row)
    }

    /// Jobs in the order they were added; only `states` if given.
    pub fn jobs(&self, states: Option<&[JobState]>) -> Result<Vec<JobRow>> {
        let sql = format!(
            "SELECT {JOB_COLUMNS} FROM jobs j JOIN titles t ON t.id = j.title ORDER BY j.id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], job_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(finish_job)
            .filter(|j| match (j, states) {
                (Ok(j), Some(s)) => s.contains(&j.state),
                _ => true,
            })
            .collect()
    }

    /// Moves a job to `to`, if its current state allows it.
    pub fn set_job_state(&mut self, id: i64, to: JobState, error: Option<&str>) -> Result<()> {
        let tx = self.write()?;
        let from: String = tx
            .query_row("SELECT state FROM jobs WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound("job", id))?;
        let from: JobState = parse(from)?;
        if !from.can_move_to(to) {
            return Err(Error::Move {
                what: "job",
                id,
                from: from.to_string(),
                to: to.to_string(),
            });
        }
        let now = now_ms();
        tx.execute(
            "UPDATE jobs SET state = ?2, error = ?3,
                 started_ms = CASE WHEN ?2 = 'open' THEN COALESCE(started_ms, ?4) ELSE started_ms END,
                 ended_ms = CASE WHEN ?2 IN ('published', 'failed', 'stopped', 'withdrawn') THEN ?4 ELSE NULL END
             WHERE id = ?1",
            params![id, to.as_str(), error, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_xq_id(&mut self, id: i64, xq: Option<i64>) -> Result<()> {
        self.conn
            .execute("UPDATE jobs SET xq_id = ?2 WHERE id = ?1", params![id, xq])?;
        Ok(())
    }

    /// Removes a job that has not been published and has never run, with its tasks.
    pub fn forget_job(&mut self, id: i64) -> Result<()> {
        let tx = self.write()?;
        tx.execute("DELETE FROM events WHERE job = ?1", [id])?;
        let n = tx.execute("DELETE FROM jobs WHERE id = ?1 AND state = 'added'", [id])?;
        if n == 0 {
            return Err(Error::Conflict(format!("job {id} is not a new job")));
        }
        tx.execute(
            "DELETE FROM titles WHERE id NOT IN (SELECT title FROM jobs)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ---------------------------------------------------------------- tasks

    /// Records the job's tasks; ones already recorded keep their state.
    pub fn ensure_tasks(&mut self, job: i64, tasks: &[NewTask]) -> Result<()> {
        let tx = self.write()?;
        for t in tasks {
            tx.execute(
                "INSERT INTO tasks (job, kind, ordinal, start_frame, frames, state) VALUES (?1, ?2, ?3, ?4, ?5, 'planned')
                 ON CONFLICT (job, kind, ordinal) DO NOTHING",
                params![job, t.kind.as_str(), t.ordinal, t.start_frame.map(|n| n as i64), t.frames.map(|n| n as i64)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn tasks(&self, job: i64) -> Result<Vec<TaskRow>> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE job = ?1 ORDER BY kind, ordinal");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([job], task_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(finish_task).collect()
    }

    pub fn task(&self, id: i64) -> Result<TaskRow> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1");
        let raw = self
            .conn
            .query_row(&sql, [id], task_row)
            .optional()?
            .ok_or(Error::NotFound("task", id))?;
        finish_task(raw)
    }

    fn move_task(
        tx: &Transaction,
        id: i64,
        epoch: Option<i64>,
        to: TaskState,
    ) -> Result<TaskState> {
        let (state, now): (String, i64) = tx
            .query_row("SELECT state, epoch FROM tasks WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
            .ok_or(Error::NotFound("task", id))?;
        if let Some(held) = epoch
            && held != now
        {
            return Err(Error::Stale {
                task: id,
                held,
                now,
            });
        }
        let from: TaskState = parse(state)?;
        if !from.can_move_to(to) {
            return Err(Error::Move {
                what: "task",
                id,
                from: from.to_string(),
                to: to.to_string(),
            });
        }
        Ok(from)
    }

    /// Hands a planned task to `host`. The new epoch must accompany every later report.
    pub fn lease(&mut self, id: i64, host: &str) -> Result<i64> {
        let tx = self.write()?;
        Self::move_task(&tx, id, None, TaskState::Leased)?;
        tx.execute(
            "UPDATE tasks SET state = 'leased', host = ?2, epoch = epoch + 1, started_ms = NULL, ended_ms = NULL WHERE id = ?1",
            params![id, host],
        )?;
        let epoch = tx.query_row("SELECT epoch FROM tasks WHERE id = ?1", [id], |r| r.get(0))?;
        tx.commit()?;
        Ok(epoch)
    }

    pub fn started(&mut self, id: i64, epoch: i64) -> Result<()> {
        let tx = self.write()?;
        Self::move_task(&tx, id, Some(epoch), TaskState::Running)?;
        tx.execute(
            "UPDATE tasks SET state = 'running', started_ms = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The result is here, as `artifact` (none for a task that makes no file), not yet checked.
    pub fn returned(&mut self, id: i64, epoch: i64, artifact: Option<&Artifact>) -> Result<()> {
        let tx = self.write()?;
        Self::record_return(&tx, id, epoch, artifact)?;
        tx.commit()?;
        Ok(())
    }

    fn record_return(
        tx: &Transaction<'_>,
        id: i64,
        epoch: i64,
        artifact: Option<&Artifact>,
    ) -> Result<()> {
        Self::move_task(tx, id, Some(epoch), TaskState::Returned)?;
        tx.execute("UPDATE tasks SET state = 'returned' WHERE id = ?1", [id])?;
        let Some(artifact) = artifact else {
            return Ok(());
        };
        tx.execute(
            "INSERT INTO artifacts (task, host, path, size, xxh3, at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (task) DO UPDATE SET host = ?2, path = ?3, size = ?4, xxh3 = ?5, at_ms = ?6",
            params![id, artifact.host, bytes(&artifact.path), artifact.size as i64, artifact.xxh3, now_ms()],
        )?;
        Ok(())
    }

    pub fn verified(&mut self, id: i64, epoch: i64) -> Result<()> {
        let tx = self.write()?;
        Self::record_verified(&tx, id, epoch)?;
        tx.commit()?;
        Ok(())
    }

    /// Commit an acknowledged checksum and its result together. No restart needs to read a
    /// remote path from the coordinator to recover an intermediate returned state.
    pub fn return_verified(
        &mut self,
        id: i64,
        epoch: i64,
        artifact: Option<&Artifact>,
    ) -> Result<()> {
        let tx = self.write()?;
        Self::record_return(&tx, id, epoch, artifact)?;
        Self::record_verified(&tx, id, epoch)?;
        tx.commit()?;
        Ok(())
    }

    fn record_verified(tx: &Transaction<'_>, id: i64, epoch: i64) -> Result<()> {
        Self::move_task(tx, id, Some(epoch), TaskState::Verified)?;
        tx.execute(
            "UPDATE tasks SET state = 'verified', ended_ms = ?2, failure_class = NULL, error = NULL WHERE id = ?1",
            params![id, now_ms()],
        )?;
        tx.execute("DELETE FROM task_capability_failures WHERE task = ?1", [id])?;
        Ok(())
    }

    /// Counts a failed attempt. Back to `planned` while the class allows more, else `failed`.
    pub fn failed(
        &mut self,
        id: i64,
        epoch: i64,
        class: FailureClass,
        error: &str,
    ) -> Result<TaskState> {
        let tx = self.write()?;
        Self::move_task(&tx, id, Some(epoch), TaskState::Failed)?;
        let attempts: i64 =
            tx.query_row("SELECT attempts + 1 FROM tasks WHERE id = ?1", [id], |r| {
                r.get(0)
            })?;
        let to = if attempts as u32 >= class.attempts() {
            TaskState::Failed
        } else {
            TaskState::Planned
        };
        tx.execute(
            "UPDATE tasks SET state = ?2, attempts = ?3, failure_class = ?4, error = ?5, ended_ms = ?6 WHERE id = ?1",
            params![id, to.as_str(), attempts, class.as_str(), error, now_ms()],
        )?;
        Self::keep_failure(&tx, id, class, error)?;
        tx.execute("DELETE FROM artifacts WHERE task = ?1", [id])?;
        tx.commit()?;
        Ok(to)
    }

    /// Puts a task back in the queue without counting an attempt: it was cancelled or lost.
    pub fn release(&mut self, id: i64, epoch: i64) -> Result<()> {
        let tx = self.write()?;
        Self::release_task(&tx, id, epoch)?;
        tx.commit()?;
        Ok(())
    }

    fn release_task(tx: &Transaction<'_>, id: i64, epoch: i64) -> Result<()> {
        Self::move_task(tx, id, Some(epoch), TaskState::Planned)?;
        tx.execute(
            "UPDATE tasks SET state = 'planned', host = NULL WHERE id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM artifacts WHERE task = ?1", [id])?;
        Ok(())
    }

    /// Back to `planned`: every task of the job that was handed out and not verified (after a
    /// crash, when nothing runs them any more), and verified ones whose result `lost` says is gone.
    /// With `failed`, failed tasks too, with their attempts reset (a retry of the whole job).
    pub fn replan(&mut self, job: i64, lost: &[i64], failed: bool) -> Result<usize> {
        let tx = self.write()?;
        let mut n = tx.execute(
            "UPDATE tasks SET state = 'planned', host = NULL WHERE job = ?1 AND state IN ('leased', 'running', 'returned')",
            [job],
        )?;
        for id in lost {
            n += tx.execute(
                "UPDATE tasks SET state = 'planned', host = NULL WHERE id = ?1 AND job = ?2",
                params![id, job],
            )?;
            tx.execute("DELETE FROM artifacts WHERE task = ?1", [id])?;
        }
        if failed {
            n += tx.execute(
                "UPDATE tasks SET state = 'planned', host = NULL, attempts = 0 WHERE job = ?1 AND state = 'failed'",
                [job],
            )?;
        }
        tx.execute(
            "DELETE FROM artifacts WHERE task IN (SELECT id FROM tasks WHERE job = ?1 AND state != 'verified')",
            [job],
        )?;
        tx.commit()?;
        Ok(n)
    }

    pub fn artifact(&self, task: i64) -> Result<Option<Artifact>> {
        Ok(self
            .conn
            .query_row(
                "SELECT host, path, size, xxh3 FROM artifacts WHERE task = ?1",
                [task],
                |r| {
                    Ok(Artifact {
                        host: r.get(0)?,
                        path: path(r.get(1)?),
                        size: r.get::<_, i64>(2)? as u64,
                        xxh3: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    // ---------------------------------------------------------------- publishing

    /// Step one of a commit (legacy plan.md E6): the checked part file is recorded before it is
    /// linked into place.
    pub fn begin_publish(&mut self, intent: &Intent) -> Result<()> {
        self.conn.execute(
            "INSERT INTO intents (job, part, target, size, xxh3, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (job) DO UPDATE SET part = ?2, target = ?3, size = ?4, xxh3 = ?5, created_ms = ?6",
            params![intent.job, bytes(&intent.part), bytes(&intent.target), intent.size as i64, intent.xxh3, now_ms()],
        )?;
        Ok(())
    }

    /// The last step: the job is published with this receipt, and its intent is closed.
    pub fn finish_publish(&mut self, job: i64) -> Result<()> {
        let backups = self.backups.clone();
        let tx = self.write()?;
        let (target, size, xxh3): (Vec<u8>, i64, String) = tx
            .query_row(
                "SELECT target, size, xxh3 FROM intents WHERE job = ?1",
                [job],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound("publish intent for job", job))?;
        let from: JobState =
            parse(tx.query_row("SELECT state FROM jobs WHERE id = ?1", [job], |r| r.get(0))?)?;
        if !from.can_move_to(JobState::Published) {
            return Err(Error::Move {
                what: "job",
                id: job,
                from: from.to_string(),
                to: "published".into(),
            });
        }
        let at_ms = now_ms();
        Self::settle_replacement(&tx, job, at_ms)?;
        tx.execute(
            "UPDATE jobs SET state = 'published', published_size = ?2, published_xxh3 = ?3, ended_ms = ?4, error = NULL WHERE id = ?1",
            params![job, size, xxh3, at_ms],
        )?;
        tx.execute("DELETE FROM intents WHERE job = ?1", [job])?;
        tx.execute(
            "INSERT INTO scratch_releases (job, host) SELECT ?1, name FROM hosts WHERE true ON CONFLICT DO NOTHING",
            [job],
        )?;
        let body = serde_json::json!({
            "state": "published", "path": xdis_core::path_serde::PathBytes(&path(target)),
        });
        Self::write_events(&tx, at_ms, [("job", Some(job), &body)])?;
        let receipt = Self::receipt_of(&tx, job, size as u64, &xxh3, at_ms)?;
        if let Some(backups) = &backups
            && let Err(error) = backups.record(&receipt)
        {
            // The file is published all the same.
            eprintln!("xdis2: job {job}: its receipt was not written: {error}");
        }
        tx.commit()?;
        Ok(())
    }

    /// Drops an intent whose publish was rolled back.
    pub fn abandon_publish(&mut self, job: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM intents WHERE job = ?1", [job])?;
        Ok(())
    }

    pub fn intents(&self) -> Result<Vec<Intent>> {
        let mut stmt = self
            .conn
            .prepare("SELECT job, part, target, size, xxh3 FROM intents ORDER BY job")?;
        let rows = stmt.query_map([], |r| {
            Ok(Intent {
                job: r.get(0)?,
                part: path(r.get(1)?),
                target: path(r.get(2)?),
                size: r.get::<_, i64>(3)? as u64,
                xxh3: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The receipt of a published file: its size and xxh3-128.
    pub fn receipt(&self, job: i64) -> Result<Option<(u64, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT published_size, published_xxh3 FROM jobs WHERE id = ?1 AND state = 'published'",
                [job],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)),
            )
            .optional()?)
    }

    // ---------------------------------------------------------------- events

    /// Keeps an event for the monitor's log and late subscribers. The newest 10,000 are kept.
    pub fn event(&mut self, kind: &str, job: Option<i64>, body: &serde_json::Value) -> Result<i64> {
        self.append_events([(kind, job, body)])
    }

    pub fn append_events<'a>(
        &mut self,
        events: impl IntoIterator<Item = (&'a str, Option<i64>, &'a serde_json::Value)>,
    ) -> Result<i64> {
        let tx = self.write()?;
        let seq = Self::write_events(&tx, now_ms(), events)?;
        tx.commit()?;
        Ok(seq)
    }

    fn write_events<'a>(
        tx: &Transaction<'_>,
        at_ms: i64,
        events: impl IntoIterator<Item = (&'a str, Option<i64>, &'a serde_json::Value)>,
    ) -> Result<i64> {
        let mut seq = 0;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO events (at_ms, kind, job, body) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (kind, job, body) in events {
                insert.execute(params![at_ms, kind, job, body.to_string()])?;
                seq = tx.last_insert_rowid();
            }
        }
        if seq > 0 {
            tx.execute("DELETE FROM events WHERE seq <= ?1 - 10000", [seq])?;
        }
        Ok(seq)
    }

    /// Oldest retained sequence and high water mark. A deleted event never reuses its sequence.
    pub fn event_bounds(&self) -> Result<(i64, i64)> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(min(seq), 0),
                    COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'events'), 0)
             FROM events",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    pub fn recent_notices(&self, limit: usize) -> Result<Vec<Event>> {
        let mut events = self.read_events(
            "SELECT seq, at_ms, kind, job, body FROM events
             WHERE kind != 'monitor' ORDER BY seq DESC LIMIT ?1",
            [limit as i64],
        )?;
        events.reverse();
        Ok(events)
    }

    /// Events after `since`, oldest first.
    pub fn events(&self, since: i64, limit: usize) -> Result<Vec<Event>> {
        self.read_events(
            "SELECT seq, at_ms, kind, job, body FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            params![since, limit as i64],
        )
    }

    fn read_events(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let rows = stmt.query_map(params, |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|r| {
            let (seq, at, kind, job, body) = r?;
            let body = serde_json::from_str(&body).map_err(|e| Error::Corrupt(e.to_string()))?;
            Ok(Event {
                seq,
                at_ms: at,
                kind,
                job,
                body,
            })
        })
        .collect()
    }
}

#[cfg(test)]
mod tests;
