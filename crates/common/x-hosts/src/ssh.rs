//! Reaching hosts over ssh with one shared connection per host.
//!
//! Every connection a tool makes goes through `ssh -F <private config>`. That config sets
//! `BatchMode` (a tool never stops to ask for a password), strict host key checking and
//! keepalives, and shares one control master per destination: `ControlMaster auto` with
//! `ControlPersist 60`, the sockets in one folder for the whole suite. The first connection
//! becomes the master, a master that died is replaced by the next connection, and every tool
//! connecting to the same host reuses it; a master outlives its last use by a minute.
//! Windows OpenSSH uses one connection per invocation.
//!
//! After those come the hosts' own `ssh_options` (hosts.toml, written by
//! [`write_host_options`]), then `~/.ssh/config` (`HostName`, `User`, keys).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;

use crate::{Host, Hosts};

/// The ssh client: `$XCAL_SSH` (tests use a stand-in), otherwise `ssh` from `PATH`.
pub fn program() -> PathBuf {
    x_config::var("", "ssh", &[]).map_or_else(|| "ssh".into(), PathBuf::from)
}

/// Quotes a byte string as one word for a POSIX shell.
pub fn sh_quote_os(word: &OsStr) -> OsString {
    #[cfg(unix)]
    {
        let mut bytes = vec![b'\''];
        for &byte in word.as_bytes() {
            if byte == b'\'' {
                bytes.extend_from_slice(b"'\\''");
            } else {
                bytes.push(byte);
            }
        }
        bytes.push(b'\'');
        OsString::from_vec(bytes)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let mut units = vec![u16::from(b'\'')];
        for unit in word.encode_wide() {
            if unit == u16::from(b'\'') {
                units.extend(b"'\\''".iter().copied().map(u16::from));
            } else {
                units.push(unit);
            }
        }
        units.push(u16::from(b'\''));
        OsString::from_wide(&units)
    }
}

/// Quotes UTF-8 as one word for a POSIX shell.
pub fn sh_quote(s: &str) -> String {
    sh_quote_os(s.as_ref())
        .into_string()
        .expect("quoting preserves UTF-8")
}

/// The private folder for the hosts' ssh options and Unix control sockets.
/// On Unix use `$XDG_RUNTIME_DIR/xcalibur-ssh` or `/tmp/xcalibur-ssh-$USER`.
/// On Windows use `%LOCALAPPDATA%\xcalibur-ssh`.
pub fn shared_dir() -> io::Result<PathBuf> {
    #[cfg(unix)]
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(run) => PathBuf::from(run).join("xcalibur-ssh"),
        None => PathBuf::from(format!(
            "/tmp/xcalibur-ssh-{}",
            std::env::var("USER").unwrap_or_else(|_| "user".into())
        )),
    };
    #[cfg(windows)]
    let dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no absolute LOCALAPPDATA"))?
        .join("xcalibur-ssh");
    private_dir(&dir)?;
    Ok(dir)
}

#[cfg(windows)]
use crate::windows::private_dir;

#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // chmod succeeds only for the owner, so this also refuses a folder someone else made.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// A Unix socket path is at most 104 bytes on macOS; `%C` is 40 characters, and ssh adds a
/// 17-character suffix while it binds.
#[cfg(unix)]
const SOCKET_NAME: usize = 1 + 40 + 17;

/// The private config text: the transport defaults, `include` (hosts' options), then `~/.ssh/config`.
pub fn config_text(label: &str, sockets: &Path, include: &Path) -> String {
    #[cfg(unix)]
    let sharing = format!(
        "  ControlMaster auto\n  ControlPath \"{}/%C\"\n  ControlPersist 60\n",
        sockets.display()
    );
    #[cfg(windows)]
    let sharing = {
        let _ = sockets;
        String::new()
    };
    #[cfg(unix)]
    let include = include.display();
    #[cfg(windows)]
    let include = include.to_string_lossy().replace('\\', "/");
    format!(
        "# Written by the xcalibur tools for {label}; rewritten on every run.\n\
         Host *\n\
         {sharing}  \
         BatchMode yes\n  \
         StrictHostKeyChecking yes\n  \
         ServerAliveInterval 5\n  \
         ServerAliveCountMax 3\n  \
         ConnectTimeout 10\n\
         Include \"{include}\"\n\
         Include ~/.ssh/config\n"
    )
}

