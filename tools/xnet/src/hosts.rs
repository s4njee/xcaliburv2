//! Reaching the other end of a link test through `x-hosts` (hosts.toml, ssh or xsh).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use x_hosts::ssh::{self, Ssh};
use x_hosts::{Host, Hosts, Transport};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// hosts.toml and the ssh options written for it, or `None` when no hosts file exists.
pub fn load_hosts() -> Result<Option<Hosts>, String> {
    let hosts = Hosts::load().map_err(|error| error.to_string())?;
    if let Some(hosts) = &hosts {
        ssh::write_host_options(hosts).map_err(|error| format!("ssh options: {error}"))?;
    }
    Ok(hosts)
}

#[derive(Clone, Debug)]
pub enum Route {
    /// This machine, reached by starting another copy of this binary locally.
    Local,
    /// Another machine over ssh, using the shared x-hosts connection settings.
    Ssh {
        host: Host,
        destination: String,
        connect_host: String,
    },
    /// Another machine through the paired xsh daemon.
    Xsh { host: Host, connect_host: String },
}

impl Route {
    pub fn label(&self) -> &'static str {
        match self {
            Route::Local => "local",
            Route::Ssh { .. } => "ssh",
            Route::Xsh { .. } => "xsh",
        }
    }

    pub fn connect_host(&self) -> &str {
        match self {
            Route::Local => "127.0.0.1",
            Route::Ssh { connect_host, .. } | Route::Xsh { connect_host, .. } => connect_host,
        }
    }

    pub fn destination_label(&self) -> String {
        match self {
            Route::Local => "this machine".into(),
            Route::Ssh { destination, .. } => format!("ssh {destination}"),
            Route::Xsh { host, .. } => format!("xsh {}", host.name),
        }
    }
}

/// Resolve `name` the way xtop does: hosts.toml first (where a host without `ssh` is local),
/// otherwise a literal loopback name, otherwise an ssh destination.
pub fn resolve(name: &str) -> Result<Route, String> {
    let hosts = load_hosts()?;
    if let Some(host) = hosts.as_ref().and_then(|hosts| hosts.get(name)) {
        return route_of_host(host);
    }
    if matches!(name, "localhost" | "127.0.0.1" | "::1") {
        return Ok(Route::Local);
    }
    Ok(Route::Ssh {
        host: Host::new(name, Some(name.to_string())),
        destination: name.to_string(),
        connect_host: host_part(name).to_string(),
    })
}

pub fn route_of_host(host: &Host) -> Result<Route, String> {
    match &host.ssh {
        None => Ok(Route::Local),
        Some(destination) => {
            let connect_host = host
                .address
                .clone()
                .unwrap_or_else(|| host_part(destination).to_string());
            Ok(match host.transport {
                Transport::Xsh => Route::Xsh {
                    host: host.clone(),
                    connect_host,
                },
                Transport::Auto | Transport::Ssh => Route::Ssh {
                    host: host.clone(),
                    destination: destination.clone(),
                    connect_host,
                },
            })
        }
    }
}

/// The host part of an ssh destination such as `user@host` or `host`.
pub fn host_part(destination: &str) -> &str {
    destination
        .rsplit_once('@')
        .map_or(destination, |(_, host)| host)
}

fn temp_config_dir() -> io::Result<PathBuf> {
    let dir = std::env::temp_dir().join(format!(
        "xnet-ssh-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Build the command that runs `xnet <subcommand>` on the route, with stdin/stdout/stderr left
/// for the caller to pipe. Returns a temporary ssh config directory to clean up once the child
/// has exited.
pub fn remote_command(route: &Route, subcommand: &str) -> io::Result<(Command, Option<PathBuf>)> {
    match route {
        Route::Local => {
            let exe = std::env::current_exe()?;
            let mut command = Command::new(exe);
            command.arg(subcommand);
            Ok((command, None))
        }
        Route::Ssh {
            host, destination, ..
        } => {
            let dir = temp_config_dir()?;
            let ssh =
                Ssh::for_host(&dir, host).or_else(|_| Ssh::new(&dir, &host.name, destination))?;
            let script = format!("xnet {}", ssh::sh_quote(subcommand));
            let command = ssh.command(&script);
            Ok((command, Some(dir)))
        }
        Route::Xsh { host, .. } => {
            let script = format!(
                "/bin/sh -c {}",
                ssh::sh_quote(&format!("xnet {}", ssh::sh_quote(subcommand)))
            );
            let mut command = Command::new("xsh");
            command.args(["--", &host.name]).arg(script);
            Ok((command, None))
        }
    }
}

/// Clean up a temporary config directory, ignoring errors.
pub fn remove_temp(dir: Option<PathBuf>) {
    if let Some(dir) = dir {
        let _ = fs::remove_dir_all(Path::new(&dir));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_ssh_routes_follow_hosts_toml() {
        let local = Host::new("here", None);
        assert!(matches!(route_of_host(&local).unwrap(), Route::Local));

        let mut remote = Host::new("apollo", Some("user@apollo.lan".into()));
        let route = route_of_host(&remote).unwrap();
        assert_eq!(route.label(), "ssh");
        assert_eq!(route.connect_host(), "apollo.lan");
        assert!(route.destination_label().contains("user@apollo.lan"));

        remote.transport = Transport::Xsh;
        remote.address = Some("192.168.1.20".into());
        let route = route_of_host(&remote).unwrap();
        assert_eq!(route.label(), "xsh");
        assert_eq!(route.connect_host(), "192.168.1.20");
        assert_eq!(host_part("user@host"), "host");
    }
}
