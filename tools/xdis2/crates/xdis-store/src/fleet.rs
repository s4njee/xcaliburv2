use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub type CapabilityFailures = BTreeMap<i64, BTreeMap<String, String>>;

/// What [`Store::forget_hosts`] handed back for one host that left the fleet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgottenHost {
    pub name: String,
    /// Tasks that were leased to it, now planned again.
    pub released: usize,
    /// Per unfinished job, the verified results that only it held, now planned again.
    pub lost: Vec<(i64, usize)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostRow {
    pub name: String,
    pub slots: u16,
    pub min_free_mib: u64,
    pub draining: bool,
    /// hosts.toml's value, when `slots` is a live change that differs from it.
    pub normal_slots: Option<u16>,
    /// hosts.toml's value, when `min_free_mib` is a live change that differs from it.
    pub normal_min_free_mib: Option<u64>,
    /// A live change of how the host gets sources: pieces, or whole sources (G27.3).
    pub pieces: Option<bool>,
    /// A live change of the cores tasks may use, as `x_hosts::cpus::Choice` writes it.
    pub cores: Option<String>,
    /// A live change of whether tasks let other programs go first.
    pub yields: Option<bool>,
    /// A live limit of the processor in percent; 100 is none.
    pub cpu: Option<u8>,
    /// A live limit of copies to and from it, as `xdis_core::bandwidth` writes it.
    pub bandwidth: Option<String>,
    /// Since when the host is paused.
    pub paused_ms: Option<i64>,
    /// When the chunks of a paused host go back to the pile.
    pub give_back_ms: Option<i64>,
    /// When a setting goes back to its earlier value, by [`HostSetting::name`].
    pub timers: BTreeMap<String, i64>,
}

/// What can be changed on a host while it works.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HostSetting {
    Slots,
    MinFree,
    Staging,
    Cores,
    Yield,
    Cpu,
    Bandwidth,
    Paused,
    GiveBack,
    Draining,
}

impl HostSetting {
    pub const ALL: [Self; 10] = [
        Self::Slots,
        Self::MinFree,
        Self::Staging,
        Self::Cores,
        Self::Yield,
        Self::Cpu,
        Self::Bandwidth,
        Self::Paused,
        Self::GiveBack,
        Self::Draining,
    ];

    /// The settings that have a value in hosts.toml, which `fleet reset` goes back to.
    pub const IN_FILE: [Self; 7] = [
        Self::Slots,
        Self::MinFree,
        Self::Staging,
        Self::Cores,
        Self::Yield,
        Self::Cpu,
        Self::Bandwidth,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Slots => "slots",
            Self::MinFree => "min_free_mib",
            Self::Staging => "staging",
            Self::Cores => "cores",
            Self::Yield => "yield",
            Self::Cpu => "cpu",
            Self::Bandwidth => "bandwidth",
            Self::Paused => "paused",
            Self::GiveBack => "give_back",
            Self::Draining => "draining",
        }
    }

    /// The live change as text, or NULL when there is none.
    fn live(self) -> &'static str {
        match self {
            Self::Slots => "CASE WHEN slots_override THEN CAST(slots AS TEXT) END",
            Self::MinFree => "CASE WHEN min_free_override THEN CAST(min_free_mib AS TEXT) END",
            Self::Staging => "staging",
            Self::Cores => "cores",
            Self::Yield => "yield",
            Self::Cpu => "cpu",
            Self::Bandwidth => "bandwidth",
            Self::Paused => "CAST(paused_ms AS TEXT)",
            Self::GiveBack => "CAST(give_back_ms AS TEXT)",
            Self::Draining => "CASE WHEN state = 'draining' THEN 'draining' END",
        }
    }

    /// Sets the live change to ?2, or ends it when that is NULL. The file's own value, given by
    /// hand, ends it too for the settings whose file value is here.
    fn assignment(self) -> &'static str {
        match self {
            Self::Slots => {
                "slots = COALESCE(CAST(?2 AS INTEGER), file_slots, slots),
                 slots_override = ?2 IS NOT NULL AND COALESCE(CAST(?2 AS INTEGER) != file_slots, 1)"
            }
            Self::MinFree => {
                "min_free_mib = COALESCE(CAST(?2 AS INTEGER), file_min_free_mib, min_free_mib),
                 min_free_override = ?2 IS NOT NULL
                     AND COALESCE(CAST(?2 AS INTEGER) != file_min_free_mib, 1)"
            }
            Self::Staging => "staging = ?2",
            Self::Cores => "cores = ?2",
            Self::Yield => "yield = ?2",
            Self::Cpu => "cpu = ?2",
            Self::Bandwidth => "bandwidth = ?2",
            Self::Paused => "paused_ms = CAST(?2 AS INTEGER)",
            Self::GiveBack => "give_back_ms = CAST(?2 AS INTEGER)",
            Self::Draining => "state = COALESCE(?2, 'active')",
        }
    }
}

