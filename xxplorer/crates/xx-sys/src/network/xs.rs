//! Other machines through xs. Copies onto and off a server's folder run as xs transfers
//! ([`copy`]) where both machines have xs: always for an `xs://` mount, which is Linux only
//! ([`connect`]), and for an SFTP mount once a [`Probe`] has found that it works.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use xs_browse::Target;

pub mod copy;
#[cfg(target_os = "linux")]
mod mount;
mod probe;

#[cfg(target_os = "linux")]
pub use mount::{FRESH, Mount, connect, mount, remote_root, target};
pub use probe::Probe;

/// How xs reaches the machine a mount shows, so copies to and from it run as xs transfers
/// over the browse session's ssh connection.
#[derive(Clone, Debug)]
pub struct Transfers {
    /// The remote shell, `-e`: ssh with the session's private config.
    pub rsh: OsString,
    /// The destination, as xs's `HOST:PATH` takes it.
    pub host: String,
}

impl Transfers {
    /// For `target`, with ssh's private config in `config_dir`; `port` when the address named
    /// one (xs's `HOST:` can't carry it, so it goes to ssh).
    pub fn for_target(
        target: &Target,
        port: Option<u16>,
        config_dir: &Path,
    ) -> anyhow::Result<Self> {
        let ssh = match target {
            Target::Host(host) => x_hosts::ssh::Ssh::for_host(config_dir, host)?,
            Target::Ssh(destination) => {
                let plain = destination.strip_prefix("ssh://").unwrap_or(destination);
                let plain = match port {
                    Some(port) => plain.strip_suffix(&format!(":{port}")).unwrap_or(plain),
                    None => plain,
                };
                let name: String = plain
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                x_hosts::ssh::Ssh::new(config_dir, &format!("xs-{name}"), plain)?
            }
        };
        let mut rsh = ssh.rsh_os();
        if let Some(port) = port {
            rsh.push(format!(" -p {port}"));
        }
        Ok(Transfers {
            rsh,
            host: ssh.host,
        })
    }
}

/// Where a mount's files are on the other machine.
#[derive(Clone, Debug)]
pub struct Remote {
    /// The mount point here.
    pub mount: PathBuf,
    /// The folder it shows there.
    pub root: PathBuf,
    /// The name it is shown by.
    pub label: String,
    pub transfers: Transfers,
    /// The mount takes no changes: an `xs://` folder of a server whose xs is too old for them.
    /// Only xs transfers can put anything there. Else the job engine does what they can't.
    pub read_only: bool,
}

impl Remote {
    /// The remote path of `local`, a path inside the mount.
    pub fn remote_path(&self, local: &Path) -> Option<PathBuf> {
        let inside = local.strip_prefix(&self.mount).ok()?;
        Some(if inside.as_os_str().is_empty() {
            self.root.clone()
        } else {
            self.root.join(inside)
        })
    }
}

/// The xs mounts up now, with their remotes.
static REMOTES: Mutex<Vec<Remote>> = Mutex::new(Vec::new());

fn remotes() -> MutexGuard<'static, Vec<Remote>> {
    REMOTES.lock().unwrap_or_else(|e| e.into_inner())
}

fn register(remote: Remote) {
    remotes().push(remote);
}

/// Copies onto and off the mount at `mount` no longer run through xs.
pub(crate) fn forget(mount: &Path) {
    remotes().retain(|remote| remote.mount != mount);
}

/// Takes a mount's remote off the list when the mount goes.
pub(crate) struct Registered(pub(crate) PathBuf);

impl Drop for Registered {
    fn drop(&mut self) {
        forget(&self.0);
    }
}

/// The xs mount `path` is in, if any.
pub fn remote_of(path: &Path) -> Option<Remote> {
    remotes()
        .iter()
        .find(|remote| path.starts_with(&remote.mount))
        .cloned()
}
