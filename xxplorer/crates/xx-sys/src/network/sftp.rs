//! SSH-authenticated SFTP sessions. An unknown server key is returned to the caller for review.

use std::fs::File;
use std::io::{self, BufReader};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use percent_encoding::percent_decode_str;
use russh::client;
use russh::keys::{
    HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate, agent::client::AgentClient,
};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::SftpString;
use ssh2_config::{HostParams, ParseRule, SshConfig};

use super::{Authentication, Credentials, Protocol, Server, xs};

#[cfg(target_os = "linux")]
pub(crate) mod filesystem;
#[cfg(target_os = "linux")]
pub use filesystem::Mount;
#[cfg(any(target_os = "macos", windows, test))]
#[cfg_attr(windows, allow(dead_code, reason = "no links are made there"))]
mod session;
#[cfg(windows)]
pub use super::drive::Mount;
#[cfg(target_os = "macos")]
pub use super::nfs_bridge::{Mount, sweep};

/// `SSH_FXP_SYMLINK` argument order. The draft says link path first; OpenSSH's sftp-server
/// shipped the reverse long ago and everything built on it (Dropbear included) followed.
/// Guessing wrong creates a link named after the target, relative to the session's working
/// directory: outside the share. Unknown servers therefore get no symlink creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SymlinkOrder {
    OpenSsh,
    Unknown,
}

impl SymlinkOrder {
    pub(super) fn for_server(id: &[u8]) -> Self {
        let id = String::from_utf8_lossy(id).to_ascii_lowercase();
        let software = id.splitn(3, '-').nth(2).unwrap_or_default();
        if software.starts_with("openssh") || software.starts_with("dropbear") {
            Self::OpenSsh
        } else {
            Self::Unknown
        }
    }
}

#[derive(Clone, Debug)]
pub struct HostKey {
    host: String,
    port: u16,
    key: PublicKey,
}

impl HostKey {
    pub fn endpoint(&self) -> String {
        if self.port == 22 {
            self.host.clone()
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    pub fn fingerprint(&self) -> String {
        self.key.fingerprint(HashAlg::Sha256).to_string()
    }
}

pub enum Outcome {
    /// The folder, and how to find out whether copies onto and off it can run through xs.
    Mounted(Mount, xs::Probe),
    Authentication(Authentication),
    ReviewHost(HostKey),
}

pub struct Directories {
    pub home: PathBuf,
    pub data: PathBuf,
    pub runtime: PathBuf,
}

struct Connection {
    host: String,
    /// The host as the address names it.
    alias: String,
    port: u16,
    user: String,
    root: Vec<u8>,
    home: PathBuf,
    known_hosts: PathBuf,
    config: HostParams,
}

impl Connection {
    fn from_server(
        server: &Server,
        directories: &Directories,
        credentials: Option<&Credentials>,
    ) -> anyhow::Result<Self> {
        let url = server.url();
        let alias = url
            .host_str()
            .context("Missing SSH host")?
            .trim_matches(['[', ']'])
            .to_owned();
        let config_path = directories.home.join(".ssh/config");
        let config = match File::open(config_path) {
            Ok(config) => SshConfig::default()
                .parse(
                    &mut BufReader::new(config),
                    // Unsupported fields are kept, so `answers` can see a ProxyCommand.
                    ParseRule::ALLOW_UNKNOWN_FIELDS | ParseRule::ALLOW_UNSUPPORTED_FIELDS,
                )
                .context("Reading SSH configuration")?
                .query(&alias),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                SshConfig::default().query(&alias)
            }
            Err(error) => return Err(error).context("Reading SSH configuration"),
        };
        ensure!(
            config.proxy_jump.as_ref().is_none_or(Vec::is_empty),
            "This SSH alias uses ProxyJump. Connect directly or use an existing mount."
        );
        let host = config.host_name.as_deref().unwrap_or(&alias).to_owned();
        let port = url.port().or(config.port).unwrap_or(22);
        let from_url = percent_decode_str(url.username())
            .decode_utf8()?
            .into_owned();
        let user = credentials
            .map(|c| c.username.as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| (!from_url.is_empty()).then_some(from_url.as_str()))
            .or(config.user.as_deref())
            .map(str::to_owned)
            .or_else(|| std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).ok())
            .context("Missing SSH username")?;
        let root = if url.path().is_empty() {
            b".".to_vec()
        } else {
            percent_decode_str(url.path()).collect()
        };
        ensure!(!root.contains(&0), "Remote path contains a NUL byte");
        Ok(Self {
            host,
            alias,
            port,
            user,
            root,
            config,
            home: directories.home.clone(),
            known_hosts: directories.data.join("known_hosts"),
        })
    }

