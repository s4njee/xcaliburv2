//! The ledger goes to another machine (backlog.md G23.2). The one that is left behind says where it
//! went and is never opened for work again, so that there is one coordinator at any time.

use std::collections::BTreeMap;

use xdis_core::SourceId;

use super::*;

/// The last move of this ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    /// Of this move only, so that a repeated request finds out whether it has happened.
    pub token: String,
    pub host: String,
    /// It went to `host`, and this is what was left behind. Otherwise it came here, to `host`.
    pub away: bool,
    pub at_ms: i64,
    /// What xq is to run after the move, or here again if it does not happen.
    pub queue: String,
}

/// What a ledger must learn on the machine that it came to.
pub struct Arrival<'a> {
    pub token: &'a str,
    /// The names in hosts.toml of the coordinator before, and of this machine.
    pub from: &'a str,
    pub here: &'a str,
    /// The sources as this machine sees them: the same files have another device number.
    pub sources: &'a BTreeMap<i64, SourceId>,
    /// The checked results that are here now, by task.
    pub results: &'a BTreeMap<i64, PathBuf>,
    pub salt: &'a str,
}

/// A checked result that the coordinator itself keeps, or will keep when it is `host`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub task: TaskRow,
    pub artifact: Artifact,
}

const UNFINISHED: &str = "SELECT id FROM jobs WHERE state NOT IN ('published', 'withdrawn')";

impl Store {
    pub fn moved(&self) -> Result<Option<Moved>> {
        Ok(self
            .conn
            .query_row(
                "SELECT token, host, away, at_ms, queue FROM moves",
                [],
                |row| {
                    Ok(Moved {
                        token: row.get(0)?,
                        host: row.get(1)?,
                        away: row.get(2)?,
                        at_ms: row.get(3)?,
                        queue: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    pub(crate) fn require_here(&self) -> Result<()> {
        match self.moved()? {
            Some(moved) if moved.away => Err(Error::Conflict(format!(
                "the ledger moved to {} on {}; use xdis2 there. If that move did not finish, \
                 `xdis2 coordinator move {0}` ends it",
                moved.host,
                format_utc_ms(moved.at_ms)
            ))),
            _ => Ok(()),
        }
    }

    /// Nothing works with this ledger from now on.
    pub fn leave(&mut self, host: &str, token: &str, queue: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO moves (one, token, host, away, at_ms, queue)
             VALUES (1, ?1, ?2, 1, ?3, ?4)",
            params![token, host, now_ms(), queue],
        )?;
        Ok(())
    }

    /// The move did not happen.
    pub fn stay(&mut self) -> Result<()> {
        self.conn.execute("DELETE FROM moves WHERE away = 1", [])?;
        Ok(())
    }

    /// The checked results of unfinished jobs that are on the coordinator, or on `host`, which
    /// collects them for its own mux.
    pub fn kept_results(&self, host: &str) -> Result<Vec<Kept>> {
        let ids: Vec<i64> = self
            .conn
            .prepare(&format!(
                "SELECT t.id FROM tasks t JOIN artifacts a ON a.task = t.id
                 WHERE t.state IN ('verified', 'returned') AND t.job IN ({UNFINISHED})
                   AND NOT EXISTS (SELECT 1 FROM mux_placements p
                                   WHERE p.job = t.job AND p.remote = 1 AND p.host != ?1)
                 ORDER BY t.id"
            ))?
            .query_map([host], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut kept = Vec::new();
        for id in ids {
            kept.extend(self.artifact(id)?.map(|artifact| Kept {
                task: self.task(id).expect("just listed"),
                artifact,
            }));
        }
        Ok(kept)
    }

    /// Makes the ledger fit the machine that it came to, in one transaction. Results that did not
    /// come along are planned again. Says how many these are.
    pub fn arrive(&mut self, arrival: &Arrival) -> Result<usize> {
        let kept = self.kept_results(arrival.here)?;
        let mut specs = Vec::new();
        for (&job, &source_id) in arrival.sources {
            let row = self.job(job)?;
            let mut spec = row.spec.clone();
            spec.source_id = source_id;
            // One of another build's pipeline, or of a redo, is not computed from the spec alone.
            let (identity, key) = (
                row.identity == row.spec.identity(arrival.salt),
                row.video_key == row.spec.video_key(arrival.salt),
            );
            let identity = identity.then(|| spec.identity(arrival.salt));
            let key = key.then(|| spec.video_key(arrival.salt));
            let text = serde_json::to_string(&spec).map_err(|e| Error::Corrupt(e.to_string()))?;
            specs.push((job, text, identity, key));
        }
        let now = now_ms();
        let tx = self.write()?;
        for (job, spec, identity, key) in specs {
            tx.execute(
                "UPDATE jobs SET spec = ?2, identity = COALESCE(?3, identity),
                     video_key = COALESCE(?4, video_key) WHERE id = ?1",
                params![job, spec, identity, key],
            )?;
        }
        let mut again = 0;
        for Kept { task, .. } in kept {
            if let Some(path) = arrival.results.get(&task.id) {
                tx.execute(
                    "UPDATE artifacts SET host = ?2, path = ?3 WHERE task = ?1",
                    params![task.id, arrival.here, bytes(path)],
                )?;
                continue;
            }
            again += 1;
            tx.execute("DELETE FROM artifacts WHERE task = ?1", [task.id])?;
            tx.execute(
                "UPDATE tasks SET state = 'planned', host = NULL, started_ms = NULL, ended_ms = NULL
                 WHERE id = ?1",
                [task.id],
            )?;
            // The joined file is there, or it is made of all the parts again.
            tx.execute(
                "UPDATE jobs SET state = 'open' WHERE id = ?1 AND state = 'muxing'",
                [task.job],
            )?;
        }
        tx.execute(
            &format!(
                "UPDATE mux_placements SET host = ?2, remote = 0
                 WHERE host IN (?1, ?2) AND (remote = 0 OR host = ?2) AND job IN ({UNFINISHED})"
            ),
            [arrival.from, arrival.here],
        )?;
        // The coordinator reads its sources where they are, and other machines are asked again.
        tx.execute(
            "DELETE FROM source_cache WHERE host IN (?1, ?2)",
            [arrival.from, arrival.here],
        )?;
        tx.execute("DELETE FROM queue_submissions", [])?;
        tx.execute(
            &format!("UPDATE jobs SET xq_id = NULL, xq_socket = NULL WHERE id IN ({UNFINISHED})"),
            [],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO moves (one, token, host, away, at_ms, queue)
             VALUES (1, ?1, ?2, 0, ?3, '[]')",
            params![arrival.token, arrival.here, now],
        )?;
        let (from, here) = (arrival.from, arrival.here);
        let message = format!("the coordinator moved from {from} to {here}");
        let body = serde_json::json!({ "message": message });
        Self::write_events(&tx, now, [("log", None, &body)])?;
        tx.commit()?;
        Ok(again)
    }

    /// What the host's agent last said of itself, as JSON.
    pub fn facts(&self, host: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT facts FROM hosts WHERE name = ?1", [host], |row| {
                row.get(0)
            })
            .optional()?
            .flatten())
    }

    /// xq runs these jobs now: `(job, xq's number)`.
    pub fn queued_as(&mut self, socket: &Path, jobs: &[(i64, i64)]) -> Result<()> {
        let tx = self.write()?;
        for (job, xq) in jobs {
            tx.execute(
                "UPDATE jobs SET xq_id = ?2, xq_socket = ?3 WHERE id = ?1",
                params![job, xq, bytes(socket)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Everything goes into the file itself, for a copy of it.
    pub fn close(self) -> Result<()> {
        self.conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}
