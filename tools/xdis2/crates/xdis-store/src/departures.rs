//! Machines on their way out of the fleet (backlog.md G13.4). A machine that is to be cleaned up
//! is remembered with its own hosts.toml entry until that is done, however long it is away.

use std::collections::BTreeSet;

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Departure {
    pub host: String,
    /// The machine's `[[host]]` entry, as it was in hosts.toml.
    pub entry: String,
    /// Its work has been handed back: only its files are left.
    pub handed_back: bool,
}

impl Store {
    pub fn departures(&self) -> Result<Vec<Departure>> {
        let mut stmt = self
            .conn
            .prepare("SELECT host, entry, handed_back FROM departures ORDER BY host")?;
        let rows = stmt.query_map([], |row| {
            Ok(Departure {
                host: row.get(0)?,
                entry: row.get(1)?,
                handed_back: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_departure(&mut self, departure: &Departure) -> Result<()> {
        self.conn.execute(
            "INSERT INTO departures (host, entry, handed_back) VALUES (?1, ?2, ?3)
             ON CONFLICT (host) DO UPDATE SET entry = excluded.entry, handed_back = excluded.handed_back",
            params![
                departure.host,
                departure.entry,
                departure.handed_back
            ],
        )?;
        Ok(())
    }

    pub fn forget_departure(&mut self, host: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM departures WHERE host = ?1", [host])?;
        Ok(())
    }

    /// Whole-file jobs that were kept to a leaving host may go anywhere again.
    pub fn unpin_files(&mut self, host: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM file_placements WHERE host = ?1 AND job IN
                (SELECT id FROM jobs WHERE state NOT IN ('published', 'withdrawn'))",
            [host],
        )?;
        Ok(())
    }

    /// Moves the muxes of a leaving host to `mux`, for the jobs that have nothing there yet and
    /// nothing on its way (`busy`). Returns the open jobs that still wait for it.
    pub fn move_muxes(
        &mut self,
        host: &str,
        mux: &str,
        coordinator: &str,
        busy: &BTreeSet<i64>,
    ) -> Result<Vec<i64>> {
        let tx = self.write()?;
        let placed: Vec<(i64, bool, bool)> = tx
            .prepare(
                "SELECT p.job, j.state IN ('open', 'muxing'),
                    EXISTS (SELECT 1 FROM tasks t LEFT JOIN artifacts a ON a.task = t.id
                            WHERE t.job = p.job AND t.kind != 'index' AND (a.host = ?1
                               OR (t.host = ?1 AND t.state IN ('leased', 'running', 'returned'))))
                 FROM mux_placements p JOIN jobs j ON j.id = p.job
                 WHERE p.host = ?1 AND j.state NOT IN ('published', 'withdrawn')
                   AND NOT EXISTS (SELECT 1 FROM tasks m WHERE m.job = p.job
                                   AND m.kind = 'mux' AND m.state = 'verified')",
            )?
            .query_map([host], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut waiting = Vec::new();
        for (job, open, used) in placed {
            if used || busy.contains(&job) {
                if open {
                    waiting.push(job);
                }
                continue;
            }
            tx.execute(
                "UPDATE mux_placements SET host = ?2, remote = ?2 != ?3 WHERE job = ?1",
                params![job, mux, coordinator],
            )?;
        }
        tx.commit()?;
        Ok(waiting)
    }

    /// Drops the live settings, timers and outage of a host that left, so that it starts from
    /// hosts.toml if it comes back. Its row stays: finished work and statistics name it.
    pub fn reset_departed(&mut self, host: &str) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "UPDATE hosts SET state = 'active', slots_override = 0, min_free_override = 0,
                slots = COALESCE(file_slots, slots),
                min_free_mib = COALESCE(file_min_free_mib, min_free_mib),
                staging = NULL, cores = NULL, yield = NULL, cpu = NULL,
                bandwidth = NULL, paused_ms = NULL, give_back_ms = NULL
             WHERE name = ?1",
            [host],
        )?;
        for table in ["host_timers", "host_outages"] {
            tx.execute(&format!("DELETE FROM {table} WHERE host = ?1"), [host])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The host's sources are gone, or somewhere its agent no longer looks.
    pub fn forget_sources(&mut self, host: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM source_cache WHERE host = ?1", [host])?;
        Ok(())
    }

    /// Forgets one source that is no longer where it was.
    pub fn forget_source(&mut self, host: &str, key: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM source_cache WHERE host = ?1 AND source_key = ?2",
            params![host, key],
        )?;
        Ok(())
    }

    /// Other tools or another build on the host: what it could not do then, it may do now.
    pub fn forget_capability_failures(&mut self, host: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM task_capability_failures WHERE host = ?1",
            [host],
        )?;
        Ok(())
    }
}
