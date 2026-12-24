//! Repositories on an SFTP server, through the system's `ssh`. So the user's
//! ssh configuration, keys, agent, known hosts and jump hosts all apply.

use crate::key::{self, PENDING_PREFIX};
use crate::window::{Window, holds, read_chunk};
use crate::{Backend, Capabilities, Object, ObjectStat, Store};
use futures_util::StreamExt;
use futures_util::future::try_join_all;
use russh_sftp::client::Config;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::{Limits, RawSftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, ErrorKind, Read};
use std::ops::Range;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::process::{Child, Command};
use tokio::runtime::Runtime;

/// Sent, and sent again after a lost connection, at once.
const CHUNK: usize = 4 << 20;
/// Every server takes this much in one request. OpenSSH says that it takes more.
const REQUEST: u64 = 32 << 10;
const MAX_REQUEST: u64 = 255 << 10;
const REQUEST_TIMEOUT: u64 = 60;
const ATTEMPTS: u32 = 8;
/// Directories that are listed at the same time.
const LISTINGS: usize = 16;

/// `sftp://[USER@]HOST[:PORT]/PATH`. `/~/PATH` is below the home directory.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    user: Option<String>,
    host: String,
    port: Option<u16>,
    root: String,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

impl Target {
    fn parse(address: &str) -> io::Result<Self> {
        let rest = address
            .strip_prefix("sftp://")
            .ok_or_else(|| invalid("the address does not start with sftp://"))?;
        let (authority, path) = rest
            .split_once('/')
            .ok_or_else(|| invalid("the address needs a path: sftp://HOST/PATH"))?;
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
            return Err(invalid("the address names no host: sftp://HOST/PATH"));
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
}

/// One `ssh` process and the session in it.
struct Link {
    sftp: RawSftpSession,
    fsync: bool,
    request: usize,
    /// Killed when dropped.
    _ssh: Child,
}

struct Shared {
    target: Target,
    program: OsString,
    link: tokio::sync::Mutex<Option<Arc<Link>>>,
    /// The first connection is not tried again: the address can be wrong, or
    /// the user has just refused to give a password.
    connected: AtomicBool,
}

/// Write-once files on an SFTP server.
pub struct SftpStore {
    shared: Arc<Shared>,
    runtime: Arc<Runtime>,
    /// Directories that exist.
    made: Mutex<HashSet<String>>,
}

fn failed(error: SftpError) -> io::Error {
    let kind = match &error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => ErrorKind::NotFound,
            StatusCode::PermissionDenied => ErrorKind::PermissionDenied,
            StatusCode::OpUnsupported => ErrorKind::Unsupported,
            _ => ErrorKind::Other,
        },
        SftpError::Timeout => ErrorKind::TimedOut,
        _ => ErrorKind::ConnectionAborted,
    };
    io::Error::new(kind, error)
}

/// The server has answered, so the connection works.
fn answered(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(_) | SftpError::Limited(_))
}

fn is(error: &SftpError, code: StatusCode) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == code)
}

