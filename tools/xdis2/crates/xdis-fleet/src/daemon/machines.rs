//! Machines that come and go while others work (backlog.md G12.1 and G13). hosts.toml and
//! xdis2.toml are read again when they change; a machine that is taken out finishes its chunks
//! first, and then what xdis2 made there is deleted.
//!
//! A machine's identity is its place in `Coordinator::hosts`, which never goes to a machine of
//! another name: a message, copy or timer for one that has left finds nobody there.
//! `Coordinator::order` has the machines in the fleet, in the order of hosts.toml.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use x_hosts::{Host, Hosts};
use xdis_store::{Departure, HostEdit, HostSetting};
use xdis_wire::LeavingView;

use super::*;
use crate::host::{Cleaning, Leaving, Stay, Target};
use crate::hosts_file;

/// How often the files are looked at. A change counts once it is the same for two looks, so that
/// an editor has finished writing.
const LOOK: Duration = Duration::from_secs(1);
/// How long a machine that left with work running keeps its connection, to be told to stop.
const FAREWELL: Duration = Duration::from_secs(5);
const CLEAN_RETRY: Duration = Duration::from_secs(2);

type Stamp = Option<(u64, u64, i64, i64)>;

#[derive(Default)]
pub(super) struct Watch {
    next: Option<Instant>,
    applied: Vec<Stamp>,
    seen: Vec<Stamp>,
}

fn stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec()))
}

fn stamps(config: &Path) -> Vec<Stamp> {
    [x_hosts::default_path().as_deref(), Some(config)]
        .into_iter()
        .flatten()
        .map(stamp)
        .collect()
}

impl Watch {
    pub fn new(config: &Path) -> Self {
        let now = stamps(config);
        Self {
            next: None,
            applied: now.clone(),
            seen: now,
        }
    }
}

/// The machines to start with that hosts.toml no longer has: they had not finished leaving.
pub(super) fn departing(
    store: &mut Store,
    targets: &[Target],
    defaults: &host::Defaults,
) -> Result<Vec<Session>> {
    let mut sessions = Vec::new();
    for departure in store.departures()? {
        if targets.iter().any(|t| t.defaults.name == departure.host) {
            store.forget_departure(&departure.host)?;
            continue;
        }
        let entry = Hosts::parse(&departure.entry, "the ledger")?;
        let entry = entry.iter().next().context("departure without a host")?;
        let mut session = Session::new(host::target(entry.clone(), defaults)?);
        session.stay = if departure.handed_back {
            Stay::Cleaning(cleaning(false))
        } else {
            Stay::Leaving(leaving(false))
        };
        sessions.push(session);
    }
    Ok(sessions)
}

fn cleaning(keep_files: bool) -> Cleaning {
    Cleaning {
        keep_files,
        since: Instant::now(),
        asked: None,
        error: None,
    }
}

fn leaving(keep_files: bool) -> Leaving {
    Leaving {
        keep_files,
        returns: None,
        episodes: 0,
    }
}

impl Coordinator {
    pub(super) fn name(&self, index: usize) -> &str {
        &self.hosts[index].target.defaults.name
    }

    pub(super) fn position(&self, name: &str) -> Option<usize> {
        self.hosts
            .iter()
            .position(|host| host.target.defaults.name == name)
    }

