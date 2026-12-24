//! Expose the authenticated SFTP directory to the existing local file browser, read and write.
//!
//! Writes are shaped for the job engine (plan §6.5): inode numbers stay stable for the whole
//! session and follow renames, `RENAME_NOREPLACE` maps to SFTP's rename (which refuses to
//! overwrite), plain renames use `posix-rename@openssh.com`, exchange is refused, and
//! attribute changes never follow a remote symlink (SFTP `setstat` would).

use std::collections::{HashMap, hash_map::Entry};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use fuser::{
    BackgroundSession, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, INodeNo,
    LockOwner, MountOption, OpenFlags, RenameFlags, ReplyAttr, ReplyCreate, ReplyData,
    ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, Request, TimeOrNow,
    WriteFlags,
};
use russh::client;
use russh_sftp::client::{SftpSession, error::Error, fs::File};
use russh_sftp::protocol::{FileAttributes, OpenFlags as SftpOpen, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use super::VerifyHost;

pub(crate) const TTL: Duration = Duration::from_secs(1);
pub(crate) const UNKNOWN_INODE: INodeNo = INodeNo(u32::MAX as u64);

pub struct Mount {
    session: BackgroundSession,
    directory: tempfile::TempDir,
    /// Kept as long as the mount: dropped after it is gone.
    _held: Option<Box<dyn std::any::Any + Send>>,
}

impl Mount {
    /// Keeps `value` until the mount goes.
    pub(crate) fn hold(mut self, value: Box<dyn std::any::Any + Send>) -> Self {
        self._held = Some(value);
        self
    }

    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn disconnect(self) -> io::Result<()> {
        self.session.umount_and_join()
    }
}

pub(super) use super::SymlinkOrder;

pub(super) fn mount(
    runtime: tokio::runtime::Runtime,
    ssh: client::Handle<VerifyHost>,
    sftp: SftpSession,
    root: PathBuf,
    symlinks: SymlinkOrder,
    label: &str,
    mount_root: &Path,
) -> anyhow::Result<Mount> {
    std::fs::create_dir_all(mount_root)?;
    let directory = tempfile::Builder::new()
        .prefix("host-")
        .tempdir_in(mount_root)?;
    let fs = RemoteFs {
        nodes: Mutex::new(Nodes::new(root)),
        handles: Mutex::new(Handles::default()),
        sftp,
        _ssh: ssh,
        runtime,
        symlinks,
    };
    spawn(fs, directory, label, "SFTP", false)
}

/// Mount `fs` on `directory` (a fresh folder that goes away with the mount). `what` names the
/// protocol in an error; a `read_only` mount refuses every change in the kernel (EROFS).
pub(crate) fn spawn(
    fs: impl Filesystem + 'static,
    directory: tempfile::TempDir,
    label: &str,
    what: &str,
    read_only: bool,
) -> anyhow::Result<Mount> {
    let mut config = fuser::Config::default();
    config.n_threads = Some(4);
    config.mount_options = vec![
        MountOption::FSName(label.replace([',', '\\'], "_")),
        MountOption::Subtype(format!("xxplorer-{}", what.to_ascii_lowercase())),
        MountOption::NoDev,
        MountOption::NoSuid,
        MountOption::NoExec,
    ];
    if read_only {
        config.mount_options.push(MountOption::RO);
    }
    let session = fuser::spawn_mount(fs, directory.path(), &config).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not mount {what} via FUSE: {error}"),
        )
    })?;
    Ok(Mount {
        session,
        directory,
        _held: None,
    })
}

/// Inode numbers for remote paths, stable for the whole session.
pub(crate) struct Nodes {
    root: PathBuf,
    next: u64,
    paths: HashMap<PathBuf, INodeNo>,
    inodes: HashMap<INodeNo, (PathBuf, u64)>,
}