impl Shared {
    async fn connect(&self) -> io::Result<Link> {
        let mut command = Command::new(&self.program);
        command.args([
            "-oServerAliveInterval=15",
            "-oServerAliveCountMax=4",
            "-oClearAllForwardings=yes",
            "-oForwardAgent=no",
            "-T",
            "-s",
        ]);
        if let Some(port) = self.target.port {
            command.arg(format!("-p{port}"));
        }
        if let Some(user) = &self.target.user {
            command.arg(format!("-l{user}"));
        }
        // ssh reports its own errors, and asks its questions on the terminal.
        let mut ssh = command
            .args(["--", &self.target.host, "sftp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| io::Error::new(error.kind(), format!("cannot run ssh: {error}")))?;
        let input = ssh.stdin.take().expect("it is piped");
        let output = ssh.stdout.take().expect("it is piped");
        let config = Config {
            request_timeout_secs: REQUEST_TIMEOUT,
            ..Config::default()
        };
        let mut sftp = RawSftpSession::new_with_config(tokio::io::join(output, input), config);
        // This includes the time to type a password.
        sftp.set_timeout(600);
        let version = sftp.init().await.map_err(|_| {
            io::Error::new(
                ErrorKind::ConnectionRefused,
                format!("ssh got no SFTP connection to {}", self.target.host),
            )
        })?;
        sftp.set_timeout(REQUEST_TIMEOUT);
        let has = |name: &str| version.extensions.contains_key(name);
        let mut request = REQUEST;
        if has("limits@openssh.com") {
            let limits = Limits::from(sftp.limits().await.map_err(failed)?);
            let most = |limit: Option<u64>| limit.unwrap_or(REQUEST);
            request = most(limits.read_len)
                .min(most(limits.write_len))
                .clamp(1, MAX_REQUEST);
            sftp.set_limits(limits);
        }
        Ok(Link {
            fsync: has("fsync@openssh.com"),
            request: request as usize,
            sftp,
            _ssh: ssh,
        })
    }

    async fn link(&self) -> io::Result<Arc<Link>> {
        let mut link = self.link.lock().await;
        if let Some(link) = &*link {
            return Ok(Arc::clone(link));
        }
        let made = Arc::new(self.connect().await?);
        self.connected.store(true, Ordering::Relaxed);
        *link = Some(Arc::clone(&made));
        Ok(made)
    }

    async fn broken(&self, old: &Arc<Link>) {
        let mut link = self.link.lock().await;
        if link.as_ref().is_some_and(|link| Arc::ptr_eq(link, old)) {
            *link = None;
        }
    }

    /// Run requests, again on a new connection when this one is lost. So they
    /// must be ones that can be repeated. `retried` tells whether they were.
    async fn call<T, F>(
        &self,
        retried: &mut bool,
        run: impl Fn(Arc<Link>) -> F,
    ) -> io::Result<Result<T, SftpError>>
    where
        F: Future<Output = Result<T, SftpError>>,
    {
        let mut attempt = 0;
        loop {
            let error = match self.link().await {
                Ok(link) => match run(Arc::clone(&link)).await {
                    Err(error) if !answered(&error) => {
                        self.broken(&link).await;
                        failed(error)
                    }
                    result => return Ok(result),
                },
                Err(error) if !self.connected.load(Ordering::Relaxed) => return Err(error),
                Err(error) => error,
            };
            attempt += 1;
            if attempt == ATTEMPTS {
                return Err(error);
            }
            *retried = true;
            // 0.1 s, then twice as long each time.
            tokio::time::sleep(Duration::from_millis(50 << attempt)).await;
        }
    }

    async fn read(self: Arc<Self>, path: String, range: Range<u64>) -> io::Result<Vec<u8>> {
        let path = &path;
        let read = |link: Arc<Link>| {
            let range = range.clone();
            async move {
                let sftp = &link.sftp;
                let handle = sftp
                    .open(path.as_str(), OpenFlags::READ, FileAttributes::empty())
                    .await?
                    .handle;
                let pieces = range.clone().step_by(link.request).map(|start| {
                    let end = range.end.min(start + link.request as u64);
                    let handle = handle.clone();
                    async move {
                        let mut data = Vec::new();
                        // A server may send less than it was asked for.
                        while start + (data.len() as u64) < end {
                            let at = start + data.len() as u64;
                            let part = sftp.read(handle.clone(), at, (end - at) as u32).await?;
                            if part.data.is_empty() {
                                break;
                            }
                            data.extend_from_slice(&part.data);
                        }
                        Ok::<_, SftpError>(data)
                    }
                });
                let data = try_join_all(pieces).await;
                let _ = sftp.close(handle).await;
                Ok(data?.concat())
            }
        };
        self.call(&mut false, read).await?.map_err(failed)
    }
}

impl SftpStore {
    /// Set `XXB_SSH` to use another program than `ssh`.
    pub fn open(address: &str) -> io::Result<Self> {
        let program = std::env::var_os("XXB_SSH").filter(|program| !program.is_empty());
        Self::with_program(address, program.unwrap_or_else(|| "ssh".into()))
    }

    pub fn with_program(address: &str, program: OsString) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("xb-store")
            .enable_all()
            .build()?;
        Ok(Self {
            shared: Arc::new(Shared {
                target: Target::parse(address)?,
                program,
                link: tokio::sync::Mutex::new(None),
                connected: AtomicBool::new(false),
            }),
            runtime: Arc::new(runtime),
            made: Mutex::default(),
        })
    }

    fn path(&self, key: &str) -> String {
        format!("{}/{key}", self.shared.target.root)
    }

    fn call<T, F>(&self, run: impl Fn(Arc<Link>) -> F) -> io::Result<Result<T, SftpError>>
    where
        F: Future<Output = Result<T, SftpError>>,
    {
        self.runtime.block_on(self.shared.call(&mut false, run))
    }

    fn attributes(&self, path: &str) -> io::Result<FileAttributes> {
        self.call(|link| async move { link.sftp.lstat(path).await })?
            .map(|found| found.attrs)
            .map_err(failed)
    }

    fn open_object(&self, name: &str) -> io::Result<Window> {
        let size = self.stat(name)?.size;
        let (shared, runtime) = (Arc::clone(&self.shared), Arc::clone(&self.runtime));
        let path = self.path(name);
        Ok(Window::new(size, move |range| {
            runtime.block_on(Arc::clone(&shared).read(path.clone(), range))
        }))
    }

    /// Make the directory of an object and those above it.
    fn make_parents(&self, path: &str) -> io::Result<()> {
        let ends = path
            .match_indices('/')
            .map(|(at, _)| at)
            .filter(|&at| at > 0);
        for directory in ends.map(|at| &path[..at]) {
            if self.made.lock().unwrap().contains(directory) {
                continue;
            }
            let mode = FileAttributes {
                permissions: Some(0o700),
                ..FileAttributes::empty()
            };
            let made = self.call(|link| {
                let mode = mode.clone();
                async move { link.sftp.mkdir(directory, mode).await }
            })?;
            if let Err(error) = made {
                // The server does not say that it exists already. A link to
                // a directory is fine here.
                let found = self.call(|link| async move { link.sftp.stat(directory).await })?;
                if !found.is_ok_and(|found| found.attrs.is_dir()) {
                    return Err(failed(error));
                }
            }
            self.made.lock().unwrap().insert(directory.to_owned());
        }
        Ok(())
    }

    /// Write `data` at `offset`. The last call also makes the file durable.
    fn write_chunk(
        &self,
        path: &str,
        offset: u64,
        data: &[u8],
        last: bool,
        retried: &mut bool,
    ) -> io::Result<()> {
        let write = |link: Arc<Link>| async move {
            let sftp = &link.sftp;
            let mode = FileAttributes {
                permissions: Some(0o600),
                ..FileAttributes::empty()
            };
            // The name is random, so the file is ours if it exists.
            let handle = sftp
                .open(path, OpenFlags::CREATE | OpenFlags::WRITE, mode)
                .await?
                .handle;
            let written = async {
                let mut sent = Vec::new();
                for (n, piece) in data.chunks(link.request).enumerate() {
                    let at = offset + (n * link.request) as u64;
                    sent.push(sftp.write_nowait(&handle, at, piece)?);
                }
                try_join_all(sent).await?;
                if last && link.fsync {
                    sftp.fsync(handle.clone()).await?;
                }
                Ok(())
            };
            let written: Result<(), SftpError> = written.await;
            let closed = sftp.close(handle).await;
            written.and(closed.map(drop))
        };
        self.runtime
            .block_on(self.shared.call(retried, write))?
            .map_err(failed)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        let mut retried = false;
        let removed = self
            .runtime
            .block_on(self.shared.call(&mut retried, |link| async move {
                link.sftp.remove(path).await
            }))?;
        match removed {
            // The answer to the first attempt was lost.
            Err(error) if retried && is(&error, StatusCode::NoSuchFile) => Ok(()),
            result => result.map(drop).map_err(failed),
        }
    }

    /// Names and types in a directory. `None` if there is no such directory.
    async fn entries(
        shared: &Shared,
        path: String,
    ) -> io::Result<Option<Vec<(String, FileAttributes)>>> {
        let path = &path;
        let listed = shared
            .call(&mut false, |link| async move {
                let sftp = &link.sftp;
                let handle = sftp.opendir(path.as_str()).await?.handle;
                let mut entries = Vec::new();
                let end = loop {
                    match sftp.readdir(handle.clone()).await {
                        Ok(names) => entries.extend(names.files),
                        Err(error) => break error,
                    }
                };
                let _ = sftp.close(handle).await;
                if is(&end, StatusCode::Eof) {
                    Ok(entries)
                } else {
                    Err(end)
                }
            })
            .await?;
        match listed {
            Ok(entries) => Ok(Some(
                entries
                    .into_iter()
                    .map(|file| (file.filename.to_string(), file.attrs))
                    .filter(|(name, _)| !matches!(name.as_str(), "." | ".."))
                    .collect(),
            )),
            Err(error) if is(&error, StatusCode::NoSuchFile) => Ok(None),
            Err(error) => {
                let found = shared
                    .call(&mut false, |link| async move {
                        link.sftp.lstat(path.as_str()).await
                    })
                    .await?;
                match found {
                    Ok(found) if !found.attrs.is_dir() => Ok(None),
                    _ => Err(failed(error)),
                }
            }
        }
    }
}

impl Store for SftpStore {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        Ok(Box::new(self.open_object(key)?))
    }