    fn identities(&self) -> Vec<PathBuf> {
        self.config
            .identity_file
            .clone()
            .unwrap_or_else(|| {
                ["id_ed25519", "id_ecdsa", "id_rsa"]
                    .into_iter()
                    .map(|name| self.home.join(".ssh").join(name))
                    .collect()
            })
            .into_iter()
            .map(|file| {
                file.strip_prefix("~")
                    .map_or_else(|_| file.clone(), |relative| self.home.join(relative))
            })
            .collect()
    }
}

struct VerifyHost {
    host: String,
    port: u16,
    files: Vec<PathBuf>,
    review: Arc<Mutex<Option<HostKey>>>,
    accepted: Option<HostKey>,
    /// The server's SSH identification line, captured once a channel opens.
    server_id: Arc<Mutex<Vec<u8>>>,
}

impl client::Handler for VerifyHost {
    type Error = anyhow::Error;

    async fn channel_open_confirmation(
        &mut self,
        _id: russh::ChannelId,
        _max_packet_size: u32,
        _window_size: u32,
        session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        *self.server_id.lock().unwrap() = session.remote_sshid().to_vec();
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            anyhow::bail!("SSH host certificates are unsupported");
        };
        let mut recognized = false;
        for file in &self.files {
            recognized |= russh::keys::check_known_hosts_path(&self.host, self.port, key, file)
                .with_context(|| {
                    format!("The SSH host key for {} could not be verified", self.host)
                })?;
        }
        if recognized {
            return Ok(true);
        }
        if let Some(accepted) = &self.accepted {
            ensure!(
                accepted.host == self.host && accepted.port == self.port && accepted.key == *key,
                "The SSH host key changed after it was reviewed"
            );
            let path = self.files.last().context("Missing known-hosts file")?;
            std::fs::create_dir_all(path.parent().context("Missing known-hosts folder")?)?;
            russh::keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, path)?;
            return Ok(true);
        }
        *self.review.lock().unwrap() = Some(HostKey {
            host: self.host.clone(),
            port: self.port,
            key: key.clone(),
        });
        Ok(false)
    }
}

/// The system's own agent for SSH keys, if it runs.
#[cfg(unix)]
async fn agent() -> anyhow::Result<AgentClient<tokio::net::UnixStream>> {
    Ok(AgentClient::connect_env().await?)
}

#[cfg(windows)]
async fn agent() -> anyhow::Result<AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>> {
    let connect = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent");
    // It waits as long as the pipe is busy.
    Ok(tokio::time::timeout(Duration::from_secs(2), connect).await??)
}

async fn authenticate(
    handle: &mut client::Handle<VerifyHost>,
    connection: &Connection,
    credentials: Option<Credentials>,
) -> anyhow::Result<bool> {
    let user = &connection.user;
    // A password typed is the way asked for: a wrong one is refused, not hidden by a key, and
    // offering keys first could use up the tries the server allows.
    if let Some(credentials) = credentials.filter(|c| !c.password.is_empty()) {
        return Ok(handle
            .authenticate_password(user, credentials.password)
            .await?
            .success());
    }
    if connection.config.pubkey_authentication != Some(false) {
        let rsa = handle.best_supported_rsa_hash().await?.flatten();
        if let Ok(mut agent) = agent().await
            && let Ok(identities) = agent.request_identities().await
        {
            for identity in identities {
                if handle
                    .authenticate_publickey_with(
                        user,
                        identity.public_key().into_owned(),
                        rsa,
                        &mut agent,
                    )
                    .await
                    .is_ok_and(|result| result.success())
                {
                    return Ok(true);
                }
            }
        }
        for key in connection.identities() {
            if let Ok(key) = russh::keys::load_secret_key(key, None)
                && handle
                    .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), rsa))
                    .await?
                    .success()
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Whether `server`'s SSH port answers within `within` (for each of its addresses), after the
/// SSH config in `home` (`HostName`, `Port`). A host reached through `ProxyJump` or
/// `ProxyCommand` counts as answering: the real connection finds out. Connect to Server asks
/// this before trying SSH rather than SMB for a host typed alone.
pub fn answers(server: &Server, home: &Path, within: Duration) -> bool {
    let directories = Directories {
        home: home.to_owned(),
        data: home.to_owned(),
        runtime: home.to_owned(),
    };
    let Ok(connection) = Connection::from_server(server, &directories, None) else {
        // ProxyJump, which `from_server` refuses, or no user name: let the connection say.
        return true;
    };
    let config = &connection.config;
    let proxied = (config.unsupported_fields.keys())
        .chain(config.ignored_fields.keys())
        .any(|field| field.eq_ignore_ascii_case("proxycommand"));
    if proxied {
        return true;
    }
    let Ok(addresses) = (connection.host.as_str(), connection.port).to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|address| TcpStream::connect_timeout(&address, within).is_ok())
}

