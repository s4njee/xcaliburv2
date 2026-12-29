//! Finding files.
//!
//! [`Walker`] goes through folders and gives every file, folder and link in them, in the order of the
//! bytes of their paths. What can't be read comes out as an error in its place, and the walk goes on.
//!
//! ```
//! use xc_core::stream::walk::Walker;
//!
//! # fn main() -> xc_core::Result<()> {
//! let folder = tempfile::tempdir()?;
//! for name in ["notes.txt", "notes.txt~", "build"] {
//!     std::fs::write(folder.path().join(name), "text")?;
//! }
//! let mut found = Vec::new();
//! for item in Walker::new(folder.path(), "docs").exclude(["*~", "/docs/build"])? {
//!     found.push(item?.meta.path);
//! }
//! assert_eq!(found, ["docs", "docs/notes.txt"].map(std::path::PathBuf::from));
//! # Ok(())
//! # }
//! ```

use super::meta::{Keep, MemberKind, MemberMeta};
use crate::entry::atime::Mode;
use crate::error::{Context, Error, Result};
use crate::platform::{self, Metadata, MetadataExt};
use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
#[cfg(unix)]
use rustix::fs::{Dir, OFlags};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

/// A file, folder or link on disk that can go into an archive.
///
/// # Example
///
/// ```
/// use xc_core::stream::meta::Keep;
/// use xc_core::stream::walk::WalkItem;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.txt");
/// std::fs::write(&path, "text")?;
/// let mut item = WalkItem::new(&path, "docs/a.txt", Keep::None)?;
/// let known = false; // Whether an earlier backup has this file, by its size and time.
/// if !known {
///     item.read_attributes(Keep::All)?;
/// }
/// assert_eq!(item.meta.path, std::path::Path::new("docs/a.txt"));
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct WalkItem {
    /// Where it is.
    pub disk: PathBuf,
    /// What an archive would say about it. The caller may change this, for instance the name.
    pub meta: MemberMeta,
    /// Which attributes are read, when the file changed since it was found.
    pub keep: Keep,
}

impl WalkItem {
    /// What is at `disk`, with its attributes, as a member called `path`. A symbolic link is itself.
    pub fn new(disk: impl Into<PathBuf>, path: impl Into<PathBuf>, keep: Keep) -> Result<Self> {
        let disk = disk.into();
        let meta = MemberMeta::read(&disk, path, keep)?;
        Ok(Self { disk, meta, keep })
    }

    /// Read its attributes, for an item that was made without: they take longer than the rest, and
    /// a backup needs them only for files that changed.
    pub fn read_attributes(&mut self, keep: Keep) -> Result<()> {
        self.keep = keep;
        let metadata = platform::symlink_metadata(&self.disk)
            .with_context(|| format!("{}: Cannot stat", self.disk.display()))?;
        self.meta
            .read_attributes(&self.disk, None, &metadata, self.keep)
    }

    /// Open the file, and bring `meta` up to date with it.
    pub(crate) fn open(&self, meta: &mut MemberMeta) -> Result<(File, Metadata)> {
        let opening = || format!("opening {}", self.disk.display());
        // Only the owner may leave the time of the last access alone.
        let file = Mode::System
            .open_file(&self.disk, false)
            .or_else(|error| match error.kind() {
                io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied => {
                    Mode::Default.open_file(&self.disk, false)
                }
                _ => Err(error),
            })
            .with_context(opening)?;
        let metadata = platform::file_metadata(&file).with_context(opening)?;
        if !metadata.is_file() || metadata.is_symlink() {
            return Err(Error::source_changed(format!(
                "{} is no longer a file",
                self.disk.display()
            )));
        }
        let now = MemberMeta::of(&self.disk, meta.path.clone(), &metadata)?;
        let same = |was: &MemberMeta| (was.identity, was.size, was.modified, was.changed);
        if same(&self.meta) != same(&now) {
            let records = std::mem::take(&mut meta.records);
            *meta = MemberMeta { records, ..now };
            meta.read_attributes(&self.disk, Some(&file), &metadata, self.keep)?;
        }
        Ok((file, metadata))
    }
}