/// The file of the hosts' `ssh_options`, in [`shared_dir`].
fn options_path(dir: &Path) -> PathBuf {
    dir.join("hosts.conf")
}

/// Writes every host's `ssh_options` as `Host` blocks into the shared folder, where each private
/// config includes them. Written to a temporary name and renamed, so a tool starting meanwhile
/// reads the old file or the new one, never half of one.
pub fn write_host_options(hosts: &Hosts) -> io::Result<PathBuf> {
    let dir = shared_dir()?;
    let mut text = String::from("# Written by the xcalibur tools from hosts.toml's ssh_options.\n");
    for host in hosts.iter() {
        let Some(dest) = &host.ssh else { continue };
        if host.ssh_options.is_empty() {
            continue;
        }
        // ssh matches `Host` against the destination without its `user@`.
        let name = dest.rsplit_once('@').map_or(dest.as_str(), |(_, h)| h);
        text.push_str(&format!("Host {name}\n"));
        for (key, value) in &host.ssh_options {
            text.push_str(&format!("  {key} {value}\n"));
        }
    }
    let path = options_path(&dir);
    write_config(&dir, &path, &text)?;
    Ok(path)
}

fn write_config(dir: &Path, path: &Path, text: &str) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(text.as_bytes())?;
    temp.persist(path)?;
    Ok(())
}

/// One host, reached through a private ssh config.
#[derive(Debug, Clone)]
pub struct Ssh {
    pub program: PathBuf,
    pub config: PathBuf,
    /// The ssh destination.
    pub host: String,
}

impl Ssh {
    /// Writes the private config for `name` (a label: a host's or worker's name) into
    /// `config_dir`, to reach `destination` with [`program`].
    pub fn new(config_dir: &Path, name: &str, destination: &str) -> io::Result<Ssh> {
        Ssh::with_program(program(), config_dir, name, destination)
    }

    /// [`Ssh::new`] with another ssh client.
    pub fn with_program(
        program: PathBuf,
        config_dir: &Path,
        name: &str,
        destination: &str,
    ) -> io::Result<Ssh> {
        Self::with_shared_dir(program, config_dir, name, destination, &shared_dir()?)
    }

    fn with_shared_dir(
        program: PathBuf,
        config_dir: &Path,
        name: &str,
        destination: &str,
        shared: &Path,
    ) -> io::Result<Ssh> {
        // A very long runtime folder would pass the socket path limit: fall back to /tmp.
        #[cfg(unix)]
        let sockets = if shared.as_os_str().len() + SOCKET_NAME < 104 {
            shared.to_path_buf()
        } else {
            let short = PathBuf::from(format!(
                "/tmp/xcalibur-ssh-{}",
                std::env::var("USER").unwrap_or_else(|_| "user".into())
            ));
            private_dir(&short)?;
            short
        };
        #[cfg(windows)]
        let sockets = shared.to_path_buf();
        fs::create_dir_all(config_dir)?;
        let config = config_dir.join(format!("{name}.conf"));
        write_config(
            config_dir,
            &config,
            &config_text(&format!("host {name}"), &sockets, &options_path(shared)),
        )?;
        Ok(Ssh {
            program,
            config,
            host: destination.to_string(),
        })
    }