impl Nodes {
    pub(crate) fn new(root: PathBuf) -> Self {
        Nodes {
            next: INodeNo::ROOT.0 + 1,
            root,
            paths: HashMap::new(),
            inodes: HashMap::new(),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn insert(&mut self, path: PathBuf) -> INodeNo {
        match self.paths.entry(path) {
            Entry::Occupied(entry) => {
                let ino = *entry.get();
                self.inodes.get_mut(&ino).unwrap().1 += 1;
                ino
            }
            Entry::Vacant(entry) => {
                let ino = INodeNo(self.next);
                self.next += 1;
                self.inodes.insert(ino, (entry.key().clone(), 1));
                entry.insert(ino);
                ino
            }
        }
    }

    pub(crate) fn path(&self, inode: INodeNo) -> Result<PathBuf, Errno> {
        if inode == INodeNo::ROOT {
            return Ok(self.root.clone());
        }
        self.inodes
            .get(&inode)
            .map(|(path, _)| path.clone())
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or(Errno::ESTALE)
    }

    /// The kernel forgot the inode. The path keeps its number for the rest of the session:
    /// the job engine identifies entries by inode, and a fresh number for the same file
    /// would look like a concurrent replacement.
    pub(crate) fn forget(&mut self, inode: INodeNo, nlookup: u64) {
        if let Some((_, count)) = self.inodes.get_mut(&inode) {
            *count = count.saturating_sub(nlookup);
        }
    }

    /// A rename keeps the inode (and those of everything below a renamed folder).
    pub(crate) fn rename(&mut self, from: &Path, to: &Path) {
        self.remove(to);
        let moved: Vec<(PathBuf, INodeNo)> = self
            .paths
            .iter()
            .filter(|(p, _)| p.starts_with(from))
            .map(|(p, i)| (p.clone(), *i))
            .collect();
        for (old, ino) in moved {
            // `join("")` would add a trailing slash, which SFTP reads as "a directory".
            let rest = old.strip_prefix(from).unwrap();
            let new = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            self.paths.remove(&old);
            self.paths.insert(new.clone(), ino);
            if let Some(entry) = self.inodes.get_mut(&ino) {
                entry.0 = new;
            }
        }
    }

    /// The entry is gone: its number goes stale (and the path can get a new one later).
    pub(crate) fn remove(&mut self, path: &Path) {
        let gone: Vec<(PathBuf, INodeNo)> = self
            .paths
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, i)| (p.clone(), *i))
            .collect();
        for (p, ino) in gone {
            self.paths.remove(&p);
            if let Some(entry) = self.inodes.get_mut(&ino) {
                entry.0 = PathBuf::new();
            }
        }
    }
}

type OpenFile = Arc<tokio::sync::Mutex<File>>;
type DirEntries = Vec<(OsString, INodeNo, FileType)>;

#[derive(Default)]
struct Handles {
    next: u64,
    files: HashMap<FileHandle, OpenFile>,
    dirs: HashMap<FileHandle, DirEntries>,
}

impl Handles {
    fn next(&mut self) -> FileHandle {
        self.next += 1;
        FileHandle(self.next)
    }
}

struct RemoteFs {
    nodes: Mutex<Nodes>,
    handles: Mutex<Handles>,
    sftp: SftpSession,
    _ssh: client::Handle<VerifyHost>,
    runtime: tokio::runtime::Runtime,
    symlinks: SymlinkOrder,
}

fn bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_bytes().to_vec()
}

pub(crate) fn filename(name: &OsStr) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == name)
        && components.next().is_none()
        && !name.as_bytes().contains(&0)
}

fn errno(error: Error) -> Errno {
    match error {
        Error::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => Errno::ENOENT,
            StatusCode::PermissionDenied => Errno::EACCES,
            StatusCode::Eof => Errno::EIO,
            StatusCode::NoConnection | StatusCode::ConnectionLost => Errno::ENOTCONN,
            StatusCode::OpUnsupported => Errno::EOPNOTSUPP,
            _ => Errno::EIO,
        },
        Error::Timeout => Errno::ETIMEDOUT,
        _ => Errno::EIO,
    }
}

fn kind(meta: &FileAttributes) -> FileType {
    if meta.is_dir() {
        FileType::Directory
    } else if meta.is_symlink() {
        FileType::Symlink
    } else {
        FileType::RegularFile
    }
}