/// Patterns as in a `.gitignore` file, one on each line.
///
/// `*.o` matches at any depth, `/top` and `a/b` from where the patterns count, and `name/` only a
/// folder. `**` stands for any number of folders. A pattern after `!` takes back an earlier one.
///
/// # Example
///
/// ```
/// use std::path::Path;
/// use xc_core::stream::walk::Patterns;
///
/// let (patterns, problems) = Patterns::parse(b"*.log\n!keep.log\nbuild/\n");
/// assert!(problems.is_empty() && !patterns.is_empty());
/// assert_eq!(patterns.leaves_out(Path::new("a.log"), false), Some(true));
/// assert_eq!(patterns.leaves_out(Path::new("keep.log"), false), Some(false));
/// assert_eq!(patterns.leaves_out(Path::new("build"), true), Some(true));
/// assert_eq!(patterns.leaves_out(Path::new("a.txt"), false), None);
/// ```
#[derive(Clone, Debug)]
pub struct Patterns(Gitignore);

impl Patterns {
    /// Read `text`. As git does, this goes on past a pattern that makes no sense, and returns what is
    /// wrong with it.
    pub fn parse(text: &[u8]) -> (Self, Vec<String>) {
        let mut patterns = GitignoreBuilder::new("");
        let mut wrong = Vec::new();
        for line in text.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let line = platform::os_str(line);
            let line = line.to_string_lossy();
            if let Err(error) = patterns.add_line(None, &line) {
                wrong.push(error.to_string());
            }
        }
        let patterns = patterns.build().unwrap_or_else(|error| {
            wrong.push(error.to_string());
            Gitignore::empty()
        });
        (Self(patterns), wrong)
    }

    /// Whether there is no pattern.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether to leave out `path`, which is relative to where the patterns count. `None` if no pattern
    /// says anything about it. The folders above it aren't looked at: what is in a folder that is left
    /// out never gets this far.
    pub fn leaves_out(&self, path: &Path, folder: bool) -> Option<bool> {
        match self.0.matched(path, folder) {
            Match::None => None,
            Match::Ignore(_) => Some(true),
            Match::Whitelist(_) => Some(false),
        }
    }
}

/// Which symbolic links lead somewhere. The others are links in the archive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Follow {
    /// None.
    Never,
    /// Those that the walk starts from.
    #[default]
    Roots,
    /// All, except those that lead nowhere or to a folder they are in.
    Always,
}

/// Why something is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Reason {
    /// A pattern of [`Walker::exclude`].
    Excluded,
    /// An ignore file.
    IgnoreFile,
    /// The rest of a folder with a `CACHEDIR.TAG`.
    Cache,
    /// Its `nodump` flag.
    NoDump,
    /// It is too large.
    Size,
    /// What is in a folder on another filesystem. The folder itself is there.
    FileSystem,
    /// It is one of [`Walker::without`].
    Identity,
    /// It is a socket, which no archive can hold.
    Socket,
}

/// Something that was left out. For [`Reason::Cache`] and [`Reason::FileSystem`] this is the folder.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct LeftOut<'a> {
    /// Where it is.
    pub disk: &'a Path,
    /// The path it would have.
    pub path: &'a Path,
    /// Why.
    pub reason: Reason,
}

/// Something that couldn't be read. Of a folder, some or all of its contents are missing then.
#[derive(Debug)]
#[non_exhaustive]
pub struct WalkError {
    /// Where it is.
    pub disk: PathBuf,
    /// The path it would have.
    pub path: PathBuf,
    /// What happened.
    pub error: Error,
}

impl fmt::Display for WalkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for WalkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

impl From<WalkError> for Error {
    fn from(error: WalkError) -> Self {
        error.error
    }
}

