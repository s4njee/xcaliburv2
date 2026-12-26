//! Native copy and verification beneath directory handles. No traversal follows a symlink.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
#[cfg(target_os = "linux")]
use std::fs;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsFd;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, ensure};
use rustix::fs::{self as rfs, AtFlags, Mode, OFlags, SeekFrom, Timespec, Timestamps, XattrFlags};
use rustix::io::Errno;
#[cfg(target_os = "linux")]
use rustix::process::{Gid, Uid};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::quirks;
use xx_core::names::{self, Rules};

const CHUNK: usize = 1024 * 1024;

/// What a copy had to leave out because the destination can't store it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Dropped {
    /// The destination keeps no permission bits (chmod: ENOTSUP), e.g. a GVfs SMB share.
    pub modes: bool,
    /// macOS: creation dates.
    pub created: bool,
    /// macOS: access lists.
    pub acl: bool,
    /// macOS: the locked or hidden flag.
    pub flags: bool,
    /// macOS: extended attributes, which hold tags and custom icons.
    pub xattrs: bool,
}

impl Dropped {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn add(&mut self, other: Self) {
        self.modes |= other.modes;
        self.created |= other.created;
        self.acl |= other.acl;
        self.flags |= other.flags;
        self.xattrs |= other.xattrs;
    }
}

/// What a Mac copy's top item gets only once it is published, because it would stop the item
/// being renamed into place: its lock, and an access list that denies deleting it. Kept in
/// the journal so an interrupted job can still finish it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Seal {
    pub flags: u32,
    /// The whole list, in `acl_copy_ext` form.
    pub acl: Option<Vec<u8>>,
}

/// The filesystem doesn't do this at all. macOS has two codes for it and uses both; on Linux
/// they are one.
pub(crate) fn unsupported(err: Errno) -> bool {
    err == Errno::OPNOTSUPP || err == Errno::NOTSUP || err == Errno::NOSYS
}

/// Set permission bits. `Ok(false)` when the filesystem keeps none, which callers treat as
/// "not kept" rather than a failure: chmod gives ENOTSUP (GVfs SMB), or succeeds and changes
/// nothing (kernel CIFS without Unix extensions answers with its fixed `file_mode`). Only the
/// rwx bits are compared: the kernel may clear setgid for a user outside the file's group.
pub(crate) fn set_mode(fd: impl rustix::fd::AsFd, mode: u32) -> io::Result<bool> {
    if quirks::has(quirks::NO_CHMOD) {
        return Ok(false);
    }
    let fd = fd.as_fd();
    if !quirks::has(quirks::CHMOD_IGNORED) {
        match rfs::fchmod(fd, Mode::from_bits_truncate(mode as _)) {
            Ok(()) => {}
            Err(err) if unsupported(err) => return Ok(false),
            Err(err) => return Err(err.into()),
        }
    }
    let stat = rfs::fstat(fd)?;
    #[cfg(target_os = "linux")]
    let actual = stat.st_mode;
    #[cfg(target_os = "macos")]
    let actual = u32::from(stat.st_mode);
    Ok(actual & 0o777 == mode & 0o777)
}

/// How this thread waits for the disk (MAC-F13).
///
/// **Measured:** macOS takes about 9 ms to make a write safe from a power cut. Telling the disk
/// to keep the order (a barrier) takes 0.6 ms, and handing it the data 0.1 ms.
#[cfg(target_os = "macos")]
pub(crate) mod order {
    use std::cell::Cell;

    thread_local! {
        static KEPT: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn kept() -> bool {
        KEPT.with(Cell::get)
    }

    /// Until this is dropped, [`full_sync`](super::full_sync) only makes sure that what was
    /// written before it reaches the disk before what is written after it. A power cut then
    /// leaves a state the job really went through, as a crash would, and recovery knows those.
    /// It takes one disk for everything, and a full flush at the end.
    pub(crate) struct Kept(());

    impl Kept {
        pub fn begin(on: bool) -> Option<Self> {
            on.then(|| {
                KEPT.with(|kept| kept.set(true));
                Self(())
            })
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            KEPT.with(|kept| kept.set(false));
        }
    }
}

/// Hand `file` to the disk, so that the next [`Dir::sync`] on that disk makes it safe along with
/// everything else. On Linux it is safe already when this returns.
pub(crate) fn hand_over(file: &File) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return file.sync_all();
    #[cfg(target_os = "macos")]
    rfs::fsync(file).map_err(Into::into)
}

#[cfg(target_os = "macos")]
pub(crate) fn full_sync(file: &File) -> io::Result<()> {
    // SAFETY: this command takes no argument.
    if order::kept() && unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } == 0 {
        return Ok(());
    }
    match rfs::fcntl_fullfsync(file) {
        Ok(()) => Ok(()),
        Err(err) if unsupported(err) || matches!(err, Errno::INVAL | Errno::NOTTY) => {
            file.sync_all()
        }
        Err(error) => Err(error.into()),
    }
}

/// The destination folder is on a GVfs FUSE mount, where `fsync` returns at once without
/// reaching the server's disk (`spikes/shares/RESULTS.md`, finding 3).
#[cfg(target_os = "linux")]
pub(crate) fn writes_cached(dir: &Path) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    let dev = meta.dev();
    let (major, minor) = (rfs::major(dev), rfs::minor(dev));
    fs::read_to_string("/proc/self/mountinfo").is_ok_and(|table| gvfs_device(&table, major, minor))
}

#[cfg(target_os = "macos")]
pub(crate) fn writes_cached(_: &Path) -> bool {
    false
}

/// `mountinfo` has a `fuse.gvfsd-fuse` mount for device `major:minor`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn gvfs_device(mountinfo: &str, major: u32, minor: u32) -> bool {
    let device = format!("{major}:{minor}");
    mountinfo.lines().any(|line| {
        let mut fields = line.split(' ');
        fields.nth(2) == Some(device.as_str())
            && line
                .split_once(" - ")
                .and_then(|(_, rest)| rest.split(' ').next())
                == Some("fuse.gvfsd-fuse")
    })
}

/// A name the destination refuses (Windows rules on SMB shares: `: ? \ * " < > |`, trailing
/// dots and spaces, bytes that aren't UTF-8) turns EINVAL, EILSEQ and the oddities GVfs
/// returns into one message naming the file.
pub(crate) fn name_error(err: io::Error, name: &OsStr) -> io::Error {
    let bytes = name.as_bytes();
    let refused = match err.raw_os_error().map(Errno::from_raw_os_error) {
        Some(Errno::INVAL | Errno::ILSEQ) => true,
        // GVfs SMB reads a backslash as a separator and a non-UTF-8 name as "no space".
        Some(Errno::NOENT) => bytes.contains(&b'\\'),
        Some(Errno::NOSPC) => std::str::from_utf8(bytes).is_err(),
        _ => false,
    };
    if refused {
        io::Error::new(
            io::ErrorKind::InvalidFilename,
            format!(
                "“{}” can't be used as a name here; the destination refuses it",
                name.to_string_lossy()
            ),
        )
    } else {
        err
    }
}

