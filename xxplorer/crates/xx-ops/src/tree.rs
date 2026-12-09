//! Native copy and verification beneath directory handles. No traversal follows a symlink.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, ensure};
use rustix::fs::{
    self as linux, AtFlags, Mode, OFlags, ResolveFlags, SeekFrom, Timespec, Timestamps, XattrFlags,
};
use rustix::io::Errno;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::quirks;

const CHUNK: usize = 1024 * 1024;

/// What a copy had to leave out because the destination can't store it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Dropped {
    /// The destination keeps no permission bits (chmod: ENOTSUP), e.g. a GVfs SMB share.
    pub modes: bool,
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
        match linux::fchmod(fd, Mode::from_bits_truncate(mode)) {
            Ok(()) => {}
            Err(Errno::OPNOTSUPP | Errno::NOSYS) => return Ok(false),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(linux::fstat(fd)?.st_mode & 0o777 == mode & 0o777)
}

/// The destination folder is on a GVfs FUSE mount, where `fsync` returns at once without
/// reaching the server's disk (`spikes/shares/RESULTS.md`, finding 3).
pub(crate) fn writes_cached(dir: &Path) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    let dev = meta.dev();
    let (major, minor) = (linux::major(dev), linux::minor(dev));
    fs::read_to_string("/proc/self/mountinfo").is_ok_and(|table| gvfs_device(&table, major, minor))
}

/// `mountinfo` has a `fuse.gvfsd-fuse` mount for device `major:minor`.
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

/// The destination refuses `RENAME_NOREPLACE` itself rather than the rename (kernel NFS).
fn no_replace_unsupported(err: Errno) -> bool {
    matches!(err, Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP)
}

