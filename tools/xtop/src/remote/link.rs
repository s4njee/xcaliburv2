//! Reaching a machine: over ssh or xsh as hosts.toml says, and the sampler running there.

use std::{
    ffi::OsString,
    io::{self, Write},
    process::{Command, Stdio},
    task::Waker,
    thread,
    time::{Duration, Instant},
};

use serde::de::DeserializeOwned;
use x_hosts::{
    Host, Hosts, Transport,
    ssh::{self, Ssh},
    xsh::{JsonStream, MAX_SAMPLE},
};

use super::{
    MAX_PEERS, Pin, REFRESH, Summary,
    wire::{Decoder, MAX_FRAME, Update},
};
use crate::{
    config::{Config, SampleKind},
    drives::Order,
    model::Snapshot,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// This machine.
    Here,
    /// An ssh destination.
    Ssh(String),
    /// A paired peer's name.
    Xsh(String),
}

impl Route {
    pub fn of(host: &Host) -> Self {
        match &host.ssh {
            None => Self::Here,
            Some(_) if host.transport == Transport::Xsh => Self::Xsh(host.name.clone()),
            Some(destination) => Self::Ssh(destination.clone()),
        }
    }

    /// A name from the command line: hosts.toml's, a paired peer's, or anything ssh accepts.
    pub fn named(name: &str) -> Result<Self, String> {
        let hosts = load()?;
        Ok(match hosts.as_ref().and_then(|hosts| hosts.get(name)) {
            Some(host) => Self::of(host),
            None if paired(name) => Self::Xsh(name.into()),
            None => Self::Ssh(name.into()),
        })
    }
}

/// hosts.toml, with its ssh options written where the connections read them.
pub fn load() -> Result<Option<Hosts>, String> {
    let hosts = Hosts::load().map_err(|error| error.to_string())?;
    if let Some(hosts) = &hosts {
        ssh::write_host_options(hosts).map_err(|error| format!("ssh options: {error}"))?;
    }
    Ok(hosts)
}

/// Whether xsh knows this peer, asking its local daemon. Without xsh, no.
pub fn paired(name: &str) -> bool {
    let Ok(mut stream) = JsonStream::<Vec<Pin>>::start(&["peers", "--json"], MAX_PEERS) else {
        return false;
    };
    while stream.age() < REFRESH {
        if stream.ended().is_some() {
            return match stream.take() {
                Some(Ok(pins)) => pins.iter().any(|pin| pin.name == name),
                _ => false,
            };
        }
        thread::sleep(Duration::from_millis(5));
    }
    false
}

/// A running sampler.
pub struct Link<T> {
    stream: JsonStream<T>,
    /// The ssh config, for as long as ssh runs.
    _config: Option<tempfile::TempDir>,
}

impl<T> std::ops::Deref for Link<T> {
    type Target = JsonStream<T>;
    fn deref(&self) -> &JsonStream<T> {
        &self.stream
    }
}
impl<T> std::ops::DerefMut for Link<T> {
    fn deref_mut(&mut self) -> &mut JsonStream<T> {
        &mut self.stream
    }
}

fn json<T: DeserializeOwned>(line: &[u8]) -> Result<T, String> {
    serde_json::from_slice(line).map_err(|error| format!("not a sample: {error}"))
}

impl Link<Summary> {
    /// The machine's totals, for its panel.
    pub fn summary(route: &Route, config: &Config) -> io::Result<Self> {
        Self::start(route, SampleKind::Host, config, MAX_SAMPLE, json, || {})
    }

    /// The same from the xsh daemon there, which needs no xtop.
    pub fn stats(name: &str) -> io::Result<Self> {
        Ok(Self {
            stream: JsonStream::start(&["stats", "--", name], MAX_SAMPLE)?,
            _config: None,
        })
    }
}

impl<T: Send + 'static> Link<T> {
    fn start(
        route: &Route,
        kind: SampleKind,
        config: &Config,
        max_frame: u64,
        decode: impl FnMut(&[u8]) -> Result<T, String> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let (mut command, folder) = command(route, &arguments(kind, config))?;
        // Its end is the sampler's, however this xtop goes.
        command.stdin(Stdio::piped());
        Ok(Self {
            stream: JsonStream::spawn(command, max_frame, decode, notify)?,
            _config: folder,
        })
    }
}

fn arguments(kind: SampleKind, config: &Config) -> Vec<String> {
    let mut arguments = vec![
        "--sample".into(),
        kind.name().into(),
        "--interval".into(),
        config.interval.as_secs_f64().to_string(),
    ];
    if let Some(interface) = &config.interface {
        arguments.extend(["--interface".into(), interface.clone()]);
    }
    arguments
}

fn command(
    route: &Route,
    arguments: &[String],
) -> io::Result<(Command, Option<tempfile::TempDir>)> {
    match route {
        Route::Here => {
            let mut command = Command::new(std::env::current_exe()?);
            command.args(arguments);
            // The multicall binary goes by its name.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::arg0(&mut command, "xtop");
            Ok((command, None))
        }
        Route::Ssh(destination) => {
            let folder = tempfile::tempdir()?;
            let ssh = Ssh::new(folder.path(), "xtop", destination)?;
            Ok((ssh.command_os(&script(arguments)), Some(folder)))
        }
        Route::Xsh(name) => {
            let mut remote = OsString::from("/bin/sh -c ");
            remote.push(ssh::sh_quote_os(&script(arguments)));
            let mut command = Command::new("xsh");
            command.args(["--", name]).arg(remote);
            Ok((command, None))
        }
    }
}

