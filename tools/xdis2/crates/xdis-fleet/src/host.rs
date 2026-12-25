use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use x_hosts::{
    Host, Hosts, Transport,
    cpus::Choice,
    ssh::{self, Ssh},
};
use x_time::jiff::{Zoned, tz::TimeZone};
use xdis_store::HostRow;
use xdis_wire::{AgentFacts, AgentReply, AgentRequest, AgentStats, Limits, VERSION};

use xdis_core::settings::LP;

use crate::{
    busy, deploy, heat,
    schedule::{self, Levels, Window},
    transfer::Remote,
};

const PING: Duration = Duration::from_secs(5);
const HANDSHAKE: Duration = Duration::from_secs(60);
/// How long an agent may delete files without answering.
const CLEANING: Duration = Duration::from_secs(600);
pub(crate) const LEASE_GRACE: Duration = Duration::from_secs(15);

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct Options {
    scratch: Option<PathBuf>,
    slots: Option<u16>,
    min_free_mib: Option<u64>,
    min_scratch_free_mib: Option<u64>,
    library: Option<PathBuf>,
    keepalive: Vec<String>,
    pub(crate) agent: Option<String>,
    pub(crate) runtime: Option<String>,
    #[serde(alias = "xs_rs_path")]
    pub(crate) xs: Option<String>,
    cpus: Option<Vec<u16>>,
    /// A number, or a choice such as `"-2"`, `"leave-threads=4"` or `"fast"`.
    cores: Option<Cores>,
    #[serde(rename = "yield")]
    yields: bool,
    /// The encoder's `lp` on this machine, instead of the profile's (G15.5).
    lp: Option<u8>,
    /// The most that tasks may use of the processor, such as `50` or `"50%"`.
    cpu: Option<Percent>,
    /// In °C and watts: the share of the processor goes down where there is more (G17.3).
    max_temp: Option<u16>,
    max_watts: Option<u32>,
    /// `"pieces"`, the default for a machine without `library`: chunks come as pieces of their
    /// source (backlog.md G27). `"whole"`: the whole source is staged.
    staging: Option<String>,
    /// The ssh address under which other workers may copy sources from it (G25.3).
    peer: Option<String>,
    /// Such as `"50M"`: the most that copies to it take a second, and those from it.
    bandwidth: Option<String>,
    optional: bool,
    /// Settings by the clock (G17.1).
    schedule: Vec<schedule::Entry>,
    /// Stepping back for other programs (G17.2).
    busy: Option<busy::Entry>,
    /// Such as `"Europe/Berlin"`, when the machine does not say so itself.
    time_zone: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Cores {
    Count(i64),
    Text(String),
}

impl Cores {
    pub(crate) fn choice(self) -> Result<Choice> {
        let choice = match self {
            Self::Count(count) => count.to_string().parse(),
            Self::Text(text) => text.parse(),
        };
        let choice = choice.map_err(|error| anyhow::anyhow!("cores: {error}"))?;
        ensure!(
            choice != Choice::Cores(0),
            "cores: at least one core is needed"
        );
        Ok(choice)
    }
}

/// Percent of the processor, as a number or with its sign.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum Percent {
    Number(i64),
    Text(String),
}

impl Percent {
    pub(crate) fn number(self) -> Result<u8> {
        let text = match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text,
        };
        xdis_core::parse_percent(&text).map_err(anyhow::Error::msg)
    }
}