    /// The private config for `host` (which must have `ssh`), in `config_dir`.
    pub fn for_host(config_dir: &Path, host: &Host) -> io::Result<Ssh> {
        let dest = host.ssh.as_deref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("host {} is this machine", host.name),
            )
        })?;
        Ssh::new(config_dir, &host.name, dest)
    }

    /// The remote shell for rsync-style `-e` options: `ssh -F <config>`.
    pub fn rsh(&self) -> String {
        #[cfg(windows)]
        {
            self.rsh_os().to_string_lossy().into_owned()
        }
        #[cfg(unix)]
        format!("{} -F {}", self.program.display(), self.config.display())
    }

    /// A remote shell with quoted path arguments for a byte-preserving xs `-e` line.
    pub fn rsh_os(&self) -> OsString {
        let mut line = sh_quote_os(self.program.as_os_str());
        line.push(" -F ");
        line.push(sh_quote_os(self.config.as_os_str()));
        line
    }

    /// Runs a UTF-8 script with /bin/sh on the host.
    pub fn command(&self, script: &str) -> Command {
        self.command_os(script.as_ref())
    }

    /// Runs a byte-preserving script with /bin/sh on the host.
    pub fn command_os(&self, script: &OsStr) -> Command {
        let mut remote = OsString::from("/bin/sh -c ");
        remote.push(sh_quote_os(script));
        let mut cmd = Command::new(&self.program);
        cmd.arg("-F")
            .arg(&self.config)
            .arg("-T")
            .arg("--")
            .arg(&self.host)
            .arg(remote);
        cmd
    }

    /// Stops the shared control master, if one is running.
    pub fn stop_master(&self) {
        #[cfg(unix)]
        let _ = Command::new(&self.program)
            .arg("-F")
            .arg(&self.config)
            .args(["-O", "exit", "--"])
            .arg(&self.host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_shares_one_master_and_never_prompts() {
        let text = config_text(
            "host mac",
            Path::new("/run/user/1000/xcalibur-ssh"),
            Path::new("/run/x/hosts.conf"),
        );
        for line in [
            #[cfg(unix)]
            "ControlMaster auto",
            #[cfg(unix)]
            "ControlPath \"/run/user/1000/xcalibur-ssh/%C\"",
            #[cfg(unix)]
            "ControlPersist 60",
            "BatchMode yes",
            "StrictHostKeyChecking yes",
            "ServerAliveInterval 5",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        #[cfg(windows)]
        assert!(!text.contains("ControlMaster"));
        let options = text.find("Include \"/run/x/hosts.conf\"").unwrap();
        assert!(
            options < text.find("Include ~/.ssh/config").unwrap(),
            "{text}"
        );
        assert_eq!(sh_quote("it's"), r#"'it'\''s'"#);
    }

    #[test]
    fn commands_run_sh_on_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        private_dir(&shared).unwrap();
        let ssh =
            Ssh::with_shared_dir("ssh".into(), dir.path(), "mac", "192.168.2.1", &shared).unwrap();
        assert!(ssh.config.starts_with(dir.path()));
        let cmd = ssh.command("echo $HOME");
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args[2..],
            ["-T", "--", "192.168.2.1", "/bin/sh -c 'echo $HOME'"]
        );
        #[cfg(unix)]
        assert_eq!(ssh.rsh(), format!("ssh -F {}", ssh.config.display()));
        #[cfg(windows)]
        assert_eq!(ssh.rsh(), format!("'ssh' -F '{}'", ssh.config.display()));
        let local = Host::new("here", None);
        assert!(Ssh::for_host(dir.path(), &local).is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires the inbox Windows OpenSSH client"]
    fn windows_openssh_reads_host_options_from_a_private_path_with_spaces() {
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("SSH options");
        private_dir(&shared).unwrap();
        let options = options_path(&shared);
        write_config(&shared, &options, "Host localhost\n  Port 46321\n").unwrap();
        write_config(&shared, &options, "Host localhost\n  Port 46322\n").unwrap();
        let config = root.path().join("host config");
        let text = config_text("fixture", &shared, &options);
        // Test only the generated options. The test must never evaluate the user's own config.
        let text = text.strip_suffix("Include ~/.ssh/config\n").unwrap();
        write_config(root.path(), &config, text).unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let output = Command::new(system.join(r"System32\OpenSSH\ssh.exe"))
            .args(["-G", "-F"])
            .arg(&config)
            .arg("localhost")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let resolved = String::from_utf8(output.stdout).unwrap();
        for line in ["port 46322", "batchmode yes", "stricthostkeychecking true"] {
            assert!(
                resolved.lines().any(|actual| actual == line),
                "missing {line}"
            );
        }
    }
}
