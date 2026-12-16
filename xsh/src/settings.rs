use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use x_link::{EndpointAddr, EndpointId, LinkOptions, RelayUrl};

pub(crate) const DEFAULT_PORT: u16 = 47820;
pub(crate) const GRANTS: [&str; 5] = ["login", "forward", "agent", "relay", "stats"];

#[derive(Clone)]
pub(crate) struct Paths {
    pub config: PathBuf,
    pub base: PathBuf,
    pub state_base: PathBuf,
    pub control: PathBuf,
    pub hosts: Option<PathBuf>,
}

impl Paths {
    pub fn new() -> Result<Self> {
        let dirs = x_config::Dirs::new().context("cannot find xcalibur configuration")?;
        let default_config = std::path::absolute(dirs.config_file("xsh"))?;
        let config = match x_config::var("xsh", "CONFIG", &[]) {
            Some(path) => std::path::absolute(path)?,
            None => default_config.clone(),
        };
        let base = config
            .parent()
            .context("invalid xsh configuration path")?
            .to_path_buf();
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && config == default_config);
        let control = runtime.map_or_else(
            || {
                let mut name = config.clone().into_os_string();
                name.push(".sock");
                PathBuf::from(name)
            },
            |directory| directory.join("xcalibur/xsh.sock"),
        );
        Ok(Self {
            config,
            base,
            state_base: dirs.state_home,
            control,
            hosts: x_hosts::default_path()
                .map(std::path::absolute)
                .transpose()?,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    pub net: Net,
    pub peers: BTreeMap<String, Peer>,
    pub services: BTreeMap<String, StdioService>,
    pub xq: Option<XqProxy>,
    pub shell: Shell,
}

/// Login shells and commands for peers with the `login` grant.
#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Shell {
    /// How long a session without a client is kept.
    #[serde(deserialize_with = "keep")]
    pub keep: Duration,
    /// Bytes of terminal output kept for a client that returns.
    #[serde(deserialize_with = "bytes")]
    pub buffer: usize,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            keep: Duration::from_secs(24 * 3600),
            buffer: 1 << 20,
        }
    }
}

fn keep<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    let text = String::deserialize(deserializer)?;
    crate::audit::duration(&text).map_err(serde::de::Error::custom)
}

fn bytes<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    let text = String::deserialize(deserializer)?;
    [("KiB", 1 << 10), ("MiB", 1 << 20)]
        .into_iter()
        .find_map(|(unit, scale)| {
            text.strip_suffix(unit)?
                .trim()
                .parse::<usize>()
                .ok()?
                .checked_mul(scale)
        })
        .filter(|size| (4 << 10..=256 << 20).contains(size))
        .ok_or_else(|| serde::de::Error::custom("expected a size from \"4KiB\" to \"256MiB\""))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct XqProxy {
    pub socket: PathBuf,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StdioService {
    pub exec: Vec<String>,
    #[serde(default)]
    args: Vec<Vec<StdioArgument>>,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum StdioArgument {
    Text(String),
    Bytes(Vec<u8>),
}

impl StdioArgument {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes(bytes) => bytes,
        }
    }
}