pub(crate) struct Target {
    /// The machine's own entry in hosts.toml.
    pub entry: Host,
    /// Keys of its `[host.xdis]` that mean nothing, and what was probably meant.
    pub unknown: Vec<(String, Option<&'static str>)>,
    pub defaults: HostRow,
    pub remote: Option<Remote>,
    pub library: Option<PathBuf>,
    pub cpus: Option<Vec<u16>>,
    pub cores: Option<Choice>,
    /// Tasks run at the lowest priority, so that other programs go first.
    pub yields: bool,
    pub lp: Option<u8>,
    /// Where other workers may copy its sources from.
    pub peer: Option<String>,
    /// In percent of the processor, or no limit.
    pub cpu: Option<u8>,
    pub scratch_floor: u64,
    /// hosts.toml's choice: chunks as pieces of their source (G27). By default, for a machine
    /// without `library`.
    pub pieces: bool,
    /// hosts.toml's limit of copies in bytes a second, or 0.
    pub bandwidth: u64,
    /// It comes and goes, so nobody is told when it does.
    pub optional: bool,
    /// What hosts.toml says without the clock. The settings above are those in force now.
    pub file: Levels,
    pub windows: Vec<Window>,
    /// The settings that a rule sets now, each with the rule's name.
    pub rules: std::collections::BTreeMap<&'static str, &'static str>,
    pub busy: Option<busy::Rule>,
    pub others: busy::State,
    /// The limits of heat and power.
    pub most: heat::Limits,
    pub heat: heat::State,
    /// Since when the rule for other programs has paused it.
    pub paused_since: Option<i64>,
    zone: Option<TimeZone>,
    pub(crate) scratch: PathBuf,
    pub(crate) executable: Option<String>,
    runtime: Option<String>,
    keepalive: Vec<String>,
    /// The xs program there.
    xs: Option<String>,
}

impl Target {
    /// Everything that only a new connection takes up.
    fn connection(&self) -> String {
        let entry = &self.entry;
        format!(
            "{:?}",
            (
                (&entry.ssh, entry.transport, &entry.address, entry.port),
                (&entry.ssh_options, &self.scratch, &self.executable),
                (&self.runtime, &self.keepalive, &self.xs),
            )
        )
    }

    /// The entry as hosts.toml text of its own.
    pub(crate) fn entry_text(&self) -> Result<String> {
        Ok(Hosts::from_hosts(vec![self.entry.clone()])?.to_toml())
    }

    /// hosts.toml's cores for now in one word: a choice, or a list of CPUs.
    pub(crate) fn file_cores(&self) -> String {
        cores_name(self.cpus.as_deref(), self.cores)
    }

    /// The time where the machine is. `reported` is the zone that its agent named.
    pub(crate) fn time(&self, reported: Option<&str>) -> Zoned {
        let now = x_time::now();
        let reported = || reported.and_then(|name| TimeZone::get(name).ok());
        match self.zone.clone().or_else(reported) {
            Some(zone) => now.with_time_zone(zone),
            None => now,
        }
    }

    pub(crate) fn clock_differs(&self, now: &Zoned) -> bool {
        let levels = Levels {
            slots: self.defaults.slots,
            min_free_mib: self.defaults.min_free_mib,
            cpus: self.cpus.clone(),
            cores: self.cores,
            yields: self.yields,
            cpu: self.cpu,
            bandwidth: self.bandwidth,
        };
        (levels, self.rules.clone(), self.paused_since) != self.ruled(now)
    }

    /// The settings with the schedule's on hosts.toml's, and those for other programs on both.
    fn ruled(
        &self,
        now: &Zoned,
    ) -> (
        Levels,
        std::collections::BTreeMap<&'static str, &'static str>,
        Option<i64>,
    ) {
        let (mut levels, names) = schedule::at(&self.windows, &self.file, now);
        let mut rules: std::collections::BTreeMap<_, _> =
            names.into_iter().map(|name| (name, "schedule")).collect();
        let Some((rule, away)) = self.busy.as_ref().zip(self.others.away()) else {
            return (levels, rules, None);
        };
        let names = rule.apply(&mut levels);
        rules.extend(names.into_iter().map(|name| (name, "busy")));
        (levels, rules, rule.pause.then_some(away.since_ms))
    }

    /// Takes up what the rules say at `now`.
    pub(crate) fn follow_clock(&mut self, now: &Zoned) {
        let (levels, rules, paused_since) = self.ruled(now);
        self.rules = rules;
        self.paused_since = paused_since;
        self.defaults.slots = levels.slots;
        self.defaults.min_free_mib = levels.min_free_mib;
        self.cpus = levels.cpus;
        self.cores = levels.cores;
        self.yields = levels.yields;
        self.cpu = levels.cpu;
        self.bandwidth = levels.bandwidth;
    }

