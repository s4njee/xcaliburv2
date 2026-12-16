//! Browse another machine through an xs browse session (`xs-rs --browse`, started over ssh like
//! an xs transfer), mounted read-only through FUSE so the rest of xxplorer sees an ordinary
//! folder: listing, previews, thumbnails and copies off it work unchanged.
//!
//! Round trips are what make a remote folder slow, so:
//! - listing a folder keeps every child's attributes for [`FRESH`], and the kernel's lookups and
//!   `stat`s of those children (one per file when a view fills) are answered from them, as is
//!   "no such file" for a name the listing didn't have;
//! - an open file is read ahead, the window doubling on sequential reads from 256 KiB to
//!   4 MiB, so reading a file costs a few round trips instead of one per 128 KiB.
//!
//! Addresses are `xs://HOST[/PATH]`: HOST is a name from `~/.config/xcalibur/hosts.toml` or an
//! ssh destination (`xs://user@host:port/...` too), and without a path the mount shows the
//! remote home folder.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, ensure};
use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, INodeNo, LockOwner, OpenFlags,
    ReplyAttr, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, Request,
};
use percent_encoding::percent_decode_str;
use xs_browse::{Client, Entry, Kind, Target};

use super::sftp::filesystem::{self, Nodes, TTL, UNKNOWN_INODE, filename, local_link};
use super::{Protocol, Server};
pub use filesystem::Mount;

pub mod copy;

/// How long a listing's attributes answer for its children.
pub const FRESH: Duration = Duration::from_secs(2);
/// Read-ahead window: first, and largest.
const WINDOW_MIN: u64 = 256 << 10;
const WINDOW_MAX: u64 = 4 << 20;
/// Cached attributes kept before old ones are dropped.
const CACHE_LIMIT: usize = 200_000;

/// The ssh destination an `xs://` address names: a hosts.toml name, else `user@host`, with a
/// port as `ssh://user@host:port` (OpenSSH 7.7 and later take that form).
pub fn target(server: &Server) -> anyhow::Result<Target> {
    ensure!(
        server.protocol() == Protocol::Xs,
        "Expected an xs:// address"
    );
    let url = server.url();
    let host = url.host_str().context("Missing host")?;
    let user = percent_decode_str(url.username()).decode_utf8()?;
    Ok(match (user.is_empty(), url.port()) {
        (true, None) => Target::resolve(host)?,
        (true, Some(port)) => Target::Ssh(format!("ssh://{host}:{port}")),
        (false, None) => Target::Ssh(format!("{user}@{host}")),
        (false, Some(port)) => Target::Ssh(format!("ssh://{user}@{host}:{port}")),
    })
}

/// How xs-rs reaches the machine a mount shows, so copies to and from it run as xs transfers
/// over the browse session's ssh connection.
#[derive(Clone, Debug)]
pub struct Transfers {
    /// The remote shell, `-e`: ssh with the session's private config.
    pub rsh: OsString,
    /// The destination, as xs-rs's `HOST:PATH` takes it.
    pub host: String,
}

impl Transfers {
    /// For `target`, with ssh's private config in `config_dir`; `port` when the address named
    /// one (xs-rs's `HOST:` can't carry it, so it goes to ssh).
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

/// Takes a mount's remote off the list when the mount goes.
struct Registered(PathBuf);

impl Drop for Registered {
    fn drop(&mut self) {
        REMOTES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|remote| remote.mount != self.0);
    }
}

/// The xs mount `path` is in, if any.
pub fn remote_of(path: &Path) -> Option<Remote> {
    REMOTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|remote| path.starts_with(&remote.mount))
        .cloned()
}

/// The remote folder an address shows; `None` for the home folder.
pub fn remote_root(server: &Server) -> Option<Vec<u8>> {
    let path: Vec<u8> = percent_decode_str(server.url().path()).collect();
    (!path.is_empty()).then_some(path)
}

/// Connect to the machine an `xs://` address names and mount its folder under `mount_root`.
/// ssh's private configs go in `config_dir`.
pub fn connect(server: &Server, config_dir: &Path, mount_root: &Path) -> anyhow::Result<Mount> {
    let target = target(server)?;
    let client = Client::connect(&target, config_dir, None)
        .with_context(|| format!("Could not open an xs session to {}", target.label()))?;
    let transfers = Transfers::for_target(&target, server.url().port(), config_dir)?;
    let root = remote_root(server);
    mount(client, root, &server.label(), mount_root, transfers)
}

