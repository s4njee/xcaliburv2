//! Extraction with frontend-selected restore policies and a confined default.

#[cfg(target_os = "linux")]
use super::selinux;
use super::transaction::Transaction;
use super::writers::{self, Writers};
use super::{Entry, EntryContent, Kind, backup, stripped};
use crate::Error;
use crate::ErrorKind;
use crate::downloaded::Mark;
use crate::error::{Context, Result, fail, require};
#[cfg(target_os = "macos")]
use crate::macos_metadata::Last;
use crate::manifest::{ExtractionDigest, VerifiedContent};
use crate::platform;
#[cfg(windows)]
use crate::platform::MetadataExt;
use crate::times::set_file_handle_times;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, OpenOptions};
use filetime::FileTime;
use std::collections::HashSet;
#[cfg(unix)]
use std::ffi::CString;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(target_os = "macos")]
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use xattr::FileExt;

#[cfg(target_os = "macos")]
fn no_xattr_error() -> i32 {
    libc::ENOATTR
}

#[cfg(all(unix, not(target_os = "macos")))]
fn no_xattr_error() -> i32 {
    libc::ENODATA
}

#[doc(hidden)]
pub fn check_symlink(path: &Path, target: &Path) -> Result<()> {
    let mut depth = crate::parent_of(path)
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .count();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) if super::safe_component(name) => depth += 1,
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => fail!(
                ErrorKind::UnsafePath {
                    entry: path.to_owned()
                },
                "refusing symlink {} -> {} outside extraction root",
                path.display(),
                target.display()
            ),
        }
    }
    Ok(())
}

/// The real path of a destination that may not exist yet.
fn resolve(root: &Path) -> Result<PathBuf> {
    let missing = |path: &Path| matches!(path.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound);
    let full = std::path::absolute(root)?;
    let existing = full
        .ancestors()
        .find(|path| !missing(path))
        .unwrap_or(&full);
    let rest = full.strip_prefix(existing).expect("an ancestor");
    if rest.components().any(|part| part == Component::ParentDir) {
        // Only the folders themselves can tell where it leads.
        fs::create_dir_all(&full)?;
        return Ok(fs::canonicalize(&full)?);
    }
    let existing = fs::canonicalize(existing)
        .with_context(|| format!("opening extraction directory {}", existing.display()))?;
    Ok(if rest.as_os_str().is_empty() {
        existing
    } else {
        existing.join(rest)
    })
}

pub struct Extractor {
    root: Destination,
    policy: ExtractPolicy,
    directories: DirectoryQueue,
    implicit_dirs: HashSet<PathBuf>,
    published_files: Option<HashSet<PathBuf>>,
    links: Vec<DeferredLink>,
    checked_links: Vec<CheckedLink>,
    transaction: Option<Transaction>,
    /// Everything goes to a private folder, which this moves into place at the end. Then `root` is
    /// that folder and `transaction` is not used.
    /// Dropped before the folder that they write to is removed.
    writers: Option<Writers>,
    keep_set_id: bool,
    /// Whether symlinks may lead out of the destination. Nothing is reached through them either way.
    links_out: bool,
    staged: Option<Transaction>,
    /// The folder of the last entry. Opening every folder on the way to each file again took more
    /// time than writing small files.
    folder: Option<(PathBuf, Arc<Dir>)>,
    mark: Option<Mark>,
    /// The device and inode of the archive being read, which no entry may replace.
    archive: Option<(u64, u64)>,
    /// How many entries the destination could not give all their attributes.
    without_attributes: std::cell::Cell<u64>,
    /// How many should have gone to another owner, or kept their setuid or setgid bit, and could not.
    without_owner: std::cell::Cell<u64>,
    without_set_id: std::cell::Cell<u64>,
    /// What gets an ACL or flags against changes at the end.
    #[cfg(target_os = "macos")]
    last: std::collections::BTreeMap<PathBuf, PutOff>,
}

#[cfg(target_os = "macos")]
struct PutOff {
    device: u64,
    inode: u64,
    directory: bool,
    mode: u32,
    last: Last,
}

struct DeferredLink {
    path: PathBuf,
    target: PathBuf,
    original: Option<Metadata>,
}

struct CheckedLink {
    path: PathBuf,
    target: PathBuf,
    entry: Entry,
    restore: Restore,
    digest: ExtractionDigest,
}

// Only xct's explicit --absolute-names opt-in selects ambient operations.
pub enum Destination {
    Confined(Dir),
    Ambient(PathBuf),
}

// A private directory in the destination's filesystem. Keep it anchored
// to the same parent descriptor used for publication.
struct Replacement {
    parent: Dir,
    name: OsString,
    staging: Dir,
}

impl Replacement {
    fn new(parent: Dir) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            crate::check_interrupt()?;
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = OsString::from(format!(".xc-replace-{}-{sequence}", std::process::id()));
            #[cfg(unix)]
            let created = {
                use cap_std::fs::{DirBuilder, DirBuilderExt};
                let mut builder = DirBuilder::new();
                builder.mode(0o700);
                parent.create_dir_with(&name, &builder)
            };
            #[cfg(windows)]
            let created = platform::create_private_directory(&parent, &name);
            match created {
                Ok(()) => match open_directory(&parent, Path::new(&name)) {
                    Ok(directory) => {
                        return Ok(Self {
                            parent,
                            name,
                            staging: Dir::from_std_file(directory),
                        });
                    }
                    Err(error) => {
                        let _ = parent.remove_dir(&name);
                        return Err(error);
                    }
                },
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn open(&self, mode: u32) -> io::Result<File> {
        open_file(&self.staging, Path::new("member"), false, mode)
    }

    /// Make a pipe or a device where a file would be.
    #[cfg(unix)]
    fn make_node(&self, mode: libc::mode_t, device: libc::dev_t) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        // SAFETY: the folder is open, and the name ends in a zero.
        let made =
            unsafe { libc::mknodat(self.staging.as_raw_fd(), c"member".as_ptr(), mode, device) };
        // Nobody else can get into this folder, so its path leads to it.
        #[cfg(not(target_os = "linux"))]
        let made = {
            let mut path = rustix::fs::getpath(&self.staging)?.into_bytes();
            path.extend_from_slice(b"/member");
            let path = CString::new(path)?;
            // SAFETY: the path ends in a zero.
            unsafe {
                if mode & libc::S_IFMT == libc::S_IFIFO {
                    libc::mkfifo(path.as_ptr(), mode & 0o7777)
                } else {
                    libc::mknod(path.as_ptr(), mode, device)
                }
            }
        };
        if made != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(unix)]
    fn publish(&self, leaf: &Path, original: Option<&Metadata>) -> io::Result<()> {
        use cap_std::fs::MetadataExt;
        crate::check_interrupt()?;
        let Some(original) = original else {
            return self.publish_new(leaf);
        };
        let current = self.parent.symlink_metadata(leaf)?;
        if current.dev() != original.dev()
            || current.ino() != original.ino()
            || current.ctime() != original.ctime()
            || current.ctime_nsec() != original.ctime_nsec()
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination changed during extraction",
            ));
        }
        if original.is_dir() {
            self.parent.remove_dir(leaf)?;
            return self.publish_new(leaf);
        }
        self.staging.rename("member", &self.parent, leaf)
    }

    #[cfg(windows)]
    fn publish(&self, leaf: &Path, original: Option<&Metadata>) -> io::Result<()> {
        crate::check_interrupt()?;
        if original.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "replacing an existing entry on Windows requires extraction recovery",
            ));
        }
        self.publish_new(leaf)
    }

    fn publish_new(&self, leaf: &Path) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
        match rustix::fs::renameat_with(
            &self.staging,
            "member",
            &self.parent,
            leaf,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) => return Ok(()),
            Err(
                rustix::io::Errno::NOSYS | rustix::io::Errno::INVAL | rustix::io::Errno::NOTSUP,
            ) => {}
            Err(error) => return Err(error.into()),
        }
        #[cfg(unix)]
        {
            self.staging.hard_link("member", &self.parent, leaf)
        }
        #[cfg(windows)]
        {
            platform::rename_checked(&self.staging, Path::new("member"), &self.parent, leaf, None)
        }
    }

    fn publish_link(&self, leaf: &Path, original: &Metadata) -> io::Result<()> {
        #[cfg(unix)]
        use cap_std::fs::MetadataExt;
        let current = self.parent.symlink_metadata(leaf)?;
        // Publishing a target or staging an alias can change the old inode's ctime.
        if (current.dev(), current.ino()) != (original.dev(), original.ino())
            || current.modified()? != original.modified()?
            || (current.len(), current.mode(), current.uid(), current.gid())
                != (
                    original.len(),
                    original.mode(),
                    original.uid(),
                    original.gid(),
                )
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination changed during extraction",
            ));
        }
        self.publish(leaf, Some(&current))
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        let _ = self.staging.remove_file("member");
        let _ = self.parent.remove_dir(&self.name);
    }
}

