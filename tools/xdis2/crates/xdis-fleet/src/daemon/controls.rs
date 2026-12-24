//! Live settings of the hosts (backlog.md G12, G14 and G15): one request changes any of them on
//! any number of hosts, for good or for a while, and the ledger keeps what is in force.

use x_hosts::cpus::Choice;
use xdis_store::{HostEdit, HostRow, HostSetting};
use xdis_wire::{HostChange, HostChanged, HostSettings, NextSettings, PauseView, Signal};

use super::*;
use crate::schedule;

/// Fewer physical cores than this for each chunk, and the encoders wait for each other.
const CORES_PER_CHUNK: u32 = 2;

impl Coordinator {
    /// What hosts.toml says of a host, and an event for each value that was edited since the last
    /// start.
    pub(super) fn note_file_settings(&mut self) -> Result<()> {
        for index in self.order.clone() {
            let target = &self.hosts[index].target;
            let name = target.defaults.name.clone();
            let file = serde_json::to_value(HostSettings {
                slots: target.file.slots,
                min_free_mib: target.file.min_free_mib,
                staging: self
                    .wants_pieces(index, Some(target.pieces))
                    .map(staging_name),
                cores: host::cores_name(target.file.cpus.as_deref(), target.file.cores),
                yields: target.file.yields,
                cpu: target.file.cpu,
                bandwidth: limit_name(target.file.bandwidth),
                ..HostSettings::default()
            })?;
            if let Some(before) = self.store.file_settings(&name, &file)? {
                self.log_changes(&name, &before, &file, "file", &BTreeMap::new())?;
            }
        }
        let rows = self.store.hosts()?;
        for host in &mut self.hosts {
            host.paused = rows
                .iter()
                .any(|row| row.name == host.target.defaults.name && row.paused_ms.is_some())
                || host.target.paused_since.is_some();
        }
        for index in self.order.clone() {
            self.set_pace(index, &self.row(index)?);
        }
        Ok(())
    }

    fn row(&self, index: usize) -> Result<HostRow> {
        let name = &self.hosts[index].target.defaults.name;
        self.store
            .hosts()?
            .into_iter()
            .find(|row| row.name == *name)
            .with_context(|| format!("unknown fleet host {name}"))
    }

    /// The limit of copies in force, in bytes a second, or 0.
    pub(super) fn bandwidth(&self, index: usize, row: &HostRow) -> u64 {
        let live = row.bandwidth.as_deref();
        live.and_then(|text| xdis_core::bandwidth::parse(text).ok())
            .unwrap_or(self.hosts[index].target.bandwidth)
    }

    fn set_pace(&self, index: usize, row: &HostRow) {
        if let Some(remote) = &self.hosts[index].target.remote {
            remote.pace().set(self.bandwidth(index, row));
        }
    }

    fn settings(&self, index: usize, row: &HostRow) -> HostSettings {
        let target = &self.hosts[index].target;
        HostSettings {
            slots: row.slots,
            min_free_mib: row.min_free_mib,
            staging: self.wants_pieces(index, row.pieces).map(staging_name),
            cores: row.cores.clone().unwrap_or_else(|| target.file_cores()),
            yields: row.yields.unwrap_or(target.yields),
            cpu: target.cpu(row),
            bandwidth: limit_name(self.bandwidth(index, row)),
            paused: row.paused_ms.or(target.paused_since).is_some(),
            draining: row.draining,
        }
    }