    /// What needs the owner's eye.
    pub(super) fn notes(&self) -> Vec<String> {
        let mut notes = Vec::from_iter(self.problem.clone());
        for host in self.order.iter().map(|&index| &self.hosts[index]) {
            // Its first word of the others comes with the second of its stats.
            let silent = host.stats.mem_available_mib.is_some() && host.stats.others.is_none();
            if host.facts.is_some() && host.target.busy.is_some() && silent {
                notes.push(format!(
                    "{} does not say what other programs do, so [host.xdis.busy] has no effect; \
                     it needs Linux and an xdis2 as new as this one",
                    host.target.defaults.name
                ));
            }
        }
        for host in self.order.iter().map(|&index| &self.hosts[index]) {
            for (key, meant) in &host.target.unknown {
                let meant = meant.map_or_else(
                    || "check its spelling".to_owned(),
                    |meant| format!("is it `{meant}`?"),
                );
                notes.push(format!(
                    "hosts.toml: `{key}` in [host.xdis] of {} means nothing to xdis2; {meant}",
                    host.target.defaults.name
                ));
            }
        }
        notes.extend(self.missing_readings());
        let others = self.other_builds();
        if !others.is_empty() {
            notes.push(format!(
                "another xdis2 build than here runs on {}; `xdis2 fleet upgrade` puts this one there",
                others.join(", ")
            ));
        }
        for host in &self.hosts {
            if let Stay::Cleaning(state) = &host.stay
                && !state.keep_files
            {
                let name = &host.target.defaults.name;
                notes.push(match &state.error {
                    Some(error) => {
                        format!("{name} has left, but its files are still there: {error}")
                    }
                    None if host.facts.is_some() => {
                        format!("{name} has left; its files are being deleted")
                    }
                    None => format!(
                        "{name} has left; its files are deleted when it can be reached (`fleet \
                         remove {name} --keep-files` leaves them)"
                    ),
                });
            }
        }
        notes
    }

    pub(super) fn leaving_view(&self, index: usize, chunks: u16) -> Option<LeavingView> {
        self.hosts[index].leaving().map(|leaving| LeavingView {
            chunks,
            episodes: leaving.episodes as u16,
            returns: leaving.returns.is_some(),
        })
    }

    pub(super) fn say(&mut self, host: Option<&str>, message: &str) -> Result<()> {
        eprintln!("xdis2: {message}");
        self.store
            .event("log", None, &json!({"host": host, "message": message}))?;
        Ok(())
    }

    /// Looks whether hosts.toml or xdis2.toml changed, and does what is due for machines that
    /// leave.
    pub(super) fn tick_machines(&mut self) -> Result<()> {
        if self.watch.next.is_none_or(|next| Instant::now() >= next) {
            self.watch.next = Some(Instant::now() + LOOK);
            let now = stamps(&self.options.config);
            let steady = now == self.watch.seen;
            self.watch.seen = now;
            if steady && self.watch.seen != self.watch.applied {
                // The mistake is in the log and in `xdis2 fleet`.
                let _ = self.reload()?;
            }
        }
        for index in 0..self.hosts.len() {
            match &self.hosts[index].stay {
                Stay::Leaving(_) => self.tick_leaving(index)?,
                Stay::Cleaning(_) => self.tick_cleaning(index)?,
                Stay::Stays | Stay::Gone => {}
            }
        }
        Ok(())
    }

    /// Reads both files again. With a mistake in either, nothing changes. The outer error is one
    /// of the ledger.
    pub(super) fn reload(&mut self) -> Result<Result<Vec<String>>> {
        self.watch.applied = stamps(&self.options.config);
        let (config, targets) = match self.read_files() {
            Ok(files) => files,
            Err(error) => {
                let problem = format!("{error:#}; the fleet stays as it was");
                if self.problem.as_ref() != Some(&problem) {
                    self.say(None, &problem)?;
                    self.problem = Some(problem.clone());
                }
                return Ok(Err(anyhow::anyhow!(problem)));
            }
        };
        self.problem = None;
        let messages = self.take_up(config, targets)?;
        for (host, message) in &messages {
            self.say(host.as_deref(), message)?;
        }
        Ok(Ok(messages
            .into_iter()
            .map(|(_, message)| message)
            .collect()))
    }