pub fn connect(
    server: &Server,
    directories: Directories,
    credentials: Option<Credentials>,
    accepted: Option<HostKey>,
) -> anyhow::Result<Outcome> {
    ensure!(
        server.protocol() == Protocol::Sftp,
        "Expected an SFTP address"
    );
    #[cfg(windows)]
    super::drive::ready()?;
    let connection = Connection::from_server(server, &directories, credentials.as_ref())?;
    // A password was supplied: if signing in still fails, the sheet says it was refused.
    let tried = credentials
        .as_ref()
        .is_some_and(|credentials| !credentials.password.is_empty());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let review = Arc::new(Mutex::new(None));
    let server_id = Arc::new(Mutex::new(Vec::new()));
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(25), async {
            let handler = VerifyHost {
                host: connection.host.clone(),
                port: connection.port,
                files: vec![
                    connection.home.join(".ssh/known_hosts"),
                    connection.known_hosts.clone(),
                ],
                review: review.clone(),
                accepted,
                server_id: server_id.clone(),
            };
            let config = Arc::new(client::Config {
                inactivity_timeout: Some(Duration::from_secs(60)),
                keepalive_interval: Some(Duration::from_secs(20)),
                ..Default::default()
            });
            let mut handle =
                client::connect(config, (connection.host.as_str(), connection.port), handler)
                    .await?;
            if !authenticate(&mut handle, &connection, credentials).await? {
                return Ok(None);
            }
            let channel = handle.channel_open_session().await?;
            channel.request_subsystem(true, "sftp").await?;
            let sftp = SftpSession::new(channel.into_stream()).await?;
            sftp.set_timeout(20);
            let root: SftpString = sftp.canonicalize(connection.root.clone()).await?;
            let root = root.as_bytes().to_vec();
            ensure!(
                root.starts_with(b"/"),
                "The server returned an invalid SFTP path"
            );
            let there = sftp.metadata(root.clone()).await?;
            ensure!(there.is_dir(), "The SFTP path is not a folder");
            Ok::<_, anyhow::Error>(Some((handle, sftp, root, there.mtime)))
        })
        .await
    });
    if let Some(host) = review.lock().unwrap().take() {
        return Ok(Outcome::ReviewHost(host));
    }
    let result = result.context("SSH connection timed out")??;
    let Some((ssh, sftp, root, modified)) = result else {
        return Ok(Outcome::Authentication(Authentication {
            username: connection.user,
            domain: String::new(),
            guest_supported: false,
            failed: tried,
            // xxplorer's own SFTP client doesn't keep passwords; keys and the agent sign in.
            saving_supported: false,
        }));
    };
    #[cfg(unix)]
    let root: PathBuf =
        <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(root).into();
    #[cfg(unix)]
    let far = root.clone();
    let symlinks = SymlinkOrder::for_server(&server_id.lock().unwrap());
    #[cfg(target_os = "linux")]
    let mounted = filesystem::mount(
        runtime,
        ssh,
        sftp,
        root,
        symlinks,
        &server.label(),
        &directories.runtime,
    )?;
    #[cfg(target_os = "macos")]
    let mounted = mount_nfs(
        runtime,
        ssh,
        sftp,
        root,
        symlinks,
        &server.label(),
        &directories.runtime,
    )?;
    #[cfg(windows)]
    {
        let _ = modified;
        let at = match connection.port {
            22 => format!("{}@{}", connection.user, connection.alias),
            port => format!("{}@{}-{port}", connection.user, connection.alias),
        };
        let mounted = mount_drive(runtime, ssh, sftp, root, symlinks, &at, &server.title())?;
        Ok(Outcome::Mounted(mounted, xs::Probe))
    }
    #[cfg(unix)]
    {
        let at = mounted.path().to_path_buf();
        let probe = xs::Probe {
            mount: at.clone(),
            root: far,
            modified,
            label: server.label(),
            host: connection.alias,
            user: connection.user,
            port: connection.port,
            known_hosts: connection.known_hosts,
            config_dir: directories.data.join("xs"),
        };
        let mounted = mounted.hold(Box::new(xs::Registered(at)));
        Ok(Outcome::Mounted(mounted, probe))
    }
}