/// The signature that makes a file called `CACHEDIR.TAG` one: <https://bford.info/cachedir/>.
const CACHE_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";
const CACHE_TAG: &str = "CACHEDIR.TAG";

/// Device and inode.
type Identity = (u64, u64);

/// A folder that was found, to go into later.
struct Folder {
    disk: PathBuf,
    path: PathBuf,
    identity: Identity,
}

/// A folder that the walk is in.
struct Level {
    folder: Folder,
    names: std::iter::Peekable<std::vec::IntoIter<OsString>>,
    /// Folders in it whose contents come later, by name with a slash. After `a` comes `a-b`, and only
    /// then `a/c`.
    below: BTreeMap<Vec<u8>, Folder>,
    ignore: Vec<Patterns>,
}

type FilterPath<'a> = dyn FnMut(&Path, &Path) -> bool + Send + 'a;
type FilterItem<'a> = dyn FnMut(&WalkItem) -> bool + Send + 'a;
type Report<'a> = dyn FnMut(LeftOut<'_>) + Send + 'a;

/// Finds files. An iterator over them, with the options as methods. See the [module](self).
///
/// Every path comes after the folder it is in, and paths are in the order of their bytes, on every
/// system. `a-b` therefore comes before `a/c`. This holds within what the walk starts from.
///
/// It keeps the names in the folders above the current place in memory, and nothing else that grows.
///
/// # Example
///
/// ```
/// use xc_core::stream::meta::{Keep, MemberKind, MemberMeta};
/// use xc_core::stream::walk::{Follow, Reason, Walker};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// for (name, contents) in [("a.txt", "text"), ("b.tmp", "text"), ("large", "more text")] {
///     std::fs::write(folder.path().join(name), contents)?;
/// }
/// std::fs::write(folder.path().join(".backupignore"), "*.tmp\n")?;
/// let output = folder.path().join("backup.tar");
/// std::fs::File::create(&output)?;
/// let archive = MemberMeta::read(&output, "backup.tar", Keep::None)?.identity.unwrap();
///
/// let mut left_out = Vec::new();
/// let mut names = Vec::new();
/// let walker = Walker::new(folder.path(), "")
///     .keep(Keep::Everyday)
///     .follow(Follow::Never)
///     .ignore_file(".backupignore")
///     .leave_out_caches()
///     .leave_out_nodump()
///     .leave_out_larger(8)
///     .one_file_system()
///     // The archive that is being written.
///     .without(archive.device, archive.inode)
///     // Decide by name, or by what is known about a file.
///     .filter_path(|_, path| path != std::path::Path::new("private"))
///     .filter_item(|item| item.meta.kind != MemberKind::Fifo)
///     .on_left_out(|left| left_out.push((left.path.to_owned(), left.reason)));
/// for item in walker {
///     match item {
///         Ok(item) => names.push(item.meta.path),
///         // The walk goes on after it.
///         Err(error) => eprintln!("{}: {}", error.path.display(), error.error),
///     }
/// }
/// assert_eq!(names, [".backupignore", "a.txt"].map(std::path::PathBuf::from));
/// assert!(left_out.contains(&("b.tmp".into(), Reason::IgnoreFile)));
/// assert!(left_out.contains(&("large".into(), Reason::Size)));
/// # Ok(())
/// # }
/// ```
pub struct Walker<'a> {
    roots: VecDeque<(PathBuf, PathBuf)>,
    keep: Keep,
    follow: Follow,
    exclude: Vec<Patterns>,
    ignore_files: Vec<OsString>,
    caches: bool,
    nodump: bool,
    larger: Option<u64>,
    one_file_system: bool,
    without: HashSet<Identity>,
    filter_path: Option<Box<FilterPath<'a>>>,
    filter: Option<Box<FilterItem<'a>>>,
    report: Option<Box<Report<'a>>>,
    levels: Vec<Level>,
    errors: VecDeque<WalkError>,
    /// The filesystem that the walk started on.
    device: u64,
}

