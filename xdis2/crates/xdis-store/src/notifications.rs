//! Persist the transitions that produce daemon notices in the same ledger as the notices.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::*;

const HOST_OFFLINE_MS: i64 = 5 * 60 * 1000;

impl Store {
    pub fn host_online(&mut self, host: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM host_outages WHERE host = ?1", [host])?;
        Ok(())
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