impl StdioService {
    pub(crate) fn permits(&self, args: &[Vec<u8>]) -> bool {
        if self.args.is_empty() {
            return args.is_empty();
        }
        self.args.iter().any(|allowed| {
            allowed
                .iter()
                .map(StdioArgument::as_bytes)
                .eq(args.iter().map(Vec::as_slice))
        })
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Net {
    pub bind: IpAddr,
    pub port: u16,
    pub lan_only: bool,
    pub mdns: bool,
    pub idle_timeout_secs: NonZeroU32,
    pub relays: Vec<RelayUrl>,
    pub relay_ca: Option<PathBuf>,
}

impl Default for Net {
    fn default() -> Self {
        Self {
            bind: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            port: DEFAULT_PORT,
            lan_only: false,
            mdns: true,
            idle_timeout_secs: NonZeroU32::new(600).unwrap(),
            relays: Vec::new(),
            relay_ca: None,
        }
    }
}

impl Net {
    pub fn link(&self, paths: &Paths, listen: bool) -> LinkOptions {
        LinkOptions {
            listen: listen.then(|| SocketAddr::new(self.bind, self.port)),
            lan_only: self.lan_only,
            mdns: self.mdns,
            relays: self.relays.clone(),
            relay_ca: self.relay_ca.as_ref().map(|ca| paths.base.join(ca)),
            ..Default::default()
        }
    }

    pub fn same_endpoint(&self, other: &Self) -> bool {
        self.bind == other.bind
            && self.port == other.port
            && self.lan_only == other.lan_only
            && self.mdns == other.mdns
            && self.relays == other.relays
            && self.relay_ca == other.relay_ca
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Role {
    Owner,
    Guest,
}

impl Role {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Guest => "guest",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Peer {
    pub key: EndpointId,
    pub role: Role,
    #[serde(default)]
    pub addresses: Vec<SocketAddr>,
    #[serde(default)]
    pub grants: Vec<String>,
}

impl Peer {
    pub fn target(&self) -> EndpointAddr {
        self.addresses
            .iter()
            .copied()
            .fold(EndpointAddr::from(self.key), EndpointAddr::with_ip_addr)
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        let text = read(path)?;
        let settings: Self = toml::from_str(&text).with_context(|| format!("read {path:?}"))?;
        settings.validate()?;
        Ok(settings)
    }

    fn validate(&self) -> Result<()> {
        for relay in &self.net.relays {
            ensure!(
                relay.scheme() == "https",
                "relay URL must use HTTPS: {relay}"
            );
        }
        ensure!(
            self.net.relay_ca.is_none() || !self.net.relays.is_empty(),
            "net.relay_ca requires at least one configured relay"
        );
        ensure!(
            self.xq.as_ref().is_none_or(|xq| xq.socket.is_absolute()),
            "xq.socket must be an absolute path"
        );
        for (name, service) in &self.services {
            validate_name(name).with_context(|| format!("invalid stdio service {name:?}"))?;
            ensure!(
                name != "xs"
                    && !name.starts_with("xs.")
                    && !name.starts_with("xsh.")
                    && !matches!(name.as_str(), "stats" | "xq" | "shell" | "forward"),
                "reserved service name {name:?}"
            );
            ensure!(
                service
                    .exec
                    .first()
                    .is_some_and(|program| !program.is_empty())
                    && service.exec.iter().all(|argument| !argument.contains('\0'))
                    && service
                        .args
                        .iter()
                        .flatten()
                        .all(|arg| !arg.as_bytes().contains(&0)),
                "service {name:?} needs a nonempty executable and arguments without NUL bytes"
            );
        }
        let mut unique = HashSet::new();
        for (name, peer) in &self.peers {
            validate_name(name)?;
            ensure!(unique.insert(peer.key), "duplicate peer key at {name:?}");
            ensure!(
                peer.addresses
                    .iter()
                    .all(|a| a.port() != 0 && !a.ip().is_unspecified()),
                "peer {name:?} needs a reachable address and port"
            );
            let mut grants = HashSet::new();
            for grant in &peer.grants {
                ensure!(
                    GRANTS.contains(&grant.as_str()) && grants.insert(grant),
                    "invalid or duplicate grant {grant:?} for {name:?}"
                );
            }
        }
        Ok(())
    }

    pub fn trusted(&self) -> HashSet<EndpointId> {
        self.peers.values().map(|peer| peer.key).collect()
    }

    pub fn peer(&self, id: EndpointId) -> Option<&Peer> {
        self.peers.values().find(|peer| peer.key == id)
    }
}

pub(crate) fn add_peer(
    path: &Path,
    name: &str,
    key: EndpointId,
    role: Role,
    addresses: &[SocketAddr],
) -> Result<bool> {
    validate_name(name)?;
    let _lock = lock(path)?;
    let text = read(path)?;
    let settings: Settings = toml::from_str(&text)?;
    settings.validate()?;
    if let Some(peer) = settings.peers.get(name) {
        ensure!(
            peer.key == key,
            "peer {name:?} already has another pinned key"
        );
        ensure!(
            peer.role == role,
            "peer {name:?} is already paired as {}",
            peer.role.name()
        );
        return Ok(false);
    }
    ensure!(
        settings.peer(key).is_none(),
        "that endpoint is already pinned under another name"
    );
    let mut document = text.parse::<toml_edit::DocumentMut>()?;
    let peer = &mut document["peers"][name];
    peer["key"] = toml_edit::value(key.to_string());
    peer["role"] = toml_edit::value(role.name());
    if !addresses.is_empty() {
        let array = addresses
            .iter()
            .map(ToString::to_string)
            .collect::<toml_edit::Array>();
        peer["addresses"] = toml_edit::value(array);
    }
    save(path, document)?;
    Ok(true)
}

/// Add or remove one grant of a paired peer. Returns whether that changed anything.
pub(crate) fn set_grant(path: &Path, name: &str, grant: &str, allow: bool) -> Result<bool> {
    let _lock = lock(path)?;
    let text = read(path)?;
    let settings: Settings = toml::from_str(&text)?;
    let peer = settings
        .peers
        .get(name)
        .with_context(|| format!("{name:?} is not paired"))?;
    if peer.grants.iter().any(|current| current == grant) == allow {
        return Ok(false);
    }
    let grants: toml_edit::Array = peer
        .grants
        .iter()
        .map(String::as_str)
        .filter(|current| *current != grant)
        .chain(allow.then_some(grant))
        .collect();
    let mut document = text.parse::<toml_edit::DocumentMut>()?;
    document["peers"][name]["grants"] = toml_edit::value(grants);
    save(path, document)?;
    Ok(true)
}

pub(crate) fn remove_peer(path: &Path, name: &str) -> Result<bool> {
    validate_name(name)?;
    let _lock = lock(path)?;
    let text = read(path)?;
    if !toml::from_str::<Settings>(&text)?.peers.contains_key(name) {
        return Ok(false);
    }
    let mut document = text.parse::<toml_edit::DocumentMut>()?;
    let peers = document["peers"]
        .as_table_like_mut()
        .context("peers must be a table")?;
    peers.remove(name);
    save(path, document)?;
    Ok(true)
}

fn lock(path: &Path) -> Result<File> {
    let parent = path
        .parent()
        .context("configuration has no parent directory")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(parent.join(".xsh-config.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn save(path: &Path, document: toml_edit::DocumentMut) -> Result<()> {
    let parent = path
        .parent()
        .context("configuration has no parent directory")?;
    let new = document.to_string();
    toml::from_str::<Settings>(&new)?.validate()?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(new.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn read(path: &Path) -> Result<String> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error).with_context(|| format!("open {path:?}")),
    };
    let metadata = file.metadata()?;
    // SAFETY: geteuid reads the process credentials and has no arguments.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        metadata.is_file() && metadata.uid() == uid && metadata.mode() & 0o022 == 0,
        "{path:?} must be owned by this user and writable only by its owner"
    );
    let mut config = String::new();
    file.read_to_string(&mut config)?;
    Ok(config)
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('-')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "invalid peer name {name:?}"
    );
    Ok(())
}