    /// Every setting of a request is checked for every host before any of them changes.
    pub(super) fn change(
        &mut self,
        names: &[String],
        change: &HostChange,
        now: bool,
        until_ms: Option<i64>,
        source: &str,
    ) -> Result<Vec<HostChanged>> {
        let indexes: BTreeSet<usize> = if names.is_empty() {
            self.order.iter().copied().collect()
        } else {
            names
                .iter()
                .map(|name| self.require_host(name))
                .collect::<Result<_>>()?
        };
        ensure!(
            until_ms.is_none_or(|until| until > now_ms()),
            "that time has passed already"
        );
        let mut edits = Vec::new();
        for &index in &indexes {
            let target = &self.hosts[index].target;
            let name = &target.defaults.name;
            let mut edit = |setting, value: Option<String>| {
                edits.push(HostEdit {
                    host: name.clone(),
                    setting,
                    value,
                    until_ms,
                });
            };
            if change.reset {
                for setting in HostSetting::IN_FILE {
                    edit(setting, None);
                }
            }
            if let Some(slots) = change.slots {
                ensure!(slots <= 32, "{name}: slots is 0 to 32, not {slots}");
                edit(HostSetting::Slots, Some(slots.to_string()));
            }
            if let Some(mib) = change.min_free_mib {
                let total = self.hosts[index]
                    .stats
                    .host
                    .as_ref()
                    .map(|stats| stats.mem_total >> 20);
                ensure!(
                    total.is_none_or(|total| mib < total) && i64::try_from(mib).is_ok(),
                    "{name} has {} of memory",
                    gib(total.unwrap_or_default())
                );
                edit(HostSetting::MinFree, Some(mib.to_string()));
            }
            if let Some(pieces) = change.pieces {
                if self.wants_pieces(index, None).is_some() {
                    let live = (pieces != target.pieces).then(|| staging_name(pieces));
                    edit(HostSetting::Staging, live);
                } else {
                    // `all` means every host that has the setting.
                    ensure!(
                        names.is_empty(),
                        "{name} reads the library itself, so it never gets pieces"
                    );
                }
            }
            if let Some(cores) = &change.cores {
                let choice: Choice = cores.parse().map_err(anyhow::Error::msg)?;
                self.check_cores(index, choice)?;
                let cores = choice.to_string();
                edit(
                    HostSetting::Cores,
                    (cores != target.file_cores()).then_some(cores),
                );
            }
            if let Some(yields) = change.yields {
                if yields {
                    self.check_live_limits(index)?;
                }
                let live = (yields != target.yields).then(|| on_off(yields).to_owned());
                edit(HostSetting::Yield, live);
            }
            if let Some(cpu) = change.cpu {
                if cpu < 100 {
                    self.check_live_limits(index)?;
                    let facts = self.hosts[index].facts.as_ref();
                    ensure!(
                        facts.is_none_or(|facts| facts.cpu_share),
                        "{name} does not run Linux or its agent is too old, so its tasks cannot be \
                         held to a share of the processor"
                    );
                }
                let live = (cpu != target.cpu.unwrap_or(100)).then(|| cpu.to_string());
                edit(HostSetting::Cpu, live);
            }
            if let Some(text) = &change.bandwidth {
                let limit = xdis_core::bandwidth::parse(text).map_err(anyhow::Error::msg)?;
                if target.remote.is_some() {
                    let live =
                        (limit != target.bandwidth).then(|| xdis_core::bandwidth::show(limit));
                    edit(HostSetting::Bandwidth, live);
                } else {
                    ensure!(
                        names.is_empty(),
                        "{name} is the coordinator's machine: nothing is copied to it over a network"
                    );
                }
            }
            if let Some(paused) = change.paused {
                // A second pause keeps the start of the first.
                let since = self.row(index)?.paused_ms.unwrap_or_else(now_ms);
                edit(HostSetting::Paused, paused.then(|| since.to_string()));
                let give_back = change
                    .give_back_ms
                    .filter(|_| paused)
                    .map(|after| now_ms().saturating_add_unsigned(after).to_string());
                edits.push(HostEdit {
                    host: name.clone(),
                    setting: HostSetting::GiveBack,
                    value: give_back,
                    until_ms: None,
                });
            }
            if let Some(draining) = change.draining {
                edits.push(HostEdit {
                    host: name.clone(),
                    setting: HostSetting::Draining,
                    value: draining.then(|| "draining".to_owned()),
                    until_ms,
                });
            }
        }
        if change.paused == Some(false) {
            for &index in &indexes {
                if self.hosts[index].target.others.overrule() {
                    self.follow_rules(index, source)?;
                }
            }
        }
        let changed = self.apply(&indexes, &edits, source)?;
        if now {
            for &index in &indexes {
                self.give_back_surplus(index)?;
            }
        }
        Ok(changed)
    }

    fn check_live_limits(&self, index: usize) -> Result<()> {
        let host = &self.hosts[index];
        ensure!(
            host.facts.as_ref().is_none_or(|facts| facts.live_limits),
            "update {} first: its agent is too old for this setting",
            host.target.defaults.name
        );
        Ok(())
    }

