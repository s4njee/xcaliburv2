//! What `xdis2 report` is made from (backlog.md G24).

use rusqlite::{OptionalExtension, Transaction, params};
use xdis_core::{FailureClass, TaskKind, settings::Video};

use crate::{Result, Store, now_ms, parse};

/// A job that is larger than the others of its title.
#[derive(Clone, Debug, PartialEq)]
pub struct Oversize {
    /// How many times the usual size.
    pub times: f64,
    /// The chunks to blame by their number, with the same for each. The worst is first.
    pub chunks: Vec<(u32, f64)>,
}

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

    /// Frames a second of one slot of `host` with its last chunks of `job`, or else of jobs with
    /// the same picture size and encoder settings. The middle of up to eight.
    pub fn chunk_speed(&self, host: &str, job: i64) -> Result<Option<f64>> {
        let speeds = |others: bool| -> Result<Vec<f64>> {
            let like = if others {
                "k.job IN (SELECT a.id FROM jobs a JOIN jobs b ON b.id = ?2
                    WHERE a.spec ->> '$.decision.height' = b.spec ->> '$.decision.height'
                        AND a.spec -> '$.settings.video' = b.spec -> '$.settings.video')"
            } else {
                "k.job = ?2"
            };
            let mut query = self.conn.prepare_cached(&format!(
                "SELECT k.frames * 1000.0 / (k.ended_ms - k.started_ms) FROM tasks k
                 WHERE k.host = ?1 AND {like} AND k.kind = 'encode' AND k.state = 'verified'
                    AND k.ended_ms > k.started_ms AND k.frames > 0
                 ORDER BY k.ended_ms DESC LIMIT 8"
            ))?;
            let rows = query.query_map(params![host, job], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        let mut found = speeds(false)?;
        if found.is_empty() {
            found = speeds(true)?;
        }
        found.sort_by(f64::total_cmp);
        Ok(found.get(found.len() / 2).copied())
    }

    /// Bytes a second of the last copies to `host`, from the last jobs that had enough of them to
    /// say something.
    pub fn copy_rate(&self, host: &str) -> Result<Option<f64>> {
        let (ms, bytes): (i64, i64) = self.conn.query_row(
            "SELECT COALESCE(SUM(ms), 0), COALESCE(SUM(amount), 0) FROM (
                SELECT ms, amount FROM usage
                WHERE host = ?1 AND what = 'in' AND ms > 0 AND amount >= 64 << 20
                ORDER BY job DESC LIMIT 8)",
            [host],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((ms > 0).then(|| bytes as f64 * 1000.0 / ms as f64))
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

    /// Whether a job comes out much larger than its title's others, going by the encoded chunks
    /// and the bytes for each frame in them. It must have a quarter of its picture, and two others
    /// with the same quality and size must have that too.
    pub fn oversize(&self, job: i64) -> Result<Option<Oversize>> {
        /// Seasons differ by less.
        const MUCH: f64 = 1.6;
        let mut query = self.conn.prepare_cached(
            "SELECT j.id, SUM(a.size) * 1.0 / SUM(t.frames)
             FROM jobs own JOIN jobs j ON j.title = own.title
                AND (j.id = own.id OR j.state NOT IN ('failed', 'stopped', 'withdrawn'))
                AND json_extract(j.spec, '$.settings.video.crf')
                    = json_extract(own.spec, '$.settings.video.crf')
                AND json_extract(j.spec, '$.decision.width')
                    = json_extract(own.spec, '$.decision.width')
             JOIN tasks t ON t.job = j.id AND t.kind = 'encode' AND t.state = 'verified'
             JOIN artifacts a ON a.task = t.id
             WHERE own.id = ?1
             GROUP BY j.id
             HAVING SUM(t.frames) * 4 >= json_extract(j.spec, '$.decision.frames')",
        )?;
        let sizes: Vec<(i64, f64)> = query
            .query_map([job], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(own) = sizes
            .iter()
            .find(|(id, _)| *id == job)
            .map(|(_, size)| *size)
        else {
            return Ok(None);
        };
        let mut others: Vec<_> = sizes
            .iter()
            .filter(|(id, _)| *id != job)
            .map(|(_, size)| *size)
            .collect();
        others.sort_by(f64::total_cmp);
        if others.len() < 2 {
            return Ok(None);
        }
        // The larger of the two in the middle.
        let usual = others[others.len() / 2];
        if usual <= 0.0 || own < usual * MUCH {
            return Ok(None);
        }
        let mut query = self.conn.prepare_cached(
            "SELECT t.ordinal, a.size, t.frames FROM tasks t JOIN artifacts a ON a.task = t.id
             WHERE t.job = ?1 AND t.kind = 'encode' AND t.state = 'verified' AND t.frames > 0",
        )?;
        let mut chunks: Vec<(u32, i64, f64)> = query
            .query_map([job], |r| {
                let (size, frames): (i64, i64) = (r.get(1)?, r.get(2)?);
                Ok((r.get(0)?, size, size as f64 / frames as f64 / usual))
            })?
            .collect::<rusqlite::Result<_>>()?;
        // First those that add the most bytes, not a short one that is odd.
        chunks.retain(|(_, _, times)| *times >= MUCH);
        let extra = |(_, size, times): &(u32, i64, f64)| *size as f64 * (1.0 - 1.0 / times);
        chunks.sort_by(|a, b| extra(b).total_cmp(&extra(a)));
        let chunks = chunks.into_iter().map(|(n, _, times)| (n, times));
        Ok(Some(Oversize {
            times: own / usual,
            chunks: chunks.collect(),
        }))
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
