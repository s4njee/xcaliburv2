//! Addresses of repositories that are reached through the system's `ssh`.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::process::{Command, Stdio};

/// `sftp://[USER@]HOST[:PORT]/PATH`, or the same with `ssh://`. `/~/PATH` is below the home directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) user: Option<String>,
    pub(crate) host: String,
    pub(crate) port: Option<u16>,
    pub(crate) root: String,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

impl Target {
    pub(crate) fn parse(scheme: &str, address: &str) -> io::Result<Self> {
        let rest = address
            .strip_prefix(scheme)
            .ok_or_else(|| invalid(&format!("the address does not start with {scheme}")))?;
        let (authority, path) = rest
            .split_once('/')
            .ok_or_else(|| invalid(&format!("the address needs a path: {scheme}HOST/PATH")))?;
        let (user, server) = match authority.rsplit_once('@') {
            Some((user, server)) => (Some(user), server),
            None => (None, authority),
        };
        if user.is_some_and(|user| user.contains(':')) {
            return Err(invalid(
                "a repository address must not hold a password; use an ssh key",
            ));
        }
        let (host, port) = match server.strip_prefix('[') {
            Some(server) => {
                let (host, port) = server
                    .split_once(']')
                    .ok_or_else(|| invalid("the address has a [ without a ]"))?;
                (
                    host,
                    port.strip_prefix(':')
                        .or(Some(port).filter(|p| !p.is_empty())),
                )
            }
            None => match server.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (server, None),
            },
        };
        let port = port
            .map(|port| {
                port.parse()
                    .map_err(|_| invalid("the port is not a number"))
            })
            .transpose()?;
        // ssh would take these for options.
        if host.is_empty() || host.starts_with('-') || user.is_some_and(|u| u.starts_with('-')) {
            return Err(invalid(&format!(
                "the address names no host: {scheme}HOST/PATH"
            )));
        }
        let path = path.trim_end_matches('/');
        let root = match path.strip_prefix("~/") {
            Some(path) => path.to_owned(),
            None => format!("/{path}"),
        };
        if path.is_empty() || path == "~" || root.split('/').any(|part| part == "..") {
            return Err(invalid("the address needs the path of a directory"));
        }
        Ok(Self {
            user: user.filter(|user| !user.is_empty()).map(str::to_owned),
            host: host.to_owned(),
            port,
            root,
        })
    }

    /// What `ssh` needs before the host.
    pub(crate) fn arguments(&self) -> Vec<String> {
        let mut arguments: Vec<String> = [
            "-oServerAliveInterval=15",
            "-oServerAliveCountMax=4",
            "-oClearAllForwardings=yes",
            "-oForwardAgent=no",
            "-T",
        ]
        .map(str::to_owned)
        .into();
        arguments.extend(self.port.map(|port| format!("-p{port}")));
        arguments.extend(self.user.as_ref().map(|user| format!("-l{user}")));
        arguments
    }

    /// Where ssh goes for this host, which can be a name in its settings.
    pub(crate) fn real_host(&self, program: &OsStr) -> String {
        let settings = Command::new(program)
            .args(self.arguments())
            .args(["-G", "--", &self.host])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        settings
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| {
                let text = String::from_utf8(out.stdout).ok()?;
                let mut hosts = text
                    .lines()
                    .filter_map(|line| line.strip_prefix("hostname "));
                hosts.next().map(str::to_owned)
            })
            .unwrap_or_else(|| self.host.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_checked() {
        let target = |user: Option<&str>, host: &str, port, root: &str| Target {
            user: user.map(str::to_owned),
            host: host.into(),
            port,
            root: root.into(),
        };
        for (address, expected) in [
            (
                "sftp://nas/srv/repo/",
                target(None, "nas", None, "/srv/repo"),
            ),
            (
                "sftp://me@nas:2222/r",
                target(Some("me"), "nas", Some(2222), "/r"),
            ),
            (
                "sftp://me@[fe80::1]:22/a b",
                target(Some("me"), "fe80::1", Some(22), "/a b"),
            ),
            ("sftp://nas/~/backup", target(None, "nas", None, "backup")),
        ] {
            assert_eq!(
                Target::parse("sftp://", address).unwrap(),
                expected,
                "{address}"
            );
        }
        for bad in [
            "sftp://nas",
            "sftp://nas/",
            "sftp:///srv/repo",
            "sftp://nas/~",
            "sftp://nas/a/../b",
            "sftp://nas:port/r",
            "sftp://-oProxyCommand=x/r",
            "sftp://-lroot@nas/r",
        ] {
            assert!(Target::parse("sftp://", bad).is_err(), "{bad}");
        }
        let error = Target::parse("sftp://", "sftp://me:hunter2@nas/r")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("hunter2"), "{error}");
    }
}
