//! What `xdis2 report` is made from (backlog.md G24).

use rusqlite::{OptionalExtension, Transaction, params};
use xdis_core::{FailureClass, TaskKind, settings::Video};

use crate::{Result, Store, now_ms, parse};

/// What a host spent on a job beside its tasks' own times.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Used {
    /// Copies to the host, and their bytes.
    In,
    /// Copies from it, and their bytes.
    Out,
    /// Slots that stood empty while the job ran.
    Idle,
    /// Encodes that ran, as slot time.
    Work,
    /// The part of `Work` with a power reading, and its energy in millijoules.
    Power,
}

impl Used {
    const ALL: [Self; 5] = [Self::In, Self::Out, Self::Idle, Self::Work, Self::Power];

    fn name(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
            Self::Idle => "idle",
            Self::Work => "work",
            Self::Power => "power",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    pub job: i64,
    pub host: String,
    pub what: Used,
    pub ms: u64,
    pub amount: u64,
}

/// The finished tasks of one kind on one host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskTimes {
    pub host: String,
    pub kind: TaskKind,
    pub tasks: u64,
    pub ms: u64,
    pub frames: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedTask {
    pub kind: TaskKind,
    pub host: Option<String>,
    pub at_ms: i64,
    pub class: FailureClass,
    pub message: String,
}

/// A finished chunk.
#[derive(Clone, Debug)]
pub struct Encoded {
    pub host: String,
    pub ended_ms: i64,
    pub ms: u64,
    pub frames: u64,
    pub height: u32,
    pub video: Video,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostChange {
    pub host: String,
    pub what: String,
    pub at_ms: i64,
    pub value: String,
    /// `None` for the first value that was seen, which is no change.
    pub before: Option<String>,
}

impl Store {
    pub(crate) fn keep_failure(
        tx: &Transaction<'_>,
        task: i64,
        class: FailureClass,
        message: &str,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO failures (job, kind, host, at_ms, class, message)
             SELECT job, kind, host, ?2, ?3, ?4 FROM tasks WHERE id = ?1",
            params![task, now_ms(), class.as_str(), message],
        )?;
        Ok(())
    }

    /// Adds to what is there.
    pub fn add_usage(&mut self, usage: &[Usage]) -> Result<()> {
        if usage.is_empty() {
            return Ok(());
        }
        let tx = self.write()?;
        for one in usage {
            tx.execute(
                "INSERT INTO usage (job, host, what, ms, amount)
                 SELECT id, ?2, ?3, ?4, ?5 FROM jobs WHERE id = ?1
                 ON CONFLICT (job, host, what) DO UPDATE SET
                    ms = ms + excluded.ms, amount = amount + excluded.amount",
                params![
                    one.job,
                    one.host,
                    one.what.name(),
                    one.ms as i64,
                    one.amount as i64
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn usage(&self, job: i64) -> Result<Vec<Usage>> {
        let mut query = self
            .conn
            .prepare_cached("SELECT host, what, ms, amount FROM usage WHERE job = ?1")?;
        let rows = query.query_map([job], |r| {
            let what: String = r.get(1)?;
            Ok(Usage {
                job,
                host: r.get(0)?,
                what: *Used::ALL
                    .iter()
                    .find(|used| used.name() == what)
                    .expect("the schema checks it"),
                ms: r.get::<_, i64>(2)? as u64,
                amount: r.get::<_, i64>(3)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn task_times(&self, job: i64) -> Result<Vec<TaskTimes>> {
        let mut query = self.conn.prepare_cached(
            "SELECT COALESCE(host, '?'), kind, count(*), SUM(MAX(ended_ms - started_ms, 0)),
                COALESCE(SUM(frames), 0)
             FROM tasks WHERE job = ?1 AND state = 'verified' AND started_ms IS NOT NULL
             GROUP BY 1, 2 ORDER BY 1, 2",
        )?;
        let rows = query
            .query_map([job], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as u64,
                    r.get::<_, i64>(3)? as u64,
                    r.get::<_, i64>(4)? as u64,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(host, kind, tasks, ms, frames)| {
                Ok(TaskTimes {
                    host,
                    kind: parse(kind)?,
                    tasks,
                    ms,
                    frames,
                })
            })
            .collect()
    }

    pub fn failures(&self, job: i64) -> Result<Vec<FailedTask>> {
        let mut query = self.conn.prepare_cached(
            "SELECT kind, host, at_ms, class, message FROM failures WHERE job = ?1 ORDER BY id",
        )?;
        let rows = query
            .query_map([job], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, String>(3)?,
                    r.get(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(kind, host, at_ms, class, message)| {
                Ok(FailedTask {
                    kind: parse(kind)?,
                    host,
                    at_ms,
                    class: parse(class)?,
                    message,
                })
            })
            .collect()
    }

    /// The chunks that were encoded since `since_ms`, the oldest first.
    pub fn encoded_since(&self, since_ms: i64) -> Result<Vec<Encoded>> {
        let mut query = self.conn.prepare(
            "SELECT k.host, k.ended_ms, k.ended_ms - k.started_ms, k.frames,
                json_extract(j.spec, '$.decision.height'), json_extract(j.spec, '$.settings.video')
             FROM tasks k JOIN jobs j ON j.id = k.job
             WHERE k.kind = 'encode' AND k.state = 'verified' AND k.host IS NOT NULL
                AND k.frames > 0 AND k.ended_ms > k.started_ms AND k.ended_ms >= ?1
             ORDER BY k.ended_ms",
        )?;
        let rows = query.query_map([since_ms], |r| {
            Ok(Encoded {
                host: r.get(0)?,
                ended_ms: r.get(1)?,
                ms: r.get::<_, i64>(2)? as u64,
                frames: r.get::<_, i64>(3)? as u64,
                height: r.get(4)?,
                video: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Remembers what a host works with, when it is not what it was.
    pub fn host_uses(&mut self, host: &str, what: &str, value: &str) -> Result<()> {
        let tx = self.write()?;
        let last: Option<String> = tx
            .query_row(
                "SELECT value FROM host_changes WHERE host = ?1 AND what = ?2
                 ORDER BY at_ms DESC LIMIT 1",
                [host, what],
                |r| r.get(0),
            )
            .optional()?;
        if last.as_deref() != Some(value) {
            tx.execute(
                "INSERT OR REPLACE INTO host_changes (host, what, at_ms, value)
                 VALUES (?1, ?2, ?3, ?4)",
                params![host, what, now_ms(), value],
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn host_changes(&self) -> Result<Vec<HostChange>> {
        let mut query = self.conn.prepare(
            "SELECT host, what, at_ms, value,
                LAG(value) OVER (PARTITION BY host, what ORDER BY at_ms)
             FROM host_changes ORDER BY at_ms",
        )?;
        let rows = query.query_map([], |r| {
            Ok(HostChange {
                host: r.get(0)?,
                what: r.get(1)?,
                at_ms: r.get(2)?,
                value: r.get(3)?,
                before: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
