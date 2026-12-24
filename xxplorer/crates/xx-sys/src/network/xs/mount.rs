//! Browse another machine through an xs browse session (`xs --browse`, started over ssh like
//! an xs transfer), mounted through FUSE so the rest of xxplorer sees an ordinary folder:
//! listing, previews, thumbnails, copies and changes work unchanged. The mount is read-only
//! where the server's xs is too old to take changes, or was started without leave to.
//!
//! Round trips are what make a remote folder slow, so:
//! - listing a folder keeps every child's attributes for [`FRESH`], and the kernel's lookups and
//!   `stat`s of those children (one per file when a view fills) are answered from them, as is
//!   "no such file" for a name the listing didn't have;
//! - an open file is read ahead, the window doubling on sequential reads from 256 KiB to
//!   4 MiB, so reading a file costs a few round trips instead of one per 128 KiB.
//!
//! A change made here drops what is kept about the items it touched. Each one is the serving
//! machine's own call (a rename that must not replace anything is its atomic one), so the job
//! engine's staging and recovery hold as they do on a local disk.
//!
//! Addresses are `xs://HOST[/PATH]`: HOST is a name from `~/.config/xcalibur/hosts.toml` or an
//! ssh destination (`xs://user@host:port/...` too), and without a path the mount shows the
//! remote home folder.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, ensure};
use fuser::{
    Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, INodeNo, LockOwner, OpenFlags,
    RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use percent_encoding::percent_decode_str;
use xs_browse::{Attributes, Client, Entry, Kind, OpenHow, Refused, Replace, Stamp, Target};

use super::super::sftp::filesystem::{self, Nodes, TTL, UNKNOWN_INODE, filename, local_link};
use super::super::{Protocol, Server};
use super::{Registered, Remote, Transfers, register};
pub use filesystem::Mount;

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
    let read_only = !client.writes();
    let fs = XsFs::new(client, root.clone(), home);
    let mount = filesystem::spawn(fs, directory, label, "xs", read_only)?;
    let at = mount.path().to_path_buf();
    register(Remote {
        mount: at.clone(),
        root,
        label: label.to_owned(),
        transfers,
        read_only,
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

    /// The other way: an owner to set, given as this machine's id.
    fn unmap(&self, uid: Option<u32>, gid: Option<u32>) -> (Option<u32>, Option<u32>) {
        let Some((ruid, rgid)) = self.remote else {
            return (uid, gid);
        };
        (
            uid.map(|uid| if uid == self.local.0 { ruid } else { uid }),
            gid.map(|gid| if gid == self.local.1 { rgid } else { gid }),
        )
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
    /// Counts the changes made here. What was asked before one and answered after it may be
    /// out of date, and isn't kept.
    changes: u64,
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

    /// The item at `path` was changed, made or put there.
    fn changed(&mut self, path: &Path) {
        self.changes += 1;
        self.entries.remove(path);
        if let Some(parent) = path.parent() {
            self.entries.remove(parent);
            self.listed.remove(parent);
        }
    }

    /// The file at `path` is gone. The listing still answers for its neighbours, and says so.
    fn removed(&mut self, path: &Path) {
        self.changes += 1;
        self.entries.remove(path);
        if let Some(parent) = path.parent() {
            self.entries.remove(parent);
        }
    }

    /// A folder at `path` went, or another came: so did everything in it.
    fn moved(&mut self, path: &Path) {
        self.changed(path);
        self.entries.retain(|p, _| !p.starts_with(path));
        self.listed.retain(|p, _| !p.starts_with(path));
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
    /// [`XsFs::writes`] when `data` was read.
    writes: u64,
}

type DirEntries = Vec<(OsString, INodeNo, FileType)>;

pub(crate) struct XsFs {
    client: Client,
    nodes: Mutex<Nodes>,
    cache: Mutex<Cache>,
    files: Mutex<HashMap<FileHandle, Arc<Mutex<Open>>>>,
    /// Files open for changes: their handles on the server.
    writing: Mutex<HashMap<FileHandle, u64>>,
    /// Counts what was written to any file here, which makes what was read ahead out of date.
    writes: AtomicU64,
    dirs: Mutex<HashMap<FileHandle, DirEntries>>,
    next: Mutex<u64>,
    owner: Owner,
}

fn errno(error: std::io::Error) -> Errno {
    if let Some(failure) = Refused::failure(&error) {
        return Errno::from_i32(failure.errno());
    }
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
            writing: Mutex::default(),
            writes: AtomicU64::new(0),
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
        let changes = {
            let cache = self.cache.lock().unwrap();
            if let Some(entry) = cache.get(path) {
                return Ok(entry);
            }
            if cache.known_missing(path) {
                return Err(Errno::ENOENT);
            }
            cache.changes
        };
        let asked = Instant::now();
        let entry = self
            .client
            .stat(path.as_os_str().as_bytes(), false)
            .map_err(errno)?;
        let mut cache = self.cache.lock().unwrap();
        if cache.changes == changes {
            cache.put(path.to_path_buf(), entry.clone(), asked);
        }
        Ok(entry)
    }

    /// List a folder, keeping its children's attributes.
    fn list(&self, dir: &Path) -> Result<Vec<Entry>, Errno> {
        let asked = Instant::now();
        let changes = self.cache.lock().unwrap().changes;
        let entries = self
            .client
            .list(dir.as_os_str().as_bytes())
            .map_err(errno)?;
        let mut cache = self.cache.lock().unwrap();
        if cache.changes != changes {
            return Ok(entries);
        }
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
        let writes = self.writes.load(Ordering::Acquire);
        let covered = open.writes == writes
            && offset >= open.start
            && (offset + size <= end || (open.eof && offset <= end));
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
            open.writes = writes;
            open.eof = (open.data.len() as u64) < want;
        }
        let from = (offset - open.start) as usize;
        let to = (from + size as usize).min(open.data.len());
        Ok(open.data.get(from..to).unwrap_or_default().to_vec())
    }

    fn child(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        if !filename(name) {
            return Err(Errno::EINVAL);
        }
        Ok(self.path(parent)?.join(name))
    }

    /// The entry of an item just made at `path`.
    fn made(&self, path: PathBuf) -> Result<FileAttr, Errno> {
        self.cache.lock().unwrap().changed(&path);
        let entry = self.entry(&path)?;
        let ino = self.nodes.lock().unwrap().insert(path);
        Ok(self.attr(ino, &entry))
    }

    /// An open file, and its handle on the server if it is open for changes.
    fn opened(&self, path: PathBuf, server: Option<u64>) -> FileHandle {
        let handle = self.handle();
        let open = Open {
            path: path.into_os_string().into_vec(),
            start: 0,
            data: Vec::new(),
            window: WINDOW_MIN / 2,
            eof: false,
            writes: 0,
        };
        (self.files.lock().unwrap()).insert(handle, Arc::new(Mutex::new(open)));
        if let Some(server) = server {
            self.writing.lock().unwrap().insert(handle, server);
        }
        handle
    }

    fn server_handle(&self, handle: FileHandle) -> Option<u64> {
        self.writing.lock().unwrap().get(&handle).copied()
    }

    /// The bytes of the file at `path` changed.
    fn wrote(&self, path: Option<&Path>) {
        self.writes.fetch_add(1, Ordering::Release);
        let mut cache = self.cache.lock().unwrap();
        cache.changes += 1;
        if let Some(path) = path {
            cache.entries.remove(path);
        }
    }

    fn rename_item(&self, from: &Path, to: &Path, flags: RenameFlags) -> Result<(), Errno> {
        let replace = if flags.is_empty() {
            Replace::Yes
        } else if flags == RenameFlags::RENAME_NOREPLACE {
            Replace::No
        } else {
            // Exchanging would need two inodes to change places; the job engine does without.
            return Err(Errno::EINVAL);
        };
        self.client
            .rename(
                from.as_os_str().as_bytes(),
                to.as_os_str().as_bytes(),
                replace,
            )
            .map_err(errno)?;
        self.nodes.lock().unwrap().rename(from, to);
        let mut cache = self.cache.lock().unwrap();
        cache.moved(from);
        cache.moved(to);
        Ok(())
    }
}

fn open_how(flags: i32) -> OpenHow {
    let access = flags & 0o3;
    OpenHow {
        read: access != 1,
        write: access != 0,
        create: false,
        exclusive: flags & 0o200 != 0,
        truncate: flags & 0o1000 != 0,
    }
}

fn stamp(time: TimeOrNow) -> Stamp {
    match time {
        TimeOrNow::Now => Stamp::Now,
        TimeOrNow::SpecificTime(at) => match at.duration_since(UNIX_EPOCH) {
            Ok(since) => Stamp::At(since.as_secs() as i64, since.subsec_nanos()),
            Err(before) => {
                let before = before.duration();
                match before.subsec_nanos() {
                    0 => Stamp::At(-(before.as_secs() as i64), 0),
                    nanos => Stamp::At(-(before.as_secs() as i64) - 1, 1_000_000_000 - nanos),
                }
            }
        },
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
        let result = self.path(ino).and_then(|path| {
            if flags.0 & 0o3 == 0 {
                return Ok((self.opened(path, None), !self.client.writes()));
            }
            let how = open_how(flags.0);
            let server = (self.client)
                .open(path.as_os_str().as_bytes(), how, 0)
                .map_err(errno)?;
            if how.truncate {
                self.wrote(Some(&path));
            }
            Ok((self.opened(path, Some(server)), false))
        });
        match result {
            // On a read-only mount the kernel may keep a file's pages from one open to the next.
            Ok((handle, true)) => reply.opened(handle, FopenFlags::FOPEN_KEEP_CACHE),
            Ok((handle, false)) => reply.opened(handle, FopenFlags::empty()),
            Err(error) => reply.error(error),
        }
    }

    fn create(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        flags: i32,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        reply: ReplyCreate,
    ) {
        let result = (|| {
            let path = self.child(parent, name)?;
            let how = OpenHow {
                create: true,
                ..open_how(flags)
            };
            let server = (self.client)
                .open(path.as_os_str().as_bytes(), how, mode & !umask & 0o7777)
                .map_err(errno)?;
            self.wrote(None);
            match self.made(path.clone()) {
                Ok(attr) => Ok((attr, self.opened(path, Some(server)))),
                Err(error) => {
                    let _ = self.client.close(server);
                    Err(error)
                }
            }
        })();
        match result {
            Ok((attr, handle)) => reply.created(
                &TTL,
                &attr,
                fuser::Generation(0),
                handle,
                FopenFlags::empty(),
            ),
            Err(error) => reply.error(error),
        }
    }

    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let result = (self.server_handle(fh).ok_or(Errno::EBADF))
            .and_then(|server| self.client.write(server, offset, data).map_err(errno));
        // Also after a failure, which may have written some of it.
        self.wrote(self.path(ino).ok().as_deref());
        match result {
            Ok(()) => reply.written(data.len() as u32),
            Err(error) => reply.error(error),
        }
    }

    /// The server copies what stays on it: a duplicate never comes here and goes back.
    fn copy_file_range(
        &self,
        _req: &Request,
        ino_in: INodeNo,
        _fh_in: FileHandle,
        offset_in: u64,
        ino_out: INodeNo,
        fh_out: FileHandle,
        offset_out: u64,
        len: u64,
        _flags: fuser::CopyFileRangeFlags,
        reply: ReplyWrite,
    ) {
        let result = self.path(ino_in).and_then(|from| {
            let server = self.server_handle(fh_out).ok_or(Errno::EBADF)?;
            // The reply holds 32 bits; the caller asks for the rest.
            let len = len.min(1 << 30);
            (self.client)
                .copy_range(
                    from.as_os_str().as_bytes(),
                    offset_in,
                    server,
                    offset_out,
                    len,
                )
                .map_err(errno)
        });
        self.wrote(self.path(ino_out).ok().as_deref());
        match result {
            Ok(count) => reply.written(count as u32),
            Err(error) => reply.error(error),
        }
    }

    /// Every write was answered by the server already: closing has nothing left to report.
    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        // Nothing was written through a file opened for reading.
        match self
            .server_handle(fh)
            .map(|server| self.client.sync(server))
        {
            None | Some(Ok(())) => reply.ok(),
            Some(Err(error)) => reply.error(errno(error)),
        }
    }

    fn fsyncdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let result = self
            .path(ino)
            .and_then(|path| (self.client.sync_dir(path.as_os_str().as_bytes())).map_err(errno));
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn setattr(
        &self,
        _req: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        atime: Option<TimeOrNow>,
        mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let result = (|| {
            let path = self.path(ino)?;
            let (uid, gid) = self.owner.unmap(uid, gid);
            let to = Attributes {
                size,
                mode: mode.map(|mode| mode & 0o7777),
                uid,
                gid,
                atime: atime.map(stamp),
                mtime: mtime.map(stamp),
            };
            let server = fh.and_then(|fh| self.server_handle(fh));
            let done = (self.client).set_attributes(path.as_os_str().as_bytes(), server, &to);
            if size.is_some() {
                self.wrote(Some(&path));
            }
            let mut cache = self.cache.lock().unwrap();
            cache.changes += 1;
            cache.entries.remove(&path);
            drop(cache);
            done.map_err(errno)?;
            Ok(self.attr(ino, &self.entry(&path)?))
        })();
        match result {
            Ok(attr) => reply.attr(&TTL, &attr),
            Err(error) => reply.error(error),
        }
    }

    fn mkdir(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        umask: u32,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let result = self.child(parent, name).and_then(|path| {
            (self.client)
                .make_dir(path.as_os_str().as_bytes(), mode & !umask & 0o7777)
                .map_err(errno)?;
            self.made(path)
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let result = self.child(parent, name).and_then(|path| {
            (self.client.remove_file(path.as_os_str().as_bytes())).map_err(errno)?;
            self.nodes.lock().unwrap().remove(&path);
            self.cache.lock().unwrap().removed(&path);
            Ok(())
        });
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let result = self.child(parent, name).and_then(|path| {
            (self.client.remove_dir(path.as_os_str().as_bytes())).map_err(errno)?;
            self.nodes.lock().unwrap().remove(&path);
            let mut cache = self.cache.lock().unwrap();
            cache.removed(&path);
            cache.listed.remove(&path);
            Ok(())
        });
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        let result = self
            .child(parent, name)
            .and_then(|from| self.rename_item(&from, &self.child(newparent, newname)?, flags));
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn symlink(
        &self,
        _req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        _owner: fuser::Owner,
        reply: ReplyEntry,
    ) {
        let result = self.child(parent, link_name).and_then(|path| {
            (self.client)
                .symlink(path.as_os_str().as_bytes(), target.as_os_str().as_bytes())
                .map_err(errno)?;
            self.made(path)
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn link(
        &self,
        _req: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        let result = self.path(ino).and_then(|from| {
            let to = self.child(newparent, newname)?;
            (self.client)
                .hard_link(from.as_os_str().as_bytes(), to.as_os_str().as_bytes())
                .map_err(errno)?;
            // Its count of names changed too.
            self.cache.lock().unwrap().changed(&from);
            self.made(to)
        });
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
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
        let server = self.writing.lock().unwrap().remove(&fh);
        if let Some(server) = server {
            let _ = self.client.close(server);
        }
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

        // A change made here.
        cache.put("/d/a".into(), entry(b"a"), now);
        cache.put("/d/sub/x".into(), entry(b"x"), now);
        cache.listed.insert("/d".into(), now);
        cache.removed(Path::new("/d/a"));
        assert!(cache.known_missing(Path::new("/d/a")));
        cache.changed(Path::new("/d/a"));
        assert!(!cache.known_missing(Path::new("/d/a")), "made again");
        assert!(cache.get(Path::new("/d/sub/x")).is_some());
        cache.moved(Path::new("/d/sub"));
        assert!(cache.get(Path::new("/d/sub/x")).is_none());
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
        assert_eq!(owner.unmap(Some(1000), None), (Some(501), None));
        assert_eq!(owner.unmap(Some(0), Some(1000)), (Some(0), Some(20)));
    }

    #[test]
    fn times_before_1970_are_set_as_they_are() {
        let at = |time| stamp(TimeOrNow::SpecificTime(time));
        assert_eq!(at(time(12, 34)), Stamp::At(12, 34));
        assert_eq!(at(time(-5, 0)), Stamp::At(-5, 0));
        assert_eq!(at(time(-5, 7)), Stamp::At(-5, 7));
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