/// The filesystem refuses `RENAME_NOREPLACE` or `RENAME_EXCHANGE` itself rather than the rename
/// (kernel NFS; exFAT and HFS+ on a Mac).
pub(crate) fn rename_flags_unsupported(err: Errno) -> bool {
    err == Errno::INVAL || unsupported(err)
}

/// No hard links on this filesystem (GVfs).
fn no_hardlinks(err: &io::Error) -> bool {
    err.raw_os_error()
        .map(Errno::from_raw_os_error)
        .is_some_and(|err| unsupported(err) || matches!(err, Errno::PERM | Errno::MLINK))
}

fn make_symlink(target: &[u8], dir: &File, name: &OsStr) -> io::Result<()> {
    let refused = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Links can't be created on this destination",
        )
    };
    if quirks::has(quirks::NO_SYMLINK) {
        return Err(refused());
    }
    match rfs::symlinkat(OsStr::from_bytes(target), dir, name) {
        Ok(()) => Ok(()),
        Err(err) if unsupported(err) || err == Errno::PERM => Err(refused()),
        Err(err) => Err(name_error(err.into(), name)),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Bytes(pub PathBuf);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_os_str().as_bytes().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<u8>::deserialize(deserializer).map(|bytes| Self(OsString::from_vec(bytes).into()))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(crate) struct Inode {
    pub dev: u64,
    ino: u64,
}

impl Inode {
    pub fn pair(self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    /// FAT and exFAT number a file by its first block. An empty file has none, so macOS gives
    /// it a made-up number near the top of the range, and a new one after each rename.
    #[cfg(target_os = "macos")]
    fn is_made_up(self) -> bool {
        self.ino > i64::MAX as u64
    }

    pub fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

const OWNER_WRITE: u32 = 0o200;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(crate) enum Kind {
    Directory,
    Regular,
    Symlink,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub inode: Inode,
    pub kind: Kind,
    pub len: u64,
    changed: [i64; 2],
    modified: [i64; 2],
    mode: u32,
}

impl Stamp {
    #[cfg(feature = "archives")]
    pub(crate) fn of_file(file: &File) -> io::Result<Self> {
        Self::of(&file.metadata()?)
    }

    pub(crate) fn of(meta: &Metadata) -> io::Result<Self> {
        let ty = meta.file_type();
        let kind = if ty.is_file() {
            Kind::Regular
        } else if ty.is_dir() {
            Kind::Directory
        } else if ty.is_symlink() {
            Kind::Symlink
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported filesystem entry",
            ));
        };
        Ok(Self {
            inode: Inode::of(meta),
            kind,
            len: meta.len(),
            changed: [meta.ctime(), meta.ctime_nsec()],
            modified: [meta.mtime(), meta.mtime_nsec()],
            mode: meta.mode(),
        })
    }

    pub fn matches_after_rename(self, other: Self) -> bool {
        #[cfg(target_os = "macos")]
        if self.len == 0
            && self.inode.dev == other.inode.dev
            && self.inode.is_made_up()
            && other.inode.is_made_up()
        {
            // Nothing is lost if this is another empty file with the same dates.
            return Self {
                changed: other.changed,
                inode: other.inode,
                ..self
            } == other;
        }
        Self {
            changed: other.changed,
            ..self
        } == other
    }

    /// The same file, of the same size, with another modification date.
    pub(crate) fn only_date_moved(self, now: Self) -> bool {
        self.kind == Kind::Regular
            && self.modified != now.modified
            && Self {
                changed: now.changed,
                modified: now.modified,
                ..self
            } == now
    }

    /// A folder its owner can't write to. The kernel won't rename one into another folder,
    /// because that changes its `..`, so a copy is writable until it has its name
    /// ([`Dir::loosen`], [`Dir::tighten`]).
    pub(crate) fn is_read_only_folder(self) -> bool {
        self.kind == Kind::Directory && self.mode & OWNER_WRITE == 0
    }

    /// [`matches_after_rename`](Self::matches_after_rename), or this read-only folder while it
    /// is loosened.
    pub(crate) fn matches_loosened(self, other: Self) -> bool {
        self.matches_after_rename(other)
            || self.is_read_only_folder()
                && Self {
                    mode: self.mode | OWNER_WRITE,
                    ..self
                }
                .matches_after_rename(other)
    }

    /// What differs in `now`, for an error message.
    #[cfg(target_os = "macos")]
    pub fn difference(self, now: Option<Self>) -> String {
        let Some(now) = now else {
            return "it is gone".into();
        };
        let differs = [
            ("identity", self.inode != now.inode),
            ("kind", self.kind != now.kind),
            ("size", self.len != now.len),
            ("modification date", self.modified != now.modified),
            ("permissions", self.mode != now.mode),
            ("attributes", self.changed != now.changed),
        ];
        let names: Vec<_> = differs
            .iter()
            .filter(|(_, d)| *d)
            .map(|(n, _)| *n)
            .collect();
        format!("different {}", names.join(", "))
    }

    pub fn modified_time(self) -> Option<std::time::SystemTime> {
        use std::time::{Duration, UNIX_EPOCH};

        let seconds = Duration::from_secs(self.modified[0].unsigned_abs());
        let base = if self.modified[0] < 0 {
            UNIX_EPOCH.checked_sub(seconds)?
        } else {
            UNIX_EPOCH.checked_add(seconds)?
        };
        base.checked_add(Duration::from_nanos(self.modified[1].try_into().ok()?))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PinnedDir {
    pub path: Bytes,
    pub inode: Inode,
}

thread_local! {
    static ELEVATED: std::cell::Cell<Option<Elevated>> = const { std::cell::Cell::new(None) };
}

/// What this thread does as administrator (`admin`), which holds the engine to stricter rules:
/// no symbolic link is followed on the way to a folder, a copy leaves behind what would run a
/// program as its owner, and a move to another disk keeps the owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Elevated {
    Copy,
    Move,
}

/// Until this is dropped.
pub(crate) struct ElevatedScope(Option<Elevated>);

impl Elevated {
    pub fn begin(self) -> ElevatedScope {
        ElevatedScope(ELEVATED.replace(Some(self)))
    }

    pub fn now() -> Option<Self> {
        ELEVATED.get()
    }
}

impl Drop for ElevatedScope {
    fn drop(&mut self) {
        ELEVATED.set(self.0);
    }
}

impl PinnedDir {
    pub fn resolve(path: &Path) -> anyhow::Result<Self> {
        let path = if Elevated::now().is_some() {
            path.to_owned()
        } else {
            path.canonicalize()
                .with_context(|| format!("Resolving {}", path.display()))?
        };
        let dir = Dir::open_absolute(&path)?;
        Ok(Self {
            path: Bytes(path),
            inode: dir.inode()?,
        })
    }

    pub fn open(&self) -> anyhow::Result<Dir> {
        let dir = Dir::open_absolute(&self.path.0)?;
        ensure!(
            dir.inode()? == self.inode,
            "Folder changed since planning: {}",
            self.path.0.display()
        );
        Ok(dir)
    }

    /// This folder, made again if it is gone, as the emptied folder of a merged move is. Only on
    /// the drive it was on: where that isn't mounted, nothing is written in its place.
    /// `history` keeps a note of the folders made, which later Undos may need as well.
    pub fn remade(&self, history: &Path) -> anyhow::Result<Self> {
        let path = &self.path.0;
        if self.open().is_ok() {
            return Ok(self.clone());
        }
        let notes = history.join(REMADE);
        let mut made: Vec<Self> = match std::fs::read(&notes) {
            Ok(text) => serde_json::from_slice(&text).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        made.retain(|dir| dir.open().is_ok());
        if let Some(dir) = made.iter().find(|dir| dir.path.0 == *path) {
            return Ok(dir.clone());
        }
        let gone = |path: &Path| {
            std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        if !gone(path) {
            // An empty one is as good: an Undo stopped right after making it leaves one.
            let other = Self::resolve(path)?;
            let empty = other.path.0 == *path && other.open()?.names()?.is_empty();
            return Ok(if empty { other } else { self.clone() });
        }
        let mut missing: Vec<&Path> = path.ancestors().take_while(|path| gone(path)).collect();
        let above = missing
            .last()
            .and_then(|top| top.parent())
            .context("No folder to put items back into")?;
        ensure!(
            Self::resolve(above)?.inode.dev == self.inode.dev,
            "The drive with {} isn't there",
            path.display()
        );
        while let Some(folder) = missing.pop() {
            std::fs::create_dir(folder)?;
            made.push(Self::resolve(folder)?);
        }
        let mut file = tempfile::NamedTempFile::new_in(history)?;
        file.write_all(&serde_json::to_vec(&made)?)?;
        file.as_file().sync_data()?;
        file.persist(&notes)?;
        made.pop().context("No folder was made")
    }
}

/// The folders Undo made again, in the folder of the journals.
const REMADE: &str = "remade-folders";

pub(crate) fn component(name: &Path) -> io::Result<&OsStr> {
    let mut components = name.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part == name.as_os_str() => Ok(part),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected one filename",
        )),
    }
}

pub(crate) struct Dir(File);

impl AsFd for Dir {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Dir {
    pub(crate) fn as_file(&self) -> &File {
        &self.0
    }

    pub(crate) fn from_file(file: File) -> io::Result<Self> {
        if !file.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(Self(file))
    }

    pub fn open_absolute(path: &Path) -> anyhow::Result<Self> {
        ensure!(path.is_absolute(), "Expected an absolute directory path");
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        #[cfg(target_os = "linux")]
        let fd = rfs::openat2(
            rfs::CWD,
            path,
            flags,
            Mode::empty(),
            rfs::ResolveFlags::NO_SYMLINKS,
        );
        #[cfg(target_os = "macos")]
        let fd = rfs::open(path, flags | OFlags::NOFOLLOW_ANY, Mode::empty());
        fd.map(|fd| Self(fd.into()))
            .with_context(|| format!("Opening {}", path.display()))
    }

    /// A folder whose contents may be off limits to list, for names already known: macOS's
    /// Trash without Full Disk Access.
    #[cfg(target_os = "macos")]
    pub fn open_search(path: &Path) -> anyhow::Result<Self> {
        ensure!(path.is_absolute(), "Expected an absolute directory path");
        let flags = OFlags::from_bits_retain(libc::O_SEARCH as u32)
            | OFlags::CLOEXEC
            | OFlags::NOFOLLOW_ANY;
        rfs::open(path, flags, Mode::empty())
            .map(|fd| Self(fd.into()))
            .with_context(|| format!("Opening {}", path.display()))
    }

    pub fn open(&self, name: &OsStr) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(target_os = "linux")]
        let fd = rfs::openat2(
            &self.0,
            name,
            flags,
            Mode::empty(),
            rfs::ResolveFlags::NO_XDEV,
        )?;
        #[cfg(target_os = "macos")]
        let fd = {
            if name != "." {
                component(Path::new(name))?;
            }
            let fd = rfs::openat(&self.0, name, flags, Mode::empty())?;
            if rfs::fstat(&fd)?.st_dev != rfs::fstat(&self.0)?.st_dev {
                return Err(Errno::XDEV.into());
            }
            fd
        };
        Ok(Self(fd.into()))
    }

    pub fn inode(&self) -> io::Result<Inode> {
        self.0.metadata().map(|m| Inode::of(&m))
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        self.0.metadata()
    }

    pub fn create_file(&self, name: &OsStr) -> io::Result<File> {
        rfs::openat(
            &self.0,
            name,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
        .map(Into::into)
        .map_err(Into::into)
    }

    pub fn make(&self, name: &OsStr) -> io::Result<Self> {
        self.mkdir(name, 0o700)
    }

    pub fn mkdir(&self, name: &OsStr, mode: u32) -> io::Result<Self> {
        rfs::mkdirat(&self.0, name, Mode::from_bits_truncate(mode as _))?;
        self.open(name)
    }

    pub fn sync(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        return self.0.sync_all();
        #[cfg(target_os = "macos")]
        full_sync(&self.0)
    }

    /// [`hand_over`] this folder's list of names.
    pub fn hand_over(&self) -> io::Result<()> {
        hand_over(&self.0)
    }

    #[cfg(target_os = "linux")]
    fn anchor(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    #[cfg(target_os = "linux")]
    fn path(&self, name: &OsStr) -> PathBuf {
        self.anchor().join(name)
    }

    /// Something has this name here.
    #[cfg(feature = "archives")]
    pub fn taken(&self, name: &OsStr) -> io::Result<bool> {
        Ok(self.stamp(name)?.is_some())
    }

    pub fn entry_metadata(&self, name: &OsStr) -> io::Result<Metadata> {
        #[cfg(target_os = "linux")]
        return fs::symlink_metadata(self.path(name));
        #[cfg(target_os = "macos")]
        self.open_metadata(name)?.metadata()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn open_metadata(&self, name: &OsStr) -> io::Result<File> {
        component(Path::new(name))?;
        let flags = OFlags::SYMLINK
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC
            | OFlags::from_bits_retain(libc::O_EVTONLY as u32);
        Ok(rfs::openat(&self.0, name, flags, Mode::empty())?.into())
    }

    #[cfg_attr(not(feature = "archives"), allow(dead_code))]
    pub fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
        let target = rfs::readlinkat(&self.0, name, Vec::new())?;
        Ok(PathBuf::from(OsString::from_vec(target.into_bytes())))
    }

    pub fn stamp(&self, name: &OsStr) -> io::Result<Option<Stamp>> {
        match self.entry_metadata(name) {
            Ok(meta) => Stamp::of(&meta).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        #[cfg(target_os = "macos")]
        let mut names = rfs::Dir::read_from(&self.0)?
            .filter_map(|entry| match entry {
                Ok(entry) if matches!(entry.file_name().to_bytes(), b"." | b"..") => None,
                Ok(entry) => Some(Ok(OsString::from_vec(
                    entry.file_name().to_bytes().to_vec(),
                ))),
                Err(error) => Some(Err(error.into())),
            })
            .collect::<io::Result<Vec<_>>>()?;
        #[cfg(target_os = "linux")]
        let mut names = fs::read_dir(self.anchor())?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort_unstable();
        Ok(names)
    }

    /// [`names`](Self::names) without the files in which macOS keeps the attributes of another
    /// item here. Copying that item copies them.
    pub fn items(&self) -> io::Result<Vec<OsString>> {
        let names = self.names()?;
        #[cfg(target_os = "macos")]
        if names.iter().any(|name| is_companion(name, &names))
            && !crate::native::stores_attributes(self)
        {
            let mut items = Vec::with_capacity(names.len());
            for name in &names {
                if !is_companion(name, &names) || !self.holds_attributes(name)? {
                    items.push(name.clone());
                }
            }
            return Ok(items);
        }
        Ok(names)
    }

    /// Remove the `._name` file of `name` if it says only which app made the item. macOS writes
    /// one by itself for each new folder and for each file that is renamed (**measured**).
    #[cfg(target_os = "macos")]
    pub(crate) fn drop_mark(&self, name: &OsStr) -> io::Result<()> {
        let mut companion = OsString::from("._");
        companion.push(name);
        if name.as_bytes().starts_with(b"._") || !self.holds_attributes(&companion)? {
            return Ok(());
        }
        let mut names = vec![0; 64];
        match rfs::flistxattr(&self.open_metadata(name)?, names.as_mut_slice()) {
            Ok(count) if names[..count] == *b"com.apple.provenance\0" => self.unlink(&companion),
            // Anything else, or more than that.
            Ok(_) | Err(Errno::RANGE) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// A file called `._name` is in the format macOS keeps attributes in. Anything else with
    /// such a name is somebody's data.
    #[cfg(target_os = "macos")]
    pub(crate) fn holds_attributes(&self, name: &OsStr) -> io::Result<bool> {
        use std::io::Read;
        let Some(stamp) = self.stamp(name)? else {
            return Ok(false);
        };
        let mut magic = [0; 4];
        Ok(stamp.kind == Kind::Regular
            && stamp.len >= 4
            && self.open_file(name)?.read_exact(&mut magic).is_ok()
            && magic == [0, 5, 0x16, 7])
    }

    pub fn symlink(&self, name: &OsStr, path: &Path) -> io::Result<()> {
        make_symlink(path.as_os_str().as_bytes(), &self.0, name)
    }

    pub fn hardlink(&self, name: &OsStr, target: &Self, target_name: &OsStr) -> io::Result<()> {
        if quirks::has(quirks::NO_HARDLINK) {
            return Err(Errno::PERM.into());
        }
        rfs::linkat(&self.0, name, &target.0, target_name, AtFlags::empty()).map_err(Into::into)
    }

    /// Move `name` to `target_name` without ever replacing what is there.
    pub fn rename(&self, name: &OsStr, target: &Self, target_name: &OsStr) -> io::Result<()> {
        self.rename_claiming(name, target, target_name, &mut |_| Ok(()))
    }

    /// [`rename`](Self::rename) on filesystems that refuse `RENAME_NOREPLACE` (kernel NFS
    /// gives EINVAL): a file is hard-linked to the new name, which fails if the name is
    /// taken, then unlinked from the old one. A folder, or a file where hard links don't work,
    /// first claims the new name with an empty folder or an exclusively created empty file,
    /// then a plain rename replaces that claim. `claimed` hears of the claim before it is
    /// replaced, so a journal can recognise it after a crash ([`replace_claim`]).
    ///
    /// An interruption between the two steps leaves two names for one file, or an empty
    /// claim; never a replaced item.
    ///
    /// [`replace_claim`]: Self::replace_claim
    pub fn rename_claiming(
        &self,
        name: &OsStr,
        target: &Self,
        target_name: &OsStr,
        claimed: &mut dyn FnMut(Stamp) -> io::Result<()>,
    ) -> io::Result<()> {
        let flags = rfs::RenameFlags::NOREPLACE;
        let result = if quirks::has(quirks::NO_REPLACE_INVAL) {
            if target.stamp(target_name)?.is_some() {
                Err(Errno::EXIST)
            } else {
                Err(Errno::INVAL)
            }
        } else {
            rfs::renameat_with(&self.0, name, &target.0, target_name, flags)
        };
        match result {
            Err(err) if rename_flags_unsupported(err) => {}
            other => return other.map_err(Into::into),
        }
        let kind = self
            .stamp(name)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?
            .kind;
        if kind != Kind::Directory {
            match self.hardlink(name, target, target_name) {
                Ok(()) => {
                    if quirks::take(quirks::CRASH_AFTER_LINK) {
                        return Err(quirks::crashed());
                    }
                    return self.unlink(name);
                }
                Err(err) if no_hardlinks(&err) => {
                    drop(
                        target
                            .create_file(target_name)
                            .map_err(|err| name_error(err, target_name))?,
                    );
                }
                Err(err) => return Err(name_error(err, target_name)),
            }
        } else {
            rfs::mkdirat(&target.0, target_name, Mode::from_bits_truncate(0o700))
                .map_err(|err| name_error(err.into(), target_name))?;
        }
        let claim = target.stamp(target_name)?.ok_or_else(changed)?;
        if let Err(err) = claimed(claim) {
            target.release_claim(target_name, claim);
            return Err(err);
        }
        if quirks::take(quirks::CRASH_AFTER_CLAIM) {
            return Err(quirks::crashed());
        }
        self.replace_claim(name, target, target_name, claim)
    }

    /// Rename `name` over `target_name`, which must still be the empty claim this job made.
    pub fn replace_claim(
        &self,
        name: &OsStr,
        target: &Self,
        target_name: &OsStr,
        claim: Stamp,
    ) -> io::Result<()> {
        if !target.is_claim(target_name, claim)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Another item took the name while it was being published",
            ));
        }
        match rfs::renameat(&self.0, name, &target.0, target_name) {
            Ok(()) => Ok(()),
            Err(err) => {
                target.release_claim(target_name, claim);
                Err(err.into())
            }
        }
    }

    /// `name` is still `claim`: the same inode, and still empty.
    pub fn is_claim(&self, name: &OsStr, claim: Stamp) -> io::Result<bool> {
        let Some(present) = self.stamp(name)? else {
            return Ok(false);
        };
        Ok(present.inode == claim.inode
            && present.kind == claim.kind
            && match present.kind {
                Kind::Directory => self.open(name)?.names()?.is_empty(),
                _ => present.len == 0,
            })
    }

    /// Remove a claim this job made, if it is still empty and ours. Best effort.
    pub fn release_claim(&self, name: &OsStr, claim: Stamp) {
        if self.is_claim(name, claim).unwrap_or(false) {
            let _ = match claim.kind {
                Kind::Directory => self.remove_empty(name),
                _ => self.unlink(name),
            };
        }
    }

    /// Let the owner write to `name`, a copy of the read-only folder `kept`, so that it can be
    /// renamed. Nothing happens to other items.
    pub(crate) fn loosen(&self, name: &OsStr, kept: Stamp) -> io::Result<()> {
        self.set_folder_mode(name, kept, kept.mode | OWNER_WRITE)
    }

    /// Undo [`loosen`](Self::loosen), once `name` is where it stays.
    pub(crate) fn tighten(&self, name: &OsStr, kept: Stamp) -> io::Result<()> {
        self.set_folder_mode(name, kept, kept.mode)
    }

    fn set_folder_mode(&self, name: &OsStr, kept: Stamp, mode: u32) -> io::Result<()> {
        if !kept.is_read_only_folder() {
            return Ok(());
        }
        let folder = self.open(name)?;
        if !kept.matches_loosened(Stamp::of(&folder.metadata()?)?) {
            return Err(changed());
        }
        set_mode(&folder.0, mode & 0o7777)?;
        folder.sync()
    }

    pub fn exchange(&self, name: &OsStr, target: &Self, target_name: &OsStr) -> io::Result<()> {
        if quirks::has(quirks::EXCHANGE_INVAL) {
            return Err(Errno::INVAL.into());
        }
        rfs::renameat_with(
            &self.0,
            name,
            &target.0,
            target_name,
            rfs::RenameFlags::EXCHANGE,
        )?;
        Ok(())
    }

    pub fn remove_empty(&self, name: &OsStr) -> io::Result<()> {
        rfs::unlinkat(&self.0, name, AtFlags::REMOVEDIR).map_err(Into::into)
    }

    /// Remove a private staged copy without following directory links or mount points.
    pub fn remove_private(&self, name: &OsStr) -> io::Result<()> {
        self.remove_tree(name, true, true, &mut || Ok(()))
    }

    /// Delete `name` and everything in it. `unlock` also deletes locked items, if the user
    /// agreed to that. `step` is called before each file and folder; its error stops there.
    pub fn erase(
        &self,
        name: &OsStr,
        unlock: bool,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.remove_tree(name, false, unlock, step)
    }

    #[cfg_attr(target_os = "linux", allow(clippy::only_used_in_recursion))]
    fn remove_tree(
        &self,
        name: &OsStr,
        staged: bool,
        unlock: bool,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        step()?;
        let meta = self.entry_metadata(name);
        // A staged copy can already carry its source's lock or access list.
        #[cfg(target_os = "macos")]
        if staged && meta.is_ok() {
            crate::native::unseal(&self.open_metadata(name)?)?;
        }
        #[cfg(target_os = "macos")]
        if unlock && !staged && meta.is_ok() {
            crate::native::unlock(&self.open_metadata(name)?)?;
        }
        match meta {
            Ok(meta) if meta.is_dir() => {
                let dir = self.open(name)?;
                let inode = Inode::of(&meta);
                if dir.inode()? != inode {
                    return Err(changed());
                }
                // The staged data is owned by this job. Restore owner write permission to
                // remove copies of read-only source trees. This doesn't touch the originals.
                if staged {
                    set_mode(&dir.0, 0o700)?;
                }
                for child in dir.names()? {
                    dir.remove_tree(&child, staged, unlock, step)?;
                }
                if self.stamp(name)?.map(|stamp| stamp.inode) != Some(inode) {
                    return Err(changed());
                }
                self.remove_empty(name)
            }
            Ok(_) => self.unlink(name),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    pub fn unlink(&self, name: &OsStr) -> io::Result<()> {
        rfs::unlinkat(&self.0, name, AtFlags::empty()).map_err(Into::into)
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        // NONBLOCK protects against a regular file exchanged for a FIFO before open.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        #[cfg(target_os = "macos")]
        return Ok(rfs::openat(&self.0, name, flags, Mode::empty())?.into());
        #[cfg(target_os = "linux")]
        match rfs::openat(&self.0, name, flags | OFlags::NOATIME, Mode::empty()) {
            Err(Errno::PERM) => rfs::openat(&self.0, name, flags, Mode::empty())
                .map(Into::into)
                .map_err(Into::into),
            result => result.map(Into::into).map_err(Into::into),
        }
    }
}

/// What a folder says of an item in it.
#[cfg(feature = "archives")]
pub(crate) type Meta = Metadata;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Counts {
    pub entries: u64,
    pub bytes: u64,
    /// Disk space the regular files occupy (sparse holes excluded). Journals written before
    /// this field existed read it as 0 and fall back to `bytes`.
    #[serde(default)]
    pub allocated: u64,
}

/// Two items of one folder that are one name where they are going (`Foo` and `foo` on a disk
/// that ignores case).
fn clash(first: &OsStr, second: &OsStr) -> io::Error {
    let (first, second) = (first.to_string_lossy(), second.to_string_lossy());
    let detail = if names::composed(&first) == names::composed(&second) {
        format!("two items called “{second}”, spelled with different characters")
    } else {
        format!("both “{first}” and “{second}”")
    };
    io::Error::new(
        io::ErrorKind::InvalidFilename,
        format!(
            "The folder has {detail}. The destination can keep only one of them, so rename one \
             first"
        ),
    )
}

/// Count what is in `name`, and refuse a folder whose names don't all fit on a volume with the
/// given `rules`.
pub(crate) fn scan(
    dir: &Dir,
    name: &OsStr,
    expected: Stamp,
    rules: Rules,
    check: &mut impl FnMut(Counts) -> io::Result<()>,
) -> io::Result<Counts> {
    let regular = expected.kind == Kind::Regular;
    let mut counts = Counts {
        entries: 1,
        bytes: if regular { expected.len } else { 0 },
        allocated: if regular {
            dir.entry_metadata(name)?.blocks().saturating_mul(512)
        } else {
            0
        },
    };
    check(counts)?;
    if expected.kind == Kind::Directory {
        let children = dir.open(name)?;
        if children.inode()? != expected.inode {
            return Err(changed());
        }
        let names = children.items()?;
        if let Some((first, second)) = rules.clash(names.iter().map(OsString::as_os_str)) {
            return Err(clash(first, second));
        }
        for child in names {
            let meta = children.stamp(&child)?.ok_or_else(changed)?;
            // A nested mount can only be copied as a separate item. In particular it
            // must never become part of a source that a cross-device move removes.
            if meta.inode.dev != expected.inode.dev {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Folder contains a mounted filesystem",
                ));
            }
            let child_counts = scan(&children, &child, meta, rules, check)?;
            counts.entries = counts.entries.saturating_add(child_counts.entries);
            counts.bytes = counts.bytes.saturating_add(child_counts.bytes);
            counts.allocated = counts.allocated.saturating_add(child_counts.allocated);
        }
    }
    if dir.stamp(name)? != Some(expected) {
        return Err(changed());
    }
    Ok(counts)
}

/// On a volume without extended attributes (exFAT, FAT, some shares) macOS keeps those of
/// `name` in a file called `._name` beside it. A copy there has files its source doesn't.
#[cfg(target_os = "macos")]
fn is_companion(name: &OsStr, sorted: &[OsString]) -> bool {
    name.as_bytes().strip_prefix(b"._").is_some_and(|owner| {
        sorted
            .binary_search_by(|other| other.as_bytes().cmp(owner))
            .is_ok()
    })
}

#[cfg(target_os = "linux")]
fn is_companion(_: &OsStr, _: &[OsString]) -> bool {
    false
}

/// `paths` without the `._name` files whose owner is also listed: macOS moves and deletes those
/// along with it, so they would be missing by the time it is their turn.
pub fn without_companions(paths: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    return paths.to_vec();
    #[cfg(target_os = "macos")]
    {
        let listed: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let goes_along = |path: &Path| {
            let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                return false;
            };
            name.as_bytes()
                .strip_prefix(b"._")
                .is_some_and(|owner| listed.contains(&*folder.join(OsStr::from_bytes(owner))))
                && Dir::open_absolute(folder).is_ok_and(|folder| {
                    !crate::native::stores_attributes(&folder)
                        && folder.holds_attributes(name).unwrap_or(false)
                })
        };
        let kept = paths.iter().filter(|path| !goes_along(path));
        kept.cloned().collect()
    }
}

fn changed() -> io::Error {
    io::Error::other("Source changed during the operation")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    pub relative: Bytes,
    pub source: Stamp,
    pub staged: Stamp,
    /// What this item's copy has had to leave out so far.
    #[serde(default, skip_serializing_if = "Dropped::is_empty")]
    pub dropped: Dropped,
    /// Only on the top item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<Seal>,
}

pub(crate) struct CopyHooks<'a> {
    pub before: &'a BTreeMap<PathBuf, Checkpoint>,
    pub progress: &'a mut dyn FnMut(u64) -> io::Result<()>,
    /// The walk reaches an entry: its path below the item (empty for the item itself), and
    /// whether it is a regular file. Once for every entry the plan counted, a resumed one
    /// too. For showing only (V22), so it can't fail the copy.
    pub entering: &'a mut dyn FnMut(&Path, bool),
    /// Keep what has been copied. On a Mac it has only been handed to the disk.
    /// `None` comes before a file that takes a while: now is the time to settle the others.
    pub save: &'a mut dyn FnMut(Option<Checkpoint>) -> io::Result<()>,
    pub dropped: &'a mut Dropped,
    /// The next item may already be in the stage, from before an interruption. Otherwise
    /// whatever has its name there is a sibling that was just copied.
    pub resumed: bool,
    /// Leave extended attributes out on a volume that would put them in `._name` files. A
    /// resource fork is still copied, because in old files it holds the content.
    #[cfg(target_os = "macos")]
    pub plain: bool,
    /// What the source inherited from its old location, which a copy leaves behind. `None`
    /// makes a new file from a template: no creation date, access list or flags.
    #[cfg(target_os = "macos")]
    pub outside: Option<crate::native::Outside>,
}