    /// The limits for the host's agent, with the live changes of `row` on top. An agent without
    /// `live` limits gets what it knows.
    pub(crate) fn limits(&self, live: bool, row: &HostRow) -> Limits {
        let mut limits = Limits {
            min_free_mib: row.min_free_mib,
            cpus: self.cpus.clone(),
            ..Limits::default()
        };
        if live {
            limits.yields = row.yields.unwrap_or(self.yields);
            limits.cpu = self.cpu(row);
            limits.lp = self.lp;
            limits.others = self.busy.as_ref().map(|rule| rule.programs.clone());
            limits.choice = self.cores.map(|choice| choice.to_string());
            if let Some(cores) = &row.cores {
                limits.cpus = None;
                limits.choice = Some(cores.to_owned());
            }
        } else if let Some(Choice::Cores(count)) = self.cores {
            limits.cores = Some(count);
        }
        limits
    }

    /// The most that tasks may use of the processor now, in percent: a change by hand, a rule or
    /// hosts.toml, and never more than heat and power allow.
    pub(crate) fn cpu(&self, row: &HostRow) -> Option<u8> {
        let asked = row.cpu.or(self.cpu).filter(|cpu| *cpu < 100);
        [asked, self.heat.percent()].into_iter().flatten().min()
    }

    pub(crate) fn remote(&self) -> Option<Remote> {
        self.remote.clone()
    }

    pub(crate) fn uses_xsh(&self) -> bool {
        matches!(self.remote, Some(Remote::Xsh(..)))
    }

    pub(crate) fn command(
        &self,
        exe: &Path,
        config: &Path,
        deployed: Option<&str>,
        scratch: &Path,
    ) -> Command {
        if let Some(Remote::Xsh(peer, _)) = &self.remote {
            let program = std::env::var_os("XS_XSH_BIN")
                .filter(|program| !program.is_empty())
                .unwrap_or_else(|| "xsh".into());
            let mut cmd = Command::new(program);
            cmd.args([
                "__stdio",
                peer,
                "xdis-agent",
                "--",
                "--host",
                &self.defaults.name,
                "--scratch",
            ])
            .arg(scratch);
            if let Some(runtime) = &self.runtime {
                cmd.args(["--runtime-dir", runtime]);
            }
            cmd
        } else if let Some(ssh) = self.remote.as_ref().and_then(Remote::ssh) {
            let program = self
                .executable
                .as_deref()
                .or(deployed)
                .expect("resolved agent");
            let mut script = format!(
                "exec {} agent --stdio --host {} --scratch {}",
                shell_program(program),
                ssh::sh_quote(&self.defaults.name),
                ssh::sh_quote(&scratch.to_string_lossy())
            );
            if let Some(runtime) = &self.runtime {
                script.push_str(&format!(" --runtime-dir {}", shell_program(runtime)));
            }
            ssh.command(&script)
        } else {
            let mut cmd = Command::new(exe);
            cmd.arg("--config")
                .arg(config)
                .args([
                    "agent",
                    "--stdio",
                    "--host",
                    &self.defaults.name,
                    "--scratch",
                ])
                .arg(scratch);
            if let Some(runtime) = &self.runtime {
                cmd.arg("--runtime-dir")
                    .arg(xdis_pipeline::tools::expand(runtime));
            }
            cmd
        }
    }
}

pub(crate) fn options_for(host: &Host) -> Result<Options> {
    Ok(host
        .tool("xdis")
        .cloned()
        .map(|options| options.try_into())
        .transpose()
        .with_context(|| format!("[host.xdis] for {}", host.name))?
        .unwrap_or_default())
}

pub(crate) fn cores_name(cpus: Option<&[u16]>, cores: Option<Choice>) -> String {
    match cpus {
        Some(cpus) => {
            let cpus: Vec<_> = cpus.iter().map(|&cpu| usize::from(cpu)).collect();
            format!("cpus {}", x_hosts::cpus::list(&cpus))
        }
        None => cores.unwrap_or(Choice::All).to_string(),
    }
}

pub(crate) fn shell_program(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", ssh::sh_quote(rest)),
        None => ssh::sh_quote(path),
    }
}

/// Where the coordinator keeps things, and what a machine gets that hosts.toml says nothing about.
pub(crate) struct Defaults {
    pub ssh: PathBuf,
    pub scratch: PathBuf,
    pub slots: u16,
    pub floor: u64,
}

pub(crate) fn load_targets(defaults: &Defaults) -> Result<Vec<Target>> {
    targets(Hosts::load()?.unwrap_or_default(), &[], defaults)
}

