//! Durable handoff from the fleet ledger to xq.

use super::*;

pub type SubmissionBuilder<'a> = &'a mut dyn FnMut(&[(usize, i64)]) -> Result<String>;

/// One job's frames and bytes, for its queue's totals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedJob {
    pub id: i64,
    pub queue: String,
    pub total_frames: u64,
    pub source_bytes: u64,
    /// The output's size once it is published.
    pub published_bytes: Option<u64>,
    /// The size of the checked chunks.
    pub verified_bytes: u64,
    /// When the job ended, if it has.
    pub ended_ms: Option<i64>,
}

/// A file of a title that is added.
pub struct NewFile<'a> {
    pub spec: &'a Spec,
    pub identity: &'a str,
    pub video_key: &'a str,
    pub publication: Option<&'a LegacyPublication>,
    pub replace: Option<&'a Replaced>,
}

pub struct LegacyPublication {
    pub size: u64,
    pub xxh3: String,
    pub published_ms: i64,
    pub receipt: PathBuf,
}

impl Store {
    /// Adds an entire title in one transaction. A request created here survives the client
    /// exiting between submitting to xq and recording its reply.
    pub fn add_title_jobs<'a>(
        &mut self,
        name: &str,
        queue: &str,
        recipe: Option<&str>,
        files: impl IntoIterator<Item = NewFile<'a>>,
        submission: Option<(&str, SubmissionBuilder<'_>)>,
    ) -> Result<Vec<Added>> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO titles (name, queue, recipe, added_ms) VALUES (?1, ?2, ?3, ?4)",
            params![name, queue, recipe, now_ms()],
        )?;
        let title = tx.last_insert_rowid();
        let mut added = Vec::new();
        let mut enroll = Vec::new();
        for (index, file) in files.into_iter().enumerate() {
            let a = Self::insert_job(
                &tx,
                title,
                file.spec,
                file.identity,
                file.video_key,
                file.replace,
            )?;
            if let Some(publication) = file.publication {
                Self::adopt_legacy_publication(&tx, a.id(), publication)?;
            }
            if submission.is_some()
                && tx.query_row(
                    "SELECT xq_id IS NULL AND state IN ('added', 'preparing', 'ready', 'stopped', 'failed')
                     FROM jobs WHERE id = ?1",
                    [a.id()],
                    |r| r.get::<_, bool>(0),
                )?
            {
                enroll.push((index, a.id()));
            }
            added.push(a);
        }
        if let Some((key, request)) = submission
            && !enroll.is_empty()
        {
            tx.execute(
                "INSERT INTO queue_submissions (key, queue, request) VALUES (?1, ?2, ?3)",
                params![key, queue, request(&enroll)?],
            )?;
            for (ordinal, (index, id)) in enroll.into_iter().enumerate() {
                tx.execute(
                    "INSERT INTO queue_submission_jobs (submission, ordinal, job, created) VALUES (?1, ?2, ?3, ?4)",
                    params![key, ordinal as i64, id, matches!(added[index], Added::New(_))],
                )?;
            }
        }
        tx.execute(
            "DELETE FROM titles WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM jobs WHERE title = ?1)",
            [title],
        )?;
        tx.commit()?;
        Ok(added)
    }

    fn adopt_legacy_publication(
        tx: &Transaction<'_>,
        job: i64,
        publication: &LegacyPublication,
    ) -> Result<()> {
        let size = i64::try_from(publication.size)
            .map_err(|_| Error::Conflict("legacy output is too large".into()))?;
        let now = now_ms();
        let changed = tx.execute(
            "UPDATE jobs SET state = 'published', published_size = ?2, published_xxh3 = ?3, ended_ms = ?4
             WHERE id = ?1 AND state = 'added' AND xq_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM tasks WHERE job = ?1)
               AND NOT EXISTS (SELECT 1 FROM queue_submission_jobs WHERE job = ?1)",
            params![job, size, publication.xxh3, publication.published_ms],
        )?;
        if changed == 0 {
            let already_saved: bool = tx.query_row(
                "SELECT COALESCE(state = 'published' AND published_size = ?2 AND published_xxh3 = ?3, 0)
                 FROM jobs WHERE id = ?1", params![job, size, publication.xxh3], |r| r.get(0),
            )?;
            if !already_saved {
                return Err(Error::Conflict(format!(
                    "cannot import a legacy publication for active job {job}"
                )));
            }
            return Ok(());
        }
        let body = serde_json::json!({
            "state": "published", "legacy_receipt": xdis_core::path_serde::PathBytes(&publication.receipt),
        });
        Self::write_events(tx, now, [("job", Some(job), &body)])?;
        Ok(())
    }

    pub fn submissions(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, request FROM queue_submissions ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn xq_ids(&self, socket: &Path, history: bool) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT xq_id FROM jobs WHERE xq_id IS NOT NULL AND (xq_socket IS NULL OR xq_socket = ?1)
                 AND (?2 OR state NOT IN ('published', 'withdrawn')) ORDER BY xq_id",
        )?;
        Ok(stmt
            .query_map(params![bytes(socket), history], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Resolves a submission once. A concurrent replay can safely commit the same acknowledgement.
    pub fn finish_submission(
        &mut self,
        key: &str,
        socket: &Path,
        ids: Option<&[i64]>,
    ) -> Result<()> {
        let tx = self.write()?;
        let Some(queue) = tx
            .query_row(
                "SELECT queue FROM queue_submissions WHERE key = ?1",
                [key],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(());
        };
        let jobs: Vec<(i64, bool)> = tx
            .prepare(
                "SELECT job, created FROM queue_submission_jobs WHERE submission = ?1 ORDER BY ordinal",
            )?
            .query_map([key], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM queue_submissions WHERE key = ?1", [key])?;
        if let Some(ids) = ids {
            if ids.len() != jobs.len() {
                return Err(Error::Corrupt(format!(
                    "xq returned {} ids for {} jobs",
                    ids.len(),
                    jobs.len()
                )));
            }
            for ((job, _), xq) in jobs.into_iter().zip(ids) {
                tx.execute(
                    "UPDATE jobs SET xq_id = ?1, xq_socket = ?2, queue_override = ?3 WHERE id = ?4",
                    params![xq, bytes(socket), queue, job],
                )?;
            }
        } else {
            for (job, created) in jobs {
                if created {
                    tx.execute("DELETE FROM jobs WHERE id = ?1", [job])?;
                }
            }
            tx.execute(
                "DELETE FROM titles WHERE id NOT IN (SELECT title FROM jobs)",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn submission_pending(&self, job: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM queue_submission_jobs WHERE job = ?1)",
            [job],
            |r| r.get(0),
        )?)
    }

    /// The sizes behind each queue's totals. Cheap enough to ask for every second.
    pub fn encoded_jobs(&self) -> Result<Vec<EncodedJob>> {
        let mut query = self.conn.prepare_cached(
            "SELECT j.id, COALESCE(j.queue_override, t.queue),
                json_extract(j.spec, '$.decision.frames'), json_extract(j.spec, '$.source_id.size'),
                CASE j.state WHEN 'published' THEN COALESCE(j.published_size, 0) END,
                (SELECT COALESCE(SUM(a.size), 0) FROM tasks k JOIN artifacts a ON a.task = k.id
                 WHERE k.job = j.id AND k.kind = 'encode' AND k.state = 'verified'),
                j.ended_ms
             FROM jobs j JOIN titles t ON t.id = j.title WHERE j.state != 'withdrawn'",
        )?;
        let rows = query.query_map([], |r| {
            Ok(EncodedJob {
                id: r.get(0)?,
                queue: r.get(1)?,
                total_frames: r.get::<_, i64>(2)? as u64,
                source_bytes: r.get::<_, i64>(3)? as u64,
                published_bytes: r.get::<_, Option<i64>>(4)?.map(|n| n as u64),
                verified_bytes: r.get::<_, i64>(5)? as u64,
                ended_ms: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn queue_names(&self) -> Result<Vec<String>> {
        Ok(self
            .conn
            .prepare("SELECT name FROM queues WHERE removed = 0 ORDER BY name")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_queue(&mut self, name: &str, policy: &QueuePolicy) -> Result<()> {
        self.ensure_queue(name, policy)?;
        self.conn.execute(
            "UPDATE queues SET priority = ?2, weight = ?3, open = ?4, prepare_ahead = ?5, hosts = ?6, profile = ?7 WHERE name = ?1",
            params![name, policy.priority, policy.weight, policy.open, policy.prepare_ahead,
                policy.hosts.as_ref().map(|h| h.join(",")), policy.profile],
        )?;
        Ok(())
    }

    pub fn queue_in_use(&self, name: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs j JOIN titles t ON t.id = j.title
                            WHERE COALESCE(j.queue_override, t.queue) = ?1
                              AND j.state NOT IN ('published', 'failed', 'withdrawn'))
                 OR EXISTS (SELECT 1 FROM queue_submissions WHERE queue = ?1)",
            [name],
            |r| r.get(0),
        )?)
    }

    pub fn remove_queue(&mut self, name: &str) -> Result<()> {
        // Keep the historical queue name on existing jobs and titles.
        self.conn
            .execute("UPDATE queues SET removed = 1 WHERE name = ?1", [name])?;
        Ok(())
    }

    pub fn move_job_queue(&mut self, job: i64, queue: &str) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "UPDATE jobs SET queue_override = ?2 WHERE id = ?1",
            params![job, queue],
        )?;
        tx.execute("DELETE FROM file_placements WHERE job = ?1", [job])?;
        tx.commit()?;
        Ok(())
    }

    /// Takes jobs that were only a try out of the way, with whatever they published. One that is
    /// still at work stays.
    pub fn discard(&mut self, jobs: &[i64]) -> Result<()> {
        let tx = self.write()?;
        for job in jobs {
            tx.execute(
                "UPDATE jobs SET state = 'withdrawn', error = 'a sample',
                        ended_ms = COALESCE(ended_ms, ?2)
                 WHERE id = ?1 AND state NOT IN ('open', 'muxing')",
                params![job, now_ms()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn withdraw_queued(&mut self, job: i64) -> Result<bool> {
        let tx = self.write()?;
        let changed = tx.execute(
            "UPDATE jobs SET state = 'withdrawn', ended_ms = ?2, error = 'removed from xq'
             WHERE id = ?1 AND state IN ('added', 'preparing', 'ready', 'stopped')
                 AND NOT EXISTS (SELECT 1 FROM intents WHERE job = ?1)",
            params![job, now_ms()],
        )? != 0;
        if changed {
            tx.execute(
                "INSERT INTO scratch_releases (job, host) SELECT ?1, name FROM hosts",
                [job],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn scratch_releases(&self) -> Result<Vec<(i64, String)>> {
        Ok(self
            .conn
            .prepare("SELECT job, host FROM scratch_releases")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn did_release_scratch(&mut self, job: i64, host: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM scratch_releases WHERE job = ?1 AND host = ?2",
            params![job, host],
        )?;
        Ok(())
    }
}