    fn put_once(&self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        key::check(name)?;
        let path = self.path(name);
        self.make_parents(&path)?;
        let (parent, _) = path.rsplit_once('/').expect("a path below the root");
        let temp = format!("{parent}/{}", crate::random_name(PENDING_PREFIX)?);
        let mut hasher = blake3::Hasher::new();
        let mut size = 0;
        let mut retried = false;
        let publish = (|| {
            loop {
                let chunk = read_chunk(data, CHUNK)?;
                let last = chunk.len() < CHUNK;
                hasher.update(&chunk);
                self.write_chunk(&temp, size, &chunk, last, &mut retried)?;
                size += chunk.len() as u64;
                if last {
                    break;
                }
            }
            // By the protocol this fails if the name is taken. OpenSSH's
            // other rename, which this is not, replaces the file.
            let (temp, path) = (temp.as_str(), path.as_str());
            let mut again = false;
            let renamed =
                self.runtime
                    .block_on(self.shared.call(&mut again, |link| async move {
                        link.sftp.rename(temp, path).await
                    }))?;
            let Err(error) = renamed else { return Ok(()) };
            match self.stat(name) {
                Err(missing) if missing.kind() == ErrorKind::NotFound => Err(failed(error)),
                Err(error) => Err(error),
                // The first attempt can have succeeded without an answer.
                Ok(_)
                    if again && holds(&mut self.open_object(name)?, size, &hasher.finalize())? =>
                {
                    Ok(())
                }
                Ok(_) => Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{name} exists already"),
                )),
            }
        })();
        if publish.is_err() {
            let _ = self.remove(&temp);
        }
        publish
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(true)
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.in_snapshots(false)
    }
}