/// One live change of a host, or the end of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEdit {
    pub host: String,
    pub setting: HostSetting,
    /// `None` goes back to the file's value, or for a pause or drain, ends it.
    pub value: Option<String>,
    /// When the setting goes back to what it is now.
    pub until_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRow {
    pub host: String,
    pub key: String,
    pub path: PathBuf,
    pub index_task: Option<i64>,
    pub index_state: Option<TaskState>,
    pub evicting: bool,
}

impl Store {
    /// Freeze placement before the first result. An in-flight job from an older ledger
    /// already has its artifacts in coordinator scratch.
    pub fn choose_mux_host(&mut self, job: i64, selected: &str, coordinator: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mux_placements (job, host, remote)
             SELECT ?1, selected, selected != ?3 FROM (
                 SELECT CASE WHEN EXISTS (
                     SELECT 1 FROM tasks WHERE job = ?1 AND kind != 'index' AND state != 'planned'
                 ) THEN ?3 ELSE ?2 END AS selected
             ) WHERE true ON CONFLICT(job) DO NOTHING",
            params![job, selected, coordinator],
        )?;
        Ok(())
    }

    pub fn mux_host(&self, job: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT host FROM mux_placements WHERE job = ?1",
                [job],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn has_remote_mux(&self, job: i64) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM mux_placements WHERE job = ?1 AND remote = 1)",
            [job],
            |row| row.get(0),
        )?)
    }

    /// Records hosts.toml's `slots` and `min_free_mib` for a host at start. They are the values
    /// in force unless a live change is on top; that stays until it is reset. The first
    /// start after the upgrade keeps the numbers a ledger already has, as live changes where
    /// they differ from the file.
    pub fn ensure_host(&mut self, host: &HostRow) -> Result<()> {
        let floor = i64::try_from(host.min_free_mib)
            .map_err(|_| Error::Conflict("host memory floor is too large".into()))?;
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO hosts (name, slots, min_free_mib, state, file_slots, file_min_free_mib)
             VALUES (?1, ?2, ?3, ?4, ?2, ?3)
             ON CONFLICT (name) DO UPDATE SET
                slots_override = CASE WHEN file_slots IS NULL THEN slots != excluded.slots
                                      ELSE slots_override END,
                min_free_override = CASE WHEN file_min_free_mib IS NULL
                                         THEN min_free_mib != excluded.min_free_mib
                                         ELSE min_free_override END,
                file_slots = excluded.slots, file_min_free_mib = excluded.min_free_mib",
            params![
                host.name,
                host.slots,
                floor,
                if host.draining { "draining" } else { "active" }
            ],
        )?;
        tx.execute(
            "UPDATE hosts SET
                slots = CASE WHEN slots_override THEN slots ELSE file_slots END,
                min_free_mib = CASE WHEN min_free_override THEN min_free_mib ELSE file_min_free_mib END
             WHERE name = ?1",
            [&host.name],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn hosts(&self) -> Result<Vec<HostRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT name, slots, min_free_mib, state,
                CASE WHEN slots_override AND slots != file_slots THEN file_slots END,
                CASE WHEN min_free_override AND min_free_mib != file_min_free_mib
                     THEN file_min_free_mib END,
                staging, cores, yield, paused_ms, give_back_ms,
                bandwidth, cpu
             FROM hosts ORDER BY name",
        )?;
        let mut timers = self.host_timers()?;
        let rows = stmt.query_map([], |row| {
            let name: String = row.get(0)?;
            Ok(HostRow {
                timers: timers.remove(&name).unwrap_or_default(),
                name,
                slots: row.get(1)?,
                min_free_mib: row.get::<_, i64>(2)?.max(0) as u64,
                draining: row.get::<_, String>(3)? == "draining",
                normal_slots: row.get(4)?,
                normal_min_free_mib: row.get::<_, Option<i64>>(5)?.map(|mib| mib.max(0) as u64),
                pieces: row
                    .get::<_, Option<String>>(6)?
                    .map(|staging| staging == "pieces"),
                cores: row.get(7)?,
                yields: row.get::<_, Option<String>>(8)?.map(|text| text == "on"),
                paused_ms: row.get(9)?,
                give_back_ms: row.get(10)?,
                bandwidth: row.get(11)?,
                cpu: row
                    .get::<_, Option<String>>(12)?
                    .and_then(|text| text.parse().ok()),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn host_timers(&self) -> Result<BTreeMap<String, BTreeMap<String, i64>>> {
        let mut stmt = self
            .conn
            .prepare("SELECT host, setting, until_ms FROM host_timers")?;
        let mut timers = BTreeMap::<String, BTreeMap<String, i64>>::new();
        for row in stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))? {
            let (host, setting, until): (String, _, _) = row?;
            timers.entry(host).or_default().insert(setting, until);
        }
        Ok(timers)
    }

    /// Applies live changes, all of them or none. A change with a time keeps what the setting goes
    /// back to; one without a time stays, and ends a timer of an earlier one.
    pub fn change_hosts(&mut self, edits: &[HostEdit]) -> Result<()> {
        let tx = self.write()?;
        for edit in edits {
            Self::change_host(&tx, edit)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn change_host(tx: &rusqlite::Transaction<'_>, edit: &HostEdit) -> Result<()> {
        let (setting, value) = (edit.setting, edit.value.as_deref());
        if setting == HostSetting::Slots
            && value.is_some_and(|text| !text.parse::<u16>().is_ok_and(|slots| slots <= 32))
        {
            return Err(Error::Conflict(
                "slot target must be between 0 and 32".into(),
            ));
        }
        let unknown = || Error::Conflict(format!("unknown fleet host {}", edit.host));
        let before: Option<String> = tx
            .query_row(
                &format!("SELECT {} FROM hosts WHERE name = ?1", setting.live()),
                [&edit.host],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(unknown)?;
        match edit.until_ms {
            // A second change for a while still goes back to what was there before the first.
            Some(until) => tx.execute(
                "INSERT INTO host_timers (host, setting, until_ms, value) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (host, setting) DO UPDATE SET until_ms = excluded.until_ms",
                params![edit.host, setting.name(), until, before],
            )?,
            None => tx.execute(
                "DELETE FROM host_timers WHERE host = ?1 AND setting = ?2",
                params![edit.host, setting.name()],
            )?,
        };
        tx.execute(
            &format!("UPDATE hosts SET {} WHERE name = ?1", setting.assignment()),
            params![edit.host, value],
        )?;
        Ok(())
    }

    /// The changes that put back what ran out by `now`. Apply them with [`Store::change_hosts`].
    pub fn expired_timers(&self, now: i64) -> Result<Vec<HostEdit>> {
        let mut stmt = self.conn.prepare(
            "SELECT host, setting, value FROM host_timers WHERE until_ms <= ?1 ORDER BY host, setting",
        )?;
        let rows = stmt.query_map([now], |row| {
            Ok((row.get(0)?, row.get::<_, String>(1)?, row.get(2)?))
        })?;
        rows.map(|row| {
            let (host, setting, value) = row?;
            let setting = HostSetting::ALL
                .into_iter()
                .find(|known| known.name() == setting)
                .ok_or_else(|| Error::Corrupt(format!("unknown host setting {setting}")))?;
            Ok(HostEdit {
                host,
                setting,
                value,
                until_ms: None,
            })
        })
        .collect()
    }

    /// Records what hosts.toml says of a host now, and returns what it said at the last start.
    pub fn file_settings(
        &mut self,
        name: &str,
        settings: &serde_json::Value,
    ) -> Result<Option<serde_json::Value>> {
        let before: Option<String> = self.conn.query_row(
            "SELECT file_settings FROM hosts WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?;
        self.conn.execute(
            "UPDATE hosts SET file_settings = ?2 WHERE name = ?1",
            params![name, settings.to_string()],
        )?;
        Ok(before.and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn host_facts(&mut self, name: &str, facts: &serde_json::Value) -> Result<()> {
        self.conn.execute(
            "UPDATE hosts SET facts = ?2 WHERE name = ?1",
            params![name, facts.to_string()],
        )?;
        Ok(())
    }

    pub fn cache_source(&mut self, host: &str, key: &str, source: &Path) -> Result<()> {
        self.conn.execute(
            "INSERT INTO source_cache (host,source_key,path,last_used_ms) VALUES (?1,?2,?3,?4)
             ON CONFLICT (host,source_key) DO UPDATE SET path = excluded.path,
             index_task = CASE WHEN path = excluded.path THEN index_task ELSE NULL END,
             last_used_ms = excluded.last_used_ms WHERE evicting = 0",
            params![host, key, bytes(source), now_ms()],
        )?;
        Ok(())
    }

    pub fn touch_source(&mut self, host: &str, key: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE source_cache SET last_used_ms = ?3 WHERE host = ?1 AND source_key = ?2 AND evicting = 0",
            params![host, key, now_ms()],
        )?;
        Ok(())
    }

    /// Mark the oldest unused source before asking the agent to remove it. A restart can
    /// repeat the deletion, and the marked bytes are never offered to the scheduler.
    pub fn begin_source_eviction(&mut self, host: &str) -> Result<Option<String>> {
        self.select_source_eviction(host, false)
    }

    pub fn begin_withdrawn_eviction(&mut self, host: &str) -> Result<Option<String>> {
        self.select_source_eviction(host, true)
    }

    fn select_source_eviction(
        &mut self,
        host: &str,
        withdrawn_only: bool,
    ) -> Result<Option<String>> {
        let tx = self.write()?;
        let eligible = {
            let mut stmt = tx.prepare(
                "SELECT spec, state = 'withdrawn',
                        state NOT IN ('published','withdrawn') OR EXISTS (
                            SELECT 1 FROM tasks WHERE tasks.job = jobs.id AND
                            tasks.state IN ('leased','running','returned')
                        )
                 FROM jobs WHERE ?1 OR state NOT IN ('published','withdrawn')
                    OR EXISTS (SELECT 1 FROM tasks WHERE tasks.job = jobs.id AND
                               tasks.state IN ('leased','running','returned'))",
            )?;
            let rows = stmt.query_map([withdrawn_only], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })?;
            let mut keys = std::collections::HashMap::new();
            for row in rows {
                let (spec, withdrawn, live) = row?;
                let spec: Spec = serde_json::from_str(&spec)
                    .map_err(|error| Error::Corrupt(error.to_string()))?;
                let flags = keys.entry(spec.source_key()).or_insert((false, false));
                flags.0 |= withdrawn;
                flags.1 |= live;
            }
            keys
        };
        let key = {
            let mut stmt = tx.prepare(
                "SELECT source_key FROM source_cache WHERE host = ?1 AND evicting = 0
                 ORDER BY last_used_ms, source_key",
            )?;
            let rows = stmt.query_map([host], |row| row.get::<_, String>(0))?;
            let mut victim = None;
            for key in rows {
                let key = key?;
                let (withdrawn, live) = eligible.get(&key).copied().unwrap_or_default();
                if !live && (withdrawn || !withdrawn_only) {
                    victim = Some(key);
                    break;
                }
            }
            victim
        };
        if let Some(key) = &key {
            tx.execute(
                "UPDATE source_cache SET evicting = 1 WHERE host = ?1 AND source_key = ?2",
                params![host, key],
            )?;
        }
        tx.commit()?;
        Ok(key)
    }

    pub fn finish_source_eviction(&mut self, host: &str, key: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM source_cache WHERE host = ?1 AND source_key = ?2 AND evicting = 1",
            params![host, key],
        )? != 0)
    }

    pub fn sources(&self) -> Result<Vec<SourceRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.host,s.source_key,s.path,s.index_task,t.state,s.evicting
             FROM source_cache s LEFT JOIN tasks t ON s.index_task=t.id ORDER BY s.host,s.source_key",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get(5)?,
            ))
        })?;
        rows.map(|row| {
            let (host, key, b, index_task, index_state, evicting) = row?;
            Ok(SourceRow {
                host,
                key,
                path: path(b),
                index_task,
                index_state: index_state.map(parse).transpose()?,
                evicting,
            })
        })
        .collect()
    }

    /// Index preparation belongs to a host and source, even if several titles use it.
    pub fn ensure_index(&mut self, host: &str, key: &str, job: i64) -> Result<i64> {
        let tx = self.write()?;
        let id: Option<i64> = tx
            .query_row(
                "SELECT index_task FROM source_cache WHERE host = ?1 AND source_key = ?2",
                params![host, key],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::Conflict(format!("source {key} is not staged on {host}")))?;
        if let Some(id) = id {
            return Ok(id);
        }
        tx.execute(
            "INSERT INTO tasks (job,kind,ordinal,state) SELECT ?1,'index',COALESCE(MAX(ordinal)+1,0),'planned' FROM tasks WHERE job = ?1 AND kind = 'index'",
            [job],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE source_cache SET index_task = ?3 WHERE host = ?1 AND source_key = ?2",
            params![host, key, id],
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn file_placement(&self, job: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT host FROM file_placements WHERE job = ?1",
                [job],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn place_file(&mut self, job: i64, host: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO file_placements (job,host) VALUES (?1,?2) ON CONFLICT(job) DO NOTHING",
            params![job, host],
        )?;
        Ok(())
    }

    /// Reset terminal failed tasks when a client explicitly retries a job. In-flight leases keep
    /// their epochs until the agent reports or the coordinator reconciles the connection.
    pub fn retry_failed_tasks(&mut self, job: i64, source: &str) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "UPDATE tasks SET state='planned', host=NULL, attempts=0, failure_class=NULL, error=NULL, ended_ms=NULL
             WHERE state='failed' AND (job=?1 OR id IN (SELECT index_task FROM source_cache WHERE source_key=?2))",
            params![job, source],
        )?;
        tx.execute(
            "DELETE FROM task_capability_failures WHERE task IN (SELECT id FROM tasks WHERE job=?1)
             OR task IN (SELECT index_task FROM source_cache WHERE source_key=?2)",
            params![job, source],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Hands back what the ledger still holds for hosts that are no longer in the fleet, in one
    /// transaction. Their leases go back to `planned` without counting an attempt, and the
    /// verified results of unfinished jobs that were collected on them for a remote mux are
    /// planned again, unless the job's mux is already done. (Results kept by the coordinator
    /// stay, even if its own name in hosts.toml changed.) A mux job that lost results goes back to `open`. Whole-file
    /// placements are dropped; mux placements move to `mux`, the fleet's mux host now, which
    /// is remote unless it is `coordinator`. Run it at start, before anything is assigned.
    pub fn forget_hosts(
        &mut self,
        known: &[String],
        mux: &str,
        coordinator: &str,
    ) -> Result<Vec<ForgottenHost>> {
        const UNFINISHED: &str =
            "SELECT id FROM jobs WHERE state NOT IN ('published', 'withdrawn')";
        let tx = self.write()?;
        let mut names = BTreeSet::new();
        for table in ["tasks", "artifacts", "file_placements", "mux_placements"] {
            let mut stmt = tx.prepare(&format!(
                "SELECT DISTINCT host FROM {table} WHERE host IS NOT NULL"
            ))?;
            for name in stmt.query_map([], |row| row.get::<_, String>(0))? {
                names.insert(name?);
            }
        }
        let mut forgotten = Vec::new();
        for name in names.into_iter().filter(|name| !known.contains(name)) {
            let leases: Vec<(i64, i64)> = tx
                .prepare(
                    "SELECT id, epoch FROM tasks
                     WHERE host = ?1 AND state IN ('leased', 'running', 'returned')",
                )?
                .query_map([&name], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for &(id, epoch) in &leases {
                Self::release_task(&tx, id, epoch)?;
            }
            let lost: Vec<(i64, i64)> = tx
                .prepare(&format!(
                    "SELECT t.id, t.job FROM tasks t JOIN artifacts a ON a.task = t.id
                     WHERE a.host = ?1 AND t.state = 'verified' AND t.kind != 'mux'
                       AND t.job IN ({UNFINISHED})
                       AND EXISTS (SELECT 1 FROM mux_placements p
                                   WHERE p.job = t.job AND p.host = ?1 AND p.remote = 1)
                       AND NOT EXISTS (SELECT 1 FROM tasks m
                                       WHERE m.job = t.job AND m.kind = 'mux' AND m.state = 'verified')"
                ))?
                .query_map([&name], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut jobs = BTreeMap::<i64, usize>::new();
            for &(id, job) in &lost {
                Self::move_task(&tx, id, None, TaskState::Planned)?;
                tx.execute(
                    "UPDATE tasks SET state = 'planned', host = NULL, ended_ms = NULL WHERE id = ?1",
                    [id],
                )?;
                tx.execute("DELETE FROM artifacts WHERE task = ?1", [id])?;
                *jobs.entry(job).or_default() += 1;
            }
            for &job in jobs.keys() {
                tx.execute(
                    "UPDATE jobs SET state = 'open' WHERE id = ?1 AND state = 'muxing'",
                    [job],
                )?;
            }
            // Its pieces went with it.
            tx.execute("DELETE FROM pieces WHERE host = ?1", [&name])?;
            let unpinned = tx.execute(
                &format!("DELETE FROM file_placements WHERE host = ?1 AND job IN ({UNFINISHED})"),
                [&name],
            )? + tx.execute(
                &format!(
                    "UPDATE mux_placements SET host = ?2, remote = ?2 != ?3
                     WHERE host = ?1 AND job IN ({UNFINISHED})"
                ),
                params![name, mux, coordinator],
            )?;
            if !leases.is_empty() || !jobs.is_empty() || unpinned > 0 {
                forgotten.push(ForgottenHost {
                    name,
                    released: leases.len(),
                    lost: jobs.into_iter().collect(),
                });
            }
        }
        tx.commit()?;
        Ok(forgotten)
    }

    /// Release the lease and remember the agent's refusal in the same transaction.
    pub fn reject_capability(&mut self, id: i64, epoch: i64, error: &str) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO task_capability_failures (task, host, error)
             SELECT id, host, ?2 FROM tasks WHERE id=?1 AND host IS NOT NULL
             ON CONFLICT(task, host) DO UPDATE SET error=excluded.error",
            params![id, error],
        )?;
        Self::keep_failure(&tx, id, xdis_core::FailureClass::Capability, error)?;
        Self::release_task(&tx, id, epoch)?;
        tx.commit()?;
        Ok(())
    }

    pub fn capability_failures(&self) -> Result<CapabilityFailures> {
        let mut stmt = self.conn.prepare(
            "SELECT f.task, f.host, f.error FROM task_capability_failures f
             JOIN tasks t ON t.id = f.task JOIN jobs j ON j.id = t.job
             WHERE j.state NOT IN ('published', 'withdrawn')
                OR EXISTS (SELECT 1 FROM source_cache WHERE index_task = t.id)",
        )?;
        let mut failures = CapabilityFailures::new();
        for row in stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))? {
            let (task, host, error) = row?;
            failures.entry(task).or_default().insert(host, error);
        }
        Ok(failures)
    }

    pub fn active_on(&self, host: &str) -> Result<Vec<TaskRow>> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE host=?1 AND state IN ('leased','running','returned') ORDER BY id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        stmt.query_map([host], task_row)?
            .map(|row| finish_task(row?))
            .collect()
    }

    pub fn ended_ms(&self, task: i64) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row("SELECT ended_ms FROM tasks WHERE id=?1", [task], |row| {
                row.get(0)
            })?)
    }
}

