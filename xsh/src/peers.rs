use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::lookup_host;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio::time::timeout;
use x_hosts::{Host, Hosts};
use x_link::{EndpointAddr, EndpointId, Link, Request, ServiceRefusal, fingerprint};

use crate::control::{self, Command};
use crate::diagnostics;
use crate::identity;
use crate::settings::{DEFAULT_PORT, Paths, Role, Settings};
use crate::status::Snapshot;

pub(crate) const INFO_SERVICE: &str = "xsh.info";
pub(crate) const INFO_VERSION: u16 = 2;
pub(crate) const INFO_V1: u16 = 1;
const MAX_VERSION: u8 = 64;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_PARALLELISM: usize = 16;

pub(crate) type Observations = BTreeMap<EndpointId, Observation>;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Observation {
    last_seen_unix_secs: u64,
    path: Option<String>,
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uptime_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<ProbeError>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ProbeError {
    at: u64,
    message: String,
}

impl Observation {
    pub fn now(path: &str, version: Option<String>) -> Self {
        Self::at(path, version, now())
    }

    pub fn at(path: &str, version: Option<String>, stamp: u64) -> Self {
        Self {
            last_seen_unix_secs: stamp,
            path: (path != "unknown").then(|| path.to_owned()),
            version,
            ..Self::default()
        }
    }
}

#[derive(Serialize)]
struct Row {
    name: String,
    fingerprint: String,
    role: Role,
    last_seen_unix_secs: Option<u64>,
    reachable: Option<bool>,
    path: Option<String>,
    version: Option<String>,
    error: Option<String>,
}

#[derive(Default, Serialize)]
struct FleetRow {
    name: String,
    reachable: Option<bool>,
    path: Option<String>,
    version: Option<String>,
    protocol_version: Option<u16>,
    older_protocol: bool,
    uptime_secs: Option<u64>,
    last_error: Option<String>,
}

pub(crate) struct Recorder {
    file: PathBuf,
    pending: Mutex<Observations>,
    changed: Notify,
}

impl Recorder {
    pub fn new(paths: &Paths) -> Self {
        Self {
            file: history_file(paths),
            pending: Mutex::default(),
            changed: Notify::new(),
        }
    }

    pub fn note(&self, key: EndpointId, path: &str) {
        merge(
            &mut self.pending.lock().unwrap(),
            key,
            Observation::now(path, None),
        );
        self.changed.notify_one();
    }

    pub async fn run(&self) {
        loop {
            self.changed.notified().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            self.flush().await;
        }
    }

    pub async fn flush(&self) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        if pending.is_empty() {
            return;
        }
        let file = self.file.clone();
        match tokio::task::spawn_blocking(move || save(&file, pending)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("xshd: save peer observations: {error:#}"),
            Err(error) => eprintln!("xshd: peer history worker stopped: {error}"),
        }
    }
}

pub(crate) async fn show(paths: &Paths, lan_only: bool, probe: bool, json: bool) -> Result<()> {
    let settings = Settings::load(&paths.config)?;
    let mut observed = history(paths);
    let (confirmed, mut errors) = if probe && !settings.peers.is_empty() {
        let hosts = Hosts::load()?.unwrap_or_default();
        survey(paths, &settings, &hosts, lan_only, &mut observed).await?
    } else if !settings.peers.is_empty()
        && let Ok(response) = control::query(&paths.control, &paths.config, Command::Peers).await
    {
        (serde_json::from_slice(&response)?, BTreeMap::new())
    } else {
        (Observations::new(), BTreeMap::new())
    };
    if !probe {
        for (key, observation) in &confirmed {
            merge(&mut observed, *key, observation.clone());
        }
    }
    let rows: Vec<_> = settings
        .peers
        .into_iter()
        .map(|(name, peer)| {
            let observation = observed.get(&peer.key);
            let current = confirmed.get(&peer.key);
            let error = errors.remove(&peer.key);
            Row {
                name,
                fingerprint: fingerprint(peer.key),
                role: peer.role,
                last_seen_unix_secs: observation
                    .map(|seen| seen.last_seen_unix_secs)
                    .filter(|stamp| *stamp != 0),
                reachable: current
                    .map(|_| true)
                    .or_else(|| error.as_ref().map(|_| false)),
                path: observation.and_then(|seen| seen.path.clone()),
                version: match current {
                    Some(current) if probe => current.version.clone(),
                    _ => observation.and_then(|seen| seen.version.clone()),
                },
                error,
            }
        })
        .collect();
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut out, &rows)?;
        writeln!(out)?;
    } else {
        for row in rows {
            let reach = match row.reachable {
                Some(true) => "reachable",
                Some(false) => "unreachable",
                None => "unknown",
            };
            let last = row.last_seen_unix_secs.map_or_else(
                || "never".to_owned(),
                |stamp| format!("{}s ago", now().saturating_sub(stamp)),
            );
            writeln!(
                out,
                "{}  {}  {}  {}  last seen {}  path {}  version {}",
                row.name,
                row.fingerprint,
                row.role.name(),
                reach,
                last,
                row.path.as_deref().unwrap_or("-"),
                row.version.as_deref().unwrap_or("-")
            )?;
            if let Some(error) = row.error {
                writeln!(out, "  {error}")?;
            }
        }
    }
    out.flush()?;
    Ok(())
}