/// Mount an open session's folder `root` (the remote home without one) under `mount_root`.
pub fn mount(
    client: Client,
    root: Option<Vec<u8>>,
    label: &str,
    mount_root: &Path,
    transfers: Transfers,
) -> anyhow::Result<Mount> {
    let root = root.unwrap_or_else(|| client.home().to_vec());
    ensure!(!root.contains(&0), "Remote path contains a NUL byte");
    let root = PathBuf::from(OsString::from_vec(root));
    ensure!(root.is_absolute(), "The remote path must be absolute");
    let home = client.stat(client.home(), true).ok();
    let entry = client
        .stat(root.as_os_str().as_bytes(), true)
        .with_context(|| format!("{} on {}", root.display(), client.label()))?;
    ensure!(
        entry.kind == Kind::Dir,
        "{} is not a folder",
        root.display()
    );
    std::fs::create_dir_all(mount_root)?;
    let directory = tempfile::Builder::new()
        .prefix("host-")
        .tempdir_in(mount_root)?;
    let fs = XsFs::new(client, root.clone(), home);
    let mount = filesystem::spawn(fs, directory, label, "xs", true)?;
    let at = mount.path().to_path_buf();
    REMOTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Remote {
            mount: at.clone(),
            root,
            label: label.to_owned(),
            transfers,
        });
    Ok(mount.hold(Box::new(Registered(at))))
}

/// The remote user's files shown as this user's: the ids of the remote home folder's owner
/// become this process's, so ownership and the "can't change" marks read naturally.
#[derive(Clone, Copy, Default)]
struct Owner {
    remote: Option<(u32, u32)>,
    local: (u32, u32),
}

impl Owner {
    fn map(&self, uid: u32, gid: u32) -> (u32, u32) {
        match self.remote {
            Some((ruid, rgid)) => (
                if uid == ruid { self.local.0 } else { uid },
                if gid == rgid { self.local.1 } else { gid },
            ),
            None => (uid, gid),
        }
    }
}

struct Cached {
    entry: Entry,
    at: Instant,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<PathBuf, Cached>,
    /// Folders listed, and when: a name missing from a fresh listing doesn't exist.
    listed: HashMap<PathBuf, Instant>,
}

impl Cache {
    fn get(&self, path: &Path) -> Option<Entry> {
        let cached = self.entries.get(path)?;
        (cached.at.elapsed() < FRESH).then(|| cached.entry.clone())
    }

    /// Whether a fresh listing of `path`'s folder says it isn't there.
    fn known_missing(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        self.listed
            .get(parent)
            .is_some_and(|at| at.elapsed() < FRESH)
            && self.get(path).is_none()
    }

    fn put(&mut self, path: PathBuf, entry: Entry, at: Instant) {
        if self.entries.len() >= CACHE_LIMIT {
            self.entries.retain(|_, c| c.at.elapsed() < FRESH);
            self.listed.retain(|_, at| at.elapsed() < FRESH);
        }
        self.entries.insert(path, Cached { entry, at });
    }
}

/// An open file: its path and what was read ahead.
struct Open {
    path: Vec<u8>,
    start: u64,
    data: Vec<u8>,
    window: u64,
    /// The file ended inside `data`.
    eof: bool,
}

type DirEntries = Vec<(OsString, INodeNo, FileType)>;

pub(crate) struct XsFs {
    client: Client,
    nodes: Mutex<Nodes>,
    cache: Mutex<Cache>,
    files: Mutex<HashMap<FileHandle, Arc<Mutex<Open>>>>,
    dirs: Mutex<HashMap<FileHandle, DirEntries>>,
    next: Mutex<u64>,
    owner: Owner,
}