/// The command for the other machine's shell. `~/.local/bin` is where the suite installs, and a
/// shell that is not interactive often leaves it out of PATH.
fn script(arguments: &[String]) -> OsString {
    let mut script: OsString = match std::env::var_os("XCAL_XTOP_REMOTE_BIN") {
        Some(program) if !program.is_empty() => {
            let mut set = OsString::from("set -- ");
            set.push(ssh::sh_quote_os(&program));
            set
        }
        _ => "PATH=$PATH:$HOME/.local/bin; if command -v xtop >/dev/null; then set -- xtop; \
              elif command -v xcalibur >/dev/null; then set -- xcalibur xtop; \
              else echo 'xtop is not installed there' >&2; exit 127; fi"
            .into(),
    };
    script.push("; exec \"$@\"");
    for argument in arguments {
        script.push(" ");
        script.push(ssh::sh_quote(argument));
    }
    script
}

/// Another machine's snapshots, reconnecting whenever the connection ends.
pub struct Feed {
    pub name: String,
    route: Route,
    config: Config,
    drive: Option<Order>,
    link: Option<Link<Update>>,
    retry: Instant,
    /// Whether it ever sent a sample.
    pub reached: bool,
    pub uid: Option<u32>,
    wake: Waker,
}

impl Feed {
    pub fn new(name: String, route: Route, config: Config, wake: Waker) -> Self {
        Self {
            name,
            route,
            config,
            drive: None,
            link: None,
            retry: Instant::now(),
            reached: false,
            uid: None,
            wake,
        }
    }

    pub fn take(&mut self) -> Option<Result<Snapshot, String>> {
        let Some(link) = &mut self.link else {
            if Instant::now() < self.retry {
                return None;
            }
            let (mut decoder, wake) = (Decoder::default(), self.wake.clone());
            match Link::start(
                &self.route,
                SampleKind::Full,
                &self.config,
                MAX_FRAME,
                move |line| decoder.decode(line),
                move || wake.wake_by_ref(),
            ) {
                Ok(link) => {
                    self.link = Some(link);
                    if self.drive.is_some() {
                        self.order_drive();
                    }
                    return None;
                }
                Err(error) => return Some(Err(self.lost(error.to_string()))),
            }
        };
        let ended = link.ended();
        match link.take() {
            Some(Ok(update)) => {
                self.reached = true;
                self.uid = update.uid;
                Some(Ok(update.snapshot))
            }
            Some(Err(error)) => Some(Err(self.lost(error))),
            None => ended.map(|result| {
                let reason = result.err().unwrap_or_else(|| "the sampler ended".into());
                Err(self.lost(reason))
            }),
        }
    }

    fn lost(&mut self, reason: String) -> String {
        self.link = None;
        self.retry = Instant::now() + REFRESH;
        format!("{}: {}", self.name, crate::model::safe_text(&reason))
    }

    /// Ask who uses this drive, or no longer. An older xtop there leaves the line alone.
    pub fn look_into(&mut self, drive: Option<Order>) {
        self.drive = drive;
        self.order_drive();
    }

    fn order_drive(&mut self) {
        let drive = self.drive.as_ref().map(Order::to_string);
        if let Some(stdin) = self.link.as_mut().and_then(|link| link.stdin()) {
            let _ = writeln!(stdin, "drive {}", drive.unwrap_or_default());
        }
    }

    pub fn set_interval(&mut self, interval: Duration) {
        self.config.interval = interval;
        if let Some(stdin) = self.link.as_mut().and_then(|link| link.stdin()) {
            // A connection that is gone shows when its output ends.
            let _ = writeln!(stdin, "interval {}", interval.as_secs_f64());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_toml_says_how_to_reach_a_machine() {
        let hosts = Hosts::parse(
            "[[host]]\nname = \"desk\"\n\
             [[host]]\nname = \"nas\"\nssh = \"me@10.0.0.2\"\n\
             [[host]]\nname = \"lab\"\nssh = \"lab\"\ntransport = \"xsh\"\n",
            "test",
        )
        .unwrap();
        let routes: Vec<_> = hosts.iter().map(Route::of).collect();
        let expected = [
            Route::Here,
            Route::Ssh("me@10.0.0.2".into()),
            Route::Xsh("lab".into()),
        ];
        assert_eq!(routes, expected);
    }

    #[test]
    fn the_script_quotes_its_arguments() {
        let config = Config {
            interval: Duration::from_millis(500),
            interface: Some("e'th; reboot".into()),
            ..Config::default()
        };
        let script = script(&arguments(SampleKind::Full, &config));
        let script = script.into_string().unwrap();
        assert!(
            script.ends_with(
                "exec \"$@\" '--sample' 'full' '--interval' '0.5' '--interface' 'e'\\''th; reboot'"
            ),
            "{script}"
        );
    }
}