fn attrs(ino: INodeNo, meta: FileAttributes) -> FileAttr {
    let size = meta.size.unwrap_or_default();
    let time =
        |secs: Option<u32>| UNIX_EPOCH + Duration::from_secs(secs.unwrap_or_default().into());
    FileAttr {
        ino,
        size,
        blocks: size.div_ceil(512),
        atime: time(meta.atime),
        mtime: time(meta.mtime),
        ctime: time(meta.mtime),
        crtime: UNIX_EPOCH,
        kind: kind(&meta),
        perm: (meta.permissions.unwrap_or_default() & 0o777) as u16,
        nlink: 1,
        uid: meta.uid.unwrap_or_default(),
        gid: meta.gid.unwrap_or_default(),
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

pub(crate) fn local_link(root: &Path, link: &Path, remote_target: &Path) -> Result<PathBuf, Errno> {
    let parent = link.parent().ok_or(Errno::EACCES)?;
    let depth = parent
        .strip_prefix(root)
        .map_err(|_| Errno::EACCES)?
        .components()
        .count();
    let target = remote_target
        .strip_prefix(root)
        .map_err(|_| Errno::EACCES)?;
    if target
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(Errno::EACCES);
    }
    let mut relative = PathBuf::new();
    for _ in 0..depth {
        relative.push("..");
    }
    relative.push(target);
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    Ok(relative)
}

fn io_errno(error: io::Error) -> Errno {
    match error.kind() {
        io::ErrorKind::TimedOut => Errno::ETIMEDOUT,
        io::ErrorKind::PermissionDenied => Errno::EACCES,
        io::ErrorKind::NotFound => Errno::ENOENT,
        _ => Errno::EIO,
    }
}

fn seconds(t: TimeOrNow) -> u32 {
    let t = match t {
        TimeOrNow::SpecificTime(t) => t,
        TimeOrNow::Now => std::time::SystemTime::now(),
    };
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as u32)
}

/// SFTP open flags for a POSIX open/create.
fn sftp_open_flags(flags: i32) -> SftpOpen {
    let mut out = match flags & libc_accmode() {
        0 => SftpOpen::READ,
        1 => SftpOpen::WRITE,
        _ => SftpOpen::READ | SftpOpen::WRITE,
    };
    if flags & 0o2000 != 0 {
        out |= SftpOpen::APPEND;
    }
    if flags & 0o1000 != 0 {
        out |= SftpOpen::TRUNCATE;
    }
    out
}

const fn libc_accmode() -> i32 {
    0o3
}

impl RemoteFs {
    fn path(&self, ino: INodeNo) -> Result<PathBuf, Errno> {
        self.nodes.lock().unwrap().path(ino)
    }

    fn child(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        if !filename(name) {
            return Err(Errno::EINVAL);
        }
        Ok(self.path(parent)?.join(name))
    }

    /// Look up a path just created or renamed and return its entry.
    fn entry(&self, path: PathBuf) -> Result<FileAttr, Errno> {
        let meta = self.metadata(&path)?;
        let ino = self.nodes.lock().unwrap().insert(path);
        Ok(attrs(ino, meta))
    }