/// The machines of hosts.toml. `departing` have left the file but are still connected to.
pub(crate) fn targets(
    hosts: Hosts,
    departing: &[Host],
    defaults: &Defaults,
) -> Result<Vec<Target>> {
    let over_ssh = |host: &Host| host.transport != Transport::Xsh && !host.is_local();
    if hosts
        .iter()
        .any(|host| host.has_role("xdis") && over_ssh(host))
        || departing.iter().any(over_ssh)
    {
        let known = |host: &&Host| hosts.get(&host.name).is_none_or(|h| h.ssh != host.ssh);
        let all = hosts.iter().chain(departing.iter().filter(known)).cloned();
        let mut names = std::collections::BTreeSet::new();
        let all = all.filter(|host| names.insert(host.name.clone())).collect();
        ssh::write_host_options(&Hosts::from_hosts(all)?)?;
    }
    let mut selected: Vec<_> = hosts
        .iter()
        .filter(|host| host.has_role("xdis"))
        .cloned()
        .collect();
    let locals = selected
        .iter()
        .filter(|host| host.is_local() && host.transport != Transport::Xsh)
        .count();
    ensure!(locals <= 1, "the xdis fleet can have only one local host");
    if locals == 0 {
        let name = if selected.iter().any(|host| host.name == "local") {
            "coordinator"
        } else {
            "local"
        };
        ensure!(
            !selected.iter().any(|host| host.name == name),
            "configure a local xdis host with a unique name"
        );
        selected.insert(0, Host::new(name, None));
    }
    selected
        .into_iter()
        .map(|host| target(host, defaults))
        .collect()
}

/// One machine as the coordinator uses it.
pub(crate) fn target(host: Host, defaults: &Defaults) -> Result<Target> {
    let entry = host.clone();
    let options = options_for(&host)?;
    let slot_target = options
        .slots
        .map(u32::from)
        .or(host.slots)
        .unwrap_or_else(|| u32::from(defaults.slots));
    ensure!(
        slot_target <= 32,
        "{}: xdis slots must be between 0 and 32",
        host.name
    );
    let cores = options
        .cores
        .map(Cores::choice)
        .transpose()
        .with_context(|| format!("{}: xdis", host.name))?;
    ensure!(
        cores.is_none() || options.cpus.is_none(),
        "{}: specify positive physical cores or a logical CPU list",
        host.name
    );
    ensure!(
        options
            .library
            .as_ref()
            .is_none_or(|path| path.is_absolute()),
        "{}: xdis library must be absolute",
        host.name
    );
    // Pieces by default for a machine that does not read the library itself.
    let pieces = match options.staging.as_deref() {
        None => options.library.is_none(),
        Some("whole") => false,
        Some("pieces") => true,
        Some(other) => anyhow::bail!(
            "{}: xdis staging is \"pieces\" or \"whole\", not {other:?}",
            host.name
        ),
    };
    let remote = if host.transport == Transport::Xsh {
        Some(Remote::Xsh(host.name.clone(), Arc::default()))
    } else if host.is_local() {
        None
    } else {
        Some(Remote::Ssh {
            ssh: Ssh::for_host(&defaults.ssh, &host)?,
            xs: options.xs.clone().unwrap_or_else(|| "xs-rs".into()),
            pace: Arc::default(),
        })
    };
    let local = remote.is_none();
    let bandwidth = options
        .bandwidth
        .as_deref()
        .map_or(Ok(0), xdis_core::bandwidth::parse)
        .map_err(|error| anyhow::anyhow!("{}: xdis {error}", host.name))?;
    ensure!(
        !local || bandwidth == 0,
        "{}: nothing is copied to this machine over a network, so bandwidth has no use",
        host.name
    );
    let windows = options
        .schedule
        .into_iter()
        .enumerate()
        .map(|(n, entry)| {
            Window::new(entry).with_context(|| format!("{}: xdis schedule {}", host.name, n + 1))
        })
        .collect::<Result<Vec<_>>>()?;
    let busy = options
        .busy
        .map(busy::Rule::new)
        .transpose()
        .with_context(|| format!("{}: xdis busy", host.name))?;
    ensure!(
        !local
            || !(windows.iter().any(Window::limits_copies)
                || busy.as_ref().is_some_and(busy::Rule::limits_copies)),
        "{}: nothing is copied to this machine over a network, so bandwidth has no use",
        host.name
    );
    let zone = options
        .time_zone
        .as_deref()
        .map(TimeZone::get)
        .transpose()
        .with_context(|| {
            format!(
                "{}: xdis time_zone is a name such as \"Europe/Berlin\"",
                host.name
            )
        })?;
    ensure!(
        options
            .max_temp
            .is_none_or(|most| (30..=120).contains(&most))
            && options.max_watts.is_none_or(|most| most > 0),
        "{}: max_temp is 30 to 120 °C, and max_watts more than 0",
        host.name
    );
    ensure!(
        options.lp.is_none_or(|lp| LP.contains(&lp)),
        "{}: xdis lp is 1 to 6",
        host.name
    );
    ensure!(
        options.peer.as_deref().is_none_or(|peer| {
            !local
                && !peer.is_empty()
                && !peer.starts_with('-')
                && peer
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b))
        }),
        "{}: xdis peer is the ssh address of a worker, such as \"me@192.168.1.5\"",
        host.name
    );
    let cpu = options
        .cpu
        .map(Percent::number)
        .transpose()
        .with_context(|| host.name.clone())?
        .filter(|cpu| *cpu < 100);
    let file = Levels {
        slots: slot_target as u16,
        min_free_mib: options.min_free_mib.unwrap_or(defaults.floor),
        cpus: options.cpus,
        cores,
        yields: options.yields,
        cpu,
        bandwidth,
    };
    Ok(Target {
        unknown: crate::hosts_file::unknown_keys(&entry),
        entry,
        remote,
        defaults: HostRow {
            name: host.name,
            slots: file.slots,
            min_free_mib: file.min_free_mib,
            ..HostRow::default()
        },
        library: options.library,
        cpus: file.cpus.clone(),
        cores,
        yields: file.yields,
        cpu,
        pieces,
        bandwidth,
        file,
        windows,
        rules: Default::default(),
        busy,
        others: Default::default(),
        lp: options.lp,
        peer: options.peer,
        most: heat::Limits {
            max_temp: options.max_temp.map(f64::from),
            max_watts: options.max_watts.map(f64::from),
        },
        heat: Default::default(),
        paused_since: None,
        zone,
        optional: options.optional,
        xs: options.xs,
        scratch_floor: options
            .min_scratch_free_mib
            .unwrap_or(4096)
            .saturating_mul(1 << 20),
        scratch: options.scratch.unwrap_or_else(|| {
            if local {
                defaults.scratch.clone()
            } else {
                "~/.cache".into()
            }
        }),
        executable: options.agent,
        runtime: options.runtime,
        keepalive: options.keepalive,
    })
}

