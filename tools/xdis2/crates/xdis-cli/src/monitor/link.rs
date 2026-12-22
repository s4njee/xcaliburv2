use std::ffi::{OsStr, OsString};
use std::io::BufReader;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use x_hosts::ssh::{Ssh, sh_quote_os};
use xdis_wire::{FleetReply, MonitorRecord};

use crate::{cli::Env, fleet};

#[derive(Clone)]
pub(super) enum Target {
    Local {
        executable: PathBuf,
        socket: PathBuf,
        config: PathBuf,
        database: PathBuf,
    },
    Remote {
        ssh: Ssh,
        command: Vec<OsString>,
    },
}

impl Target {
    pub fn new(env: &Env, on: Option<&str>) -> Result<Self> {
        if let Some(name) = on {
            let hosts =
                x_hosts::Hosts::load()?.context("configure the monitor host in hosts.toml")?;
            let host = hosts
                .get(name)
                .with_context(|| format!("no host named {name} in hosts.toml"))?;
            ensure!(
                host.transport != x_hosts::Transport::Xsh || !host.is_local(),
                "{name}: monitor --on requires an SSH destination"
            );
            if !host.is_local() {
                let configured = host.tool("xdis").and_then(|options| options.get("monitor"));
                let command = if let Some(value) = configured {
                    let context =
                        || format!("{name}: [host.xdis] monitor must be an argv array of strings");
                    let command = value
                        .as_array()
                        .with_context(context)?
                        .iter()
                        .map(|arg| arg.as_str().map(OsString::from).with_context(context))
                        .collect::<Result<Vec<_>>>()?;
                    ensure!(
                        command.first().is_some_and(|arg| !arg.is_empty()),
                        "{name}: [host.xdis] monitor needs an executable"
                    );
                    command
                } else {
                    vec![default_remote_program(std::env::args_os().next().as_deref()).into()]
                };
                x_hosts::ssh::write_host_options(&hosts)?;
                let config = x_hosts::ssh::shared_dir()?.join("xdis2-monitor");
                return Ok(Self::Remote {
                    ssh: Ssh::for_host(&config, host)?,
                    command,
                });
            }
        }
        Ok(Self::Local {
            executable: std::env::current_exe()?,
            socket: std::path::absolute(env.socket())?,
            config: std::path::absolute(&env.config_path)?,
            database: std::path::absolute(env.database()?)?,
        })
    }

    pub fn command(&self, argv: &[OsString]) -> Command {
        let mut command = match self {
            Self::Local {
                executable,
                socket,
                config,
                database,
            } => {
                let mut command = Command::new(executable);
                command
                    .arg("--config")
                    .arg(config)
                    .arg("--db")
                    .arg(database)
                    .arg("--socket")
                    .arg(socket);
                command.args(argv);
                command
            }
            Self::Remote { ssh, command } => ssh.command_os(&remote_script(command, argv)),
        };
        command.stdin(Stdio::null());
        command
    }
}

fn default_remote_program(invoked_as: Option<&OsStr>) -> &'static str {
    if invoked_as.and_then(|path| Path::new(path).file_name()) == Some(OsStr::new("xdis")) {
        "xdis"
    } else {
        "xdis2"
    }
}

fn remote_script(command: &[OsString], argv: &[OsString]) -> OsString {
    let mut script = OsString::from("exec");
    for arg in command.iter().chain(argv) {
        script.push(" ");
        script.push(sh_quote_os(arg));
    }
    script
}

pub(super) enum Input {
    Record(MonitorRecord),
    Unavailable(String),
}

enum Closer {
    Local(UnixStream),
    Ssh(Child),
}