    fn read_files(&self) -> Result<(Config, Vec<Target>)> {
        let config = Config::load(&self.options.config)?;
        let path = x_hosts::default_path().context("no home for hosts.toml")?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && self.order.iter().all(|&index| index == self.here) =>
            {
                String::new()
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let located = |error: anyhow::Error| {
            anyhow::anyhow!(hosts_file::locate(&text, &format!("{error:#}")))
        };
        let hosts = Hosts::parse(&text, &path.display().to_string())
            .map_err(|error| located(error.into()))?;
        let departing: Vec<Host> = self
            .hosts
            .iter()
            .filter(|host| matches!(host.stay, Stay::Leaving(_) | Stay::Cleaning(_)))
            .map(|host| host.target.entry.clone())
            .collect();
        let targets = host::targets(hosts, &departing, &self.defaults).map_err(located)?;
        let here = targets
            .iter()
            .find(|target| target.remote.is_none())
            .context("no local machine")?;
        let current = &self.hosts[self.here].target;
        ensure!(
            here.defaults.name == current.defaults.name && here.scratch == current.scratch,
            "the name and the scratch folder of the coordinator's own machine ({}) change only \
             when it starts again",
            current.defaults.name
        );
        if let Some(mux) = &config.fleet.mux_host {
            ensure!(
                targets.iter().any(|target| target.defaults.name == *mux),
                "mux host {mux} is not an xdis host in hosts.toml"
            );
        }
        Ok((config, targets))
    }

    fn take_up(
        &mut self,
        config: Config,
        targets: Vec<Target>,
    ) -> Result<Vec<(Option<String>, String)>> {
        let mut messages = Vec::new();
        let old_config = std::mem::replace(&mut self.config, config);
        let old_order = std::mem::take(&mut self.order);
        for mut target in targets {
            let name = target.defaults.name.clone();
            let zone = self.position(&name).and_then(|index| self.time_zone(index));
            if target.busy.is_some()
                && let Some(index) = self.position(&name)
            {
                target.others = self.hosts[index].target.others.clone();
            }
            if let Some(index) = self.position(&name) {
                target.heat = self.hosts[index].target.heat.clone();
            }
            target.follow_clock(&target.time(zone));
            self.store.ensure_host(&target.defaults)?;
            let index = self.position(&name).unwrap_or(self.hosts.len());
            self.order.push(index);
            let message = match self.hosts.get(index).map(|host| &host.stay) {
                None => {
                    self.hosts.push(Session::new(target));
                    Some(format!("{name} joins the fleet"))
                }
                Some(Stay::Stays) => self.update_target(index, target)?,
                Some(Stay::Leaving(Leaving {
                    returns: Some(_), ..
                })) => {
                    let same = self.hosts[index].target.scratch == target.scratch;
                    self.hosts[index].stay = if same {
                        self.hosts[index].retarget(target);
                        Stay::Stays
                    } else {
                        Stay::Leaving(Leaving {
                            returns: Some(Box::new(target)),
                            ..leaving(true)
                        })
                    };
                    None
                }
                Some(stay) => {
                    let gone = !matches!(stay, Stay::Leaving(_));
                    if gone && !matches!(stay, Stay::Cleaning(state) if state.keep_files) {
                        self.store.forget_sources(&name)?;
                    }
                    self.store.forget_departure(&name)?;
                    let host = &mut self.hosts[index];
                    host.stay = Stay::Stays;
                    if gone {
                        host.reconnect("it joins the fleet again");
                    }
                    host.retarget(target);
                    Some(format!("{name} joins the fleet again"))
                }
            };
            messages.extend(message.map(|text| (Some(name), text)));
        }
        for index in old_order {
            if self.order.contains(&index) {
                continue;
            }
            self.order.push(index);
            let returns = self.hosts[index]
                .leaving()
                .is_none_or(|leaving| leaving.returns.is_some());
            if returns {
                let message = self.begin_leaving(index, true)?;
                messages.push((Some(self.name(index).to_owned()), message));
            }
        }
        self.default_mux = match &self.config.fleet.mux_host {
            Some(name) => self.position(name).context("mux host")?,
            None => self.here,
        };
        if format!("{:?}", old_config.tools) != format!("{:?}", self.config.tools) {
            // The local agent reads them when it starts.
            self.hosts[self.here].reconnect("the tools in xdis2.toml changed");
        }
        let sensors = |config: &Config, name: &str| -> Vec<Vec<String>> {
            config
                .sensors
                .iter()
                .filter(|sensor| sensor.host == name)
                .map(|sensor| sensor.command.clone())
                .collect()
        };
        for index in self.order.clone() {
            let commands = sensors(&self.config, self.name(index));
            let host = &mut self.hosts[index];
            if commands != sensors(&old_config, &host.target.defaults.name)
                && host.facts.as_ref().is_some_and(|facts| facts.sensors)
                && let Err(error) = host.send(AgentRequest::SetSensors { commands })
            {
                host.lose(error.to_string());
            }
        }
        self.note_file_settings()?;
        Ok(messages)
    }

    /// A machine whose entry may have changed. Its tasks run on in any case.
    fn update_target(&mut self, index: usize, target: Target) -> Result<Option<String>> {
        let old = &self.hosts[index].target;
        if old.entry == target.entry {
            return Ok(None);
        }
        let name = target.defaults.name.clone();
        if old.scratch != target.scratch {
            // Its results and running chunks are in the old folder.
            self.hosts[index].stay = Stay::Leaving(Leaving {
                returns: Some(Box::new(target)),
                ..leaving(true)
            });
            return Ok(Some(format!(
                "{name} changes to its new scratch folder when its work in the old one is done"
            )));
        }
        if old.library != target.library
            && let Some(library) = old.library.clone()
        {
            for source in self.store.sources()? {
                if source.host == name && source.path.starts_with(&library) {
                    self.store.forget_source(&name, &source.key)?;
                }
            }
        }
        if self.hosts[index].retarget(target) {
            self.store.forget_capability_failures(&name)?;
            return Ok(Some(format!("{name} reconnects with its new settings")));
        }
        if self.hosts[index].facts.is_some()
            && let Err(error) = self.send_limits(index)
        {
            self.hosts[index].lose(error.to_string());
        }
        Ok(None)
    }

    /// `xdis2 fleet upgrade` replaced the program of these machines.
    pub(super) fn reconnect_updated(
        &mut self,
        names: &[String],
        build: Option<&str>,
    ) -> Result<Vec<String>> {
        for name in names {
            let index = self.require_host(name)?;
            self.store.forget_capability_failures(name)?;
            self.hosts[index].reconnect("its program was updated");
            self.say(
                Some(name),
                &format!("{name} reconnects with another program"),
            )?;
        }
        let own = files::hash_file(&self.options.executable).ok();
        let other = build.is_some() && own.map(|(_, hash)| hash).as_deref() != build;
        Ok(Vec::from_iter(other.then(|| {
            "the coordinator runs another build; restart it with this one".to_owned()
        })))
    }

    /// Machines like the coordinator's whose program is not the same build. Said before copies
    /// between the two fail in the middle.
    fn other_builds(&self) -> Vec<&str> {
        let Some(own) = &self.hosts[self.here].facts else {
            return Vec::new();
        };
        self.order
            .iter()
            .filter(|&&index| {
                let facts = self.hosts[index].facts.as_ref();
                facts.is_some_and(|facts| facts.target == own.target && facts.build != own.build)
            })
            .map(|&index| self.name(index))
            .collect()
    }

    /// `xdis2 fleet remove`.
    pub(super) fn remove_machine(
        &mut self,
        name: &str,
        now: bool,
        keep_files: bool,
    ) -> Result<Vec<String>> {
        let index = self
            .position(name)
            .filter(|&index| !matches!(self.hosts[index].stay, Stay::Gone))
            .with_context(|| format!("unknown fleet host {name}"))?;
        if matches!(self.hosts[index].stay, Stay::Cleaning(_)) {
            if !keep_files {
                return Ok(vec![format!("{name} has left the fleet already")]);
            }
            self.store.forget_departure(name)?;
            self.hosts[index].close();
            let message = format!("{name} has left the fleet, and its files stay");
            self.say(Some(name), &message)?;
            return Ok(vec![message]);
        }
        ensure!(
            index != self.here,
            "{name} is the coordinator's own machine; `xdis2 fleet slots {name}=0` keeps it from \
             encoding"
        );
        ensure!(
            self.config.fleet.mux_host.as_deref() != Some(name),
            "{name} is the mux_host in xdis2.toml; name another machine there first"
        );
        let path = x_hosts::default_path().context("no home for hosts.toml")?;
        let hosts = Hosts::load_from(&path)?;
        if hosts.get(name).is_some_and(|host| host.has_role("xdis")) {
            hosts_file::remove(&path, name)?;
        }
        if !keep_files {
            self.store.record_departure(&Departure {
                host: name.to_owned(),
                entry: self.hosts[index].target.entry_text()?,
                handed_back: false,
            })?;
        }
        let mut messages = vec![self.begin_leaving(index, keep_files)?];
        self.say(Some(name), &messages[0].clone())?;
        if now {
            for task in self.store.active_on(name)? {
                self.cancel(index, lease_of(&task));
            }
            messages.extend(self.hand_back(index)?);
        }
        for queue in self.store.queue_names()? {
            let policy = self.store.queue(&queue)?.unwrap_or_default();
            if let Some(allowed) = &policy.hosts
                && allowed.iter().any(|host| host == name)
                && !self
                    .order
                    .iter()
                    .any(|&i| i != index && allowed.iter().any(|host| host == self.name(i)))
            {
                messages.push(format!(
                    "queue {queue} may use no other machine, so its work waits; `xdis2 queue \
                     set {queue} hosts=...` changes that"
                ));
            }
        }
        Ok(messages)
    }

    /// No new chunks from now on. Returns what happens next.
    fn begin_leaving(&mut self, index: usize, keep_files: bool) -> Result<String> {
        let name = self.name(index).to_owned();
        self.hosts[index].stay = Stay::Leaving(leaving(keep_files));
        self.store.unpin_files(&name)?;
        self.hosts[index].target.others.overrule();
        self.hosts[index].target.paused_since = None;
        if self.hosts[index].paused {
            // Frozen chunks would never end.
            self.store.change_hosts(&[HostEdit {
                host: name.clone(),
                setting: HostSetting::Paused,
                value: None,
                until_ms: None,
            }])?;
            self.hosts[index].paused = false;
            self.sync_pause(index)?;
        }
        self.drop_copies(index);
        let chunks = self
            .store
            .active_on(&name)?
            .iter()
            .filter(|task| task.kind == TaskKind::Encode)
            .count();
        Ok(match chunks {
            0 => format!("{name} leaves the fleet"),
            1 => format!("{name} leaves the fleet when its chunk is done"),
            n => format!("{name} leaves the fleet when its {n} chunks are done"),
        })
    }

    /// Sources and indexes on their way there.
    fn drop_copies(&mut self, index: usize) {
        for stage in self
            .staging
            .remove(&index)
            .unwrap_or_default()
            .into_values()
        {
            if let Staging::Copying { cancel, .. } = stage.progress {
                cancel.cancel();
            }
        }
        for (_, cancel) in self.index_copies.iter().filter(|((to, _), _)| *to == index) {
            cancel.cancel();
        }
    }

    fn tick_leaving(&mut self, index: usize) -> Result<()> {
        let name = self.name(index).to_owned();
        let touches =
            |origin: usize, target: Option<usize>| origin == index || target == Some(index);
        let mut busy: BTreeSet<i64> = self
            .imports
            .iter()
            .filter(|(_, item)| touches(item.origin, Some(item.target)))
            .map(|(lease, _)| lease.job)
            .collect();
        for batch in self.pull_batches.values() {
            if touches(batch.host, batch.collector) {
                busy.extend(&batch.jobs);
            }
        }
        let (mux, here) = (
            self.name(self.default_mux).to_owned(),
            self.name(self.here).to_owned(),
        );
        let waiting = self.store.move_muxes(&name, &mux, &here, &busy)?;
        if let Stay::Leaving(leaving) = &mut self.hosts[index].stay {
            leaving.episodes = waiting.len();
        }
        if busy.is_empty()
            && waiting.is_empty()
            && !self.pending.values().any(|pending| pending.host == index)
            && self.store.active_on(&name)?.is_empty()
        {
            self.hand_back(index)?;
        }
        Ok(())
    }

    /// Ends a machine's part in the work: what it still holds goes back to the pile.
    fn hand_back(&mut self, index: usize) -> Result<Vec<String>> {
        let name = self.name(index).to_owned();
        self.drop_copies(index);
        self.pending.retain(|_, pending| pending.host != index);
        self.imports
            .retain(|_, item| item.origin != index && item.target != index);
        for batch in self.pull_batches.values() {
            if batch.host == index || batch.collector == Some(index) {
                batch.cancel.cancel();
            }
        }
        self.pieces.retain(|_, piece| {
            if piece.host == index
                && let pieces::Progress::Cutting(cancel) = &piece.progress
            {
                cancel.cancel();
            }
            piece.host != index
        });
        self.stage_retry.retain(|(host, _), _| *host != index);
        self.copied_indexes.retain(|(host, _)| *host != index);
        self.index_copies.retain(|(host, _), _| *host != index);
        self.evicting.remove(&index);
        self.eviction_check.remove(&index);
        let known: Vec<String> = self
            .order
            .iter()
            .filter(|&&other| other != index)
            .map(|&other| self.name(other).to_owned())
            .collect();
        let mut messages = self.forget(&known, "has left the fleet")?;
        let stay = std::mem::replace(&mut self.hosts[index].stay, Stay::Stays);
        let Stay::Leaving(leaving) = stay else {
            return Ok(messages);
        };
        if let Some(target) = leaving.returns {
            let old = self.hosts[index].target.scratch.join("xdis2");
            self.store.forget_sources(&name)?;
            self.hosts[index].retarget(*target);
            let message = format!(
                "{name} works in its new scratch folder; what is in {} can be deleted",
                old.display()
            );
            self.say(Some(&name), &message)?;
            messages.push(message);
            return Ok(messages);
        }
        self.store.reset_departed(&name)?;
        self.order.retain(|&other| other != index);
        self.hosts[index].stay = Stay::Cleaning(cleaning(leaving.keep_files));
        if !leaving.keep_files {
            self.store.forget_sources(&name)?;
            self.store.record_departure(&Departure {
                host: name.clone(),
                entry: self.hosts[index].target.entry_text()?,
                handed_back: true,
            })?;
        }
        let message = format!("{name} has left the fleet");
        self.say(Some(&name), &message)?;
        messages.push(message);
        Ok(messages)
    }

    fn tick_cleaning(&mut self, index: usize) -> Result<()> {
        let host = &self.hosts[index];
        let Stay::Cleaning(state) = &host.stay else {
            return Ok(());
        };
        if state.keep_files {
            if host.facts.is_none() || state.since.elapsed() >= FAREWELL {
                self.hosts[index].close();
            }
            return Ok(());
        }
        let Some(facts) = &host.facts else {
            return Ok(());
        };
        if state
            .asked
            .is_some_and(|at| state.error.is_none() || at.elapsed() < CLEAN_RETRY)
        {
            return Ok(());
        }
        let root = facts.scratch_root.clone();
        let cleans = facts.cleans;
        let entry = &host.target.entry;
        let shared = self.order.iter().any(|&other| {
            let other = &self.hosts[other];
            other.target.entry.ssh == entry.ssh
                && other
                    .facts
                    .as_ref()
                    .is_none_or(|facts| facts.scratch_root == root)
        });
        let name = self.name(index).to_owned();
        if !cleans || shared {
            let why = if shared {
                "another machine of the fleet uses the same folder"
            } else {
                "its agent is too old to do it"
            };
            self.store.forget_departure(&name)?;
            self.hosts[index].close();
            return self.say(
                Some(&name),
                &format!("{name}: {} was not deleted: {why}", root.display()),
            );
        }
        if self.hosts[index].send(AgentRequest::Clean).is_ok()
            && let Stay::Cleaning(state) = &mut self.hosts[index].stay
        {
            state.asked = Some(Instant::now());
            state.error = None;
        }
        Ok(())
    }

    pub(super) fn cleaned(
        &mut self,
        index: usize,
        bytes: u64,
        error: Option<String>,
    ) -> Result<()> {
        let name = self.name(index).to_owned();
        let Stay::Cleaning(state) = &mut self.hosts[index].stay else {
            return Ok(());
        };
        if let Some(error) = error {
            state.error = Some(error);
            return Ok(());
        }
        self.store.forget_departure(&name)?;
        self.hosts[index].close();
        let freed = x_term::fmt::size(bytes);
        self.say(
            Some(&name),
            &format!("what xdis2 made on {name} is deleted: {freed} freed"),
        )
    }
}