/// A new item with the contents of a template.
pub(crate) fn copy(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    expected: Stamp,
    progress: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    copy_resume(
        src,
        from,
        dst,
        to,
        expected,
        &mut CopyHooks {
            before: &BTreeMap::new(),
            progress,
            entering: &mut |_, _| {},
            save: &mut |_| Ok(()),
            dropped: &mut Dropped::default(),
            resumed: true,
            #[cfg(target_os = "macos")]
            plain: false,
            #[cfg(target_os = "macos")]
            outside: None,
        },
    )
}

pub(crate) fn copy_resume(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    expected: Stamp,
    hooks: &mut CopyHooks<'_>,
) -> io::Result<()> {
    copy_walk(src, from, dst, to, expected, Path::new(""), hooks)
}

fn copy_walk(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    expected: Stamp,
    relative: &Path,
    hooks: &mut CopyHooks<'_>,
) -> io::Result<()> {
    (hooks.entering)(relative, expected.kind == Kind::Regular);
    (hooks.progress)(0)?;
    let meta = src.entry_metadata(from)?;
    if Stamp::of(&meta)? != expected {
        return Err(changed());
    }
    let staged = dst.stamp(to)?;
    if staged.is_some() && !hooks.resumed {
        let taken = dst
            .names()?
            .into_iter()
            .find(|name| names::FOLDED.same(name, to))
            .unwrap_or_else(|| to.to_owned());
        return Err(clash(&taken, to));
    }
    let seal;
    if expected.kind != Kind::Directory
        && let Some(checkpoint) = hooks.before.get(relative)
        && checkpoint.source == expected
        && Some(checkpoint.staged) == staged
    {
        if expected.kind == Kind::Regular {
            (hooks.progress)(expected.len)?;
        }
        return Ok(());
    }
    match expected.kind {
        Kind::Directory => {
            let source = src.open(from)?;
            if source.inode()? != expected.inode {
                return Err(changed());
            }
            // A finished folder that denies access to itself is simplest to copy again.
            #[cfg(target_os = "macos")]
            let staged = match staged {
                Some(_) if crate::native::has_denials(&dst.open_metadata(to)?)? => {
                    dst.remove_private(to)?;
                    None
                }
                staged => staged,
            };
            let target = match staged {
                Some(stamp) if stamp.kind == Kind::Directory => {
                    let target = dst.open(to)?;
                    if target.inode()? != stamp.inode {
                        return Err(changed());
                    }
                    #[cfg(target_os = "macos")]
                    crate::native::unlock(&target.0)?;
                    set_mode(&target.0, 0o700)?;
                    target
                }
                Some(_) => {
                    dst.remove_private(to)?;
                    dst.make(to).map_err(|err| name_error(err, to))?
                }
                None => dst.make(to).map_err(|err| name_error(err, to))?,
            };
            let names = source.items()?;
            let present = target.names()?;
            // The source's names that an earlier run already copied. Each item there belongs to
            // one name, so a second that differs only in case isn't taken for it.
            let mut resumed = HashSet::new();
            for staged in &present {
                if names.binary_search(staged).is_ok() {
                    resumed.insert(staged.clone());
                } else if let Some(respelled) = names.iter().find(|name| {
                    names::STORED.same(name, staged) && present.binary_search(name).is_err()
                }) {
                    resumed.insert(respelled.clone());
                } else if !is_companion(staged, &present) {
                    target.remove_private(staged)?;
                }
            }
            for child in names {
                hooks.resumed = resumed.contains(&child);
                let stamp = source.stamp(&child)?.ok_or_else(changed)?;
                if stamp.inode.dev != expected.inode.dev {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Folder contains a mounted filesystem",
                    ));
                }
                copy_walk(
                    &source,
                    &child,
                    &target,
                    &child,
                    stamp,
                    &relative.join(&child),
                    hooks,
                )?;
            }
            copy_xattrs(src, from, dst, to, hooks)?;
            seal = apply_metadata(src, from, dst, to, &meta, Some(&target.0), relative, hooks)?;
            target.hand_over()?;
        }
        Kind::Regular => {
            if staged.is_some() {
                dst.remove_private(to)?;
            }
            if expected.len >= 16 * CHUNK as u64 {
                (hooks.save)(None)?;
            }
            let mut source = src.open_file(from)?;
            if Stamp::of(&source.metadata()?)? != expected {
                return Err(changed());
            }
            // A new file from a template must not take its dates and flags, so it isn't cloned.
            #[cfg(target_os = "macos")]
            let clone = if hooks.outside.is_some() {
                crate::native::clone(&source, dst, to)?
            } else {
                None
            };
            #[cfg(target_os = "linux")]
            let clone = None;
            let cloned = clone.is_some();
            let target = if let Some(target) = clone {
                (hooks.progress)(expected.len)?;
                target
            } else {
                let mut target = dst.create_file(to).map_err(|err| name_error(err, to))?;
                copy_data(&mut source, &mut target, expected.len, &mut *hooks.progress)?;
                target
            };
            if Stamp::of(&source.metadata()?)? != expected {
                return Err(changed());
            }
            if !cloned {
                copy_xattrs(src, from, dst, to, hooks)?;
            }
            seal = apply_metadata(src, from, dst, to, &meta, Some(&target), relative, hooks)?;
            hand_over(&target)?;
        }
        Kind::Symlink => {
            if staged.is_some() {
                dst.remove_private(to)?;
            }
            let target = rfs::readlinkat(&src.0, from, Vec::new())?;
            make_symlink(target.as_bytes(), &dst.0, to)?;
            copy_xattrs(src, from, dst, to, hooks)?;
            seal = apply_metadata(src, from, dst, to, &meta, None, relative, hooks)?;
        }
    }
    if src.stamp(from)? != Some(expected) {
        return Err(changed());
    }
    #[cfg(target_os = "macos")]
    if hooks.plain {
        dst.drop_mark(to)?;
    }
    // On a Mac this waits until the folder is complete, or for the caller.
    #[cfg(target_os = "linux")]
    dst.sync()?;
    let staged = dst.stamp(to)?.ok_or_else(changed)?;
    (hooks.save)(Some(Checkpoint {
        relative: Bytes(relative.to_owned()),
        source: expected,
        staged,
        dropped: *hooks.dropped,
        seal,
    }))?;
    Ok(())
}