impl Destination {
    pub(crate) fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        match self {
            #[cfg(unix)]
            Self::Confined(dir) => dir.symlink_metadata(path),
            #[cfg(windows)]
            Self::Confined(dir) => platform::relative_metadata(dir, path),
            Self::Ambient(base) => platform::cap_metadata(&base.join(path), false),
        }
    }

    pub(crate) fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        match self {
            Self::Confined(dir) => dir.read_link_contents(path),
            Self::Ambient(base) => fs::read_link(base.join(path)),
        }
    }

    pub(crate) fn open_for_comparison(&self, path: &Path) -> io::Result<File> {
        let Self::Confined(dir) = self else {
            return Err(io::Error::other("comparison needs a confined destination"));
        };
        open_comparison_file(dir, path)
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        match self {
            Self::Confined(dir) => dir.metadata(path),
            Self::Ambient(base) => platform::cap_metadata(&base.join(path), true),
        }
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Confined(dir) => dir.create_dir(path),
            #[cfg(windows)]
            Self::Confined(dir) => platform::create_relative_directory(dir, path),
            Self::Ambient(base) => fs::create_dir(base.join(path)),
        }
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Confined(dir) => dir.create_dir_all(path),
            #[cfg(windows)]
            Self::Confined(dir) => platform::create_relative_directories(dir, path),
            Self::Ambient(base) => fs::create_dir_all(base.join(path)),
        }
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::Confined(dir) => dir.remove_dir_all(path),
            Self::Ambient(base) => fs::remove_dir_all(base.join(path)),
        }
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::Confined(dir) => dir.remove_dir(path),
            Self::Ambient(base) => fs::remove_dir(base.join(path)),
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::Confined(dir) => dir.remove_file(path),
            Self::Ambient(base) => fs::remove_file(base.join(path)),
        }
    }

    fn open_dir(&self, path: &Path) -> io::Result<Dir> {
        match self {
            #[cfg(unix)]
            Self::Confined(dir) => dir.open_dir(path),
            #[cfg(windows)]
            Self::Confined(dir) => open_directory(dir, path).map(Dir::from_std_file),
            Self::Ambient(base) => Dir::open_ambient_dir(base.join(path), ambient_authority()),
        }
    }

    fn open_directory(&self, path: &Path) -> io::Result<File> {
        match self {
            Self::Confined(dir) => open_directory(dir, path),
            #[cfg(unix)]
            Self::Ambient(base) => {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(base.join(path))
            }
            #[cfg(windows)]
            Self::Ambient(base) => {
                let path = base.join(path);
                let parent = Dir::open_ambient_dir(crate::parent_of(&path), ambient_authority())?;
                open_directory(&parent, Path::new(path.file_name().unwrap_or_default()))
            }
        }
    }

    fn open_file(&self, path: &Path, in_place: bool, mode: u32) -> io::Result<File> {
        match self {
            Self::Confined(dir) => open_file(dir, path, in_place, mode),
            #[cfg(unix)]
            Self::Ambient(base) => {
                use std::os::unix::fs::OpenOptionsExt;
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(!in_place)
                    .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                    .mode(mode)
                    .open(base.join(path))
            }
            #[cfg(windows)]
            Self::Ambient(base) => {
                let path = base.join(path);
                let parent = Dir::open_ambient_dir(crate::parent_of(&path), ambient_authority())?;
                open_file(
                    &parent,
                    Path::new(path.file_name().unwrap_or_default()),
                    in_place,
                    mode,
                )
            }
        }
    }

    #[cfg(unix)]
    fn symlink_contents(&self, target: &Path, path: &Path) -> io::Result<()> {
        match self {
            Self::Confined(dir) => symlink_at(dir, target, path),
            Self::Ambient(base) => std::os::unix::fs::symlink(target, base.join(path)),
        }
    }

    fn hard_link(&self, target: &Path, path: &Path) -> io::Result<()> {
        match self {
            Self::Confined(dir) => hard_link_at(dir, target, dir, path),
            Self::Ambient(base) => fs::hard_link(base.join(target), base.join(path)),
        }
    }

    fn backup(
        &self,
        policy: &backup::Policy,
        path: &Path,
        #[cfg(windows)] archive: Option<(u64, u64)>,
    ) -> Result<Option<backup::Saved>> {
        match self {
            #[cfg(unix)]
            Self::Confined(dir) => policy.make(dir, path, false),
            #[cfg(windows)]
            Self::Confined(dir) => {
                policy.make_checked_identity(dir, path, false, |_, _, metadata| {
                    if archive == Some(cap_identity(metadata)) {
                        return Err(Error::new(
                            ErrorKind::UnsafePath {
                                entry: path.to_owned(),
                            },
                            "extraction would replace the input archive",
                        ));
                    }
                    Ok(())
                })
            }
            Self::Ambient(_) => {
                let Some(leaf) = path.file_name() else {
                    // A root, "." or ".." names a directory, which is never backed up.
                    return Ok(None);
                };
                let parent_path = crate::parent_of(path);
                let parent = match self.open_dir(parent_path) {
                    Ok(parent) => parent,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(error) => return Err(error.into()),
                };
                let mut saved = policy.make(&parent, Path::new(leaf), false)?;
                if let Some(saved) = &mut saved {
                    saved.original_path = path.to_owned();
                    if parent_path != Path::new(".") {
                        saved.backup_path = parent_path.join(&saved.backup_path);
                    }
                }
                Ok(saved)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Existing {
    #[default]
    Replace,
    Overwrite,
    NoOverwriteDir,
    UnlinkFirst,
    KeepOld,
    SkipOld,
    KeepNewer,
}

impl Existing {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Replace => "--overwrite-dir",
            Self::Overwrite => "--overwrite",
            Self::NoOverwriteDir => "--no-overwrite-dir",
            Self::UnlinkFirst => "--unlink-first",
            Self::KeepOld => "--keep-old-files",
            Self::SkipOld => "--skip-old-files",
            Self::KeepNewer => "--keep-newer-files",
        }
    }
}

#[derive(Clone)]
pub struct ExtractPolicy {
    pub existing: Existing,
    pub gnu: bool,
    pub absolute_names: bool,
    pub recursive_unlink: bool,
    pub keep_directory_symlink: bool,
    pub delay_directories: bool,
    pub top_level: Option<PathBuf>,
    pub backup: Option<backup::Policy>,
    pub umask: Option<u32>,
    pub preserve_permissions: bool,
    pub special_permissions: bool,
    pub restore_times: bool,
    pub report_timestamp: Option<fn(&Path, FileTime)>,
    pub report_xattr_write: bool,
    pub strip: usize,
}

#[derive(Default)]
pub struct ExtractOutcome {
    pub newer: bool,
    pub skipped_existing: bool,
    pub backed_up: Option<(PathBuf, PathBuf)>,
}

#[derive(Debug)]
pub struct DestinationError {
    path: PathBuf,
    operation: &'static str,
    source: io::Error,
}

impl std::fmt::Display for DestinationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = self.source.to_string();
        let suffix = self
            .source
            .raw_os_error()
            .map(|no| format!(" (os error {no})"));
        let reason = suffix
            .as_deref()
            .and_then(|suffix| reason.strip_suffix(suffix))
            .unwrap_or(&reason);
        if self.operation.is_empty() {
            write!(f, "{}: {reason}", self.path.display())
        } else {
            write!(f, "{}: {}: {reason}", self.path.display(), self.operation)
        }
    }
}

impl std::error::Error for DestinationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn at_destination<T>(result: io::Result<T>, path: &Path, operation: &'static str) -> Result<T> {
    result.map_err(|source| {
        // cap-std's own refusal to follow a path out of the destination has no system error code.
        let kind = match (source.kind(), source.raw_os_error()) {
            (io::ErrorKind::PermissionDenied, None) => Some(ErrorKind::UnsafePath {
                entry: path.to_owned(),
            }),
            // An unsupported filesystem operation says nothing about the archive format.
            (io::ErrorKind::Unsupported, os_error) => Some(ErrorKind::Io {
                path: Some(path.to_owned()),
                op: Some(operation),
                os_error,
            }),
            _ => None,
        };
        let error = Error::from(anyhow::Error::new(DestinationError {
            path: path.to_owned(),
            operation,
            source,
        }));
        if let Some(kind) = kind {
            error.with_kind(kind)
        } else {
            error
        }
    })
}

struct DirectoryRestore {
    path: PathBuf,
    device: u64,
    inode: u64,
    entry: Entry,
    restore: Restore,
}

/// Directories whose metadata is restored once their contents are written,
/// in the order they were queued. `paths` mirrors the queued paths so that
/// queueing or unlinking a directory scans the queue only when that path is
/// really in it: a scan per new directory made extracting a tree with many
/// directories quadratic (472k directories took over an hour).
#[derive(Default)]
struct DirectoryQueue {
    queue: Vec<DirectoryRestore>,
    paths: HashSet<PathBuf>,
}

impl DirectoryQueue {
    /// Queue a directory, replacing an earlier entry for the same path.
    fn push(&mut self, directory: DirectoryRestore) {
        if !self.paths.insert(directory.path.clone()) {
            self.queue.retain(|queued| queued.path != directory.path);
        }
        self.queue.push(directory);
    }

    /// Drop `path`, and with `recursive` everything beneath it.
    fn remove(&mut self, path: &Path, recursive: bool) {
        if recursive {
            self.queue.retain(|queued| !queued.path.starts_with(path));
            self.paths.retain(|queued| !queued.starts_with(path));
        } else if self.paths.remove(path) {
            self.queue.retain(|queued| queued.path != path);
        }
    }

    fn take(&mut self) -> Vec<DirectoryRestore> {
        self.paths.clear();
        std::mem::take(&mut self.queue)
    }

    /// Remove and return, in queue order, the directories `apply` selects.
    fn take_where(
        &mut self,
        mut apply: impl FnMut(&DirectoryRestore) -> bool,
    ) -> Vec<DirectoryRestore> {
        let (taken, keep) = std::mem::take(&mut self.queue)
            .into_iter()
            .partition::<Vec<_>, _>(|queued| apply(queued));
        for queued in &taken {
            self.paths.remove(&queued.path);
        }
        self.queue = keep;
        taken
    }
}

#[derive(Default)]
pub struct Restore {
    /// Go on when the destination can't hold an attribute or an owner, and count the entry.
    pub(crate) lenient: bool,
    pub owner: Option<(u32, u32)>,
    /// Make a pipe or a device instead of a file, of this type and number.
    #[cfg(unix)]
    pub(crate) node: Option<(libc::mode_t, libc::dev_t)>,
    pub xattrs: Vec<(OsString, Vec<u8>)>,
    pub clear_xattrs: Vec<OsString>,
    #[cfg(target_os = "linux")]
    pub(crate) selinux: Option<Vec<u8>>,
    #[cfg(all(target_os = "macos", feature = "libarchive"))]
    pub(crate) macos_metadata: Option<Vec<u8>>,
    #[cfg(target_os = "macos")]
    pub(crate) bsd_flags: Option<u32>,
    /// Take away the ACL that the folder gave it.
    #[cfg(target_os = "macos")]
    pub(crate) clear_acl: bool,
    #[cfg(target_os = "macos")]
    pub(crate) created: Option<FileTime>,
    #[cfg(target_os = "macos")]
    pub(crate) last: Last,
}

impl Restore {
    /// Nothing but the mode and time in the entry itself.
    fn is_plain(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.selinux.is_some() {
            return false;
        }
        #[cfg(all(target_os = "macos", feature = "libarchive"))]
        if self.macos_metadata.is_some() {
            return false;
        }
        #[cfg(target_os = "macos")]
        if self.bsd_flags.is_some()
            || self.clear_acl
            || self.created.is_some()
            || !self.last.is_empty()
        {
            return false;
        }
        self.owner.is_none()
            && !self.has_node()
            && self.xattrs.is_empty()
            && self.clear_xattrs.is_empty()
    }

    fn has_node(&self) -> bool {
        #[cfg(unix)]
        {
            self.node.is_some()
        }
        #[cfg(windows)]
        {
            false
        }
    }
}