    fn check_cores(&self, index: usize, choice: Choice) -> Result<()> {
        if choice == Choice::All {
            return Ok(());
        }
        self.check_live_limits(index)?;
        let host = &self.hosts[index];
        let name = &host.target.defaults.name;
        let facts = host
            .facts
            .as_ref()
            .with_context(|| format!("{name} is offline, so its cores are not known"))?;
        ensure!(
            facts.target.ends_with("-linux"),
            "{name} does not run Linux, and only there can tasks be kept to some of the cores"
        );
        if matches!(choice, Choice::Fast | Choice::Slow) {
            ensure!(
                facts.core_kinds,
                "{name} has cores of one kind, neither fast nor slow"
            );
        }
        // They come with its first stats, a moment after it connects.
        let stats = host.stats.host.as_ref().with_context(|| {
            format!("{name} has not said yet how many cores it has; try again in a moment")
        })?;
        let (cores, threads) = (stats.cores_total, stats.cpus.len() as u32);
        let fits = match choice {
            Choice::Cores(n) => n > 0 && n <= cores,
            Choice::LeaveCores(n) => n < cores,
            Choice::LeaveThreads(n) => n < threads,
            Choice::All | Choice::Fast | Choice::Slow => true,
        };
        ensure!(
            fits || cores == 0,
            "{name} has {cores} cores with {threads} threads, and tasks need at least one"
        );
        Ok(())
    }

    /// Writes the changes, logs them, and tells the agents.
    fn apply(
        &mut self,
        indexes: &BTreeSet<usize>,
        edits: &[HostEdit],
        source: &str,
    ) -> Result<Vec<HostChanged>> {
        self.changing(indexes, source, |this| {
            Ok(this.store.change_hosts(edits)?)
        })
    }

    pub(super) fn changing(
        &mut self,
        indexes: &BTreeSet<usize>,
        source: &str,
        change: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<Vec<HostChanged>> {
        let mut before = Vec::new();
        for &index in indexes {
            before.push(self.settings(index, &self.row(index)?));
        }
        change(self)?;
        let mut changed = Vec::new();
        for (&index, before) in indexes.iter().zip(before) {
            let row = self.row(index)?;
            let after = self.settings(index, &row);
            self.log_changes(
                &row.name,
                &serde_json::to_value(&before)?,
                &serde_json::to_value(&after)?,
                source,
                &row.timers,
            )?;
            if self.hosts[index].facts.is_some()
                && (
                    &before.min_free_mib,
                    &before.cores,
                    before.yields,
                    before.cpu,
                ) != (&after.min_free_mib, &after.cores, after.yields, after.cpu)
                && let Err(error) = self.send_limits(index)
            {
                self.hosts[index].lose(error.to_string());
            }
            self.set_pace(index, &row);
            if before.paused != after.paused {
                self.hosts[index].paused = after.paused;
                self.sync_pause(index)?;
            }
            changed.push(HostChanged {
                warning: self.core_warning(index, &after),
                host: row.name,
                before,
                after,
            });
        }
        Ok(changed)
    }

    fn core_warning(&self, index: usize, settings: &HostSettings) -> Option<String> {
        let stats = self.hosts[index].stats.host.as_ref()?;
        let cores = match settings.cores.parse().ok()? {
            Choice::Cores(n) => n,
            Choice::LeaveCores(n) => stats.cores_total.checked_sub(n)?,
            // The agent says how many these are once it has picked them.
            Choice::All | Choice::LeaveThreads(_) | Choice::Fast | Choice::Slow => return None,
        };
        let slots = u32::from(settings.slots);
        (slots > 1 && cores < slots * CORES_PER_CHUNK).then(|| {
            format!(
                "{slots} slots share {cores} cores; {} would suit them better",
                match (cores / CORES_PER_CHUNK).max(1) {
                    1 => "1 slot".to_owned(),
                    n => format!("{n} slots"),
                }
            )
        })
    }

    /// One event for each setting that differs.
    fn log_changes(
        &mut self,
        host: &str,
        before: &Value,
        after: &Value,
        source: &str,
        timers: &BTreeMap<String, i64>,
    ) -> Result<()> {
        let (Some(old), Some(new)) = (before.as_object(), after.as_object()) else {
            return Ok(());
        };
        // One without a value is left out, before or after.
        let settings: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
        for setting in settings {
            let earlier = old.get(setting).unwrap_or(&Value::Null);
            let value = new.get(setting).unwrap_or(&Value::Null);
            if earlier == value {
                continue;
            }
            let until = timers.get(setting);
            let mut message = describe(setting, earlier, value);
            if let Some(at) = until.and_then(|&until| local_time(until)) {
                message.push_str(&format!(" until {at}"));
            }
            message.push_str(&format!(" ({source})"));
            self.store.event(
                "setting",
                None,
                &json!({
                    "host": host, "setting": setting, "old": earlier, "new": value,
                    "source": source, "until_ms": until, "message": message,
                }),
            )?;
        }
        Ok(())
    }

    pub(super) fn time_zone(&self, index: usize) -> Option<&str> {
        self.hosts[index].facts.as_ref()?.time_zone.as_deref()
    }

    /// What the machine's schedule and the rule for other programs say now takes the place of
    /// hosts.toml's other values. A change by hand stays on top.
    pub(super) fn follow_clock(&mut self, index: usize) -> Result<()> {
        let host = &mut self.hosts[index];
        let was = host.target.others.away().cloned();
        if let Some(rule) = &host.target.busy
            && matches!(host.stay, crate::host::Stay::Stays)
            && host.facts.is_some()
        {
            let others = host.stats.others.as_ref();
            host.target
                .others
                .look(rule, others, Instant::now(), now_ms());
        }
        let away = host.target.others.away().cloned();
        if away != was {
            let name = self.name(index).to_owned();
            let message = match &away {
                Some(away) => format!("{name} steps back: {}", away.why),
                None => format!("{name} goes on: it has been quiet for a while"),
            };
            self.say(Some(&name), &message)?;
        }
        self.follow_rules(index, if away == was { "schedule" } else { "busy" })
    }

    fn follow_rules(&mut self, index: usize, source: &str) -> Result<()> {
        let target = &self.hosts[index].target;
        if target.windows.is_empty() && target.busy.is_none() {
            return Ok(());
        }
        let now = target.time(self.time_zone(index));
        if !target.clock_differs(&now) {
            return Ok(());
        }
        self.changing(&BTreeSet::from([index]), source, |this| {
            let target = &mut this.hosts[index].target;
            target.follow_clock(&now);
            Ok(this.store.ensure_host(&target.defaults)?)
        })?;
        Ok(())
    }

    /// The names of the settings with a change by hand.
    fn by_hand(row: &HostRow) -> BTreeSet<&'static str> {
        [
            ("slots", row.normal_slots.is_some()),
            ("min_free_mib", row.normal_min_free_mib.is_some()),
            ("cores", row.cores.is_some()),
            ("yield", row.yields.is_some()),
            ("cpu", row.cpu.is_some()),
            ("bandwidth", row.bandwidth.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, live)| live.then_some(name))
        .collect()
    }