/// No hard links on this filesystem (GVfs).
fn no_hardlinks(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error().map(Errno::from_raw_os_error),
        Some(Errno::PERM | Errno::OPNOTSUPP | Errno::NOSYS | Errno::MLINK)
    )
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
    match linux::symlinkat(OsStr::from_bytes(target), dir, name) {
        Ok(()) => Ok(()),
        Err(Errno::OPNOTSUPP | Errno::NOSYS | Errno::PERM) => Err(refused()),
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

    pub fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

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
        Self {
            changed: other.changed,
            ..self
        } == other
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

impl PinnedDir {
    pub fn resolve(path: &Path) -> anyhow::Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("Resolving {}", path.display()))?;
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
}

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
    pub(crate) fn from_file(file: File) -> io::Result<Self> {
        if !file.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(Self(file))
    }

    pub fn open_absolute(path: &Path) -> anyhow::Result<Self> {
        ensure!(path.is_absolute(), "Expected an absolute directory path");
        linux::openat2(
            linux::CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map(|fd| Self(fd.into()))
        .with_context(|| format!("Opening {}", path.display()))
    }

    pub fn open(&self, name: &OsStr) -> io::Result<Self> {
        let fd = linux::openat2(
            &self.0,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_XDEV,
        )?;
        Ok(Self(fd.into()))
    }

    pub fn inode(&self) -> io::Result<Inode> {
        self.0.metadata().map(|m| Inode::of(&m))
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        self.0.metadata()
    }

    pub fn create_file(&self, name: &OsStr) -> io::Result<File> {
        linux::openat(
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
        linux::mkdirat(&self.0, name, Mode::from_bits_truncate(mode))?;
        self.open(name)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }

    fn anchor(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd()))
    }

    pub fn path(&self, name: &OsStr) -> PathBuf {
        self.anchor().join(name)
    }

    pub fn stamp(&self, name: &OsStr) -> io::Result<Option<Stamp>> {
        match fs::symlink_metadata(self.path(name)) {
            Ok(meta) => Stamp::of(&meta).map(Some),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = fs::read_dir(self.anchor())?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort_unstable();
        Ok(names)
    }

    pub fn symlink(&self, name: &OsStr, path: &Path) -> io::Result<()> {
        make_symlink(path.as_os_str().as_bytes(), &self.0, name)
    }

    pub fn hardlink(&self, name: &OsStr, target: &Self, target_name: &OsStr) -> io::Result<()> {
        if quirks::has(quirks::NO_HARDLINK) {
            return Err(Errno::PERM.into());
        }
        linux::linkat(&self.0, name, &target.0, target_name, AtFlags::empty()).map_err(Into::into)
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
        let flags = linux::RenameFlags::NOREPLACE;
        let result = if quirks::has(quirks::NO_REPLACE_INVAL) {
            if target.stamp(target_name)?.is_some() {
                Err(Errno::EXIST)
            } else {
                Err(Errno::INVAL)
            }
        } else {
            linux::renameat_with(&self.0, name, &target.0, target_name, flags)
        };
        match result {
            Err(err) if no_replace_unsupported(err) => {}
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
            linux::mkdirat(&target.0, target_name, Mode::from_bits_truncate(0o700))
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
        match linux::renameat(&self.0, name, &target.0, target_name) {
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

    pub fn exchange(&self, name: &OsStr, target: &Self, target_name: &OsStr) -> io::Result<()> {
        if quirks::has(quirks::EXCHANGE_INVAL) {
            return Err(Errno::INVAL.into());
        }
        linux::renameat_with(
            &self.0,
            name,
            &target.0,
            target_name,
            linux::RenameFlags::EXCHANGE,
        )?;
        Ok(())
    }

    pub fn remove_empty(&self, name: &OsStr) -> io::Result<()> {
        linux::unlinkat(&self.0, name, AtFlags::REMOVEDIR).map_err(Into::into)
    }

    /// Remove a private staged copy without following directory links or mount points.
    pub fn remove_private(&self, name: &OsStr) -> io::Result<()> {
        self.remove_tree(name, true)
    }

    pub fn erase(&self, name: &OsStr) -> io::Result<()> {
        self.remove_tree(name, false)
    }

    fn remove_tree(&self, name: &OsStr, staged: bool) -> io::Result<()> {
        match fs::symlink_metadata(self.path(name)) {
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
                    dir.remove_tree(&child, staged)?;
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
        linux::unlinkat(&self.0, name, AtFlags::empty()).map_err(Into::into)
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        // NONBLOCK protects against a regular file exchanged for a FIFO before open.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        match linux::openat(&self.0, name, flags | OFlags::NOATIME, Mode::empty()) {
            Err(Errno::PERM) => linux::openat(&self.0, name, flags, Mode::empty())
                .map(Into::into)
                .map_err(Into::into),
            result => result.map(Into::into).map_err(Into::into),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Counts {
    pub entries: u64,
    pub bytes: u64,
    /// Disk space the regular files occupy (sparse holes excluded). Journals written before
    /// this field existed read it as 0 and fall back to `bytes`.
    #[serde(default)]
    pub allocated: u64,
}

pub(crate) fn scan(
    dir: &Dir,
    name: &OsStr,
    expected: Stamp,
    check: &mut impl FnMut(Counts) -> io::Result<()>,
) -> io::Result<Counts> {
    let regular = expected.kind == Kind::Regular;
    let mut counts = Counts {
        entries: 1,
        bytes: if regular { expected.len } else { 0 },
        allocated: if regular {
            fs::symlink_metadata(dir.path(name))?
                .blocks()
                .saturating_mul(512)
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
        for child in children.names()? {
            let meta = children.stamp(&child)?.ok_or_else(changed)?;
            // A nested mount can only be copied as a separate item. In particular it
            // must never become part of a source that a cross-device move removes.
            if meta.inode.dev != expected.inode.dev {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Folder contains a mounted filesystem",
                ));
            }
            let child_counts = scan(&children, &child, meta, check)?;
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

fn changed() -> io::Error {
    io::Error::other("Source changed during the operation")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    pub relative: Bytes,
    pub source: Stamp,
    pub staged: Stamp,
}

pub(crate) struct CopyHooks<'a> {
    pub before: &'a BTreeMap<PathBuf, Checkpoint>,
    pub progress: &'a mut dyn FnMut(u64) -> io::Result<()>,
    pub save: &'a mut dyn FnMut(Checkpoint) -> io::Result<()>,
    pub dropped: &'a mut Dropped,
}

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
            save: &mut |_| Ok(()),
            dropped: &mut Dropped::default(),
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
    (hooks.progress)(0)?;
    let meta = fs::symlink_metadata(src.path(from))?;
    if Stamp::of(&meta)? != expected {
        return Err(changed());
    }
    let staged = dst.stamp(to)?;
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
            let target = match staged {
                Some(stamp) if stamp.kind == Kind::Directory => {
                    let target = dst.open(to)?;
                    if target.inode()? != stamp.inode {
                        return Err(changed());
                    }
                    set_mode(&target.0, 0o700)?;
                    target
                }
                Some(_) => {
                    dst.remove_private(to)?;
                    dst.make(to).map_err(|err| name_error(err, to))?
                }
                None => dst.make(to).map_err(|err| name_error(err, to))?,
            };
            let names = source.names()?;
            for stale in target.names()? {
                if names.binary_search(&stale).is_err() {
                    target.remove_private(&stale)?;
                }
            }
            for child in names {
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
            apply_metadata(src, from, dst, to, &meta, Some(&target.0), hooks.dropped)?;
            target.sync()?;
        }
        Kind::Regular => {
            if staged.is_some() {
                dst.remove_private(to)?;
            }
            let mut source = src.open_file(from)?;
            if Stamp::of(&source.metadata()?)? != expected {
                return Err(changed());
            }
            let mut target: File = linux::openat(
                &dst.0,
                to,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_bits_truncate(0o600),
            )
            .map_err(|err| name_error(err.into(), to))?
            .into();
            copy_data(&mut source, &mut target, expected.len, &mut *hooks.progress)?;
            if Stamp::of(&source.metadata()?)? != expected {
                return Err(changed());
            }
            apply_metadata(src, from, dst, to, &meta, Some(&target), hooks.dropped)?;
            target.sync_all()?;
        }
        Kind::Symlink => {
            if staged.is_some() {
                dst.remove_private(to)?;
            }
            let target = linux::readlinkat(&src.0, from, Vec::new())?;
            make_symlink(target.as_bytes(), &dst.0, to)?;
            apply_metadata(src, from, dst, to, &meta, None, hooks.dropped)?;
        }
    }
    if src.stamp(from)? != Some(expected) {
        return Err(changed());
    }
    dst.sync()?;
    let staged = dst.stamp(to)?.ok_or_else(changed)?;
    (hooks.save)(Checkpoint {
        relative: Bytes(relative.to_owned()),
        source: expected,
        staged,
    })?;
    Ok(())
}

fn fallback(err: Errno) -> bool {
    matches!(
        err,
        Errno::OPNOTSUPP
            | Errno::XDEV
            | Errno::INVAL
            | Errno::NOSYS
            | Errno::NOTTY
            | Errno::PERM
            | Errno::BADF
    )
}

fn copy_data(
    source: &mut File,
    target: &mut File,
    len: u64,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    match linux::ioctl_ficlone(&*target, &*source) {
        Ok(()) => return progress(len),
        Err(err) if fallback(err) => {}
        Err(err) => return Err(err.into()),
    }

    let mut buf = Vec::new();
    let mut offset = 0;
    while offset < len {
        let data = match linux::seek(&*source, SeekFrom::Data(offset)) {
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
        let end = match linux::seek(&*source, SeekFrom::Hole(data)) {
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
        let mut range = true;
        while remaining > 0 {
            progress(0)?;
            let count = remaining.min(CHUNK as u64) as usize;
            let bytes = if range {
                match linux::copy_file_range(&*source, None, &*target, None, count) {
                    Ok(n) => n,
                    Err(err) if fallback(err) => {
                        range = false;
                        continue;
                    }
                    Err(err) => return Err(err.into()),
                }
            } else {
                if buf.is_empty() {
                    buf.resize(CHUNK, 0);
                }
                let data = &mut buf[..count];
                source.read_exact(data)?;
                target.write_all(data)?;
                count
            };
            if bytes == 0 {
                return Err(changed());
            }
            remaining -= bytes as u64;
            progress(bytes as u64)?;
        }
        offset = end;
    }
    target.set_len(len)
}

fn apply_metadata(
    src: &Dir,
    from: &OsStr,
    dst: &Dir,
    to: &OsStr,
    meta: &Metadata,
    file: Option<&File>,
    dropped: &mut Dropped,
) -> io::Result<()> {
    if let Some(file) = file
        && !set_mode(file, meta.mode() & 0o7777)?
    {
        dropped.modes = true;
    }
    let source = src.path(from);
    let target = dst.path(to);
    match linux::llistxattr_query(&source) {
        Ok(0) | Err(Errno::OPNOTSUPP) => {}
        Ok(count) => {
            let mut names = vec![0; count];
            let count = linux::llistxattr(&source, names.as_mut_slice())?;
            for name in names[..count]
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
            {
                let name = OsStr::from_bytes(name);
                let mut value = vec![0; linux::lgetxattr_query(&source, name)?];
                let count = linux::lgetxattr(&source, name, value.as_mut_slice())?;
                match linux::lsetxattr(&target, name, &value[..count], XattrFlags::empty()) {
                    Ok(()) => {}
                    // The destination keeps no extended attributes at all (an SFTP or SMB
                    // mount): the data and mode still copy. Other refusals stay errors.
                    Err(Errno::OPNOTSUPP | Errno::NOSYS) => break,
                    Err(err) => return Err(err.into()),
                }
            }
        }
        Err(err) => return Err(err.into()),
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
    match linux::utimensat(&dst.0, to, &times, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(()) => Ok(()),
        // A link's own times are cosmetic; some shares can't set them.
        Err(Errno::OPNOTSUPP | Errno::NOSYS | Errno::PERM) if file.is_none() => Ok(()),
        Err(err) => Err(err.into()),
    }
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
        for name in left.names()? {
            purge_verified(&left, &name, &right, &name, check)?;
        }
        left.sync()?;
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
        src.unlink(from)?;
    } else {
        return Err(changed());
    }
    src.sync()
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
            let names = left.names()?;
            if names != right.names()? {
                return Err(changed());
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
            if linux::readlinkat(&src.0, from, Vec::new())?
                != linux::readlinkat(&dst.0, to, Vec::new())?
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