fn errno(error: std::io::Error) -> Errno {
    if let Some(code) = error.raw_os_error() {
        return Errno::from_i32(code);
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => Errno::ENOENT,
        std::io::ErrorKind::PermissionDenied => Errno::EACCES,
        std::io::ErrorKind::InvalidInput => Errno::EINVAL,
        std::io::ErrorKind::TimedOut => Errno::ETIMEDOUT,
        std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe
        | std::io::ErrorKind::UnexpectedEof => Errno::ENOTCONN,
        std::io::ErrorKind::IsADirectory => Errno::EISDIR,
        std::io::ErrorKind::NotADirectory => Errno::ENOTDIR,
        _ => Errno::EIO,
    }
}

fn file_type(entry: &Entry) -> FileType {
    match entry.kind {
        Kind::Dir => FileType::Directory,
        Kind::File => FileType::RegularFile,
        Kind::Symlink => FileType::Symlink,
        Kind::Other => match entry.mode & 0o170000 {
            0o010000 => FileType::NamedPipe,
            0o020000 => FileType::CharDevice,
            0o060000 => FileType::BlockDevice,
            0o140000 => FileType::Socket,
            _ => FileType::RegularFile,
        },
    }
}

fn time(seconds: i64, nanos: u32) -> SystemTime {
    if seconds >= 0 {
        UNIX_EPOCH + Duration::new(seconds as u64, nanos)
    } else {
        UNIX_EPOCH - Duration::from_secs(seconds.unsigned_abs())
            + Duration::from_nanos(nanos.into())
    }
}

/// `target`, as seen from the link at `link`, lexically: absolute as it is, relative against
/// the link's folder, `..` never above `/`.
fn resolve(link: &Path, target: &Path) -> PathBuf {
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        link.parent().unwrap_or(Path::new("/")).join(target)
    };
    let mut out = PathBuf::from("/");
    for part in joined.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

impl XsFs {
    fn new(client: Client, root: PathBuf, home: Option<Entry>) -> Self {
        let local = (
            rustix::process::getuid().as_raw(),
            rustix::process::getgid().as_raw(),
        );
        XsFs {
            client,
            nodes: Mutex::new(Nodes::new(root)),
            cache: Mutex::default(),
            files: Mutex::default(),
            dirs: Mutex::default(),
            next: Mutex::new(0),
            owner: Owner {
                remote: home.map(|h| (h.uid, h.gid)),
                local,
            },
        }
    }

    fn handle(&self) -> FileHandle {
        let mut next = self.next.lock().unwrap();
        *next += 1;
        FileHandle(*next)
    }

    fn path(&self, ino: INodeNo) -> Result<PathBuf, Errno> {
        self.nodes.lock().unwrap().path(ino)
    }

    fn attr(&self, ino: INodeNo, entry: &Entry) -> FileAttr {
        let (uid, gid) = self.owner.map(entry.uid, entry.gid);
        let mtime = time(entry.mtime, entry.mtime_nsec);
        FileAttr {
            ino,
            size: entry.size,
            blocks: entry.blocks,
            atime: mtime,
            mtime,
            ctime: time(entry.ctime, 0),
            crtime: UNIX_EPOCH,
            kind: file_type(entry),
            perm: (entry.mode & 0o7777) as u16,
            nlink: entry.nlink.min(u64::from(u32::MAX)) as u32,
            uid,
            gid,
            rdev: 0,
            blksize: 128 << 10,
            flags: 0,
        }
    }

    /// The item at `path`: from a fresh listing, else asked for.
    fn entry(&self, path: &Path) -> Result<Entry, Errno> {
        {
            let cache = self.cache.lock().unwrap();
            if let Some(entry) = cache.get(path) {
                return Ok(entry);
            }
            if cache.known_missing(path) {
                return Err(Errno::ENOENT);
            }
        }
        let asked = Instant::now();
        let entry = self
            .client
            .stat(path.as_os_str().as_bytes(), false)
            .map_err(errno)?;
        self.cache
            .lock()
            .unwrap()
            .put(path.to_path_buf(), entry.clone(), asked);
        Ok(entry)
    }

    /// List a folder, keeping its children's attributes.
    fn list(&self, dir: &Path) -> Result<Vec<Entry>, Errno> {
        let asked = Instant::now();
        let entries = self
            .client
            .list(dir.as_os_str().as_bytes())
            .map_err(errno)?;
        let mut cache = self.cache.lock().unwrap();
        for entry in &entries {
            cache.put(
                dir.join(OsStr::from_bytes(&entry.name)),
                entry.clone(),
                asked,
            );
        }
        cache.listed.insert(dir.to_path_buf(), asked);
        Ok(entries)
    }