pub(crate) struct Message {
    pub host: usize,
    pub generation: u64,
    pub reply: Result<AgentReply, String>,
}

pub(crate) struct Connection {
    child: Child,
    pub sender: SyncSender<AgentRequest>,
    started: Instant,
    ping_at: Instant,
    last_pong: Instant,
    sequence: u64,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Whether a machine stays in the fleet (G13.4). A machine that is gone keeps its place in the
/// coordinator's list, so that a late message or copy never finds another one there; the place is
/// used again only for a machine of the same name.
pub(crate) enum Stay {
    Stays,
    Leaving(Leaving),
    /// Out of the fleet, but what xdis2 made there is not deleted yet.
    Cleaning(Cleaning),
    Gone,
}

/// A machine whose work is done first. It gets no new chunks.
pub(crate) struct Leaving {
    pub keep_files: bool,
    /// It comes back at once, as this. For a new scratch folder: results wait in the old one.
    pub returns: Option<Box<Target>>,
    /// Open jobs whose results it holds.
    pub episodes: usize,
}

pub(crate) struct Cleaning {
    pub keep_files: bool,
    pub since: Instant,
    pub asked: Option<Instant>,
    /// What went wrong the last time.
    pub error: Option<String>,
}

pub(crate) struct Session {
    pub target: Target,
    pub stay: Stay,
    pub facts: Option<AgentFacts>,
    pub stats: AgentStats,
    pub generation: u64,
    pub unavailable: Option<String>,
    pub limits_blocked: Option<String>,
    /// What holds its tasks to their share of the processor.
    pub share: Option<xdis_wire::Share>,
    /// Its tasks are frozen, and it gets no new ones.
    pub paused: bool,
    pub disconnected: Option<Instant>,
    retry_at: Instant,
    backoff: Duration,
    conn: Option<Connection>,
    deploying: Option<Receiver<Result<String, String>>>,
    deployed: Option<String>,
    keeper: Option<Child>,
    restart_keeper: Instant,
}

impl Session {
    pub fn new(target: Target) -> Self {
        Self {
            target,
            stay: Stay::Stays,
            facts: None,
            stats: AgentStats::default(),
            generation: 0,
            unavailable: None,
            limits_blocked: None,
            share: None,
            disconnected: Some(Instant::now()),
            retry_at: Instant::now(),
            backoff: PING,
            paused: false,
            conn: None,
            deploying: None,
            deployed: None,
            keeper: None,
            restart_keeper: Instant::now(),
        }
    }