    pub(super) fn rules(&self, index: usize, row: &HostRow) -> BTreeMap<String, String> {
        let by_hand = Self::by_hand(row);
        let target = &self.hosts[index].target;
        let mut rules = target.rules.clone();
        rules.retain(|name, _| !by_hand.contains(name));
        if target.heat.percent().is_some() && target.heat.percent() == target.cpu(row) {
            rules.insert("cpu", "heat and power");
        }
        rules
            .into_iter()
            .map(|(name, rule)| (name.to_owned(), rule.to_owned()))
            .collect()
    }

    /// The next change by the clock that a change by hand does not hide.
    pub(super) fn next_settings(&self, index: usize, row: &HostRow) -> Option<NextSettings> {
        let target = &self.hosts[index].target;
        if target.windows.is_empty() {
            return None;
        }
        let now = target.time(self.time_zone(index));
        let by_hand = Self::by_hand(row);
        let mut last = schedule::at(&target.windows, &target.file, &now).0;
        for next in schedule::changes(&target.windows, &target.file, &now) {
            let (old, new) = (&last, &next.levels);
            let cores =
                |levels: &schedule::Levels| host::cores_name(levels.cpus.as_deref(), levels.cores);
            let limit = |levels: &schedule::Levels| match levels.bandwidth {
                0 => "copies without a limit".to_owned(),
                limit => format!("copies at {}/s", xdis_core::bandwidth::show(limit)),
            };
            let words: Vec<_> = [
                (
                    "slots",
                    old.slots != new.slots,
                    format!("slots {}", new.slots),
                ),
                (
                    "min_free_mib",
                    old.min_free_mib != new.min_free_mib,
                    format!("keeps {} free", gib(new.min_free_mib)),
                ),
                (
                    "cores",
                    cores(old) != cores(new),
                    format!("cores {}", cores(new)),
                ),
                (
                    "yield",
                    old.yields != new.yields,
                    format!("yield {}", on_off(new.yields)),
                ),
                (
                    "cpu",
                    old.cpu != new.cpu,
                    format!("cpu {}%", new.cpu.unwrap_or(100)),
                ),
                ("bandwidth", old.bandwidth != new.bandwidth, limit(new)),
            ]
            .into_iter()
            .filter(|(name, changes, _)| *changes && !by_hand.contains(name))
            .map(|(_, _, words)| words)
            .collect();
            if !words.is_empty() {
                let at = x_time::format_time(&next.at, &now);
                return Some(NextSettings {
                    at_ms: next.at.timestamp().as_millisecond(),
                    text: format!("from {at}: {}", words.join(", ")),
                });
            }
            last = next.levels;
        }
        None
    }