pub(crate) async fn fleet(paths: &Paths, lan_only: bool, json: bool) -> Result<()> {
    let settings = Settings::load(&paths.config)?;
    let hosts = Hosts::load()?.unwrap_or_default();
    let names: BTreeSet<_> = settings
        .peers
        .keys()
        .map(String::as_str)
        .chain(hosts.iter().map(|host| host.name.as_str()))
        .collect();
    let mut observed = history(paths);
    let (confirmed, failures) = survey(paths, &settings, &hosts, lan_only, &mut observed).await?;
    let mut local = None;
    let mut rows = Vec::with_capacity(names.len());
    for name in names {
        let mut row = FleetRow {
            name: name.into(),
            ..FleetRow::default()
        };
        if let Some(peer) = settings.peers.get(name) {
            let current = confirmed.get(&peer.key);
            let seen = observed.get(&peer.key);
            let detail = current.or(seen);
            row.reachable = Some(current.is_some());
            row.path = detail.and_then(|sample| sample.path.clone());
            row.version = detail.and_then(|sample| sample.version.clone());
            row.protocol_version = detail.and_then(|sample| sample.protocol_version);
            row.older_protocol = row
                .protocol_version
                .map_or(current.is_some(), |version| version < INFO_VERSION);
            row.uptime_secs = current.and_then(|sample| sample.uptime_secs);
            row.last_error = failures.get(&peer.key).cloned().or_else(|| {
                seen.and_then(|sample| {
                    sample
                        .last_error
                        .as_ref()
                        .map(|error| error.message.clone())
                })
            });
        } else if hosts.get(name).is_some_and(is_local) {
            if local.is_none() {
                local = Some(local_snapshot(paths).await);
            }
            match local.as_ref().unwrap() {
                Ok(snapshot) => {
                    row.reachable = Some(true);
                    row.path = Some("local".into());
                    row.version = Some(snapshot.version.clone());
                    row.protocol_version = snapshot.protocol_version;
                    row.older_protocol = snapshot
                        .protocol_version
                        .is_none_or(|version| version < INFO_VERSION);
                    row.uptime_secs = Some(snapshot.uptime_secs);
                }
                Err(error) => {
                    row.reachable = Some(false);
                    row.last_error = Some(format!("{error:#}"));
                }
            }
        } else {
            row.last_error = Some("host is not paired".into());
        }
        rows.push(row);
    }
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut out, &rows)?;
        writeln!(out)?;
    } else {
        for row in rows {
            let reach = match row.reachable {
                Some(true) => "reachable",
                Some(false) => "unreachable",
                None => "unpaired",
            };
            let version = row.version.as_deref().unwrap_or("-");
            let uptime = row
                .uptime_secs
                .map_or_else(|| "-".into(), |seconds| format!("{seconds}s"));
            let protocol = row.protocol_version.map_or_else(
                || {
                    if row.older_protocol {
                        "legacy".into()
                    } else {
                        "-".into()
                    }
                },
                |version| version.to_string(),
            );
            let older = if row.older_protocol {
                " (older protocol)"
            } else {
                ""
            };
            writeln!(
                out,
                "{}  {reach}  path {}  version {version}  protocol {protocol}{older}  uptime {uptime}",
                row.name,
                row.path.as_deref().unwrap_or("-")
            )?;
            if let Some(error) = row.last_error {
                writeln!(out, "  last error: {error}")?;
            }
        }
    }
    out.flush()?;
    Ok(())
}