    /// Whether the machine has a place in the fleet: it is not gone, and its work is not all
    /// handed back.
    pub fn present(&self) -> bool {
        !matches!(self.stay, Stay::Cleaning(_) | Stay::Gone)
    }

    pub fn leaving(&self) -> Option<&Leaving> {
        match &self.stay {
            Stay::Leaving(leaving) => Some(leaving),
            _ => None,
        }
    }

    /// Takes up a changed hosts.toml entry. True when that needs a new connection, which this
    /// starts; tasks run on meanwhile.
    pub fn retarget(&mut self, mut target: Target) -> bool {
        let reconnect = self.target.connection() != target.connection();
        // Copies that run now keep to the limit of the new entry too.
        if let (Some(new), Some(old)) = (&mut target.remote, &self.target.remote) {
            new.keep_pace(old);
        }
        self.target = target;
        if reconnect {
            self.reconnect("hosts.toml changed");
        }
        reconnect
    }

    /// Starts over with a new connection. Tasks are detached from it and run on.
    pub fn reconnect(&mut self, reason: &str) {
        self.lose(reason);
        self.deployed = None;
        self.deploying = None;
        self.stop_keeper();
        self.retry_at = Instant::now();
        self.backoff = PING;
    }

    /// Ends the connection for good.
    pub fn close(&mut self) {
        self.lose("it left the fleet");
        self.deploying = None;
        self.stop_keeper();
        self.stay = Stay::Gone;
    }

    fn stop_keeper(&mut self) {
        if let Some(mut keeper) = self.keeper.take() {
            let _ = keeper.kill();
            let _ = keeper.wait();
        }
    }