impl Closer {
    fn stop(&mut self) {
        match self {
            Self::Local(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::Ssh(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[derive(Default)]
struct Stop {
    cancelled: AtomicBool,
    active: Mutex<Option<Closer>>,
}

pub(super) struct Link {
    stop: Arc<Stop>,
    thread: std::thread::Thread,
    pub input: mpsc::Receiver<Input>,
}

impl Link {
    pub fn connect(target: Target) -> Self {
        let stop = Arc::<Stop>::default();
        let flag = stop.clone();
        let (sender, input) = mpsc::sync_channel(128);
        let worker = std::thread::spawn(move || follow(&target, &flag, &sender));
        Self {
            stop,
            thread: worker.thread().clone(),
            input,
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.cancelled.store(true, Ordering::Relaxed);
        if let Some(mut closer) = self
            .stop
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            closer.stop();
        }
        self.thread.unpark();
    }
}

fn follow(target: &Target, stop: &Stop, sender: &mpsc::SyncSender<Input>) {
    let mut pause = Duration::from_secs(1);
    let mut since = None;
    while !stop.cancelled.load(Ordering::Relaxed) {
        let result = (|| -> Result<()> {
            let (mut input, mut closer) = Session::open(target, since)?;
            {
                let mut active = stop.active.lock().unwrap_or_else(|e| e.into_inner());
                if stop.cancelled.load(Ordering::Relaxed) {
                    closer.stop();
                    return Ok(());
                }
                *active = Some(closer);
            }
            while let Some(record) = input.read()? {
                since = match &record {
                    MonitorRecord::Snapshot { snapshot } => {
                        pause = Duration::from_secs(1);
                        Some(snapshot.replay_after.unwrap_or(snapshot.seq))
                    }
                    MonitorRecord::Update { update } => Some(update.seq),
                };
                if sender.send(Input::Record(record)).is_err() {
                    return Ok(());
                }
            }
            bail!("event stream closed")
        })();
        if let Some(mut closer) = stop.active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            closer.stop();
        }
        if stop.cancelled.load(Ordering::Relaxed) {
            break;
        }
        if let Err(error) = result
            && sender
                .send(Input::Unavailable(format!("{error:#}")))
                .is_err()
        {
            break;
        }
        std::thread::park_timeout(pause);
        pause = (pause * 2).min(Duration::from_secs(30));
    }
}

enum Session {
    Local {
        reader: BufReader<UnixStream>,
        first: Option<FleetReply>,
        pending: std::vec::IntoIter<xdis_wire::MonitorUpdate>,
    },
    Remote(BufReader<ChildStdout>),
}

impl Session {
    fn open(target: &Target, since: Option<i64>) -> Result<(Self, Closer)> {
        match target {
            Target::Local { socket, .. } => {
                let (first, reader) = fleet::subscribe(socket, since)?;
                let close = Closer::Local(reader.get_ref().try_clone()?);
                Ok((
                    Self::Local {
                        reader,
                        first: Some(first),
                        pending: Vec::new().into_iter(),
                    },
                    close,
                ))
            }
            Target::Remote { .. } => {
                let mut args = vec![OsString::from("events"), OsString::from("--json")];
                if let Some(seq) = since {
                    args.extend([OsString::from("--since"), OsString::from(seq.to_string())]);
                }
                let mut child = target
                    .command(&args)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .context("start SSH event stream")?;
                let reader = BufReader::new(child.stdout.take().expect("piped SSH stdout"));
                Ok((Self::Remote(reader), Closer::Ssh(child)))
            }
        }
    }

    fn read(&mut self) -> Result<Option<MonitorRecord>> {
        match self {
            Self::Remote(reader) => Ok(xdis_wire::read(reader)?),
            Self::Local {
                reader,
                first,
                pending,
            } => loop {
                if let Some(update) = pending.next() {
                    return Ok(Some(MonitorRecord::Update {
                        update: Box::new(update),
                    }));
                }
                let reply = if first.is_some() {
                    first.take()
                } else {
                    xdis_wire::read(reader)?
                };
                match reply {
                    None => return Ok(None),
                    Some(FleetReply::StreamSnapshot { snapshot }) => {
                        return Ok(Some(MonitorRecord::Snapshot { snapshot }));
                    }
                    Some(FleetReply::StreamUpdates { updates }) => *pending = updates.into_iter(),
                    Some(FleetReply::Error { message, .. }) => bail!("{message}"),
                    _ => bail!("unexpected reply during event subscription"),
                }
            },
        }
    }
}

pub(super) fn argv(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsStr::new).map(OsStr::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_monitor_uses_the_invoked_name_or_the_hosts_command() {
        assert_eq!(
            default_remote_program(Some(OsStr::new("/tmp/bin/xdis"))),
            "xdis"
        );
        assert_eq!(default_remote_program(Some(OsStr::new("xdis2"))), "xdis2");
        assert_eq!(
            remote_script(&argv(&["xdis"]), &argv(&["events", "--json"])),
            "exec 'xdis' 'events' '--json'"
        );
        assert_eq!(
            remote_script(
                &argv(&["/opt/test bin/xdis", "--socket", "/run/user's fleet.sock"]),
                &argv(&["fleet", "slots", "freya=2"]),
            ),
            "exec '/opt/test bin/xdis' '--socket' '/run/user'\\''s fleet.sock' 'fleet' 'slots' 'freya=2'"
        );
    }
}