    /// The slots of each machine from now on: seconds from now, and the number from then.
    pub(super) fn slot_plan(&self) -> Result<BTreeMap<String, Vec<(f64, u16)>>> {
        let mut plan = BTreeMap::new();
        for row in self.store.hosts()? {
            let session = self
                .order
                .iter()
                .map(|&index| (index, &self.hosts[index].target))
                .find(|(_, target)| target.defaults.name == row.name);
            let Some((index, target)) = session else {
                continue;
            };
            if target.windows.is_empty() || row.normal_slots.is_some() {
                continue;
            }
            let now = target.time(self.time_zone(index));
            let mut slots = vec![(0.0, row.slots)];
            slots.extend(
                schedule::changes(&target.windows, &target.file, &now)
                    .into_iter()
                    .map(|next| {
                        let away = next.at.timestamp().as_second() - now.timestamp().as_second();
                        (away as f64, next.levels.slots)
                    }),
            );
            plan.insert(row.name, slots);
        }
        Ok(plan)
    }

    /// Settings whose time is over, and pauses whose chunks go back.
    pub(super) fn tick_controls(&mut self) -> Result<()> {
        for index in self.order.clone() {
            self.follow_clock(index)?;
        }
        self.follow_heat()?;
        let now = now_ms();
        let expired = self.store.expired_timers(now)?;
        if !expired.is_empty() {
            let indexes = expired
                .iter()
                .filter_map(|edit| self.require_host(&edit.host).ok())
                .collect();
            self.apply(&indexes, &expired, "timer")?;
        }
        for index in self.order.clone() {
            if !self.hosts[index].paused || self.hosts[index].facts.is_none() {
                continue;
            }
            let row = self.row(index)?;
            if row.give_back_ms.is_none_or(|at| at > now) {
                continue;
            }
            let running = self.running(index)?;
            if !running.is_empty() {
                // The time stays until the last one is back: a connection that breaks now would
                // lose the request, and the next one repeats it.
                let asked: Vec<_> = running
                    .iter()
                    .filter(|task| self.cancel(index, lease_of(task)))
                    .collect();
                if !asked.is_empty() {
                    let message = format!("{} paused tasks go back to the pile", asked.len());
                    self.store.event(
                        "log",
                        None,
                        &json!({"host": row.name, "message": message}),
                    )?;
                }
                continue;
            }
            self.store.change_hosts(&[HostEdit {
                host: row.name.clone(),
                setting: HostSetting::GiveBack,
                value: None,
                until_ms: None,
            }])?;
        }
        Ok(())
    }

    /// Tasks whose process runs, or is about to, on the host.
    fn running(&self, index: usize) -> Result<Vec<TaskRow>> {
        let mut tasks = self
            .store
            .active_on(&self.hosts[index].target.defaults.name)?;
        tasks.retain(|task| {
            let lease = lease_of(task);
            task.state != TaskState::Returned
                && !self.pending.contains_key(&lease)
                && !self.pulling.contains(&lease)
                && !self.imports.contains_key(&lease)
        });
        Ok(tasks)
    }

    /// Asks once for each connection, and says whether it did now. The agent's `Cancelled` gives
    /// the task back without counting an attempt.
    pub(super) fn cancel(&mut self, index: usize, lease: Lease) -> bool {
        let key = (index, self.hosts[index].generation, lease);
        !self.cancellations.contains(&key)
            && self.hosts[index]
                .send(AgentRequest::Cancel { lease })
                .is_ok()
            && self.cancellations.insert(key)
    }