impl fmt::Debug for Walker<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Walker")
            .field("roots", &self.roots)
            .field("at", &self.levels.last().map(|level| &level.folder.disk))
            .finish_non_exhaustive()
    }
}

impl<'a> Walker<'a> {
    /// Start from `disk`, which gets the path `path`. If that is empty, `disk` itself isn't given, only
    /// what is in it.
    pub fn new(disk: impl Into<PathBuf>, path: impl Into<PathBuf>) -> Self {
        Self {
            roots: VecDeque::from([(disk.into(), path.into())]),
            keep: Keep::None,
            follow: Follow::default(),
            exclude: Vec::new(),
            ignore_files: Vec::new(),
            caches: false,
            nodump: false,
            larger: None,
            one_file_system: false,
            without: HashSet::new(),
            filter_path: None,
            filter: None,
            report: None,
            levels: Vec::new(),
            errors: VecDeque::new(),
            device: 0,
        }
    }

    /// Go on with `disk` after what came before. What is in both is given twice.
    #[must_use]
    pub fn and(mut self, disk: impl Into<PathBuf>, path: impl Into<PathBuf>) -> Self {
        self.roots.push_back((disk.into(), path.into()));
        self
    }

    /// Read these attributes too. Without this, [`WalkItem::read_attributes`] does it later.
    #[must_use]
    pub fn keep(mut self, keep: Keep) -> Self {
        self.keep = keep;
        self
    }

    /// Which symbolic links to follow. What one leads to is given with the path of the link, and with
    /// its real place on the disk.
    #[must_use]
    pub fn follow(mut self, follow: Follow) -> Self {
        self.follow = follow;
        self
    }

    /// Leave out what these [`Patterns`] match. They count for the paths that the walk gives, from the
    /// top, and have the last word over ignore files. What the walk starts from always stays.
    pub fn exclude<P: AsRef<str>>(mut self, patterns: impl IntoIterator<Item = P>) -> Result<Self> {
        let mut text = String::new();
        for pattern in patterns {
            text.push_str(pattern.as_ref());
            text.push('\n');
        }
        let (patterns, wrong) = Patterns::parse(text.as_bytes());
        if let Some(wrong) = wrong.first() {
            return Err(Error::invalid_request(wrong.clone()));
        }
        self.exclude.push(patterns);
        Ok(self)
    }

    /// Read a file called `name` in each folder for more [`Patterns`], for that folder and below. Of
    /// several such files the last one that was added has the last word. If one can't be read that is an
    /// error, and the folder is given without its patterns.
    #[must_use]
    pub fn ignore_file(mut self, name: impl Into<OsString>) -> Self {
        self.ignore_files.push(name.into());
        self
    }

    /// Of a folder with a [`CACHEDIR.TAG`](https://bford.info/cachedir/), give only itself and the tag.
    #[must_use]
    pub fn leave_out_caches(mut self) -> Self {
        self.caches = true;
        self
    }

    /// Leave out files and folders with the `nodump` flag of the filesystem.
    #[must_use]
    pub fn leave_out_nodump(mut self) -> Self {
        self.nodump = true;
        self
    }

    /// Leave out files of more than `size` bytes.
    #[must_use]
    pub fn leave_out_larger(mut self, size: u64) -> Self {
        self.larger = Some(size);
        self
    }

    /// Don't go into folders on another filesystem than the one that the walk started on.
    #[must_use]
    pub fn one_file_system(mut self) -> Self {
        self.one_file_system = true;
        self
    }

    /// Leave out the file with this device and inode, by any name. For the archive that is being made.
    #[must_use]
    pub fn without(mut self, device: u64, inode: u64) -> Self {
        self.without.insert((device, inode));
        self
    }

    /// Give only those for which `keep`, called with the place on disk and the path, says so. This is
    /// before anything is known about them, and saves the time to find out.
    #[must_use]
    pub fn filter_path(mut self, keep: impl FnMut(&Path, &Path) -> bool + Send + 'a) -> Self {
        self.filter_path = Some(Box::new(keep));
        self
    }