    /// `size` bytes at `offset`, from what was read ahead when it covers them.
    fn read_at(&self, open: &mut Open, offset: u64, size: u64) -> Result<Vec<u8>, Errno> {
        let end = open.start + open.data.len() as u64;
        let covered = offset >= open.start && (offset + size <= end || (open.eof && offset <= end));
        if !covered {
            // Sequential (this read starts where the last window ended): widen the window.
            open.window = if offset == end {
                (open.window * 2).min(WINDOW_MAX)
            } else {
                WINDOW_MIN
            };
            let want = open.window.max(size);
            open.data = self.client.read(&open.path, offset, want).map_err(errno)?;
            open.start = offset;
            open.eof = (open.data.len() as u64) < want;
        }
        let from = (offset - open.start) as usize;
        let to = (from + size as usize).min(open.data.len());
        Ok(open.data.get(from..to).unwrap_or_default().to_vec())
    }
}

impl Filesystem for XsFs {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let result = (|| {
            if !filename(name) {
                return Err(Errno::ENOENT);
            }
            let path = self.path(parent)?.join(name);
            let entry = self.entry(&path)?;
            let ino = self.nodes.lock().unwrap().insert(path);
            Ok(self.attr(ino, &entry))
        })();
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
        self.nodes.lock().unwrap().forget(ino, nlookup);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.path(ino).and_then(|path| self.entry(&path)) {
            Ok(entry) => reply.attr(&TTL, &self.attr(ino, &entry)),
            Err(error) => reply.error(error),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let result = (|| {
            let path = self.path(ino)?;
            let entry = self.entry(&path)?;
            if entry.kind != Kind::Symlink {
                return Err(Errno::EINVAL);
            }
            // A remote link must never point at this machine's files: it is made relative to
            // the mount, and refused if it leads out of the mounted folder.
            let target = resolve(&path, Path::new(OsStr::from_bytes(&entry.link)));
            local_link(self.nodes.lock().unwrap().root(), &path, &target)
        })();
        match result {
            Ok(path) => reply.data(path.as_os_str().as_bytes()),
            Err(error) => reply.error(error),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        // O_ACCMODE is 3 and O_RDONLY 0 on Linux.
        if flags.0 & 0o3 != 0 {
            reply.error(Errno::EROFS);
            return;
        }
        match self.path(ino) {
            Ok(path) => {
                let handle = self.handle();
                let open = Open {
                    path: path.into_os_string().into_vec(),
                    start: 0,
                    data: Vec::new(),
                    window: WINDOW_MIN / 2,
                    eof: false,
                };
                self.files
                    .lock()
                    .unwrap()
                    .insert(handle, Arc::new(Mutex::new(open)));
                // The kernel may cache pages: the mount is read-only from here.
                reply.opened(handle, FopenFlags::FOPEN_KEEP_CACHE);
            }
            Err(error) => reply.error(error),
        }
    }

    fn read(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let open = self.files.lock().unwrap().get(&fh).cloned();
        let Some(open) = open else {
            reply.error(Errno::EBADF);
            return;
        };
        let mut open = open.lock().unwrap();
        match self.read_at(&mut open, offset, u64::from(size)) {
            Ok(data) => reply.data(&data),
            Err(error) => reply.error(error),
        }
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        self.files.lock().unwrap().remove(&fh);
        reply.ok();
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        match self.path(ino).and_then(|path| self.list(&path)) {
            Ok(entries) => {
                let mut list = vec![
                    (".".into(), ino, FileType::Directory),
                    ("..".into(), UNKNOWN_INODE, FileType::Directory),
                ];
                list.extend(entries.iter().filter_map(|entry| {
                    let name = OsString::from_vec(entry.name.clone());
                    filename(&name).then(|| (name, UNKNOWN_INODE, file_type(entry)))
                }));
                let handle = self.handle();
                self.dirs.lock().unwrap().insert(handle, list);
                reply.opened(handle, FopenFlags::empty());
            }
            Err(error) => reply.error(error),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let dirs = self.dirs.lock().unwrap();
        let Some(entries) = dirs.get(&fh) else {
            reply.error(Errno::EBADF);
            return;
        };
        for (offset, (name, ino, kind)) in entries.iter().enumerate().skip(offset as usize) {
            if reply.add(*ino, offset as u64 + 1, *kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        self.dirs.lock().unwrap().remove(&fh);
        reply.ok();
    }

    fn statfs(&self, _req: &Request, ino: INodeNo, reply: ReplyStatfs) {
        let result = self.path(ino).and_then(|path| {
            self.client
                .statfs(path.as_os_str().as_bytes())
                .map_err(errno)
        });
        match result {
            Ok(space) => reply.statfs(
                space.blocks,
                space.free,
                space.available,
                space.files,
                space.files_free,
                space.block_size.min(u64::from(u32::MAX)) as u32,
                space.name_max.min(255) as u32,
                space.block_size.min(u64::from(u32::MAX)) as u32,
            ),
            Err(error) => reply.error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_resolve_lexically_and_stay_on_the_remote_side() {
        let link = Path::new("/home/me/docs/link");
        assert_eq!(
            resolve(link, Path::new("../pics")),
            Path::new("/home/me/pics")
        );
        assert_eq!(
            resolve(link, Path::new("/etc/passwd")),
            Path::new("/etc/passwd")
        );
        assert_eq!(resolve(link, Path::new("../../../../..")), Path::new("/"));
        let root = Path::new("/home/me");
        assert_eq!(
            local_link(root, link, &resolve(link, Path::new("../pics/a.jpg"))).unwrap(),
            Path::new("../pics/a.jpg")
        );
        assert!(local_link(root, link, &resolve(link, Path::new("/etc/passwd"))).is_err());
        assert!(local_link(root, link, &resolve(link, Path::new("../../other"))).is_err());
    }

    #[test]
    fn a_listing_answers_for_its_children_for_a_moment() {
        let mut cache = Cache::default();
        let entry = |name: &[u8]| Entry {
            name: name.to_vec(),
            kind: Kind::File,
            mode: 0o100644,
            size: 1,
            blocks: 8,
            mtime: 0,
            mtime_nsec: 0,
            ctime: 0,
            ino: 1,
            nlink: 1,
            uid: 501,
            gid: 20,
            link: Vec::new(),
        };
        let now = Instant::now();
        cache.put("/d/a".into(), entry(b"a"), now);
        cache.listed.insert("/d".into(), now);
        assert!(cache.get(Path::new("/d/a")).is_some());
        assert!(cache.known_missing(Path::new("/d/.directory")));
        assert!(!cache.known_missing(Path::new("/d/a")));
        assert!(
            !cache.known_missing(Path::new("/e/b")),
            "/e was never listed"
        );
        let old = now - FRESH - Duration::from_millis(1);
        cache.put("/d/b".into(), entry(b"b"), old);
        cache.listed.insert("/d".into(), old);
        assert!(cache.get(Path::new("/d/b")).is_none(), "stale");
        assert!(
            !cache.known_missing(Path::new("/d/c")),
            "stale listing proves nothing"
        );
    }

    #[test]
    fn the_remote_users_files_read_as_this_users() {
        let owner = Owner {
            remote: Some((501, 20)),
            local: (1000, 1000),
        };
        assert_eq!(owner.map(501, 20), (1000, 1000));
        assert_eq!(owner.map(0, 0), (0, 0));
        assert_eq!(Owner::default().map(501, 20), (501, 20));
    }

    #[test]
    fn addresses_name_hosts_and_destinations() {
        let server = |a: &str| Server::parse(a).unwrap();
        assert_eq!(remote_root(&server("xs://mac")), None);
        assert_eq!(
            remote_root(&server("xs://mac/Volumes/Big%20Disk")).as_deref(),
            Some(&b"/Volumes/Big Disk"[..])
        );
        let label = |a: &str| target(&server(a)).unwrap().label().to_owned();
        assert_eq!(label("xs://me@mac.local/x"), "me@mac.local");
        assert_eq!(label("xs://me@mac.local:2222/x"), "ssh://me@mac.local:2222");
        assert_eq!(label("xs://mac.local:2222"), "ssh://mac.local:2222");
    }
}
