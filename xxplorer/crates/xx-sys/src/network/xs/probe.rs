//! Whether copies onto and off an SFTP mount can run through xs: asked once the folder is shown,
//! so it never holds a connection up, and without a word when the answer is no.
//!
//! xs goes through the system's own `ssh`, which signs in with a key or not at all, so a folder
//! that only a password opens stays with SFTP.

use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use anyhow::{Context, ensure};
use xs_browse::{Client, Kind};

use super::{Remote, Transfers, copy, register};

pub struct Probe {
    pub(crate) mount: PathBuf,
    /// The folder shown, there, and when it changed by SFTP's account.
    pub(crate) root: PathBuf,
    pub(crate) modified: Option<u32>,
    pub(crate) label: String,
    /// The host as the address names it, so `~/.ssh/config` applies to it.
    pub(crate) host: String,
    pub(crate) user: String,
    pub(crate) port: u16,
    /// Where xxplorer keeps the host keys accepted in it.
    pub(crate) known_hosts: PathBuf,
    pub(crate) config_dir: PathBuf,
}

impl Probe {
    /// Whether copies go through xs from now on. Takes as long as signing in does.
    pub fn run(self) -> bool {
        let label = self.label.clone();
        match self.try_xs() {
            Ok(()) => true,
            Err(error) => {
                tracing::info!("{label}: copies use SFTP: {error:#}");
                false
            }
        }
    }

    fn try_xs(self) -> anyhow::Result<()> {
        ensure!(copy::program().is_some(), "xs isn't installed here");
        // `USER@HOST:PATH` has no way to quote either.
        let plain = |text: &str| {
            !text.is_empty()
                && !text.starts_with('-')
                && (text.bytes()).all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        ensure!(
            plain(&self.host) && plain(&self.user),
            "a name xs can't take"
        );
        let destination = format!("{}@{}", self.user, self.host);
        let mut ssh = x_hosts::ssh::Ssh::new(
            &self.config_dir,
            &format!("sftp-{destination}-{}", self.port),
            &destination,
        )?;
        // ssh takes the first value it finds, so these go before the rest.
        let config = std::fs::read(&ssh.config)?;
        let known_hosts = (self.known_hosts.to_str())
            .filter(|path| !path.contains(['"', '\n', '\\']))
            .context("a known-hosts path ssh can't take")?
            .replace('%', "%%");
        let mut own = format!(
            "Host *\n  Port {}\n  UserKnownHostsFile ~/.ssh/known_hosts \"{known_hosts}\"\n",
            self.port
        )
        .into_bytes();
        own.extend(config);
        ssh.config = ssh.config.with_extension("known.conf");
        std::fs::write(&ssh.config, own)?;

        let named = std::env::var_os("XSYNC_REMOTE_PATH");
        let script = xs_browse::client::lookup_script(named.as_deref());
        let client = Client::spawn(ssh.command_os(&script), &self.label)?;
        // A server can show SFTP another tree than its shell sees.
        let there = client.stat(self.root.as_os_str().as_bytes(), true)?;
        ensure!(
            there.kind == Kind::Dir && self.modified.is_none_or(|at| i64::from(at) == there.mtime),
            "{} is another folder over SFTP",
            self.root.display()
        );
        register(Remote {
            mount: self.mount,
            root: self.root,
            label: self.label,
            transfers: Transfers {
                rsh: ssh.rsh_os(),
                host: ssh.host,
            },
            read_only: false,
        });
        Ok(())
    }
}