/// A checked piece on the host that will encode it (G27).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PieceRow {
    pub task: i64,
    pub host: String,
    pub path: PathBuf,
    pub fingerprint: xdis_core::Fingerprint,
}

impl Store {
    pub fn add_piece(&mut self, piece: &PieceRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO pieces (task, host, path, fingerprint) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (task) DO UPDATE SET host = excluded.host, path = excluded.path,
             fingerprint = excluded.fingerprint",
            params![
                piece.task,
                piece.host,
                bytes(&piece.path),
                serde_json::to_string(&piece.fingerprint).expect("a fingerprint serializes"),
            ],
        )?;
        Ok(())
    }

    pub fn remove_piece(&mut self, task: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM pieces WHERE task = ?1", [task])?;
        Ok(())
    }

    pub fn pieces(&self) -> Result<Vec<PieceRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT task, host, path, fingerprint FROM pieces ORDER BY task")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (task, host, raw, fingerprint) = row?;
            Ok(PieceRow {
                task,
                host,
                path: path(raw),
                fingerprint: serde_json::from_str(&fingerprint)
                    .map_err(|e| Error::Corrupt(format!("piece of task {task}: {e}")))?,
            })
        })
        .collect()
    }

    /// From now on, the job's chunks go as whole sources, for `why`.
    pub fn set_whole_only(&mut self, job: i64, why: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET whole_only = ?2 WHERE id = ?1 AND whole_only IS NULL",
            params![job, why],
        )?;
        Ok(())
    }

    /// Jobs whose chunks go as whole sources, and why.
    pub fn whole_only(&self) -> Result<BTreeMap<i64, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, whole_only FROM jobs WHERE whole_only IS NOT NULL")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
