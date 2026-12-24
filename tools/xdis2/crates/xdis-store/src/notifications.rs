//! Persist the transitions that produce daemon notices in the same ledger as the notices.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::*;

/// See [`Store::host_speed`].
#[derive(Clone, Copy, Debug)]
pub struct HostSpeed {
    /// Frames a second of one chunk.
    pub usual: Option<f64>,
    pub running_ms: u64,
}

const HOST_OFFLINE_MS: i64 = 5 * 60 * 1000;

impl Store {
    /// The notice that an outage is over, if it was told.
    pub fn host_online(&mut self, host: &str) -> Result<Option<Value>> {
        let tx = self.write()?;
        let told = tx
            .query_row(
                "DELETE FROM host_outages WHERE host = ?1 RETURNING notified",
                [host],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        let notice = told.then(
            || json!({"kind": "host-online", "host": host, "message": format!("{host} is back")}),
        );
        if let Some(body) = &notice {
            Self::write_events(&tx, now_ms(), [("notification", None, body)])?;
        }
        tx.commit()?;
        Ok(notice)
    }

    /// What needs a person now, by its key.
    pub fn concerns(&self) -> Result<BTreeMap<String, String>> {
        let mut query = self
            .conn
            .prepare_cached("SELECT key, message FROM concerns")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Says that something is wrong, or no longer is. The notice is there only when that is new:
    /// one for each cause, and one when it is over.
    pub fn concern(
        &mut self,
        key: &str,
        host: Option<&str>,
        message: Option<&str>,
    ) -> Result<Option<Value>> {
        let tx = self.write()?;
        let known: Option<String> = tx
            .query_row("SELECT message FROM concerns WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        let (kind, text) = match (&known, message) {
            (None, None) => return Ok(None),
            (Some(known), Some(now)) => {
                if known != now {
                    tx.execute(
                        "UPDATE concerns SET message = ?2 WHERE key = ?1",
                        [key, now],
                    )?;
                    tx.commit()?;
                }
                return Ok(None);
            }
            (None, Some(now)) => {
                tx.execute(
                    "INSERT INTO concerns (key, since_ms, message) VALUES (?1, ?2, ?3)",
                    params![key, now_ms(), now],
                )?;
                ("attention", now.to_owned())
            }
            (Some(known), None) => {
                tx.execute("DELETE FROM concerns WHERE key = ?1", [key])?;
                ("attention-over", format!("over: {known}"))
            }
        };
        let notice = json!({"kind": kind, "subject": key, "host": host, "message": text});
        Self::write_events(&tx, now_ms(), [("notification", None, &notice)])?;
        tx.commit()?;
        Ok(Some(notice))
    }

    /// What published files are of their sources: this queue's, or else all.
    pub fn size_ratio(&self, queue: &str) -> Result<Option<f64>> {
        let ratio = |only: Option<&str>| {
            self.conn.query_row(
                "SELECT SUM(CAST(j.published_size AS REAL))
                    / SUM(CAST(json_extract(j.spec, '$.source_id.size') AS REAL))
                 FROM jobs j JOIN titles t ON t.id = j.title
                 WHERE j.state = 'published' AND j.published_size > 0
                    AND (?1 IS NULL OR COALESCE(j.queue_override, t.queue) = ?1)",
                [only],
                |r| r.get::<_, Option<f64>>(0),
            )
        };
        Ok(match ratio(Some(queue))? {
            Some(own) => Some(own),
            None => ratio(None)?,
        })
    }

    /// How fast `host` was with its last chunks of `job`, and how long `task` runs by now.
    pub fn host_speed(&self, host: &str, job: i64, task: i64) -> Result<HostSpeed> {
        let mut speeds = self
            .conn
            .prepare_cached(
                "SELECT frames * 1000.0 / (ended_ms - started_ms) FROM tasks
                 WHERE host = ?1 AND job = ?2 AND kind = 'encode' AND state = 'verified'
                    AND ended_ms > started_ms AND frames > 0
                 ORDER BY ended_ms DESC LIMIT 8",
            )?
            .query_map(params![host, job], |r| r.get::<_, f64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        speeds.sort_by(f64::total_cmp);
        let started: Option<i64> =
            self.conn
                .query_row("SELECT started_ms FROM tasks WHERE id = ?1", [task], |r| {
                    r.get(0)
                })?;
        Ok(HostSpeed {
            // Two or fewer say little.
            usual: (speeds.len() > 2).then(|| speeds[speeds.len() / 2]),
            running_ms: started.map_or(0, |at| (now_ms() - at).max(0) as u64),
        })
    }

    pub fn host_offline(
        &mut self,
        host: &str,
        observed_since_ms: i64,
        at_ms: i64,
        reason: Option<&str>,
    ) -> Result<Option<Value>> {
        let recorded: Option<(i64, bool)> = self
            .conn
            .query_row(
                "SELECT since_ms, notified FROM host_outages WHERE host = ?1",
                [host],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (since_ms, notified) = recorded.unwrap_or((observed_since_ms, false));
        // After a coordinator restart, let the first connection attempt confirm the host is
        // still unavailable before sending a notice for a previously recorded outage.
        let due = reason.is_some() && !notified && at_ms.saturating_sub(since_ms) > HOST_OFFLINE_MS;
        if recorded.is_some() && !due {
            return Ok(None);
        }
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO host_outages (host, since_ms, notified) VALUES (?1, ?2, ?3)
             ON CONFLICT (host) DO UPDATE SET notified = excluded.notified",
            params![host, since_ms, due],
        )?;
        let notice = due.then(|| {
            json!({
                "kind": "host-offline", "host": host, "since_ms": since_ms,
                "reason": reason, "message": "offline for more than five minutes",
            })
        });
        if let Some(body) = &notice {
            Self::write_events(&tx, at_ms, [("notification", None, body)])?;
        }
        tx.commit()?;
        Ok(notice)
    }

    /// Reports transitions of managed queues. An absent xq group is removed silently.
    pub fn queue_activity(
        &mut self,
        socket: &Path,
        managed: &BTreeSet<String>,
        live: &BTreeSet<String>,
    ) -> Result<Vec<Value>> {
        let socket = bytes(socket);
        let before = self
            .conn
            .prepare_cached("SELECT queue FROM busy_queues WHERE socket = ?1")?
            .query_map([socket], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        let busy: BTreeSet<_> = managed.intersection(live).cloned().collect();
        if before == busy {
            return Ok(Vec::new());
        }
        let tx = self.write()?;
        for queue in busy.difference(&before) {
            tx.execute(
                "INSERT INTO busy_queues (socket, queue) VALUES (?1, ?2)",
                params![socket, queue],
            )?;
        }
        let mut notices = Vec::new();
        for queue in before.difference(&busy) {
            tx.execute(
                "DELETE FROM busy_queues WHERE socket = ?1 AND queue = ?2",
                params![socket, queue],
            )?;
            if managed.contains(queue) {
                notices.push(json!({
                    "kind": "queue-finished", "queue": queue, "message": format!("queue {queue} finished"),
                }));
            }
        }
        Self::write_events(
            &tx,
            now_ms(),
            notices.iter().map(|body| ("notification", None, body)),
        )?;
        tx.commit()?;
        Ok(notices)
    }
}