    /// Give only those for which `keep` says so, and go only into such folders.
    #[must_use]
    pub fn filter_item(mut self, keep: impl FnMut(&WalkItem) -> bool + Send + 'a) -> Self {
        self.filter = Some(Box::new(keep));
        self
    }

    /// Be told what is left out, except by the caller's own functions.
    #[must_use]
    pub fn on_left_out(mut self, report: impl FnMut(LeftOut<'_>) + Send + 'a) -> Self {
        self.report = Some(Box::new(report));
        self
    }

    fn left_out(&mut self, disk: &Path, path: &Path, reason: Reason) {
        if let Some(report) = &mut self.report {
            report(LeftOut { disk, path, reason });
        }
    }

    fn start(&mut self, disk: PathBuf, path: PathBuf) -> Option<Result<WalkItem, WalkError>> {
        self.levels.push(Level {
            folder: Folder {
                disk: PathBuf::new(),
                path: PathBuf::new(),
                identity: (0, 0),
            },
            names: Vec::new().into_iter().peekable(),
            below: BTreeMap::new(),
            ignore: Vec::new(),
        });
        self.look(disk, path, true)
    }

    /// Look at what a folder has at `disk`.
    fn look(
        &mut self,
        disk: PathBuf,
        path: PathBuf,
        root: bool,
    ) -> Option<Result<WalkItem, WalkError>> {
        if !root
            && let Some(keep) = &mut self.filter_path
            && !keep(&disk, &path)
        {
            return None;
        }
        match self.find(disk.clone(), path.clone(), root) {
            Ok(item) => item.map(Ok),
            Err(error) => Some(Err(WalkError { disk, path, error })),
        }
    }

    fn find(&mut self, mut disk: PathBuf, path: PathBuf, root: bool) -> Result<Option<WalkItem>> {
        let stat = |disk: &Path| {
            platform::symlink_metadata(disk)
                .with_context(|| format!("{}: Cannot stat", disk.display()))
        };
        let mut metadata = stat(&disk)?;
        let follow = match self.follow {
            Follow::Never => false,
            Follow::Roots => root,
            Follow::Always => true,
        };
        if follow
            && metadata.is_symlink()
            && let Ok(target) = std::fs::canonicalize(&disk)
            && let Ok(found) = stat(&target)
            && !self.is_above(identity(&found))
        {
            (disk, metadata) = (target, found);
        }
        let folder = metadata.is_dir() && !metadata.is_symlink();
        let reason = if is_socket(&metadata) {
            Some(Reason::Socket)
        } else if self.without.contains(&identity(&metadata)) {
            Some(Reason::Identity)
        } else if root {
            None
        } else if let Some(reason) = self.ignored(&path, folder) {
            Some(reason)
        } else if metadata.is_file() && self.larger.is_some_and(|size| metadata.len() > size) {
            Some(Reason::Size)
        } else if self.nodump && has_nodump(&disk, &metadata) {
            Some(Reason::NoDump)
        } else {
            None
        };
        if let Some(reason) = reason {
            self.left_out(&disk, &path, reason);
            return Ok(None);
        }
        let mut meta = MemberMeta::of(&disk, path.clone(), &metadata)?;
        if self.keep != Keep::None {
            meta.read_attributes(&disk, None, &metadata, self.keep)?;
        }
        let item = WalkItem {
            disk,
            meta,
            keep: self.keep,
        };
        if !root
            && let Some(keep) = &mut self.filter
            && !keep(&item)
        {
            return Ok(None);
        }
        if root {
            self.device = metadata.dev();
        }
        if folder {
            if self.one_file_system && metadata.dev() != self.device {
                self.left_out(&item.disk, &path, Reason::FileSystem);
            } else {
                let mut name = path
                    .file_name()
                    .unwrap_or_default()
                    .as_encoded_bytes()
                    .to_vec();
                name.push(b'/');
                let folder = Folder {
                    disk: item.disk.clone(),
                    path: path.clone(),
                    identity: identity(&metadata),
                };
                let level = self.levels.last_mut().expect("it was found in one");
                level.below.insert(name, folder);
            }
        }
        // It has no name to give.
        let nameless = path.as_os_str().is_empty() && item.meta.kind == MemberKind::Directory;
        Ok((!nameless).then_some(item))
    }

    /// Whether the walk is in this folder.
    fn is_above(&self, identity: Identity) -> bool {
        self.levels
            .iter()
            .any(|level| level.folder.identity == identity)
    }

    fn ignored(&self, path: &Path, folder: bool) -> Option<Reason> {
        for patterns in self.exclude.iter().rev() {
            if let Some(out) = patterns.leaves_out(path, folder) {
                return out.then_some(Reason::Excluded);
            }
        }
        for level in self.levels.iter().rev() {
            for patterns in level.ignore.iter().rev() {
                let below = path.strip_prefix(&level.folder.path).ok()?;
                if let Some(out) = patterns.leaves_out(below, folder) {
                    return out.then_some(Reason::IgnoreFile);
                }
            }
        }
        None
    }

    /// Go into a folder. What fails is an error for later, and whatever could be read counts.
    fn enter(&mut self, folder: Folder) {
        let mut names = Vec::new();
        if let Err(error) = list(&folder, &mut names) {
            self.fail(&folder.disk, &folder.path, error);
        }
        if self.caches
            && names.iter().any(|name| name == CACHE_TAG)
            && is_cache(&folder.disk.join(CACHE_TAG))
        {
            names = vec![CACHE_TAG.into()];
            self.left_out(&folder.disk, &folder.path, Reason::Cache);
        }
        let mut ignore = Vec::new();
        for name in self.ignore_files.clone() {
            if !names.contains(&name) {
                continue;
            }
            let (disk, path) = (folder.disk.join(&name), folder.path.join(&name));
            match read_patterns(&disk) {
                Ok((patterns, wrong)) => {
                    for wrong in wrong {
                        let error = Error::invalid_request(format!("{}: {wrong}", disk.display()));
                        self.fail(&disk, &path, error);
                    }
                    ignore.push(patterns);
                }
                Err(error) => self.fail(&disk, &path, error),
            }
        }
        names.sort_unstable();
        self.levels.push(Level {
            folder,
            names: names.into_iter().peekable(),
            below: BTreeMap::new(),
            ignore,
        });
    }

    fn fail(&mut self, disk: &Path, path: &Path, error: Error) {
        self.errors.push_back(WalkError {
            disk: disk.to_owned(),
            path: path.to_owned(),
            error,
        });
    }
}

impl Iterator for Walker<'_> {
    type Item = Result<WalkItem, WalkError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(error) = self.errors.pop_front() {
                return Some(Err(error));
            }
            if let Err(error) = crate::check_interrupt() {
                // This is the end, also for a caller that goes on after errors.
                let (disk, path) = match self.levels.pop() {
                    Some(level) => (level.folder.disk, level.folder.path),
                    None => self.roots.pop_front()?,
                };
                self.levels.clear();
                self.roots.clear();
                return Some(Err(WalkError {
                    disk,
                    path,
                    error: error.into(),
                }));
            }
            let Some(level) = self.levels.last_mut() else {
                let (disk, path) = self.roots.pop_front()?;
                if let Some(found) = self.start(disk, path) {
                    return Some(found);
                }
                continue;
            };
            let below = level.below.first_key_value().map(|(name, _)| name);
            let below_first = match (level.names.peek(), below) {
                (Some(name), Some(below)) => below.as_slice() < name.as_encoded_bytes(),
                (None, Some(_)) => true,
                (_, None) => false,
            };
            if below_first {
                let (_, folder) = level.below.pop_first().expect("there is one");
                self.enter(folder);
            } else if let Some(name) = level.names.next() {
                let (disk, path) = (level.folder.disk.join(&name), level.folder.path.join(&name));
                if let Some(found) = self.look(disk, path, false) {
                    return Some(found);
                }
            } else {
                self.levels.pop();
            }
        }
    }
}