/// The user and group that own the account's home folder: what is the account's own on the server.
#[cfg(any(target_os = "macos", windows))]
async fn own_ids(sftp: &SftpSession) -> Result<(u32, u32), russh_sftp::client::error::Error> {
    let home = sftp.canonicalize(".").await?;
    let meta = sftp.metadata(home.as_bytes().to_vec()).await?;
    Ok((meta.uid.unwrap_or_default(), meta.gid.unwrap_or_default()))
}

/// Show the session's folder as a drive (WIN-N06).
#[cfg(windows)]
fn mount_drive(
    runtime: tokio::runtime::Runtime,
    ssh: client::Handle<VerifyHost>,
    sftp: SftpSession,
    root: Vec<u8>,
    symlinks: SymlinkOrder,
    account: &str,
    label: &str,
) -> anyhow::Result<Mount> {
    // Without a home folder the account's number stays unknown.
    let me = runtime.block_on(own_ids(&sftp)).ok().map(|(user, _)| user);
    let far = session::SftpRemote::new(sftp, symlinks, Box::new(ssh));
    super::drive::mount(runtime, far, root, me, account, label)
}

/// Serve the session from the loopback NFS server and mount it (MAC-N5).
#[cfg(target_os = "macos")]
fn mount_nfs(
    runtime: tokio::runtime::Runtime,
    ssh: client::Handle<VerifyHost>,
    sftp: SftpSession,
    root: PathBuf,
    symlinks: SymlinkOrder,
    label: &str,
    mount_root: &std::path::Path,
) -> anyhow::Result<Mount> {
    use std::os::unix::ffi::OsStrExt;

    use super::nfs_bridge::{Export, Owner, mount, secret};

    let root = root.as_os_str().as_bytes().to_vec();
    // The account's own files are those owned as its home folder is.
    let remote = runtime.block_on(own_ids(&sftp))?;
    let local = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    let owner = Owner { remote, local };
    let far = session::SftpRemote::new(sftp, symlinks, Box::new(ssh));
    let export = Export::new(far, root, owner, secret()?);
    mount(runtime, export, label, mount_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ssh_port_answers_by_address_or_by_alias() {
        let home = tempfile::tempdir().unwrap();
        // Kept open for the whole test: a port closed again could be handed to another test.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let within = Duration::from_millis(300);
        let open = Server::parse(&format!("sftp://127.0.0.1:{port}")).unwrap();
        assert!(answers(&open, home.path(), within));
        // TEST-NET-1 (RFC 5737): nothing ever answers there.
        let silent = Server::parse("sftp://192.0.2.1").unwrap();
        assert!(!answers(&silent, home.path(), within));
        std::fs::create_dir(home.path().join(".ssh")).unwrap();
        std::fs::write(
            home.path().join(".ssh/config"),
            format!(
                "Host box\n  HostName 127.0.0.1\n  Port {port}\n\
                 Host gone\n  HostName 192.0.2.1\n\
                 Host hop\n  HostName 192.0.2.1\n  ProxyCommand nc %h %p\n"
            ),
        )
        .unwrap();
        let alias = Server::parse("sftp://box").unwrap();
        assert!(
            answers(&alias, home.path(), within),
            "HostName and Port come from the config"
        );
        let gone = Server::parse("sftp://gone").unwrap();
        assert!(!answers(&gone, home.path(), within));
        assert!(
            !answers(&silent, home.path(), within),
            "another host's ProxyCommand isn't this one's"
        );
        let unknown = Server::parse("sftp://no-such-host.invalid").unwrap();
        assert!(!answers(&unknown, home.path(), within));
        let proxied = Server::parse("sftp://hop").unwrap();
        assert!(
            answers(&proxied, home.path(), within),
            "ProxyCommand: the connection finds out"
        );
        drop(listener);
    }
}