/// The contents of a small file.
fn contents(entry: &Entry, data: &mut dyn EntryContent) -> Result<Vec<u8>> {
    // One more, to see that it ends there.
    let mut contents = vec![0; entry.size as usize + 1];
    let mut filled = 0;
    while filled < contents.len() {
        match data.read(&mut contents[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => crate::check_interrupt()?,
            Err(error) => return Err(error.into()),
        }
    }
    if filled as u64 != entry.size {
        return Err(wrong_size(entry));
    }
    contents.truncate(filled);
    Ok(contents)
}

fn wrong_size(entry: &Entry) -> Error {
    Error::corrupt(format!(
        "incorrect uncompressed size for {}",
        entry.path.display()
    ))
    .at_member(&entry.path)
}

impl Extractor {
    pub(crate) fn recover(root: &Path) -> Result<()> {
        Transaction::recover(root)
    }

    pub(crate) fn transactional(root: &Path, overwrite: bool, strip: usize) -> Result<Self> {
        let mut transaction = Transaction::begin(root)?;
        transaction.create_destination()?;
        let mut extractor = Self::new(root, overwrite, false, strip)?;
        extractor.transaction = Some(transaction);
        Ok(extractor)
    }

    /// Before anything is extracted: if the destination is empty, build everything out of sight and
    /// move it there when it is complete. With the path of the destination, use several threads.
    pub(crate) fn publish_at_once(&mut self, threads: Option<&Path>) -> Result<()> {
        if let Some(transaction) = &self.transaction
            && let Some(tree) = transaction.stage_tree()?
        {
            self.root = Destination::Confined(tree);
            self.staged = self.transaction.take();
            self.writers = threads.and_then(Writers::new);
        }
        Ok(())
    }

    /// Whether nothing appears in the destination before [`Self::complete`].
    pub(crate) fn is_out_of_sight(&self) -> bool {
        self.staged.is_some()
    }

    /// Like [`Self::transactional`], for a destination that others may be extracting to. Where no
    /// journal can be kept, extract without one.
    pub(crate) fn undoable(root: &Path, overwrite: bool, strip: usize) -> Result<Self> {
        let resolved = resolve(root)?;
        let mut transaction = Transaction::begin_shared(&resolved)?;
        match &mut transaction {
            Some(transaction) => transaction.create_destination()?,
            None => fs::create_dir_all(root)?,
        }
        let mut extractor = Self::new(&resolved, overwrite, false, strip)?;
        extractor.transaction = transaction;
        Ok(extractor)
    }

    /// Undo what extractions to `root` that were killed left there, or above it.
    pub(crate) fn recover_killed(root: &Path) -> Result<()> {
        Transaction::recover_idle(&resolve(root)?)
    }

    /// Undo everything, and tell whether that was possible.
    pub(crate) fn rollback(&mut self) -> Result<bool> {
        self.writers = None;
        let Some(transaction) = self.transaction.take().or_else(|| self.staged.take()) else {
            return Ok(false);
        };
        transaction.abort()?;
        Ok(true)
    }

    pub(crate) fn commit_member(&mut self) -> Result<()> {
        if let Some(transaction) = &mut self.transaction {
            transaction.checkpoint()?;
        }
        Ok(())
    }

    pub(crate) fn rollback_member(&mut self) -> Result<()> {
        if let Some(transaction) = &mut self.transaction {
            transaction.rollback_member()?;
        }
        Ok(())
    }

    /// The entries that were extracted without all of their attributes, because the destination
    /// doesn't take them.
    pub(crate) fn without_attributes(&self) -> u64 {
        self.without_attributes.get()
    }

    /// Entries that could not get their owner, and those that lost a setuid or setgid bit for it.
    pub(crate) fn without_owner(&self) -> (u64, u64) {
        (self.without_owner.get(), self.without_set_id.get())
    }

    pub fn destination(&self) -> (&Destination, usize) {
        (&self.root, self.policy.strip)
    }

    /// Give every extracted file the mark of the downloaded archive it came from.
    pub(crate) fn mark_downloaded(&mut self, mark: Option<Mark>) {
        self.mark = mark;
    }

    /// Refuse to replace the archive being read.
    pub(crate) fn protect_archive(&mut self, archive: Option<(u64, u64)>) {
        self.archive = archive;
        #[cfg(windows)]
        if let Some(transaction) = &mut self.transaction {
            transaction.protect_archive(archive);
        }
    }

    /// Whether what the next entries replace is kept under a backup name.
    pub(crate) fn keep_backups(&mut self, keep: bool) {
        self.policy.backup = keep.then(backup::Policy::keep_previous);
    }

    /// Whether the next entries keep their setuid and setgid bits.
    pub(crate) fn keep_set_id(&mut self, keep: bool) {
        self.keep_set_id = keep;
    }

    /// Whether the next symlinks may be absolute or lead out of the destination. Only for a confined
    /// destination, whose folders are opened without leaving it whatever links are there.
    pub(crate) fn allow_links_out(&mut self, allow: bool) {
        debug_assert!(matches!(self.root, Destination::Confined(_)));
        self.links_out = allow;
    }

    pub fn new(
        root: &Path,
        overwrite: bool,
        preserve_permissions: bool,
        strip: usize,
    ) -> Result<Self> {
        Self::with_policy(
            root,
            ExtractPolicy {
                existing: if overwrite {
                    Existing::Replace
                } else {
                    Existing::KeepOld
                },
                gnu: false,
                absolute_names: false,
                recursive_unlink: false,
                keep_directory_symlink: false,
                delay_directories: true,
                top_level: None,
                backup: None,
                umask: None,
                preserve_permissions,
                special_permissions: false,
                restore_times: true,
                report_timestamp: None,
                report_xattr_write: false,
                strip,
            },
        )
    }

    pub fn with_policy(root: &Path, policy: ExtractPolicy) -> Result<Self> {
        // A top-level path supplied explicitly on the CLI is a destination,
        // like -C. Only the input names below that destination are untrusted.
        let external_top = policy.top_level.as_deref().filter(|path| {
            path.components()
                .any(|component| matches!(component, Component::RootDir | Component::ParentDir))
        });
        let ambient = external_top.map_or_else(|| root.to_owned(), |top| root.join(top));
        if external_top.is_some() {
            fs::create_dir_all(&ambient)
                .with_context(|| format!("creating {}", ambient.display()))?;
        }
        let mut root = Dir::open_ambient_dir(&ambient, ambient_authority())
            .with_context(|| format!("opening extraction directory {}", ambient.display()))?;
        let mut implicit_dirs = HashSet::new();
        if let Some(top) = policy.top_level.as_ref().filter(|_| external_top.is_none()) {
            let mut created_top = false;
            for segment in top.iter() {
                match root.create_dir(segment) {
                    Ok(()) => {
                        created_top = true;
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        created_top = false;
                    }
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("creating top-level directory {}", top.display())
                        });
                    }
                }
                root =
                    Dir::from_std_file(open_directory(&root, Path::new(segment)).with_context(
                        || format!("opening top-level directory {}", top.display()),
                    )?);
            }
            if created_top {
                implicit_dirs.insert(PathBuf::from("."));
            }
        }
        let root =
            if policy.absolute_names {
                Destination::Ambient(fs::canonicalize(&ambient).with_context(|| {
                    format!("resolving extraction directory {}", ambient.display())
                })?)
            } else {
                Destination::Confined(root)
            };
        let published_files =
            (!policy.gnu && !policy.absolute_names && policy.existing == Existing::Replace)
                .then(HashSet::new);
        Ok(Self {
            root,
            policy,
            directories: DirectoryQueue::default(),
            implicit_dirs,
            published_files,
            links: Vec::new(),
            checked_links: Vec::new(),
            transaction: None,
            writers: None,
            keep_set_id: false,
            links_out: false,
            staged: None,
            folder: None,
            mark: None,
            archive: None,
            without_attributes: Default::default(),
            without_owner: Default::default(),
            without_set_id: Default::default(),
            #[cfg(target_os = "macos")]
            last: Default::default(),
        })
    }

    fn member_path(&self, original: &Path) -> Result<Option<PathBuf>> {
        if self.policy.absolute_names {
            return Ok(Some(original.to_owned()));
        }
        let relative = stripped(original, self.policy.strip)?;
        if let Some(top) = &self.policy.top_level {
            let relative = relative.unwrap_or_default();
            return Ok(Some(
                relative.strip_prefix(top).unwrap_or(&relative).to_owned(),
            ));
        }
        Ok(relative)
    }

    fn display_path(&self, path: &Path) -> PathBuf {
        self.policy.top_level.as_ref().map_or_else(
            || path.to_owned(),
            |top| {
                if path == Path::new(".") {
                    top.clone()
                } else {
                    top.join(path)
                }
            },
        )
    }

    /// What is at `path` in the destination, when every entry before is there.
    pub(crate) fn look(&mut self, path: &Path) -> Result<io::Result<Metadata>> {
        if let Some(writers) = &mut self.writers {
            writers.settle(path)?;
        }
        Ok(match self.folder(path) {
            Some((dir, leaf)) => dir.symlink_metadata(leaf),
            None => self.root.symlink_metadata(path),
        })
    }

    /// The open folder that holds `path`, and the last part of `path`. None if it can't be
    /// opened; the operation on the whole path then tells why.
    fn folder<'a>(&mut self, path: &'a Path) -> Option<(Arc<Dir>, &'a Path)> {
        let Destination::Confined(root) = &self.root else {
            return None;
        };
        let leaf = Path::new(path.file_name()?);
        let parent = crate::parent_of(path);
        if let Some((last, dir)) = &self.folder
            && last == parent
        {
            return Some((dir.clone(), leaf));
        }
        #[cfg(unix)]
        let dir = root.open_dir(parent).ok()?;
        #[cfg(windows)]
        let dir = Dir::from_std_file(open_directory(root, parent).ok()?);
        let dir = Arc::new(dir);
        self.folder = Some((parent.to_owned(), dir.clone()));
        Some((dir, leaf))
    }

    fn existing_entry(&mut self, path: &Path) -> io::Result<Option<cap_std::fs::Metadata>> {
        let metadata = match self.folder(path) {
            Some((dir, leaf)) => dir.symlink_metadata(leaf),
            None => self.root.symlink_metadata(path),
        };
        match metadata {
            Ok(meta) => Ok(Some(meta)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn create_parents(&mut self, path: &Path) -> io::Result<()> {
        if self.policy.existing != Existing::NoOverwriteDir {
            return self.root.create_dir_all(path);
        }
        let mut prefix = PathBuf::new();
        for name in path.iter() {
            prefix.push(name);
            match self.root.create_dir(&prefix) {
                Ok(()) => {
                    self.implicit_dirs.insert(prefix.clone());
                }
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && self.root.metadata(&prefix)?.is_dir() => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn place_parents(&mut self, path: &Path) -> io::Result<()> {
        if self.folder.as_ref().is_some_and(|(last, _)| last == path) {
            return Ok(());
        }
        match &mut self.transaction {
            Some(transaction) => transaction.create_parents(path).map_err(transaction_io),
            None => self.create_parents(path),
        }
    }

    fn unlink(&mut self, path: &Path, directory: bool, recursive: bool) -> io::Result<()> {
        self.folder = None;
        let result = if let Some(transaction) = &mut self.transaction {
            transaction.save(path, directory).map_err(transaction_io)
        } else if directory && recursive {
            self.root.remove_dir_all(path)
        } else if directory {
            self.root.remove_dir(path)
        } else {
            self.root.remove_file(path)
        };
        match result {
            Ok(()) => {
                self.links.retain(|link| {
                    link.path != path && !(recursive && link.path.starts_with(path))
                });
                self.checked_links.retain(|link| {
                    link.path != path && !(recursive && link.path.starts_with(path))
                });
                self.directories.remove(path, recursive);
                self.implicit_dirs
                    .retain(|dir| dir != path && !(recursive && dir.starts_with(path)));
                if let Some(files) = &mut self.published_files {
                    files.remove(path);
                    if recursive {
                        files.retain(|file| !file.starts_with(path));
                    }
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    pub fn entry(&mut self, entry: &Entry, mut data: &mut dyn Read) -> Result<()> {
        self.entry_with(entry, &mut data, Restore::default())
    }

    pub fn entry_with(
        &mut self,
        entry: &Entry,
        data: &mut dyn EntryContent,
        restore: Restore,
    ) -> Result<()> {
        self.restore_entry(entry, data, restore).map(drop)
    }

    pub fn restore_entry(
        &mut self,
        entry: &Entry,
        data: &mut dyn EntryContent,
        restore: Restore,
    ) -> Result<ExtractOutcome> {
        let result = self.restore_one(entry, data, restore)?;
        if !self.checked_links.is_empty()
            && let Some(path) = self.member_path(&entry.path)?
            && self.checked_links.iter().any(|link| link.target == path)
        {
            self.finish_checked_links(false)?;
        }
        Ok(result)
    }

    fn restore_one(
        &mut self,
        entry: &Entry,
        data: &mut dyn EntryContent,
        restore: Restore,
    ) -> Result<ExtractOutcome> {
        crate::check_interrupt()?;
        let Some(path) = self.member_path(&entry.path)? else {
            return Ok(ExtractOutcome::default());
        };
        if let Some(writers) = &mut self.writers {
            if matches!(entry.kind, Kind::Hardlink(_)) {
                writers.wait()?;
            }
            writers.settle(&path)?;
        }
        let empty = path.as_os_str().is_empty();
        if empty && self.policy.top_level.is_none() {
            if !matches!(entry.kind, Kind::Directory) {
                return Err(Error::corrupt("empty archive file name"));
            }
            return Ok(ExtractOutcome::default());
        }
        let path = if empty { PathBuf::from(".") } else { path };
        let visible = self.display_path(&path);
        #[cfg(all(target_os = "macos", feature = "libarchive"))]
        let restore = {
            let mut restore = restore;
            if matches!(entry.kind, Kind::File | Kind::Directory) {
                restore.macos_metadata = data.take_macos_metadata();
            }
            restore
        };
        if empty && !matches!(entry.kind, Kind::Directory) {
            if !self.policy.delay_directories {
                self.restore_directories(Some(&path))?;
            }
            return at_destination(
                Err(io::Error::from_raw_os_error(libc::EEXIST)),
                &visible,
                "Cannot open",
            );
        }
        let hardlink = match &entry.kind {
            Kind::Symlink(target) => {
                if !self.policy.absolute_names && !self.links_out {
                    check_symlink(&path, target)?;
                }
                None
            }
            Kind::Hardlink(target) => {
                let stripped = self.member_path(target)?.with_context(|| {
                    format!("hardlink target {} was stripped", target.display())
                })?;
                if stripped.as_os_str().is_empty() || stripped == path {
                    return Err(Error::corrupt(format!(
                        "invalid hardlink target for {}",
                        entry.path.display()
                    ))
                    .at_member(&entry.path));
                }
                Some(stripped)
            }
            Kind::Unsupported => fail!(
                ErrorKind::UnsupportedFormat,
                "unsupported entry type: {}",
                entry.path.display()
            ),
            _ => None,
        };
        if !self.policy.delay_directories {
            self.restore_directories(Some(&path))?;
        }
        if self.archive.is_some()
            && self.policy.existing == Existing::Replace
            && let Some(existing) = self.existing_entry(&path).ok().flatten()
            && self.archive == Some(cap_identity(&existing))
        {
            fail!(
                ErrorKind::UnsafePath {
                    entry: entry.path.clone()
                },
                "extraction would replace the input archive"
            );
        }
        if let (Some(target), Some(digest)) = (hardlink.as_ref(), data.extraction_digest())
            && matches!(self.root, Destination::Confined(_))
            && (self.policy.existing == Existing::Replace || self.existing_entry(&path)?.is_none())
            && matches!(
                self.root.symlink_metadata(target),
                Err(error) if error.kind() == io::ErrorKind::NotFound
            )
        {
            self.forget_links(&path);
            self.checked_links.push(CheckedLink {
                path,
                target: target.clone(),
                entry: entry.clone(),
                restore,
                digest: digest.clone(),
            });
            return Ok(ExtractOutcome::default());
        }
        if self.policy.backup.is_some() {
            self.folder = None;
        }
        let saved = if let Some(backup) = self.policy.backup.as_ref().filter(|policy| {
            !(policy.saves_directories()
                && matches!(entry.kind, Kind::Directory)
                && self
                    .root
                    .symlink_metadata(&path)
                    .is_ok_and(|meta| meta.is_dir()))
        }) {
            let before = if let Some(transaction) = &mut self.transaction {
                let Destination::Confined(root) = &self.root else {
                    unreachable!("transactional extraction is confined");
                };
                backup.make_checked_identity(root, &path, false, |backup, _, metadata| {
                    transaction.record_backup(&path, backup, metadata)
                })
            } else {
                self.root.backup(
                    backup,
                    &path,
                    #[cfg(windows)]
                    self.archive,
                )
            }
            .map_err(transaction_io);
            at_destination(before, &visible, "Was unable to backup this file")?
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let (last, restore) = {
            let mut restore = restore;
            (std::mem::take(&mut restore.last), restore)
        };
        let written = self.write_entry(&path, &visible, entry, data, restore, hardlink);
        #[cfg(target_os = "macos")]
        if let Ok(outcome) = &written
            && !outcome.newer
            && !outcome.skipped_existing
        {
            self.put_off(&path, entry, last)?;
        }
        match written {
            Ok(mut outcome) => {
                outcome.backed_up = saved.map(|saved| {
                    (
                        self.display_path(&saved.original_path),
                        self.display_path(&saved.backup_path),
                    )
                });
                Ok(outcome)
            }
            Err(error) => {
                if let Some(saved) = saved
                    && self.transaction.is_none()
                {
                    saved.restore().context(error.to_string())?;
                }
                Err(error)
            }
        }
    }

    fn write_entry(
        &mut self,
        path: &Path,
        visible: &Path,
        entry: &Entry,
        data: &mut dyn EntryContent,
        restore: Restore,
        hardlink: Option<PathBuf>,
    ) -> Result<ExtractOutcome> {
        let directory = matches!(entry.kind, Kind::Directory);
        let operation = if directory {
            "Cannot mkdir"
        } else if matches!(entry.kind, Kind::Symlink(_)) {
            "Cannot create symlink"
        } else if matches!(entry.kind, Kind::Hardlink(_)) {
            "Cannot hard link"
        } else {
            "Cannot open"
        };
        let existing = match self.existing_entry(path) {
            Err(_) if self.policy.existing == Existing::KeepNewer => {
                return Ok(ExtractOutcome {
                    newer: true,
                    ..ExtractOutcome::default()
                });
            }
            other => at_destination(other, visible, operation)?,
        };
        #[cfg(windows)]
        if self.transaction.is_none()
            && self.staged.is_none()
            && self.policy.existing == Existing::Replace
            && existing
                .as_ref()
                .is_some_and(|metadata| !(directory && metadata.is_dir()))
        {
            return at_destination(
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "replacing an existing entry on Windows requires extraction recovery. Choose a different destination.",
                )),
                visible,
                operation,
            );
        }
        if let Some(target) = &hardlink
            && data.extraction_digest().is_none()
            && let Some(files) = &mut self.published_files
        {
            files.remove(path);
            // The destination can still contain the target from an earlier extraction.
            let target_is_ready = files.contains(target);
            self.forget_links(path);
            let parents = self.place_parents(crate::parent_of(path));
            at_destination(parents, visible, operation)?;
            if target_is_ready && self.try_hardlink(path, target, existing.as_ref(), None)? {
                self.record_published_file(path);
            } else {
                self.links.push(DeferredLink {
                    path: path.to_owned(),
                    target: target.clone(),
                    original: existing,
                });
            }
            return Ok(ExtractOutcome::default());
        }
        // What it held may be about to be replaced, and can be a link to a folder.
        if existing.is_some() && !directory {
            self.folder = None;
        }
        // Verified entries and replacements of regular files are written
        // in private until their bytes and metadata are ready to publish.
        let checked = (data.extraction_digest().is_some()
            || restore.has_node()
            || cfg!(windows) && matches!(entry.kind, Kind::File))
            && (self.staged.is_none() || hardlink.is_some())
            && (existing.is_none() || self.policy.existing == Existing::Replace);
        let replace_file = self.policy.existing == Existing::Replace
            && matches!(entry.kind, Kind::File)
            && existing.as_ref().is_some_and(Metadata::is_file);
        // A transaction stages every member itself, and can undo it.
        if self.transaction.is_none()
            && !self.policy.gnu
            && matches!(self.root, Destination::Confined(_))
            && (checked || replace_file && (!cfg!(windows) || self.staged.is_none()))
        {
            if existing.is_none() {
                at_destination(
                    self.create_parents(crate::parent_of(path)),
                    visible,
                    operation,
                )?;
            }
            let parent = at_destination(
                self.root.open_dir(crate::parent_of(path)),
                visible,
                operation,
            )?;
            let leaf = path
                .file_name()
                .ok_or_else(|| Error::corrupt("missing replacement name"))?;
            let workspace = at_destination(Replacement::new(parent), visible, operation)?;
            if let (Some(target), Some(digest), Destination::Confined(root)) =
                (&hardlink, data.extraction_digest(), &self.root)
            {
                at_destination(
                    hard_link_at(root, target, &workspace.staging, Path::new("member")),
                    visible,
                    operation,
                )?;
                let file = at_destination(
                    open_comparison_file(&workspace.staging, Path::new("member")),
                    visible,
                    operation,
                )?;
                digest.verify_reader(file)?;
            } else {
                #[cfg(unix)]
                let made_node = if let Some((kind, device)) = restore.node {
                    let made =
                        workspace.make_node(kind | (entry.mode & 0o777) as libc::mode_t, device);
                    at_destination(made, visible, "Cannot mknod")?;
                    self.node_metadata(&workspace.staging, entry, &restore)?;
                    true
                } else {
                    false
                };
                #[cfg(windows)]
                let made_node = false;
                if !made_node {
                    let file =
                        at_destination(workspace.open(entry.mode & 0o777), visible, operation)?;
                    self.write_file_contents(file, entry, data, restore, visible)?;
                }
            }
            at_destination(
                workspace.publish(Path::new(leaf), existing.as_ref()),
                visible,
                "Cannot publish replacement",
            )?;
            self.forget_links(path);
            if matches!(entry.kind, Kind::File | Kind::Hardlink(_)) {
                self.record_published_file(path);
            }
            if existing.is_some_and(|metadata| metadata.is_dir()) {
                self.directories.remove(path, false);
                self.implicit_dirs.remove(path);
            }
            return Ok(ExtractOutcome::default());
        }
        // A transaction trades the two files once the new one is complete.
        let swap = self.transaction.is_some() && replace_file;
        let mut in_place = false;
        if let Some(ref existing) = existing {
            let old_dir = existing.is_dir();
            if directory
                && !old_dir
                && !self.policy.gnu
                && (existing.is_symlink() || self.policy.existing != Existing::Replace)
            {
                return at_destination(
                    Err(io::Error::from_raw_os_error(libc::EEXIST)),
                    visible,
                    operation,
                );
            }
            if directory && existing.is_symlink() && self.policy.keep_directory_symlink {
                match self.root.metadata(path) {
                    Ok(meta) if meta.is_dir() => {
                        at_destination(self.root.open_dir(path), visible, operation)?;
                        return Ok(ExtractOutcome::default());
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return at_destination(Err(error), visible, operation),
                }
            }
            match self.policy.existing {
                Existing::KeepOld | Existing::SkipOld if !directory => {
                    if self.policy.existing == Existing::SkipOld {
                        return Ok(ExtractOutcome {
                            skipped_existing: true,
                            ..ExtractOutcome::default()
                        });
                    }
                    return at_destination(
                        Err(io::Error::from_raw_os_error(libc::EEXIST)),
                        visible,
                        operation,
                    );
                }
                Existing::KeepOld | Existing::SkipOld if self.policy.gnu => {
                    return Ok(ExtractOutcome::default());
                }
                Existing::KeepNewer if !old_dir => {
                    let current = existing
                        .modified()
                        .ok()
                        .map(|time| FileTime::from_system_time(time.into_std()));
                    if current
                        .zip(entry.mtime)
                        .is_some_and(|(current, archived)| current >= archived)
                    {
                        return Ok(ExtractOutcome {
                            newer: true,
                            ..ExtractOutcome::default()
                        });
                    }
                }
                Existing::UnlinkFirst if path != Path::new(".") => {
                    let result = self.unlink(path, old_dir, self.policy.recursive_unlink);
                    at_destination(result, visible, "Cannot unlink")?;
                }
                Existing::Overwrite if matches!(entry.kind, Kind::File) && old_dir => {
                    return at_destination(
                        Err(io::Error::from_raw_os_error(libc::EISDIR)),
                        visible,
                        operation,
                    );
                }
                Existing::Overwrite
                    if matches!(entry.kind, Kind::File)
                        && existing.is_file()
                        && restore.xattrs.is_empty() =>
                {
                    in_place = true;
                }
                _ => {}
            }
            if self.policy.existing != Existing::UnlinkFirst && !in_place {
                let replace_directory =
                    self.policy.gnu && !matches!(self.policy.existing, Existing::KeepOld);
                if directory && old_dir {
                    // GNU's keep-newer path attempts to remove existing
                    // directories instead of restoring their metadata in place.
                    if self.policy.existing == Existing::KeepNewer
                        && path != Path::new(".")
                        && let Err(error) = self.unlink(path, true, false)
                    {
                        if error.kind() == io::ErrorKind::DirectoryNotEmpty {
                            return at_destination(
                                Err(io::Error::other(
                                    "Unexpected inconsistency when making directory",
                                )),
                                visible,
                                "",
                            );
                        }
                        return at_destination(Err(error), visible, operation);
                    }
                } else {
                    let replace_empty =
                        !self.policy.gnu && self.policy.existing == Existing::Replace;
                    let result = if swap {
                        Ok(())
                    } else {
                        self.unlink(path, old_dir && (replace_directory || replace_empty), false)
                    };
                    if let Err(error) = result {
                        let error = if self.policy.gnu
                            && old_dir
                            && error.kind() == io::ErrorKind::DirectoryNotEmpty
                        {
                            io::Error::from_raw_os_error(libc::EEXIST)
                        } else {
                            error
                        };
                        return at_destination(Err(error), visible, operation);
                    }
                }
            }
        }
        if path != Path::new(".") {
            let parent = crate::parent_of(path);
            let parents = self.place_parents(parent);
            at_destination(parents, visible, operation)?;
        }
        match &entry.kind {
            Kind::Directory => {
                self.create_directory(path, visible, entry, restore)?;
                self.forget_links(path);
            }
            Kind::File => {
                self.forget_links(path);
                if self.writers.is_some()
                    && !self.keep_set_id
                    && existing.is_none()
                    && entry.size <= writers::LARGEST
                    && restore.is_plain()
                    && let Some((folder, leaf)) = self.folder(path)
                {
                    let mut job = writers::Job::new(folder, leaf, entry, contents(entry, data)?);
                    job.digest = data.extraction_digest().cloned();
                    let writers = self.writers.as_mut().expect("just seen");
                    writers.write(path, job, self.mark.as_ref())?;
                    self.record_published_file(path);
                    return Ok(ExtractOutcome::default());
                }
                let (slot, file) = if let Some(transaction) = &mut self.transaction {
                    let (slot, file) = transaction.stage_file(entry.mode & 0o777)?;
                    (Some(slot), file)
                } else {
                    let mode = entry.mode & 0o777;
                    let file = match self.folder(path) {
                        Some((dir, leaf)) => open_file(&dir, leaf, in_place, mode),
                        None => self.root.open_file(path, in_place, mode),
                    };
                    (None, at_destination(file, visible, operation)?)
                };
                if in_place {
                    let meta = file.metadata()?;
                    if !meta.is_file() {
                        return at_destination(
                            Err(io::Error::from_raw_os_error(libc::EEXIST)),
                            visible,
                            operation,
                        );
                    }
                    at_destination(file.set_len(0), visible, "Cannot truncate")?;
                }
                let result = self.write_file_contents(file, entry, data, restore, visible);
                if result.is_err() && !in_place && slot.is_none() {
                    let _ = self.root.remove_file(path);
                }
                result?;
                if let (Some(transaction), Some(slot)) = (&mut self.transaction, slot) {
                    crate::check_interrupt()?;
                    if swap {
                        transaction.replace_file(
                            &slot,
                            path,
                            existing.as_ref().expect("a file is replaced"),
                        )?;
                    } else {
                        transaction.publish_file(&slot, path)?;
                    }
                }
                self.record_published_file(path);
            }
            Kind::Symlink(target) => {
                self.forget_links(path);
                #[cfg(windows)]
                let directory = self.symlink_target_is_directory(path, target)?;
                if let Some(transaction) = &mut self.transaction {
                    transaction.publish_symlink(
                        target,
                        path,
                        #[cfg(windows)]
                        directory,
                    )?;
                } else {
                    #[cfg(unix)]
                    let result = match self.folder(path) {
                        Some((dir, leaf)) => symlink_at(&dir, target, leaf),
                        None => self.root.symlink_contents(target, path),
                    };
                    #[cfg(windows)]
                    let result = if self.staged.is_some() {
                        let parent = self.root.open_dir(crate::parent_of(path))?;
                        let leaf = path
                            .file_name()
                            .ok_or_else(|| Error::corrupt("missing symlink name"))?;
                        symlink_at(&parent, target, Path::new(leaf), directory)
                    } else {
                        Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "restoring Windows symbolic links requires a private extraction stage",
                        ))
                    };
                    at_destination(result, visible, operation)?;
                }
                if let Err(error) = self.symlink_metadata(path, entry, &restore) {
                    if self.transaction.is_none() {
                        let _ = self.root.remove_file(path);
                    }
                    return Err(error);
                }
            }
            Kind::Hardlink(_) => {
                let target = hardlink.expect("prevalidated hardlink target");
                self.forget_links(path);
                if !self.try_hardlink(path, &target, None, data.extraction_digest())? {
                    self.links.push(DeferredLink {
                        path: path.to_owned(),
                        target,
                        original: None,
                    });
                }
            }
            Kind::Unsupported => unreachable!(),
        }
        Ok(ExtractOutcome::default())
    }

    #[cfg(windows)]
    fn symlink_target_is_directory(&self, path: &Path, target: &Path) -> Result<bool> {
        check_symlink(path, target)?;
        let mut joined = path.parent().unwrap_or(Path::new("")).to_owned();
        for part in target.components() {
            match part {
                Component::Normal(name) => joined.push(name),
                Component::ParentDir => {
                    joined.pop();
                }
                _ => {}
            }
        }
        match self.root.symlink_metadata(&joined) {
            Ok(metadata) if metadata.is_dir() => Ok(true),
            Ok(metadata) if metadata.is_file() => Ok(false),
            Ok(_) | Err(_) => Err(Error::new(
                ErrorKind::UnsupportedFormat,
                "Windows needs an existing file or directory to determine the archive symbolic link type",
            ).at_member(path)),
        }
    }

    fn forget_links(&mut self, path: &Path) {
        self.links.retain(|link| link.path != path);
        self.checked_links.retain(|link| link.path != path);
    }

    fn record_published_file(&mut self, path: &Path) {
        if let Some(files) = &mut self.published_files {
            files.insert(path.to_owned());
        }
    }

    fn write_file_contents(
        &self,
        mut file: File,
        entry: &Entry,
        data: &mut dyn EntryContent,
        restore: Restore,
        visible: &Path,
    ) -> Result<()> {
        if data.write_file_within(&mut file, entry.size)? != entry.size {
            return Err(wrong_size(entry));
        }
        self.metadata(file, entry, restore, visible)
    }

    fn create_directory(
        &mut self,
        path: &Path,
        visible: &Path,
        entry: &Entry,
        restore: Restore,
    ) -> Result<()> {
        let existing = if let Some(transaction) = &mut self.transaction {
            transaction.create_directory(path)?
        } else {
            let created = match self.folder(path) {
                Some((dir, leaf)) => dir.create_dir(leaf),
                None => self.root.create_dir(path),
            };
            match created {
                Ok(()) => false,
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists
                        && self.root.symlink_metadata(path)?.is_dir() =>
                {
                    true
                }
                Err(error) => return at_destination(Err(error), visible, "Cannot mkdir"),
            }
        };
        if existing
            && self.policy.existing == Existing::NoOverwriteDir
            && !self.implicit_dirs.remove(path)
        {
            // Do not chmod or queue attributes for a preexisting directory,
            // even temporarily. Parents created by extraction can be restored.
            return Ok(());
        }
        let file = match self.folder(path) {
            Some((dir, leaf)) => open_directory(&dir, leaf),
            None => self.root.open_directory(path),
        };
        let file = at_destination(file, visible, "Cannot open directory")?;
        let metadata = platform::file_metadata(&file)?;
        self.directories.push(DirectoryRestore {
            path: path.to_owned(),
            device: metadata.dev(),
            inode: metadata.ino(),
            entry: entry.clone(),
            restore,
        });
        Ok(())
    }

    fn restore_directories(&mut self, before: Option<&Path>) -> Result<()> {
        if self.directories.queue.is_empty() {
            return Ok(());
        }
        crate::check_interrupt()?;
        let all = match before {
            None => self.directories.take(),
            Some(path) => {
                let links = &self.links;
                let checked_links = &self.checked_links;
                self.directories.take_where(|queued| {
                    (queued.path == path
                        || queued.path != Path::new(".") && !path.starts_with(&queued.path))
                        && !links.iter().any(|link| {
                            queued.path == Path::new(".") || link.path.starts_with(&queued.path)
                        })
                        && !checked_links.iter().any(|link| {
                            queued.path == Path::new(".") || link.path.starts_with(&queued.path)
                        })
                })
            }
        };
        let mut all = all;
        all.reverse();
        all.sort_by_key(|dir| std::cmp::Reverse(dir.path.components().count()));
        for queued in all {
            crate::check_interrupt()?;
            let file = match self.root.open_directory(&queued.path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "restoring directory {}",
                            self.display_path(&queued.path).display()
                        )
                    });
                }
            };
            let meta = platform::file_metadata(&file)?;
            require!(
                (meta.dev(), meta.ino()) == (queued.device, queued.inode),
                ErrorKind::Conflict,
                "directory {} changed before restoring its metadata",
                self.display_path(&queued.path).display()
            );
            if let Some(transaction) = &mut self.transaction {
                transaction.record_directory(&queued.path)?;
            }
            self.metadata(
                file,
                &queued.entry,
                queued.restore,
                &self.display_path(&queued.path),
            )?;
        }
        Ok(())
    }

    fn try_hardlink(
        &mut self,
        path: &Path,
        target: &Path,
        original: Option<&Metadata>,
        digest: Option<&ExtractionDigest>,
    ) -> Result<bool> {
        if original.is_some() {
            self.folder = None;
        }
        match self.root.symlink_metadata(target) {
            Ok(metadata) => require!(
                self.policy.absolute_names || metadata.is_file(),
                ErrorKind::Corrupt {
                    entry: Some(path.to_owned()),
                    offset: None
                },
                "hardlink target is not a file: {}",
                target.display()
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        }
        if let Some(transaction) = &mut self.transaction {
            // The replaced entry stays in the transaction until it commits.
            if let Some(original) = original {
                transaction.save(path, original.is_dir())?;
            }
            transaction.publish_hardlink(target, path, digest)?;
        } else if let (Some(original), Destination::Confined(root)) = (original, &self.root) {
            let parent = self.root.open_dir(crate::parent_of(path))?;
            let workspace = Replacement::new(parent)?;
            hard_link_at(root, target, &workspace.staging, Path::new("member"))?;
            require!(
                workspace.staging.symlink_metadata("member")?.is_file(),
                ErrorKind::Corrupt {
                    entry: Some(path.to_owned()),
                    offset: None
                },
                "hardlink target is not a file: {}",
                target.display()
            );
            let leaf = path
                .file_name()
                .ok_or_else(|| Error::corrupt("missing hardlink name"))?;
            at_destination(
                workspace.publish_link(Path::new(leaf), original),
                &self.display_path(path),
                "Cannot publish hardlink",
            )?;
        } else {
            self.root.hard_link(target, path)?;
        }
        Ok(true)
    }

    #[cfg(unix)]
    fn metadata(&self, file: File, entry: &Entry, restore: Restore, visible: &Path) -> Result<()> {
        #[cfg(all(target_os = "macos", feature = "libarchive"))]
        if let Some(metadata) = restore.macos_metadata {
            crate::macos_metadata::unpack(&metadata, &file)
                .context("restoring AppleDouble metadata")?;
        }
        // ACLs change the permissions, and so come after them. The other attributes come before,
        // because permissions can take away the right to set them. A new file has its final
        // permissions already, so a read-only one is made writable meanwhile.
        let (acls, xattrs): (Vec<_>, Vec<_>) = restore
            .xattrs
            .into_iter()
            .partition(|(name, _)| name.as_encoded_bytes().starts_with(b"system."));
        let failed = std::cell::Cell::new(false);
        let set = |name: &std::ffi::OsStr, value: &[u8]| match file.set_xattr(name, value) {
            Err(_) if restore.lenient => {
                failed.set(true);
                Ok(())
            }
            result => result.with_context(|| format!("setting xattr {}", name.to_string_lossy())),
        };
        let read_only = if xattrs.is_empty() && self.mark.is_none() {
            None
        } else {
            let mode = file.metadata()?.mode() & 0o7777;
            (mode & 0o200 == 0).then_some(mode)
        };
        if let Some(mode) = read_only {
            file.set_permissions(fs::Permissions::from_mode(mode | 0o200))?;
        }
        for (name, value) in xattrs {
            // The mark of the archive itself says more than one that came in it.
            if self.mark.is_none() || name != "com.apple.quarantine" {
                set(&name, &value)?;
            }
        }
        if let Some(mark) = &self.mark
            && matches!(entry.kind, Kind::File)
        {
            mark.put(&file)?;
        }
        if let Some(mode) = read_only {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        let mut own_set_id = true;
        if let Some((uid, gid)) = restore.owner {
            let current = file.metadata()?;
            if (current.uid(), current.gid()) != (uid, gid) {
                // SAFETY: file remains open and the descriptor identifies the extracted inode.
                own_set_id = self.change_owner(restore.lenient, (uid, gid), |uid, gid| unsafe {
                    libc::fchown(file.as_raw_fd(), uid, gid)
                })?;
            }
        }
        let mask = self.mode_mask(entry, own_set_id);
        if self.policy.preserve_permissions {
            file.set_permissions(fs::Permissions::from_mode(entry.mode & mask))?;
        } else if let Some(umask) = self.policy.umask {
            file.set_permissions(fs::Permissions::from_mode(entry.mode & !umask & mask))?;
        } else {
            // Do not add permissions that were removed by the process umask.
            let current = file.metadata()?.mode();
            let set_id = if self.keep_set_id { 0o6000 } else { 0 };
            let mode = current & entry.mode & 0o777 | entry.mode & set_id;
            if current & 0o7777 != mode {
                file.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            // A sandbox can leave them out without an error.
            if self.keep_set_id && file.metadata()?.mode() & 0o6000 != entry.mode & 0o6000 {
                return Err(Error::new(
                    ErrorKind::PermissionDenied,
                    "the system did not let the file keep its setuid or setgid bit",
                ));
            }
        }
        for name in restore.clear_xattrs {
            if let Err(error) = file.remove_xattr(&name)
                && !restore.lenient
                && error.raw_os_error() != Some(no_xattr_error())
                && error.kind() != io::ErrorKind::Unsupported
            {
                return Err(error)
                    .with_context(|| format!("removing xattr {}", name.to_string_lossy()));
            }
        }
        for (name, value) in acls {
            set(&name, &value)?;
        }
        if failed.get() {
            self.without_attributes
                .set(self.without_attributes.get() + 1);
        }
        if self.policy.restore_times
            && let Some(mtime) = entry.mtime
        {
            set_file_handle_times(&file, None, Some(mtime))?;
            if let Some(report) = self.policy.report_timestamp {
                report(visible, mtime);
            }
        }
        #[cfg(target_os = "macos")]
        {
            let refused = restore.created.is_some_and(|time| {
                crate::macos_metadata::set_created(file.as_fd(), None, time).is_err()
            });
            if refused {
                self.without_attributes
                    .set(self.without_attributes.get() + 1);
            }
            if restore.clear_acl {
                // Not every filesystem has them.
                let _ = crate::macos_acl::clear(&file);
            }
            if let Some(flags) = restore.bsd_flags {
                crate::macos_metadata::restore_flags(&file, flags)?;
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(label) = restore.selinux {
            self.set_selinux(visible, false, || {
                file.set_xattr(selinux::XATTR_NAME, &label)
            });
        }
        Ok(())
    }

    #[cfg(windows)]
    fn metadata(&self, file: File, entry: &Entry, restore: Restore, visible: &Path) -> Result<()> {
        if !restore.xattrs.is_empty() || !restore.clear_xattrs.is_empty() {
            self.without_attributes
                .set(self.without_attributes.get() + 1);
        }
        if restore.owner.is_some() {
            self.without_owner.set(self.without_owner.get() + 1);
        }
        if self.policy.special_permissions && entry.mode & 0o7000 != 0 {
            self.without_set_id.set(self.without_set_id.get() + 1);
        }
        if let Some(mark) = &self.mark
            && matches!(entry.kind, Kind::File)
        {
            mark.put(&file)?;
        }
        if self.policy.restore_times
            && let Some(mtime) = entry.mtime
        {
            set_file_handle_times(&file, None, Some(mtime)).with_context(|| {
                format!("restoring modification time for {}", visible.display())
            })?;
            if let Some(report) = self.policy.report_timestamp {
                report(visible, mtime);
            }
        }
        if matches!(entry.kind, Kind::File) && self.policy.preserve_permissions {
            let mut permissions = file.metadata()?.permissions();
            permissions.set_readonly(entry.mode & 0o200 == 0);
            file.set_permissions(permissions)?;
        }
        Ok(())
    }

    /// Give something its owner. If that is not allowed and `lenient`, give it as much of that as is, and
    /// count it. False if it then belongs to someone else than its setuid and setgid bits were meant for.
    #[cfg(unix)]
    fn change_owner(
        &self,
        lenient: bool,
        (uid, gid): (u32, u32),
        mut change: impl FnMut(u32, u32) -> libc::c_int,
    ) -> Result<bool> {
        if change(uid, gid) == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if !lenient
            || !matches!(
                error.raw_os_error(),
                Some(libc::EPERM | libc::EINVAL | libc::EOPNOTSUPP)
            )
        {
            return Err(error).context("restoring ownership");
        }
        // Anyone can give a file to another group that they are in.
        change(u32::MAX, gid);
        self.without_owner.set(self.without_owner.get() + 1);
        Ok(false)
    }

    /// Which bits of the mode count.
    #[cfg(unix)]
    fn mode_mask(&self, entry: &Entry, own_set_id: bool) -> u32 {
        if !self.policy.special_permissions {
            return 0o777;
        }
        if own_set_id {
            return 0o7777;
        }
        if entry.mode & 0o6000 != 0 {
            self.without_set_id.set(self.without_set_id.get() + 1);
        }
        0o1777
    }

    /// Give the pipe or device in `folder`, where nobody else can get, its owner, mode and time. It
    /// can't be opened for that, which could wait or do something.
    #[cfg(unix)]
    fn node_metadata(&self, folder: &Dir, entry: &Entry, restore: &Restore) -> Result<()> {
        let (folder, name) = (folder.as_raw_fd(), c"member".as_ptr());
        let mut own_set_id = true;
        // SAFETY: for these three, the folder is open and the name ends in a zero.
        if let Some(owner) = restore.owner {
            own_set_id = self.change_owner(restore.lenient, owner, |uid, gid| unsafe {
                libc::fchownat(folder, name, uid, gid, libc::AT_SYMLINK_NOFOLLOW)
            })?;
        }
        if self.policy.preserve_permissions {
            let mode = (entry.mode & self.mode_mask(entry, own_set_id)) as libc::mode_t;
            if unsafe { libc::fchmodat(folder, name, mode, 0) } != 0 {
                return Err(io::Error::last_os_error()).context("restoring permissions");
            }
        }
        if self.policy.restore_times
            && let Some(mtime) = entry.mtime
        {
            let times = only_modified(mtime);
            if unsafe { libc::utimensat(folder, name, times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) }
                != 0
            {
                return Err(io::Error::last_os_error()).context("restoring the time");
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn symlink_metadata(&mut self, path: &Path, entry: &Entry, restore: &Restore) -> Result<()> {
        #[cfg(target_os = "linux")]
        let has_security_label = restore.selinux.is_some();
        #[cfg(not(target_os = "linux"))]
        let has_security_label = false;
        // Resolve only the parent directory. Act on the directory entry itself.
        #[cfg(target_os = "macos")]
        let has_created = restore.created.is_some();
        #[cfg(not(target_os = "macos"))]
        let has_created = false;
        if restore.owner.is_none()
            && (!self.policy.restore_times || entry.mtime.is_none())
            && !has_security_label
            && !has_created
        {
            return Ok(());
        }
        let parent = match self.folder(path) {
            Some((dir, _)) => dir,
            None => Arc::new(self.root.open_dir(crate::parent_of(path))?),
        };
        let leaf = path
            .file_name()
            .ok_or_else(|| Error::corrupt("missing symlink name"))?;
        let name = CString::new(leaf.as_encoded_bytes())?;
        // SAFETY: parent and name live for each call, and AT_SYMLINK_NOFOLLOW
        // ensures these calls cannot change a symlink target.
        unsafe {
            if let Some(owner) = restore.owner {
                self.change_owner(restore.lenient, owner, |uid, gid| {
                    libc::fchownat(
                        parent.as_raw_fd(),
                        name.as_ptr(),
                        uid,
                        gid,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                })
                .context("restoring symlink ownership")?;
            }
            if self.policy.restore_times
                && let Some(mtime) = entry.mtime
            {
                let times = only_modified(mtime);
                if libc::utimensat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    times.as_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                ) != 0
                {
                    return Err(io::Error::last_os_error()).context("restoring symlink mtime");
                }
                if let Some(report) = self.policy.report_timestamp {
                    report(&self.display_path(path), mtime);
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(time) = restore.created
            && crate::macos_metadata::set_created(parent.as_fd(), Some(&name), time).is_err()
        {
            self.without_attributes
                .set(self.without_attributes.get() + 1);
        }
        #[cfg(target_os = "linux")]
        if let Some(label) = &restore.selinux {
            // Linux lsetxattr has no parent-fd argument. Anchor its path at
            // the already resolved parent, and do not follow the final link.
            let anchored =
                PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(leaf);
            self.set_selinux(&self.display_path(path), true, || {
                xattr::set(&anchored, selinux::XATTR_NAME, label)
            });
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn set_selinux(&self, path: &Path, is_link: bool, set: impl FnOnce() -> io::Result<()>) {
        if let Err(error) = set() {
            self.without_attributes
                .set(self.without_attributes.get() + 1);
            if self.policy.report_xattr_write {
                selinux::report_set_error(path, is_link, &error);
            }
        }
    }

    pub(crate) fn has_deferred_work(&self) -> bool {
        !self.links.is_empty()
            || !self.checked_links.is_empty()
            || !self.directories.queue.is_empty()
            || self.has_last()
    }

    #[cfg(target_os = "macos")]
    fn has_last(&self) -> bool {
        !self.last.is_empty()
    }

    #[cfg(not(target_os = "macos"))]
    fn has_last(&self) -> bool {
        false
    }

    pub fn finish(mut self) -> Result<()> {
        if let Err(error) = self.complete() {
            self.rollback()
                .with_context(|| format!("rolling back extraction after {error}"))?;
            return Err(error);
        }
        Ok(())
    }

    #[cfg(windows)]
    fn symlink_metadata(&mut self, path: &Path, entry: &Entry, restore: &Restore) -> Result<()> {
        use cap_std::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
        if restore.owner.is_some() {
            self.without_owner.set(self.without_owner.get() + 1);
        }
        if self.policy.restore_times
            && let Some(mtime) = entry.mtime
        {
            let parent = self.root.open_dir(crate::parent_of(path))?;
            let leaf = path
                .file_name()
                .ok_or_else(|| Error::corrupt("missing symlink name"))?;
            let mut options = OpenOptions::new();
            options.access_mode(FILE_WRITE_ATTRIBUTES);
            platform::no_follow(&mut options, true);
            let file = parent.open_with(leaf, &options)?.into_std();
            set_file_handle_times(&file, None, Some(mtime))?;
            if let Some(report) = self.policy.report_timestamp {
                report(&self.display_path(path), mtime);
            }
        }
        Ok(())
    }

    /// Finish, but leave it to the caller to roll back after an error.
    pub(crate) fn complete(&mut self) -> Result<()> {
        self.finish_entries()?;
        #[cfg(windows)]
        {
            // The cached member parent can be open below a staged directory that now moves.
            self.folder = None;
        }
        if let Some(transaction) = &mut self.transaction {
            transaction.commit()?;
            self.transaction = None;
        }
        if let Some(transaction) = &mut self.staged {
            transaction.publish_tree(self.policy.existing == Existing::Replace)?;
            transaction.commit()?;
            self.staged = None;
        }
        Ok(())
    }

    fn finish_entries(&mut self) -> Result<()> {
        if let Some(mut writers) = self.writers.take() {
            writers.wait()?;
        }
        self.finish_checked_links(true)?;
        let mut unresolved = HashSet::with_capacity(self.links.len());
        for link in &self.links {
            crate::check_interrupt()?;
            unresolved.insert(link.path.clone());
        }
        while !self.links.is_empty() {
            let mut pending = Vec::new();
            let count = unresolved.len();
            for link in std::mem::take(&mut self.links) {
                crate::check_interrupt()?;
                if !unresolved.contains(&link.target)
                    && self.try_hardlink(&link.path, &link.target, link.original.as_ref(), None)?
                {
                    unresolved.remove(&link.path);
                } else {
                    pending.push(link);
                }
            }
            require!(
                unresolved.len() < count,
                ErrorKind::Corrupt {
                    entry: None,
                    offset: None
                },
                "missing hardlink target {}",
                pending[0].target.display()
            );
            self.links = pending;
        }
        self.restore_directories(None)?;
        #[cfg(target_os = "macos")]
        self.finish_last()?;
        Ok(())
    }

    /// Remember what `path` gets last, now that it is there.
    #[cfg(target_os = "macos")]
    fn put_off(&mut self, path: &Path, entry: &Entry, last: Last) -> Result<()> {
        if last.is_empty() {
            self.last.remove(path);
            return Ok(());
        }
        let metadata = self.root.symlink_metadata(path)?;
        let put_off = PutOff {
            device: cap_std::fs::MetadataExt::dev(&metadata),
            inode: cap_std::fs::MetadataExt::ino(&metadata),
            directory: metadata.is_dir(),
            mode: entry.mode,
            last,
        };
        self.last.insert(path.to_owned(), put_off);
        Ok(())
    }

    /// Set the ACLs and the flags against changes, from the deepest folder up.
    #[cfg(target_os = "macos")]
    fn finish_last(&mut self) -> Result<()> {
        // A folder sorts before what is in it.
        for (path, put_off) in std::mem::take(&mut self.last).into_iter().rev() {
            crate::check_interrupt()?;
            let opened = match &self.root {
                Destination::Confined(root) if !put_off.directory => {
                    open_comparison_file(root, &path)
                }
                _ => self.root.open_directory(&path),
            };
            let applied = match opened {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                // It may not even be readable.
                Err(_) => false,
                Ok(file) => {
                    let metadata = file.metadata()?;
                    require!(
                        (metadata.dev(), metadata.ino()) == (put_off.device, put_off.inode),
                        ErrorKind::Conflict,
                        "{} changed before restoring its ACL and flags",
                        self.display_path(&path).display()
                    );
                    put_off.last.apply(&file, put_off.mode)
                }
            };
            if !applied {
                self.without_attributes
                    .set(self.without_attributes.get() + 1);
            }
        }
        Ok(())
    }

    fn finish_checked_links(&mut self, required: bool) -> Result<()> {
        while !self.checked_links.is_empty() {
            let pending = std::mem::take(&mut self.checked_links);
            let count = pending.len();
            for link in pending {
                crate::check_interrupt()?;
                let mut empty: &mut dyn Read = &mut io::empty();
                let mut data = VerifiedContent::new(&mut empty, &link.digest);
                self.restore_one(&link.entry, &mut data, link.restore)?;
            }
            if count == self.checked_links.len() {
                if required {
                    let missing = &self.checked_links[0];
                    return Err(Error::corrupt(format!(
                        "missing hardlink target {}",
                        missing.target.display()
                    ))
                    .at_member(&missing.path));
                }
                break;
            }
        }
        Ok(())
    }
}

/// For `utimensat`: this modification time, and the access time as it is.
#[cfg(unix)]
fn only_modified(time: FileTime) -> [libc::timespec; 2] {
    [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec {
            tv_sec: time.unix_seconds() as _,
            tv_nsec: time.nanoseconds().into(),
        },
    ]
}

fn transaction_io(error: Error) -> io::Error {
    error
        .into_anyhow()
        .downcast::<io::Error>()
        .unwrap_or_else(io::Error::other)
}

#[cfg(unix)]
pub(super) fn open_file(dir: &Dir, path: &Path, in_place: bool, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(!in_place);
    no_follow(&mut options, false);
    cap_std::fs::OpenOptionsExt::mode(&mut options, mode);
    dir.open_with(path, &options)
        .map(cap_std::fs::File::into_std)
}

#[cfg(windows)]
pub(super) fn open_file(dir: &Dir, path: &Path, in_place: bool, _: u32) -> io::Result<File> {
    platform::open_relative_file(dir, path, true, !in_place)
}

#[cfg(unix)]
pub(crate) fn open_comparison_file(root: &Dir, path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    no_follow(&mut options, false);
    let file = root.open_with(path, &options)?.into_std();
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("comparison needs a regular file"));
    }
    Ok(file)
}

#[cfg(windows)]
pub(crate) fn open_comparison_file(root: &Dir, path: &Path) -> io::Result<File> {
    platform::open_relative_file(root, path, false, false)
}

#[cfg(unix)]
pub(crate) fn open_directory(root: &Dir, path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    no_follow(&mut options, true);
    root.open_with(path, &options)
        .map(cap_std::fs::File::into_std)
}

#[cfg(windows)]
pub(crate) fn open_directory(root: &Dir, path: &Path) -> io::Result<File> {
    platform::open_relative_directory(root, path)
}

#[cfg(unix)]
fn no_follow(options: &mut OpenOptions, directory: bool) {
    cap_std::fs::OpenOptionsExt::custom_flags(
        options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK | if directory { libc::O_DIRECTORY } else { 0 },
    );
}

fn cap_identity(metadata: &Metadata) -> (u64, u64) {
    #[cfg(unix)]
    use cap_std::fs::MetadataExt;
    (metadata.dev(), metadata.ino())
}

pub(super) fn symlink_at(
    dir: &Dir,
    target: &Path,
    path: &Path,
    #[cfg(windows)] directory: bool,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        dir.symlink_contents(target, path)
    }
    #[cfg(windows)]
    if directory {
        dir.symlink_dir(target, path)
    } else {
        dir.symlink_file(target, path)
    }
}

pub(super) fn hard_link_at(from: &Dir, source: &Path, to: &Dir, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        from.hard_link(source, to, target)
    }
    #[cfg(windows)]
    {
        platform::hard_link_relative(from, source, to, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_destination_operations_keep_the_path_and_io_diagnosis() {
        let path = Path::new("out/report.txt");
        let error = at_destination::<()>(
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "private staging is unavailable",
            )),
            path,
            "Cannot open",
        )
        .unwrap_err();
        assert!(
            matches!(error.kind(), ErrorKind::Io { path: Some(failed), op: Some("Cannot open"), os_error: None } if failed == path)
        );
        assert!(error.message().contains("private staging is unavailable"));
    }

    #[cfg(unix)]
    #[test]
    fn replacement_refuses_to_publish_over_a_changed_destination() {
        let root = tempfile::tempdir().unwrap();
        let parent = Dir::open_ambient_dir(root.path(), ambient_authority()).unwrap();
        let leaf = Path::new("existing");
        parent.write(leaf, b"original").unwrap();
        let original = parent.symlink_metadata(leaf).unwrap();
        let replacement = Replacement::new(parent.try_clone().unwrap()).unwrap();
        use std::io::Write;
        replacement
            .open(0o644)
            .unwrap()
            .write_all(b"archive member")
            .unwrap();

        parent.rename(leaf, &parent, "moved").unwrap();
        parent.write(leaf, b"concurrent replacement").unwrap();
        assert_eq!(
            replacement
                .publish(leaf, Some(&original))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        drop(replacement);
        assert_eq!(parent.read(leaf).unwrap(), b"concurrent replacement");
        assert_eq!(parent.entries().unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_hardlink_keeps_the_version_of_its_target_already_restored() {
        let root = tempfile::tempdir().unwrap();
        let mut extractor = Extractor::new(root.path(), true, false, 0).unwrap();
        let file = Entry {
            path: "target".into(),
            kind: Kind::File,
            size: 3,
            mode: 0o644,
            mtime: None,
        };
        let link = Entry {
            path: "alias".into(),
            kind: Kind::Hardlink(file.path.clone()),
            size: 0,
            mode: 0o644,
            mtime: None,
        };
        extractor.entry(&file, &mut &b"old"[..]).unwrap();
        extractor.entry(&link, &mut io::empty()).unwrap();
        extractor.entry(&file, &mut &b"new"[..]).unwrap();
        extractor.finish().unwrap();
        assert_eq!(fs::read(root.path().join("target")).unwrap(), b"new");
        assert_eq!(fs::read(root.path().join("alias")).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn a_transaction_replaces_files_with_hardlinks_and_can_undo_it() {
        for (forward, commit) in [(false, true), (false, false), (true, true), (true, false)] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("out");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("target"), b"old target").unwrap();
            fs::write(root.join("alias"), b"old alias").unwrap();
            let file = Entry {
                path: "target".into(),
                kind: Kind::File,
                size: 3,
                mode: 0o644,
                mtime: None,
            };
            let link = Entry {
                path: "alias".into(),
                kind: Kind::Hardlink(file.path.clone()),
                size: 0,
                mode: 0o644,
                mtime: None,
            };
            let mut extractor = Extractor::transactional(&root, true, 0).unwrap();
            if forward {
                extractor.entry(&link, &mut io::empty()).unwrap();
            }
            extractor.entry(&file, &mut &b"new"[..]).unwrap();
            if !forward {
                extractor.entry(&link, &mut io::empty()).unwrap();
            }
            if commit {
                extractor.finish().unwrap();
                assert_eq!(fs::read(root.join("target")).unwrap(), b"new");
                assert_eq!(fs::read(root.join("alias")).unwrap(), b"new");
                assert_eq!(
                    fs::metadata(root.join("target")).unwrap().ino(),
                    fs::metadata(root.join("alias")).unwrap().ino()
                );
            } else {
                extractor.rollback().unwrap();
                assert_eq!(fs::read(root.join("target")).unwrap(), b"old target");
                assert_eq!(fs::read(root.join("alias")).unwrap(), b"old alias");
            }
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn transactional_write_errors_restore_the_replaced_file() {
        struct InterruptedWrite(i32);

        impl Read for InterruptedWrite {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from_raw_os_error(self.0))
            }
        }

        impl EntryContent for InterruptedWrite {
            fn write_to(&mut self, output: &mut crate::entry::FileOutput<'_>) -> io::Result<u64> {
                use std::io::Write;
                output.write_all(b"ne")?;
                Err(io::Error::from_raw_os_error(self.0))
            }
        }

        #[cfg(unix)]
        let (disk_full, write_fault) = (libc::ENOSPC, libc::EIO);
        #[cfg(windows)]
        let (disk_full, write_fault) = {
            use windows_sys::Win32::Foundation::{ERROR_DISK_FULL, ERROR_WRITE_FAULT};
            (ERROR_DISK_FULL as i32, ERROR_WRITE_FAULT as i32)
        };
        for code in [disk_full, write_fault] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("out");
            fs::create_dir(&root).unwrap();
            fs::write(root.join("first"), b"old first").unwrap();
            fs::write(root.join("second"), b"old").unwrap();
            let mut extractor = Extractor::transactional(&root, true, 0).unwrap();
            let mut member = Entry {
                path: "first".into(),
                kind: Kind::File,
                size: 3,
                mode: 0o644,
                mtime: None,
            };
            extractor.entry(&member, &mut b"new".as_slice()).unwrap();
            assert_eq!(fs::read(root.join("first")).unwrap(), b"new");
            member.path = "added".into();
            extractor.entry(&member, &mut b"new".as_slice()).unwrap();
            member.path = "second".into();
            let error = extractor
                .restore_entry(&member, &mut InterruptedWrite(code), Restore::default())
                .err()
                .expect("fault was injected");
            if code == disk_full {
                assert_eq!(error.kind(), &ErrorKind::NoSpace);
            }
            extractor.rollback().unwrap();
            assert_eq!(fs::read(root.join("first")).unwrap(), b"old first");
            assert!(!root.join("added").exists());
            assert_eq!(fs::read(root.join("second")).unwrap(), b"old");
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);

            let mut retry = Extractor::transactional(&root, true, 0).unwrap();
            retry.entry(&member, &mut b"new".as_slice()).unwrap();
            retry.finish().unwrap();
            assert_eq!(fs::read(root.join("second")).unwrap(), b"new");
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        }
    }

    fn directory(path: &str, inode: u64) -> DirectoryRestore {
        DirectoryRestore {
            path: PathBuf::from(path),
            device: 0,
            inode,
            entry: Entry {
                path: PathBuf::from(path),
                kind: Kind::Directory,
                size: 0,
                mode: 0o755,
                mtime: None,
            },
            restore: Restore::default(),
        }
    }

    fn queued(queue: &DirectoryQueue) -> Vec<(&str, u64)> {
        let listed = queue
            .queue
            .iter()
            .map(|dir| (dir.path.to_str().unwrap(), dir.inode))
            .collect::<Vec<_>>();
        let mut paths = queue
            .paths
            .iter()
            .map(|p| p.to_str().unwrap())
            .collect::<Vec<_>>();
        let mut expected = listed.iter().map(|(path, _)| *path).collect::<Vec<_>>();
        paths.sort_unstable();
        expected.sort_unstable();
        assert_eq!(paths, expected, "the path set must mirror the queue");
        listed
    }

    #[test]
    fn directory_queue_replaces_requeued_paths() {
        let mut queue = DirectoryQueue::default();
        queue.push(directory("a", 1));
        queue.push(directory("a/b", 2));
        queue.push(directory("a", 3));
        assert_eq!(queued(&queue), [("a/b", 2), ("a", 3)]);
    }

    #[test]
    fn directory_queue_removes_one_path_or_a_subtree() {
        let mut queue = DirectoryQueue::default();
        for (index, path) in ["a", "a/b", "a/b/c", "ab", "d"].into_iter().enumerate() {
            queue.push(directory(path, index as u64));
        }
        queue.remove(Path::new("missing"), false);
        queue.remove(Path::new("d"), false);
        assert_eq!(
            queued(&queue),
            [("a", 0), ("a/b", 1), ("a/b/c", 2), ("ab", 3)]
        );
        queue.remove(Path::new("a/b"), true);
        assert_eq!(queued(&queue), [("a", 0), ("ab", 3)]);
    }

    #[test]
    fn directory_queue_takes_selected_directories_in_order() {
        let mut queue = DirectoryQueue::default();
        for (index, path) in ["a", "b", "a/c", "d"].into_iter().enumerate() {
            queue.push(directory(path, index as u64));
        }
        let taken = queue.take_where(|dir| !dir.path.starts_with("a"));
        let taken = taken.iter().map(|dir| dir.inode).collect::<Vec<_>>();
        assert_eq!(taken, [1, 3]);
        assert_eq!(queued(&queue), [("a", 0), ("a/c", 2)]);
        queue.push(directory("b", 4));
        assert_eq!(queue.take().len(), 3);
        assert!(queued(&queue).is_empty());
    }
}