    fn exists(&self, path: &Path) -> Result<bool, Errno> {
        match self.metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e == Errno::ENOENT => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn add_file(&self, file: File) -> FileHandle {
        let mut handles = self.handles.lock().unwrap();
        let handle = handles.next();
        handles
            .files
            .insert(handle, Arc::new(tokio::sync::Mutex::new(file)));
        handle
    }

    fn metadata(&self, path: &Path) -> Result<FileAttributes, Errno> {
        self.runtime
            .block_on(self.sftp.symlink_metadata(bytes(path)))
            .map_err(errno)
    }

    fn file(&self, handle: FileHandle) -> Result<OpenFile, Errno> {
        self.handles
            .lock()
            .unwrap()
            .files
            .get(&handle)
            .cloned()
            .ok_or(Errno::EBADF)
    }
}

impl Filesystem for RemoteFs {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let result = (|| {
            if !filename(name) {
                return Err(Errno::ENOENT);
            }
            let path = self.path(parent)?.join(name);
            let meta = self.metadata(&path)?;
            let ino = self.nodes.lock().unwrap().insert(path);
            Ok(attrs(ino, meta))
        })();
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn forget(&self, _req: &Request, ino: INodeNo, nlookup: u64) {
        self.nodes.lock().unwrap().forget(ino, nlookup);
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr) {
        let result = match fh {
            Some(handle) if let Ok(file) = self.file(handle) => self
                .runtime
                .block_on(async { file.lock().await.metadata().await.map_err(errno) }),
            _ => self.path(ino).and_then(|path| self.metadata(&path)),
        };
        match result {
            Ok(meta) => reply.attr(&TTL, &attrs(ino, meta)),
            Err(error) => reply.error(error),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let result = (|| {
            let path = self.path(ino)?;
            let target = self
                .runtime
                .block_on(self.sftp.canonicalize(bytes(&path)))
                .map_err(errno)?;
            let target = PathBuf::from(OsStr::from_bytes(target.as_bytes()));
            local_link(&self.nodes.lock().unwrap().root, &path, &target)
        })();
        match result {
            Ok(path) => reply.data(path.as_os_str().as_bytes()),
            Err(error) => reply.error(error),
        }
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        let result = self.path(ino).and_then(|path| {
            self.runtime
                .block_on(
                    self.sftp
                        .open_with_flags(bytes(&path), sftp_open_flags(flags.0)),
                )
                .map_err(errno)
        });
        match result {
            Ok(file) => reply.opened(self.add_file(file), FopenFlags::empty()),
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
            let mut open = sftp_open_flags(flags) | SftpOpen::CREATE;
            if flags & 0o200 != 0 {
                open |= SftpOpen::EXCLUDE;
            }
            let attributes = FileAttributes {
                permissions: Some(mode & !umask & 0o7777),
                ..FileAttributes::empty()
            };
            let file = self
                .runtime
                .block_on(
                    self.sftp
                        .open_with_flags_and_attributes(bytes(&path), open, attributes),
                )
                .map_err(errno)?;
            let handle = self.add_file(file);
            Ok((self.entry(path)?, handle))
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
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let result = self.file(fh).and_then(|file| {
            self.runtime
                .block_on(async {
                    let mut file = file.lock().await;
                    file.seek(io::SeekFrom::Start(offset)).await?;
                    file.write_all(data).await?;
                    // Surface the server's answer for this write here, not at close.
                    file.flush().await?;
                    Ok::<_, io::Error>(())
                })
                .map_err(io_errno)
        });
        match result {
            Ok(()) => reply.written(data.len() as u32),
            Err(error) => reply.error(error),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        let result = self.file(fh).and_then(|file| {
            self.runtime
                .block_on(async { file.lock().await.flush().await })
                .map_err(io_errno)
        });
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    /// `fsync@openssh.com`. Servers without it can't promise durability; the kernel then
    /// stops asking (ENOSYS) and the data is as safe as the server's own write-back.
    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let result = self.file(fh).and_then(|file| {
            self.runtime.block_on(async {
                let file = file.lock().await;
                match file.sync_all().await {
                    Ok(()) => Ok(()),
                    Err(Error::Status(s)) if s.status_code == StatusCode::OpUnsupported => {
                        Err(Errno::ENOSYS)
                    }
                    Err(e) => Err(errno(e)),
                }
            })
        });
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn fsyncdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        // SFTP has no directory sync; the server applies namespace changes as they arrive.
        reply.ok();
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
        _ctime: Option<std::time::SystemTime>,
        fh: Option<FileHandle>,
        _crtime: Option<std::time::SystemTime>,
        _chgtime: Option<std::time::SystemTime>,
        _bkuptime: Option<std::time::SystemTime>,
        _flags: Option<fuser::BsdFileFlags>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let result = (|| {
            let path = self.path(ino)?;
            let current = self.metadata(&path)?;
            if current.is_symlink() {
                // SFTP setstat follows links, so a change here could land on a file outside
                // the share. Link modes and times are cosmetic on Linux: leave them.
                if uid.is_some() || gid.is_some() || size.is_some() {
                    return Err(Errno::EPERM);
                }
                return Ok(attrs(ino, current));
            }
            let mut change = FileAttributes::empty();
            change.size = size;
            change.permissions = mode.map(|m| m & 0o7777);
            if uid.is_some() || gid.is_some() {
                change.uid = Some(uid.or(current.uid).unwrap_or_default());
                change.gid = Some(gid.or(current.gid).unwrap_or_default());
            }
            if atime.is_some() || mtime.is_some() {
                change.atime = Some(atime.map_or(current.atime.unwrap_or_default(), seconds));
                change.mtime = Some(mtime.map_or(current.mtime.unwrap_or_default(), seconds));
            }
            let open = fh.and_then(|h| self.file(h).ok());
            self.runtime
                .block_on(async {
                    match open {
                        Some(file) => file.lock().await.set_metadata(change).await,
                        None => self.sftp.set_metadata(bytes(&path), change).await,
                    }
                })
                .map_err(errno)?;
            Ok(attrs(ino, self.metadata(&path)?))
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
        let result = (|| {
            let path = self.child(parent, name)?;
            self.runtime
                .block_on(self.sftp.create_dir(bytes(&path)))
                .map_err(errno)?;
            let change = FileAttributes {
                permissions: Some(mode & !umask & 0o7777),
                ..FileAttributes::empty()
            };
            // Just created by us and not a link: setstat can't be redirected.
            self.runtime
                .block_on(self.sftp.set_metadata(bytes(&path), change))
                .map_err(errno)?;
            self.entry(path)
        })();
        match result {
            Ok(attr) => reply.entry(&TTL, &attr, fuser::Generation(0)),
            Err(error) => reply.error(error),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let result = (|| {
            let path = self.child(parent, name)?;
            self.runtime
                .block_on(self.sftp.remove_file(bytes(&path)))
                .map_err(errno)?;
            self.nodes.lock().unwrap().remove(&path);
            Ok(())
        })();
        match result {
            Ok(()) => reply.ok(),
            Err(error) => reply.error(error),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let result = (|| {
            let path = self.child(parent, name)?;
            self.runtime
                .block_on(self.sftp.remove_dir(bytes(&path)))
                .map_err(|e| match errno(e) {
                    // SFTP reports a non-empty folder as a generic failure.
                    Errno::EIO => Errno::ENOTEMPTY,
                    other => other,
                })?;
            self.nodes.lock().unwrap().remove(&path);
            Ok(())
        })();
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
        let result = (|| {
            let from = self.child(parent, name)?;
            let to = self.child(newparent, newname)?;
            if flags.intersects(RenameFlags::RENAME_EXCHANGE | RenameFlags::RENAME_WHITEOUT) {
                return Err(Errno::EINVAL);
            }
            if flags.contains(RenameFlags::RENAME_NOREPLACE) {
                // SFTP's own rename refuses an existing target; check first for a clear EEXIST.
                if self.exists(&to)? {
                    return Err(Errno::EEXIST);
                }
                self.runtime
                    .block_on(self.sftp.rename(bytes(&from), bytes(&to)))
                    .map_err(|e| match self.exists(&to) {
                        Ok(true) => Errno::EEXIST,
                        _ => errno(e),
                    })?;
            } else {
                let supported = self
                    .runtime
                    .block_on(self.sftp.posix_rename(bytes(&from), bytes(&to)))
                    .map_err(errno)?;
                if !supported {
                    if self.exists(&to)? {
                        // Replacing atomically needs posix-rename@openssh.com.
                        return Err(Errno::EOPNOTSUPP);
                    }
                    self.runtime
                        .block_on(self.sftp.rename(bytes(&from), bytes(&to)))
                        .map_err(errno)?;
                }
            }
            self.nodes.lock().unwrap().rename(&from, &to);
            Ok(())
        })();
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
        let result = (|| {
            let path = self.child(parent, link_name)?;
            if self.symlinks != SymlinkOrder::OpenSsh {
                return Err(Errno::EPERM);
            }
            // russh-sftp sends its arguments in draft order; swap them for OpenSSH.
            self.runtime
                .block_on(self.sftp.symlink(bytes(target), bytes(&path)))
                .map_err(errno)?;
            let made = self.runtime.block_on(self.sftp.read_link(bytes(&path)));
            if !made.is_ok_and(|link| link.as_bytes() == target.as_os_str().as_bytes()) {
                return Err(Errno::EIO);
            }
            self.entry(path)
        })();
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
        let result = (|| {
            let from = self.path(ino)?;
            let to = self.child(newparent, newname)?;
            let supported = self
                .runtime
                .block_on(self.sftp.hardlink(bytes(&from), bytes(&to)))
                .map_err(errno)?;
            if !supported {
                return Err(Errno::EPERM);
            }
            self.entry(to)
        })();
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
        let result = self.file(fh).and_then(|file| {
            self.runtime
                .block_on(async {
                    let mut file = file.lock().await;
                    file.seek(io::SeekFrom::Start(offset)).await?;
                    let mut data = Vec::with_capacity(size as usize);
                    (&mut *file)
                        .take(u64::from(size))
                        .read_to_end(&mut data)
                        .await?;
                    Ok::<_, io::Error>(data)
                })
                .map_err(|error| match error.kind() {
                    io::ErrorKind::TimedOut => Errno::ETIMEDOUT,
                    _ => Errno::EIO,
                })
        });
        match result {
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
        self.handles.lock().unwrap().files.remove(&fh);
        reply.ok();
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let result = self.path(ino).and_then(|path| {
            self.runtime
                .block_on(self.sftp.read_dir(bytes(&path)))
                .map_err(errno)
        });
        match result {
            Ok(entries) => {
                let mut list = vec![
                    (".".into(), ino, FileType::Directory),
                    ("..".into(), UNKNOWN_INODE, FileType::Directory),
                ];
                list.extend(entries.filter_map(|entry| {
                    let name = OsString::from_vec(entry.file_name().as_bytes().to_vec());
                    filename(&name).then(|| (name, UNKNOWN_INODE, kind(&entry.metadata())))
                }));
                let mut handles = self.handles.lock().unwrap();
                let handle = handles.next();
                handles.dirs.insert(handle, list);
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
        let handles = self.handles.lock().unwrap();
        let Some(entries) = handles.dirs.get(&fh) else {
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
        self.handles.lock().unwrap().dirs.remove(&fh);
        reply.ok();
    }

    fn statfs(&self, _req: &Request, ino: INodeNo, reply: ReplyStatfs) {
        let result = self.path(ino).and_then(|path| {
            self.runtime
                .block_on(self.sftp.fs_info(bytes(&path)))
                .map_err(errno)
        });
        match result {
            Ok(Some(stat)) => reply.statfs(
                stat.blocks,
                stat.blocks_free,
                stat.blocks_avail,
                stat.inodes,
                stat.inodes_free,
                stat.block_size as u32,
                stat.name_max as u32,
                stat.fragment_size as u32,
            ),
            Ok(None) => reply.statfs(0, 0, 0, 0, 0, 4096, 255, 4096),
            Err(error) => reply.error(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inodes_survive_forget_and_follow_renames() {
        let mut n = Nodes {
            root: "/r".into(),
            next: 2,
            paths: HashMap::new(),
            inodes: HashMap::new(),
        };
        let dir = n.insert("/r/a".into());
        let file = n.insert("/r/a/f".into());
        n.forget(file, 1);
        assert_eq!(
            n.insert("/r/a/f".into()),
            file,
            "same number after the kernel forgot it"
        );
        n.rename(Path::new("/r/a"), Path::new("/r/b"));
        assert_eq!(
            n.path(dir).unwrap().as_os_str(),
            "/r/b",
            "no trailing slash"
        );
        assert_eq!(n.path(file).unwrap(), Path::new("/r/b/f"));
        assert_eq!(n.insert("/r/b/f".into()), file);
        n.remove(Path::new("/r/b"));
        assert_eq!(n.path(file), Err(Errno::ESTALE));
        assert_ne!(
            n.insert("/r/b/f".into()),
            file,
            "a new file at the path is a new inode"
        );
    }

    #[test]
    fn symlink_order_comes_from_the_server_software() {
        assert_eq!(
            SymlinkOrder::for_server(b"SSH-2.0-OpenSSH_10.2"),
            SymlinkOrder::OpenSsh
        );
        assert_eq!(
            SymlinkOrder::for_server(b"SSH-2.0-dropbear_2025.88"),
            SymlinkOrder::OpenSsh
        );
        assert_eq!(
            SymlinkOrder::for_server(b"SSH-2.0-OpenSSH-like"),
            SymlinkOrder::OpenSsh
        );
        assert_eq!(
            SymlinkOrder::for_server(b"SSH-2.0-mod_sftp"),
            SymlinkOrder::Unknown
        );
        assert_eq!(SymlinkOrder::for_server(b""), SymlinkOrder::Unknown);
    }

    #[test]
    fn open_flags_map_to_sftp() {
        let bits = |f: i32| sftp_open_flags(f).bits();
        assert_eq!(bits(0), SftpOpen::READ.bits());
        assert_eq!(bits(1), SftpOpen::WRITE.bits());
        assert_eq!(
            bits(2 | 0o1000),
            (SftpOpen::READ | SftpOpen::WRITE | SftpOpen::TRUNCATE).bits()
        );
        assert_eq!(
            bits(1 | 0o2000),
            (SftpOpen::WRITE | SftpOpen::APPEND).bits()
        );
    }

    #[test]
    fn a_remote_link_is_relative_to_the_mount_and_cannot_leave_it() {
        let root = Path::new("/root/share");
        let link = root.join("folder/link");
        assert_eq!(
            local_link(root, &link, &root.join("target")).unwrap(),
            Path::new("../target")
        );
        assert!(local_link(root, &link, Path::new("/etc/passwd")).is_err());
        assert!(local_link(root, &link, &root.join("folder/../../elsewhere")).is_err());
    }
}