fn is_local(host: &Host) -> bool {
    host.is_local() && host.address.is_none() && host.port.is_none()
}

async fn local_snapshot(paths: &Paths) -> Result<Snapshot> {
    let reply = control::query(&paths.control, &paths.config, Command::Status).await?;
    Ok(serde_json::from_slice(&reply)?)
}

fn history(paths: &Paths) -> Observations {
    match load(&history_file(paths)) {
        Ok(history) => history,
        Err(error) => {
            eprintln!("xsh: read peer history: {error:#}");
            Observations::new()
        }
    }
}

async fn survey(
    paths: &Paths,
    settings: &Settings,
    hosts: &Hosts,
    lan_only: bool,
    observed: &mut Observations,
) -> Result<(Observations, BTreeMap<EndpointId, String>)> {
    if settings.peers.is_empty() {
        return Ok((Observations::new(), BTreeMap::new()));
    }
    let (confirmed, errors) = probe_all(paths, settings, hosts, lan_only).await?;
    let mut updates = confirmed.clone();
    for (key, error) in &errors {
        updates.insert(
            *key,
            Observation {
                last_error: Some(ProbeError {
                    at: now(),
                    message: error.clone(),
                }),
                ..Observation::default()
            },
        );
    }
    for (key, observation) in &updates {
        merge(observed, *key, observation.clone());
    }
    if let Err(error) = save(&history_file(paths), updates) {
        eprintln!("xsh: save peer history: {error:#}");
    }
    Ok((confirmed, errors))
}

async fn probe_all(
    paths: &Paths,
    settings: &Settings,
    hosts: &Hosts,
    lan_only: bool,
) -> Result<(Observations, BTreeMap<EndpointId, String>)> {
    let (key, _) = identity::load(paths)?;
    let mut options = settings.net.link(paths, false);
    options.lan_only |= lan_only;
    let link = Arc::new(Link::bind(key, settings.trusted(), options).await?);
    let limit = Arc::new(Semaphore::new(PROBE_PARALLELISM));
    let mut probes = JoinSet::new();
    for (name, peer) in &settings.peers {
        let link = link.clone();
        let limit = limit.clone();
        let key = peer.key;
        let target = peer.target();
        let preferred = hosts
            .get(name)
            .and_then(|host| Some((host.address.clone()?, host.port.unwrap_or(DEFAULT_PORT))));
        probes.spawn(async move {
            let _permit = limit.acquire().await;
            let result = timeout(PROBE_TIMEOUT, probe_peer(&link, target, preferred)).await;
            let result = result
                .context("peer probe timed out")
                .and_then(|result| result);
            (key, result)
        });
    }
    let mut confirmed = Observations::new();
    let mut failures = BTreeMap::new();
    while let Some(result) = probes.join_next().await {
        let (key, result) = result?;
        match result {
            Ok(observation) => {
                confirmed.insert(key, observation);
            }
            Err(error) => {
                failures.insert(key, format!("{error:#}"));
            }
        }
    }
    link.close().await;
    Ok((confirmed, failures))
}

async fn probe_peer(
    link: &Link,
    mut target: EndpointAddr,
    preferred: Option<(String, u16)>,
) -> Result<Observation> {
    if let Some((host, port)) = preferred
        && let Ok(Ok(addresses)) =
            timeout(Duration::from_secs(1), lookup_host((host.as_str(), port))).await
    {
        for address in addresses.filter(|addr| !addr.ip().is_unspecified()) {
            target = target.with_ip_addr(address);
        }
    }
    let connection = link.dial(target).await?;
    let mut info = None;
    for version in [INFO_VERSION, INFO_V1] {
        let request = Request {
            service: INFO_SERVICE.to_owned(),
            version,
            args: Default::default(),
        };
        match connection.open(&request).await {
            Ok(mut stream) => {
                info = Some(read_info(&mut stream, version).await?);
                break;
            }
            Err(error)
                if error
                    .downcast_ref::<ServiceRefusal>()
                    .is_some_and(|refusal| {
                        refusal.0 == "unknown service"
                            || refusal.0.starts_with("xsh.info supports version ")
                    }) => {}
            Err(error) => return Err(error),
        }
    }
    let mut observation = Observation::now(connection.info().path, None);
    match info {
        Some((version, protocol, uptime)) => {
            observation.version = Some(version);
            observation.protocol_version = Some(protocol);
            observation.uptime_secs = uptime;
        }
        None => {
            let mut stream = connection.open(&Request::probe(false, false)).await?;
            diagnostics::exchange(&mut stream).await?;
        }
    }
    Ok(observation)
}