    /// Freezes or continues every task on the host.
    pub(super) fn sync_pause(&mut self, index: usize) -> Result<()> {
        if self.hosts[index].facts.is_none() {
            return Ok(());
        }
        let paused = self.hosts[index].paused;
        for task in self.running(index)? {
            let lease = lease_of(&task);
            let signal = if paused {
                Signal::Pause
            } else {
                Signal::Resume
            };
            if let Err(error) = self.hosts[index].send(AgentRequest::Signal { lease, signal }) {
                self.hosts[index].lose(error.to_string());
                break;
            }
            if paused && let Some(progress) = self.progress.get_mut(&lease) {
                progress.fps = 0.0;
            }
        }
        Ok(())
    }

    /// `--now`: chunks beyond the slots, and as many as the memory floor needs, go back to the
    /// pile. The ones that have done the least go first.
    fn give_back_surplus(&mut self, index: usize) -> Result<()> {
        let row = self.row(index)?;
        let generation = self.hosts[index].generation;
        let mut chunks = self.running(index)?;
        chunks.retain(|task| {
            task.kind == TaskKind::Encode
                && !self
                    .cancellations
                    .contains(&(index, generation, lease_of(task)))
        });
        chunks.sort_by_key(|task| {
            self.progress
                .get(&lease_of(task))
                .map_or(0, |progress| progress.frames)
        });
        let mut surplus = chunks.len().saturating_sub(usize::from(row.slots));
        let mut free = self.hosts[index].stats.mem_available_mib;
        for task in chunks {
            let short = free.is_some_and(|free| free < row.min_free_mib);
            if surplus == 0 && !short {
                break;
            }
            surplus = surplus.saturating_sub(1);
            let held = self.store.job(task.job)?.spec.encode_memory_mib();
            free = free.map(|free| free.saturating_add(held));
            self.cancel(index, lease_of(&task));
        }
        Ok(())
    }

    /// The memory floor, the cores and the priority in force, for the agent of host `index`.
    pub(super) fn send_limits(&self, index: usize) -> Result<()> {
        let host = &self.hosts[index];
        let row = self.row(index)?;
        let limits = host.target.limits(
            host.facts.as_ref().is_some_and(|facts| facts.live_limits),
            &row,
        );
        self.hosts[index].send(AgentRequest::SetLimits { limits })?;
        Ok(())
    }

    pub(super) fn limits_set(
        &mut self,
        index: usize,
        cpus: Option<&[u16]>,
        lagging: bool,
    ) -> Result<()> {
        let row = self.row(index)?;
        let host = &mut self.hosts[index];
        let live = host.facts.as_ref().is_some_and(|facts| facts.live_limits);
        // An older agent leaves out what it does not know.
        host.limits_blocked = (!live
            && cpus.is_none()
            && host
                .target
                .cores
                .is_some_and(|choice| choice != Choice::All))
        .then(|| {
            format!(
                "update {} first: its agent is too old for cores={}",
                row.name,
                host.target.file_cores()
            )
        });
        if lagging {
            let message = "running tasks keep the lowest priority until they end; the system lets \
                           only root raise it again";
            self.store
                .event("log", None, &json!({"host": row.name, "message": message}))?;
        }
        Ok(())
    }

    /// A live choice of cores that the host cannot do ends; one from hosts.toml stops its work.
    pub(super) fn limits_rejected(&mut self, index: usize, message: &str) -> Result<()> {
        let row = self.row(index)?;
        let live = [
            (HostSetting::Cores, row.cores.is_some()),
            (HostSetting::Cpu, row.cpu.is_some()),
        ];
        if live.iter().all(|(_, live)| !live) {
            self.hosts[index].limits_blocked = Some(format!("agent rejected limits: {message}"));
            return Ok(());
        }
        self.store.event(
            "log",
            None,
            &json!({"host": row.name, "message": format!("agent rejected limits: {message}")}),
        )?;
        let edits: Vec<_> = live
            .into_iter()
            .filter(|(_, live)| *live)
            .map(|(setting, _)| HostEdit {
                host: row.name.clone(),
                setting,
                value: None,
                until_ms: None,
            })
            .collect();
        self.apply(&BTreeSet::from([index]), &edits, "agent")?;
        Ok(())
    }