fn fallback(err: Errno) -> bool {
    unsupported(err)
        || matches!(
            err,
            Errno::XDEV | Errno::INVAL | Errno::NOTTY | Errno::PERM | Errno::BADF
        )
}

fn copy_data(
    source: &mut File,
    target: &mut File,
    len: u64,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    match rfs::ioctl_ficlone(&*target, &*source) {
        Ok(()) => return progress(len),
        Err(err) if fallback(err) => {}
        Err(err) => return Err(err.into()),
    }

    #[cfg(target_os = "macos")]
    let sparse = crate::native::reports_holes(source)?;
    #[cfg(target_os = "linux")]
    let sparse = true;
    let mut buf = Vec::new();
    let mut offset = 0;
    while offset < len {
        let data = if !sparse {
            Ok(offset)
        } else {
            rfs::seek(&*source, SeekFrom::Data(offset))
        };
        let data = match data {
            Ok(data) => data.min(len),
            Err(Errno::NXIO) => len,
            Err(err) if fallback(err) => offset,
            Err(err) => return Err(err.into()),
        };
        if data > offset {
            progress(data - offset)?;
        }
        if data == len {
            break;
        }
        let end = if !sparse {
            Ok(len)
        } else {
            rfs::seek(&*source, SeekFrom::Hole(data))
        };
        let end = match end {
            Ok(end) => end.min(len),
            Err(err) if fallback(err) => len,
            Err(err) => return Err(err.into()),
        };
        if end <= data {
            return Err(changed());
        }
        source.seek(io::SeekFrom::Start(data))?;
        target.seek(io::SeekFrom::Start(data))?;
        let mut remaining = end - data;
        #[cfg(target_os = "linux")]
        let mut range = true;
        while remaining > 0 {
            progress(0)?;
            let count = remaining.min(CHUNK as u64) as usize;
            #[cfg(target_os = "linux")]
            let bytes = if range {
                match rfs::copy_file_range(&*source, None, &*target, None, count) {
                    Ok(n) => n,
                    Err(err) if fallback(err) => {
                        range = false;
                        continue;
                    }
                    Err(err) => return Err(err.into()),
                }
            } else {
                buffered_copy(source, target, &mut buf, count)?
            };
            #[cfg(target_os = "macos")]
            let bytes = buffered_copy(source, target, &mut buf, count)?;
            if bytes == 0 {
                return Err(changed());
            }
            remaining -= bytes as u64;
            progress(bytes as u64)?;
        }
        #[cfg(target_os = "macos")]
        if end < len {
            // APFS can allocate the gap when extending a file with dirty data.
            // Flush the extent before the next write or the final set_len.
            target.sync_all()?;
        }
        offset = end;
    }
    target.set_len(len)
}