/// The daemon's version, then from version 2 on the latest information protocol it speaks
/// and its uptime in seconds.
async fn read_info(
    stream: &mut (impl AsyncRead + Unpin),
    request: u16,
) -> Result<(String, u16, Option<u64>)> {
    let length = stream.read_u8().await?;
    ensure!(
        length > 0 && length <= MAX_VERSION,
        "invalid peer version length"
    );
    let mut version = vec![0; usize::from(length)];
    stream.read_exact(&mut version).await?;
    ensure!(
        version
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(byte)),
        "invalid peer version"
    );
    let version = String::from_utf8(version)?;
    if request == INFO_V1 {
        return Ok((version, INFO_V1, None));
    }
    let protocol = stream.read_u16().await?;
    Ok((version, protocol, Some(stream.read_u64().await?)))
}

pub(crate) async fn write_info(
    stream: &mut (impl AsyncWrite + Unpin),
    request: u16,
    uptime: u64,
) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION").as_bytes();
    ensure!(
        version.len() <= usize::from(MAX_VERSION),
        "xsh version is too long"
    );
    stream.write_u8(version.len() as u8).await?;
    stream.write_all(version).await?;
    if request != INFO_V1 {
        stream.write_u16(INFO_VERSION).await?;
        stream.write_u64(uptime).await?;
    }
    stream.shutdown().await?;
    Ok(())
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn history_file(paths: &Paths) -> PathBuf {
    paths.state_base.join("xcalibur/xsh/peers.json")
}

fn merge(history: &mut Observations, key: EndpointId, mut incoming: Observation) -> bool {
    if let Some(old) = history.get_mut(&key) {
        // A failed probe says nothing about when the peer was last seen, or on what path.
        if incoming.last_seen_unix_secs == 0 {
            let newer = match (&old.last_error, &incoming.last_error) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(old), Some(new)) => new.at > old.at,
            };
            if newer {
                old.last_error = incoming.last_error;
            }
            return newer;
        }
        if old.last_seen_unix_secs > incoming.last_seen_unix_secs {
            if old.version.is_none() && incoming.version.is_some() {
                old.version = incoming.version;
                return true;
            }
            return false;
        }
        incoming.path = incoming.path.or_else(|| old.path.clone());
        if incoming.version.is_none() {
            incoming.version = old.version.clone();
            incoming.protocol_version = old.protocol_version;
        }
        incoming.last_error = incoming.last_error.or_else(|| old.last_error.clone());
        if incoming == *old {
            return false;
        }
    }
    history.insert(key, incoming);
    true
}

fn load(file: &Path) -> Result<Observations> {
    let reader = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
    {
        Ok(reader) => reader,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Observations::new()),
        Err(error) => return Err(error).with_context(|| format!("open {file:?}")),
    };
    owner_only(&reader, file)?;
    serde_json::from_reader(reader.take(16 << 20)).with_context(|| format!("parse {file:?}"))
}

fn save(file: &Path, updates: Observations) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let directory = file.parent().context("invalid peer history path")?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    let metadata = fs::symlink_metadata(directory)?;
    ensure!(
        metadata.is_dir() && metadata.uid() == uid() && metadata.mode() & 0o077 == 0,
        "{directory:?} must be a private directory owned by this user"
    );
    let lock_path = directory.join(".peers.lock");
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&lock_path)?;
    owner_only(&lock, &lock_path)?;
    lock.lock()?;
    let mut history = load(file)?;
    let mut changed = false;
    for (key, observation) in updates {
        changed |= merge(&mut history, key, observation);
    }
    if !changed {
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temp, &history)?;
    temp.persist(file)?;
    Ok(())
}

fn owner_only(file: &File, path: &Path) -> Result<()> {
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.uid() == uid() && metadata.mode() & 0o077 == 0,
        "{path:?} must be a private file owned by this user"
    );
    Ok(())
}

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments and no side effects.
    unsafe { libc::geteuid() }
}