fn identity(metadata: &Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

#[cfg(unix)]
fn is_socket(metadata: &Metadata) -> bool {
    metadata.file_type().is_socket()
}

#[cfg(windows)]
fn is_socket(_: &Metadata) -> bool {
    false
}

/// The names in `folder`, which has to be the one that was found.
#[cfg(unix)]
fn list(folder: &Folder, names: &mut Vec<OsString>) -> Result<()> {
    let opening = || format!("{}: Cannot open", folder.disk.display());
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file: File = rustix::fs::open(&folder.disk, flags, rustix::fs::Mode::empty())
        .map_err(io::Error::from)
        .with_context(opening)?
        .into();
    if identity(&file.metadata().with_context(opening)?) != folder.identity {
        return Err(Error::source_changed(format!(
            "{} is another folder now",
            folder.disk.display()
        )));
    }
    let reading = || format!("{}: Cannot read", folder.disk.display());
    let entries = Dir::new(file)
        .map_err(io::Error::from)
        .with_context(reading)?;
    for entry in entries {
        let entry = entry.map_err(io::Error::from).with_context(reading)?;
        let name = entry.file_name().to_bytes();
        if !matches!(name, b"." | b"..") {
            names.push(crate::platform::os_string(name));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn list(folder: &Folder, names: &mut Vec<OsString>) -> Result<()> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    };

    let opening = || format!("{}: Cannot open", folder.disk.display());
    let file = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&folder.disk)
        .with_context(opening)?;
    let metadata = platform::file_metadata(&file).with_context(opening)?;
    if !metadata.is_dir()
        || cap_std::fs::MetadataExt::file_attributes(&metadata) & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || identity(&metadata) != folder.identity
    {
        return Err(Error::source_changed(format!(
            "{} is another folder now",
            folder.disk.display()
        )));
    }
    let reading = || format!("{}: Cannot read", folder.disk.display());
    let directory = cap_std::fs::Dir::from_std_file(file);
    for entry in directory.entries().with_context(reading)? {
        names.push(entry.with_context(reading)?.file_name());
    }
    Ok(())
}

/// Open a file that others put there. It can be a pipe that nobody writes to.
fn open_small(path: &Path) -> io::Result<File> {
    let file = Mode::Default.open_file(path, true)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    Ok(file)
}

#[cfg(windows)]
fn has_nodump(_: &Path, _: &Metadata) -> bool {
    false
}

fn is_cache(tag: &Path) -> bool {
    let mut start = [0; CACHE_SIGNATURE.len()];
    open_small(tag)
        .is_ok_and(|mut file| file.read_exact(&mut start).is_ok() && start == *CACHE_SIGNATURE)
}

fn read_patterns(path: &Path) -> Result<(Patterns, Vec<String>)> {
    /// Far more than any list of patterns.
    const MOST: u64 = 16 << 20;
    let reading = || format!("cannot read {}", path.display());
    let mut text = Vec::new();
    open_small(path)
        .and_then(|file| file.take(MOST + 1).read_to_end(&mut text))
        .with_context(reading)?;
    if text.len() as u64 > MOST {
        return Err(Error::invalid_request(format!(
            "{} is too large for a list of patterns",
            path.display()
        )));
    }
    Ok(Patterns::parse(&text))
}

#[cfg(target_os = "linux")]
fn has_nodump(disk: &Path, _: &Metadata) -> bool {
    use rustix::fs::{AtFlags, CWD, StatxAttributes, StatxFlags, statx};
    statx(CWD, disk, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::empty())
        .is_ok_and(|found| found.stx_attributes.contains(StatxAttributes::NODUMP))
}

#[cfg(target_os = "macos")]
fn has_nodump(_: &Path, metadata: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    metadata.st_flags() & libc::UF_NODUMP != 0
}
