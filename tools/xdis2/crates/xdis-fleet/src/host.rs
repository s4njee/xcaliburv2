use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use x_hosts::{
    Host, Hosts, Transport,
    cpus::Choice,
    ssh::{self, Ssh},
};
use xdis_store::HostRow;
use xdis_wire::{AgentFacts, AgentReply, AgentRequest, AgentStats, Limits, VERSION};

use crate::{deploy, transfer::Remote};

const PING: Duration = Duration::from_secs(5);
const HANDSHAKE: Duration = Duration::from_secs(60);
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
    agent: Option<String>,
    runtime: Option<String>,
    #[serde(alias = "xs_rs_path")]
    pub(crate) xs: Option<String>,
    cpus: Option<Vec<u16>>,
    /// A number, or a choice such as `"-2"`, `"leave-threads=4"` or `"fast"`.
    cores: Option<Cores>,
    #[serde(rename = "yield")]
    yields: bool,
    /// `"pieces"`: chunks come as pieces of their source (backlog.md G27). `"whole"`, the
    /// default: the whole source is staged.
    staging: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Cores {
    Count(i64),
    Text(String),
}

pub(crate) struct Target {
    pub defaults: HostRow,
    pub remote: Option<Remote>,
    pub library: Option<PathBuf>,
    pub cpus: Option<Vec<u16>>,
    pub cores: Option<Choice>,
    /// Tasks run at the lowest priority, so that other programs go first.
    pub yields: bool,
    pub scratch_floor: u64,
    /// hosts.toml's choice: chunks as pieces of their source (G27). By default, for a machine
    /// without `library`.
    pub pieces: bool,
    pub(crate) scratch: PathBuf,
    pub(crate) executable: Option<String>,
    runtime: Option<String>,
    keepalive: Vec<String>,
}

impl Target {
    /// hosts.toml's cores in one word: a choice, or a list of CPUs.
    pub(crate) fn file_cores(&self) -> String {
        match (&self.cpus, self.cores) {
            (Some(cpus), _) => {
                let cpus: Vec<_> = cpus.iter().map(|&cpu| usize::from(cpu)).collect();
                format!("cpus {}", x_hosts::cpus::list(&cpus))
            }
            (None, choice) => choice.unwrap_or(Choice::All).to_string(),
        }
    }

    /// The limits for the host's agent, with the live changes `cores` and `yields` on top. An
    /// agent without `live` limits gets what it knows.
    pub(crate) fn limits(
        &self,
        live: bool,
        min_free_mib: u64,
        cores: Option<&str>,
        yields: Option<bool>,
    ) -> Limits {
        let mut limits = Limits {
            min_free_mib,
            cpus: self.cpus.clone(),
            ..Limits::default()
        };
        if live {
            limits.yields = yields.unwrap_or(self.yields);
            limits.choice = self.cores.map(|choice| choice.to_string());
            if let Some(cores) = cores {
                limits.cpus = None;
                limits.choice = Some(cores.to_owned());
            }
        } else if let Some(Choice::Cores(count)) = self.cores {
            limits.cores = Some(count);
        }
        limits
    }

    pub(crate) fn remote(&self) -> Option<Remote> {
        self.remote.clone()
    }

    pub(crate) fn uses_xsh(&self) -> bool {
        matches!(self.remote, Some(Remote::Xsh(_)))
    }

    pub(crate) fn command(
        &self,
        exe: &Path,
        config: &Path,
        deployed: Option<&str>,
        scratch: &Path,
    ) -> Command {
        if let Some(Remote::Xsh(peer)) = &self.remote {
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

pub(crate) fn shell_program(path: &str) -> String {
    match path.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME\"/{}", ssh::sh_quote(rest)),
        None => ssh::sh_quote(path),
    }
}

pub(crate) fn load_targets(
    dir: &Path,
    scratch: &Path,
    slots: u16,
    floor: u64,
) -> Result<Vec<Target>> {
    let hosts = Hosts::load()?.unwrap_or_default();
    if hosts
        .iter()
        .any(|host| host.has_role("xdis") && host.transport != Transport::Xsh && !host.is_local())
    {
        ssh::write_host_options(&hosts)?;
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
        .map(|host| {
            let options = options_for(&host)?;
            let slot_target = options
                .slots
                .map(u32::from)
                .or(host.slots)
                .unwrap_or_else(|| u32::from(slots));
            ensure!(
                slot_target <= 32,
                "{}: xdis slots must be between 0 and 32",
                host.name
            );
            let cores = options
                .cores
                .map(|cores| match cores {
                    Cores::Count(count) => count.to_string().parse(),
                    Cores::Text(text) => text.parse(),
                })
                .transpose()
                .map_err(|error| anyhow::anyhow!("{}: xdis cores: {error}", host.name))?;
            ensure!(
                cores != Some(Choice::Cores(0)) && (cores.is_none() || options.cpus.is_none()),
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
                Some(Remote::Xsh(host.name.clone()))
            } else if host.is_local() {
                None
            } else {
                Some(Remote::Ssh {
                    ssh: Ssh::for_host(dir, &host)?,
                    xs: options.xs.unwrap_or_else(|| "xs-rs".into()),
                })
            };
            let local = remote.is_none();
            Ok(Target {
                remote,
                defaults: HostRow {
                    name: host.name,
                    slots: slot_target as u16,
                    min_free_mib: options.min_free_mib.unwrap_or(floor),
                    ..HostRow::default()
                },
                library: options.library,
                cpus: options.cpus,
                cores,
                yields: options.yields,
                pieces,
                scratch_floor: options
                    .min_scratch_free_mib
                    .unwrap_or(4096)
                    .saturating_mul(1 << 20),
                scratch: options.scratch.unwrap_or_else(|| {
                    if local {
                        scratch.to_owned()
                    } else {
                        "~/.cache".into()
                    }
                }),
                executable: options.agent,
                runtime: options.runtime,
                keepalive: options.keepalive,
            })
        })
        .collect()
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

pub(crate) struct Session {
    pub target: Target,
    pub facts: Option<AgentFacts>,
    pub stats: AgentStats,
    pub generation: u64,
    pub unavailable: Option<String>,
    pub limits_blocked: Option<String>,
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
            facts: None,
            stats: AgentStats::default(),
            generation: 0,
            unavailable: None,
            limits_blocked: None,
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
            let expired = if self.facts.is_some() {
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
        if let Some(keeper) = &mut self.keeper {
            let _ = keeper.kill();
            let _ = keeper.wait();
        }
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