    pub(super) fn pause_view(
        &self,
        row: &HostRow,
        active: &[TaskRow],
    ) -> Result<Option<PauseView>> {
        let by_rule = self
            .position(&row.name)
            .and_then(|index| self.hosts[index].target.paused_since);
        let Some(since_ms) = row.paused_ms.or(by_rule) else {
            return Ok(None);
        };
        let (mut chunks, mut held_mib) = (0, 0);
        for task in active {
            if task.kind == TaskKind::Encode && task.state == TaskState::Running {
                chunks += 1;
                held_mib += self.store.job(task.job)?.spec.encode_memory_mib();
            }
        }
        Ok(Some(PauseView {
            since_ms,
            chunks,
            held_mib,
            give_back_ms: row.give_back_ms,
        }))
    }

    /// Every reason for the host's free slots (G16.2).
    pub(super) fn idle_reasons(&self, index: usize, row: &HostRow, running: u16) -> Vec<String> {
        let host = &self.hosts[index];
        if host.leaving().is_some() {
            return Vec::new();
        }
        let blocked = self
            .compatible(index)
            .or_else(|| host.unavailable.clone())
            .or_else(|| host.facts.is_none().then(|| "offline".to_owned()));
        let states = [
            blocked,
            host.paused.then(|| "paused".to_owned()),
            (row.draining || row.slots == 0).then(|| "drained".to_owned()),
        ];
        let mut reasons: Vec<_> = states.into_iter().flatten().collect();
        if reasons.is_empty() && running < row.slots {
            reasons.extend(self.idle.get(&row.name).cloned());
        }
        reasons
    }

    /// How long until the chunks beyond the slots are done, at the speed of each now.
    pub(super) fn settling_seconds(&self, row: &HostRow, active: &[TaskRow]) -> Option<u64> {
        let chunks: Vec<_> = active
            .iter()
            .filter(|task| task.kind == TaskKind::Encode)
            .collect();
        let surplus = chunks.len().checked_sub(usize::from(row.slots))?;
        let mut left: Vec<f64> = chunks
            .iter()
            .filter_map(|task| self.seconds_left(task))
            .collect();
        left.sort_by(f64::total_cmp);
        let last = left.get(surplus.checked_sub(1)?)?;
        Some(last.ceil() as u64)
    }
}

pub(super) fn staging_name(pieces: bool) -> String {
    if pieces { "pieces" } else { "whole" }.to_owned()
}

/// As the views and the log have it: none without a limit.
pub(super) fn limit_name(limit: u64) -> Option<String> {
    (limit > 0).then(|| xdis_core::bandwidth::show(limit))
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn gib(mib: u64) -> String {
    let text = format!("{:.1}", mib as f64 / 1024.0);
    format!("{} GiB", text.strip_suffix(".0").unwrap_or(&text))
}

fn local_time(at_ms: i64) -> Option<String> {
    let at = x_time::jiff::Timestamp::from_millisecond(at_ms).ok()?;
    let now = x_time::now();
    Some(x_time::format_time(
        &at.to_zoned(now.time_zone().clone()),
        &now,
    ))
}

/// A change in words: `slots 4 → 2`.
fn describe(setting: &str, old: &Value, new: &Value) -> String {
    let show = |value: &Value| match (setting, value) {
        ("min_free_mib", Value::Number(mib)) => gib(mib.as_u64().unwrap_or_default()),
        ("cpu", Value::Null) => "100%".to_owned(),
        ("cpu", Value::Number(percent)) => format!("{percent}%"),
        (_, Value::Bool(on)) => on_off(*on).to_owned(),
        (_, Value::String(text)) => text.clone(),
        (_, Value::Null) => "none".to_owned(),
        (_, other) => other.to_string(),
    };
    match (setting, new.as_bool()) {
        ("paused", Some(true)) => "paused".into(),
        ("paused", _) => "no longer paused".into(),
        ("draining", Some(true)) => "takes no new work".into(),
        ("draining", _) => "takes new work again".into(),
        _ => {
            let name = match setting {
                "min_free_mib" => "min-free",
                other => other,
            };
            format!("{name} {} → {}", show(old), show(new))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_reads_as_a_sentence() {
        assert_eq!(describe("slots", &json!(4), &json!(2)), "slots 4 → 2");
        assert_eq!(
            describe("min_free_mib", &json!(2048), &json!(6656)),
            "min-free 2 GiB → 6.5 GiB"
        );
        assert_eq!(
            describe("yield", &json!(false), &json!(true)),
            "yield off → on"
        );
        assert_eq!(
            describe("paused", &json!(true), &json!(false)),
            "no longer paused"
        );
    }
}