impl SftpStore {
    fn in_snapshots(&self, directories: bool) -> io::Result<Vec<String>> {
        let found = self
            .runtime
            .block_on(Self::entries(&self.shared, self.path("snapshots")))?;
        Ok(found
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, attributes)| attributes.is_dir() == directories)
            .map(|(name, _)| name)
            .filter(|name| key::valid_segment(name))
            .collect())
    }

    /// All files and directories whose keys start with `prefix`, a directory
    /// before what it holds.
    fn walk(&self, prefix: &str) -> io::Result<Vec<(String, FileAttributes)>> {
        let base = prefix.rfind('/').map_or("", |at| &prefix[..=at]).to_owned();
        self.runtime.block_on(async {
            let mut all = Vec::new();
            let mut directories = vec![base];
            while !directories.is_empty() {
                let mut found = futures_util::stream::iter(directories.drain(..).map(|parent| {
                    let path = self.path(&parent).trim_end_matches('/').to_owned();
                    async move { (parent, Self::entries(&self.shared, path).await) }
                }))
                .buffer_unordered(LISTINGS);
                let mut below = Vec::new();
                while let Some((parent, entries)) = found.next().await {
                    for (name, attributes) in entries?.unwrap_or_default() {
                        let key = format!("{parent}{name}");
                        if !key.starts_with(prefix) {
                            continue;
                        }
                        if attributes.is_dir() {
                            below.push(format!("{key}/"));
                        }
                        all.push((key, attributes));
                    }
                }
                drop(found);
                directories = below;
            }
            Ok(all)
        })
    }
}

impl Backend for SftpStore {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            object_lock: false,
            storage_classes: false,
        }
    }

    fn get_range(&self, name: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(self.open_object(name)?.only(range)?))
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        key::check_prefix(prefix)?;
        let mut keys: Vec<_> = self
            .walk(prefix)?
            .into_iter()
            .filter(|(key, attributes)| attributes.is_regular() && key::check(key).is_ok())
            .map(|(key, _)| key)
            .collect();
        keys.sort_unstable();
        Ok(keys)
    }

    fn delete(&self, name: &str) -> io::Result<()> {
        self.stat(name)?;
        self.remove(&self.path(name))
    }

    fn stat(&self, name: &str) -> io::Result<ObjectStat> {
        key::check(name)?;
        let attributes = self.attributes(&self.path(name))?;
        if !attributes.is_regular() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "repository object is not a regular file",
            ));
        }
        Ok(ObjectStat {
            size: attributes.size.unwrap_or(0),
            modified: attributes.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        })
    }

    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        let mut removed = 0;
        let mut empty = std::collections::BTreeSet::new();
        for (key, attributes) in self.walk("")? {
            let (parent, name) = key.rsplit_once('/').unwrap_or(("", &key));
            if attributes.is_regular()
                && name.starts_with(PENDING_PREFIX)
                && attributes.modified().is_ok_and(|time| time < before)
            {
                self.remove(&self.path(&key))?;
                removed += 1;
                continue;
            }
            empty.remove(parent);
            if attributes.is_dir() && parent == "snapshots" {
                empty.insert(key);
            }
        }
        for key in empty {
            let path = self.path(&key);
            self.made.lock().unwrap().remove(&path);
            let path = path.as_str();
            self.call(|link| async move { link.sftp.rmdir(path).await })?
                .map_err(failed)?;
        }
        Ok(removed)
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
            assert_eq!(Target::parse(address).unwrap(), expected, "{address}");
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
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
        let error = Target::parse("sftp://me:hunter2@nas/r")
            .unwrap_err()
            .to_string();
        assert!(!error.contains("hunter2"), "{error}");
    }
}