fn buffered_copy(
    source: &mut File,
    target: &mut File,
    buf: &mut Vec<u8>,
    count: usize,
) -> io::Result<usize> {
    // No larger than it has to be: filling it takes longer than copying a small file.
    if buf.len() < count {
        buf.resize(count, 0);
    }
    let data = &mut buf[..count];
    source.read_exact(data)?;
    target.write_all(data)?;
    Ok(count)
}

/// Everything but extended attributes, which must already be there: a read-only file refuses
/// them, even from its owner. Returns what has to wait until the top item is published.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(target_os = "linux", allow(unused_variables))]
fn apply_metadata(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    meta: &Metadata,
    file: Option<&File>,
    relative: &Path,
    hooks: &mut CopyHooks<'_>,
) -> io::Result<Option<Seal>> {
    let elevated = Elevated::now();
    let bits = if elevated == Some(Elevated::Copy) {
        0o1777
    } else {
        0o7777
    };
    if let Some(file) = file
        && !set_mode(file, meta.mode() & bits)?
    {
        hooks.dropped.modes = true;
    }
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        last_modification: Timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    };
    match rfs::utimensat(&dst.0, to, &times, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(()) => {}
        // A link's own times are cosmetic; some shares can't set them.
        Err(err) if file.is_none() && (unsupported(err) || err == Errno::PERM) => {}
        Err(err) => return Err(err.into()),
    }
    // After the other times: setting an older modification date moves the creation date.
    #[cfg(target_os = "macos")]
    if let Some(outside) = &hooks.outside {
        return crate::native::copy(
            &src.open_metadata(from)?,
            &dst.open_metadata(to)?,
            meta,
            relative.as_os_str().is_empty(),
            outside,
            hooks.dropped,
        );
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
fn copy_xattrs(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    _: &mut CopyHooks<'_>,
) -> io::Result<()> {
    if Elevated::now() == Some(Elevated::Move) {
        // Before these and the mode: a new owner clears file capabilities and some mode bits.
        let meta = src.entry_metadata(from)?;
        let (uid, gid) = (Uid::from_raw(meta.uid()), Gid::from_raw(meta.gid()));
        rfs::chownat(&dst.0, to, Some(uid), Some(gid), AtFlags::SYMLINK_NOFOLLOW)?;
    }
    let source = src.path(from);
    let target = dst.path(to);
    match rfs::llistxattr_query(&source) {
        Ok(0) => {}
        Err(err) if unsupported(err) => {}
        Ok(count) => {
            let mut names = vec![0; count];
            let count = rfs::llistxattr(&source, names.as_mut_slice())?;
            for name in names[..count]
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
            {
                let name = OsStr::from_bytes(name);
                if name == "security.capability" && Elevated::now() == Some(Elevated::Copy) {
                    continue;
                }
                let mut value = vec![0; rfs::lgetxattr_query(&source, name)?];
                let count = rfs::lgetxattr(&source, name, value.as_mut_slice())?;
                match rfs::lsetxattr(&target, name, &value[..count], XattrFlags::empty()) {
                    Ok(()) => {}
                    // The destination keeps no extended attributes at all (an SFTP or SMB
                    // mount): the data and mode still copy. Other refusals stay errors.
                    Err(err) if unsupported(err) => break,
                    Err(err) => return Err(err.into()),
                }
            }
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_xattrs(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    hooks: &mut CopyHooks<'_>,
) -> io::Result<()> {
    let source = src.open_metadata(from)?;
    let target = dst.open_metadata(to)?;
    let count = match rfs::flistxattr_query(&source) {
        Ok(0) => return Ok(()),
        Err(err) if unsupported(err) => return Ok(()),
        // A "._name" file can't have attributes of its own where those go in such files.
        Err(Errno::PERM) if from.as_bytes().starts_with(b"._") => return Ok(()),
        // "._name" isn't what macOS writes, so "name" has none.
        Err(Errno::NOATTR) => return Ok(()),
        result => result?,
    };
    let mut names = vec![0; count];
    let count = rfs::flistxattr(&source, names.as_mut_slice())?;
    for name in names[..count]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        let name = OsStr::from_bytes(name);
        let mut value = vec![0; rfs::fgetxattr_query(&source, name)?];
        let count = rfs::fgetxattr(&source, name, value.as_mut_slice())?;
        // Only the system may mark an item as protected, and a copy isn't. The other says which
        // app made a file, and the system adds it by itself. Written by us, it would give every
        // file on an exFAT or FAT drive a "._" file.
        if name == "com.apple.rootless" || name == "com.apple.provenance" {
            continue;
        }
        if hooks.plain && name != "com.apple.ResourceFork" {
            continue;
        }
        let result = if quirks::has(quirks::NO_XATTR) {
            Err(Errno::NOTSUP)
        } else {
            rfs::fsetxattr(&target, name, &value[..count], XattrFlags::empty())
        };
        match result {
            Ok(()) => {}
            Err(err) if unsupported(err) => hooks.dropped.xattrs = true,
            // Too short to be a resource fork, which only a disk that looks inside minds.
            Err(Errno::INVAL) if name == "com.apple.ResourceFork" && count < 286 => {
                hooks.dropped.xattrs = true;
            }
            Err(Errno::PERM) if to.as_bytes().starts_with(b"._") => hooks.dropped.xattrs = true,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

/// Byte verification for cross-device moves. Both directory handles stay anchored during
/// traversal and source mutations cause a failed verification rather than a deletion.
pub(crate) fn verify(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    verify_tree(src, from, dst, to, check)
}

pub(crate) fn purge_verified(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    check()?;
    let source = src.stamp(from)?.ok_or_else(changed)?;
    let target = dst.stamp(to)?.ok_or_else(changed)?;
    if source.kind == Kind::Directory && target.kind == Kind::Directory {
        let left = src.open(from)?;
        let right = dst.open(to)?;
        if left.inode()? != source.inode || right.inode()? != target.inode {
            return Err(changed());
        }
        // The copy has the lock and access list now, so they needn't keep the source.
        #[cfg(target_os = "macos")]
        crate::native::unseal(&src.open_metadata(from)?)?;
        for name in left.items()? {
            purge_verified(&left, &name, &right, &name, check)?;
        }
        left.hand_over()?;
        if src.stamp(from)?.map(|stamp| stamp.inode) != Some(source.inode)
            || dst.stamp(to)? != Some(target)
        {
            return Err(changed());
        }
        src.remove_empty(from)?;
    } else if source.kind != Kind::Directory && target.kind != Kind::Directory {
        verify_tree(src, from, dst, to, check)?;
        if src.stamp(from)? != Some(source) || dst.stamp(to)? != Some(target) {
            return Err(changed());
        }
        #[cfg(target_os = "macos")]
        {
            let file = src.open_metadata(from)?;
            if crate::native::is_sealed(&file)? {
                crate::native::unseal(&file)?;
                if !src
                    .stamp(from)?
                    .is_some_and(|now| source.matches_after_rename(now))
                {
                    return Err(changed());
                }
            }
        }
        src.unlink(from)?;
    } else {
        return Err(changed());
    }
    // The copy is safe, so it doesn't matter when this reaches the disk.
    src.hand_over()
}

fn verify_tree(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    check: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    check()?;
    let source = src.stamp(from)?.ok_or_else(changed)?;
    let target = dst.stamp(to)?.ok_or_else(changed)?;
    if source.kind != target.kind || (source.kind == Kind::Regular && source.len != target.len) {
        return Err(changed());
    }
    match source.kind {
        Kind::Directory => {
            let left = src.open(from)?;
            let right = dst.open(to)?;
            if left.inode()? != source.inode || right.inode()? != target.inode {
                return Err(changed());
            }
            let names = left.items()?;
            let mut copied = right.names()?;
            if names != copied {
                let all = copied.clone();
                copied
                    .retain(|name| names.binary_search(name).is_ok() || !is_companion(name, &all));
            }
            if names != copied {
                // HFS+, exFAT and FAT give accented names back in their decomposed form.
                let keys = |names: &[OsString]| {
                    let mut keys: Vec<_> =
                        names.iter().map(|name| names::STORED.key(name)).collect();
                    keys.sort_unstable();
                    keys
                };
                if keys(&names) != keys(&copied) {
                    return Err(changed());
                }
            }
            for name in names {
                let child = left.stamp(&name)?.ok_or_else(changed)?;
                if child.inode.dev != source.inode.dev {
                    return Err(changed());
                }
                verify_tree(&left, &name, &right, &name, check)?;
            }
        }
        Kind::Symlink => {
            if rfs::readlinkat(&src.0, from, Vec::new())?
                != rfs::readlinkat(&dst.0, to, Vec::new())?
            {
                return Err(changed());
            }
        }
        Kind::Regular => {
            let mut left = src.open_file(from)?;
            let mut right = dst.open_file(to)?;
            if Stamp::of(&left.metadata()?)? != source || Stamp::of(&right.metadata()?)? != target {
                return Err(changed());
            }
            let mut a = vec![0; CHUNK.min(source.len as usize)];
            let mut b = vec![0; a.len()];
            let mut remaining = source.len;
            while remaining != 0 {
                check()?;
                let len = remaining.min(a.len() as u64) as usize;
                left.read_exact(&mut a[..len])?;
                right.read_exact(&mut b[..len])?;
                if a[..len] != b[..len] {
                    return Err(changed());
                }
                remaining -= len as u64;
            }
            if Stamp::of(&left.metadata()?)? != source || Stamp::of(&right.metadata()?)? != target {
                return Err(changed());
            }
        }
    }
    if src.stamp(from)? != Some(source) || dst.stamp(to)? != Some(target) {
        return Err(changed());
    }
    Ok(())
}