    pub fn send(&self, message: AgentRequest) -> io::Result<()> {
        let conn = self
            .conn
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "agent is disconnected"))?;
        conn.sender.try_send(message).map_err(io::Error::other)
    }

    pub fn hello(&mut self, facts: AgentFacts) -> Result<()> {
        ensure!(
            facts.host == self.target.defaults.name,
            "agent identified itself as {}",
            facts.host
        );
        ensure!(
            facts.scratch_root.is_absolute(),
            "agent did not advertise an absolute scratch root"
        );
        self.facts = Some(facts);
        self.disconnected = None;
        self.unavailable = None;
        self.limits_blocked = Some("waiting for agent limits".into());
        self.backoff = PING;
        if let Some(conn) = &mut self.conn {
            conn.last_pong = Instant::now();
        }
        Ok(())
    }

    pub fn pong(&mut self, sequence: u64) {
        if let Some(conn) = &mut self.conn
            && sequence == conn.sequence
        {
            conn.last_pong = Instant::now();
        }
    }

    pub fn lose(&mut self, reason: impl Into<String>) {
        if self.facts.is_none() {
            self.deployed = None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.conn = None;
        self.facts = None;
        self.stats = AgentStats::default();
        self.unavailable = Some(reason.into());
        self.limits_blocked = None;
        self.disconnected.get_or_insert_with(Instant::now);
        self.retry_at = Instant::now() + self.backoff;
        self.backoff = (self.backoff * 2).min(Duration::from_secs(60));
    }

    pub fn tick(&mut self, host: usize, exe: &Path, config: &Path, output: &SyncSender<Message>) {
        self.keepalive();
        if let Some(conn) = &mut self.conn {
            // Deleting a few hundred gigabytes can keep an agent from answering.
            let cleaning = matches!(&self.stay, Stay::Cleaning(c)
                if c.asked.is_some_and(|at| at.elapsed() < CLEANING));
            let expired = if cleaning {
                false
            } else if self.facts.is_some() {
                conn.last_pong.elapsed() >= LEASE_GRACE
            } else {
                conn.started.elapsed() >= HANDSHAKE
            };
            if expired {
                self.lose("agent heartbeat expired");
            } else if conn.ping_at.elapsed() >= PING {
                conn.sequence += 1;
                conn.ping_at = Instant::now();
                if conn
                    .sender
                    .try_send(AgentRequest::Ping {
                        sequence: conn.sequence,
                    })
                    .is_err()
                {
                    self.lose("agent is not reading requests");
                }
            }
        } else if Instant::now() >= self.retry_at {
            if !self.agent_ready(exe) {
                return;
            }
            self.generation = self.generation.wrapping_add(1);
            match connect(
                self.target
                    .command(exe, config, self.deployed.as_deref(), &self.target.scratch),
                self.target.uses_xsh(),
                host,
                self.generation,
                output,
            ) {
                Ok(conn) => self.conn = Some(conn),
                Err(error) => self.lose(format!("start agent: {error:#}")),
            }
        }
    }

    fn agent_ready(&mut self, exe: &Path) -> bool {
        if let Some(result) = &self.deploying {
            let result = match result.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => Err("agent deployment ended early".into()),
            };
            self.deploying = None;
            match result {
                Ok(executable) => {
                    self.deployed = Some(executable);
                    return true;
                }
                Err(error) => {
                    self.lose(error);
                    return false;
                }
            }
        }
        if let Some(remote @ Remote::Ssh { .. }) = self.target.remote()
            && self.target.executable.is_none()
            && self.deployed.is_none()
        {
            let (send, receive) = mpsc::sync_channel(1);
            let scratch = self.target.scratch.clone();
            let exe = exe.to_owned();
            std::thread::spawn(move || {
                let result = deploy::agent(&remote, &scratch, &exe)
                    .map_err(|error| format!("deploy agent: {error:#}"));
                let _ = send.send(result);
            });
            self.deploying = Some(receive);
            return false;
        }
        true
    }

    fn keepalive(&mut self) {
        let Some((program, args)) = self.target.keepalive.split_first() else {
            return;
        };
        if let Some(keeper) = &mut self.keeper {
            if keeper.try_wait().is_ok_and(|status| status.is_none()) {
                return;
            }
            self.keeper = None;
        }
        if Instant::now() >= self.restart_keeper {
            self.restart_keeper = Instant::now() + PING;
            self.keeper = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .ok();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop_keeper();
    }
}

pub(crate) fn connect(
    mut command: Command,
    xsh: bool,
    host: usize,
    generation: u64,
    output: &SyncSender<Message>,
) -> io::Result<Connection> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().expect("piped agent input");
    let mut replies = BufReader::new(child.stdout.take().expect("piped agent output"));
    let (sender, receiver) = mpsc::sync_channel(64);
    sender
        .try_send(AgentRequest::Hello { version: VERSION })
        .expect("new channel is empty");
    let write_error = output.clone();
    std::thread::spawn(move || {
        for msg in receiver {
            if let Err(error) = xdis_wire::write(&mut input, &msg) {
                let _ = write_error.send(Message {
                    host,
                    generation,
                    reply: Err(error.to_string()),
                });
                break;
            }
        }
    });
    let output = output.clone();
    std::thread::spawn(move || {
        if xsh {
            let mut ready = [0];
            let result = replies
                .read_exact(&mut ready)
                .map_err(|error| format!("xsh did not open the xdis-agent service: {error}"))
                .and_then(|()| {
                    if ready == [0] {
                        Ok(())
                    } else {
                        Err("invalid xdis-agent service response from xsh".into())
                    }
                });
            if let Err(error) = result {
                let _ = output.send(Message {
                    host,
                    generation,
                    reply: Err(error),
                });
                return;
            }
        }
        loop {
            let reply = match xdis_wire::read(&mut replies) {
                Ok(Some(reply)) => Ok(reply),
                Ok(None) => Err("agent closed its session".into()),
                Err(error) => Err(error.to_string()),
            };
            let stop = reply.is_err();
            if output
                .send(Message {
                    host,
                    generation,
                    reply,
                })
                .is_err()
                || stop
            {
                break;
            }
        }
    });
    let now = Instant::now();
    Ok(Connection {
        child,
        sender,
        started: now,
        ping_at: now,
        last_pong: now,
        sequence: 0,
    })
}
