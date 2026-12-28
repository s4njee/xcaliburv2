//! Destination files: temporary names, partial writes and their coverage, atomic
//! publication, directory creation, and the before/after listing used to compare.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::acls;
use crate::errors::{acls_set, crtime_set, perms_set, times_set};
use crate::ffi;
use crate::idmap;
use crate::protocol::{Attrs, EntryMeta, HardlinkKey, Options};
use crate::xattr;

use super::receiver::dir::same_secs;

/// The receiver maps file I/O errors with this prefix to rsync's exit code 11.
pub(super) const WRITE_FAILED: &str = "write failed on ";

pub(super) fn write_error(path: &Path, error: io::Error) -> io::Error {
    let text = format!("{WRITE_FAILED}\"{}\": {}", path.display(), crate::errors::describe(&error));
    crate::errors::FileError::wrap(path, &error, text)
}

/// Whether the destination would not have one file written, which says nothing of the next.
/// A full disk or a lost one does, and ends the transfer.
pub(super) fn refused(error: &io::Error) -> bool {
    let errno = crate::errors::FileError::of(error).map_or(error.raw_os_error(), |file| file.errno);
    matches!(errno, Some(libc::EACCES | libc::EPERM))
}

/// What the receiver keeps of a destination entry: from a bulk listing on macOS
/// (`getattrlistbulk`), or a stat. Its accessors are `fs::Metadata`'s; `mode` carries the
/// type bits as `st_mode` does.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Stat {
    mode: u32,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
    uid: u32,
    gid: u32,
    dev: u64,
    ino: u64,
    atime: i64,
    crtime: i64,
    flags: u32,
    /// What `-A`/`-X` found differing from the source before anything was written: the
    /// `IF_ACL`/`IF_XATTR` item flags of fs.cpp (see `note_metadata`).
    differs: MetadataDiffers,
}

/// The source's ACLs or xattrs against a destination entry's, compared before writing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MetadataDiffers {
    pub(super) acl: bool,
    /// The access ACL's own entries differ, not just its mode-linked ones: rsync then
    /// itemizes a mode change as `a`, keeping `p` for the special bits.
    pub(super) access_acl: bool,
    pub(super) xattr: bool,
}

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;
const S_IFIFO: u32 = 0o010000;

impl Stat {
    pub(super) fn mode(&self) -> u32 {
        self.mode
    }
    pub(super) fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }
    pub(super) fn is_file(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }
    pub(super) fn is_symlink(&self) -> bool {
        self.mode & S_IFMT == S_IFLNK
    }
    /// The wire's entry type, as `scan::kind_of` gives it for a stat.
    pub(super) fn kind(&self) -> u8 {
        match self.mode & S_IFMT {
            S_IFREG => crate::protocol::T_REG,
            S_IFDIR => crate::protocol::T_DIR,
            S_IFLNK => crate::protocol::T_LNK,
            S_IFIFO => crate::protocol::T_FIFO,
            0o140000 => crate::protocol::T_SOCK,
            0o020000 => crate::protocol::T_CHR,
            0o060000 => crate::protocol::T_BLK,
            _ => crate::protocol::T_NONE,
        }
    }
    pub(super) fn len(&self) -> u64 {
        self.size
    }
    pub(super) fn mtime(&self) -> i64 {
        self.mtime
    }
    pub(super) fn mtime_nsec(&self) -> i64 {
        self.mtime_nsec
    }
    pub(super) fn uid(&self) -> u32 {
        self.uid
    }
    pub(super) fn gid(&self) -> u32 {
        self.gid
    }
    pub(super) fn dev(&self) -> u64 {
        self.dev
    }
    pub(super) fn ino(&self) -> u64 {
        self.ino
    }
    pub(super) fn differs(&self) -> MetadataDiffers {
        self.differs
    }
    pub(super) fn set_differs(&mut self, differs: MetadataDiffers) {
        self.differs = differs;
    }
    pub(super) fn atime(&self) -> i64 {
        self.atime
    }
    pub(super) fn crtime(&self) -> i64 {
        self.crtime
    }
    pub(super) fn flags(&self) -> u32 {
        self.flags
    }

    /// `--dest-index`'s copy (receiver/index.rs). `differs` is the source's, not kept.
    pub(super) fn put(&self, e: &mut xs_wire::Encoder) {
        e.var(u64::from(self.mode)).var(self.size).svar(self.mtime).svar(self.mtime_nsec);
        e.var(u64::from(self.uid)).var(u64::from(self.gid)).var(self.dev).var(self.ino).svar(self.atime);
    }

    pub(super) fn get(d: &mut xs_wire::Decoder<'_>) -> Result<Self, xs_wire::DecodeError> {
        let narrow =
            |value: u64| u32::try_from(value).map_err(|_| xs_wire::DecodeError::Invalid("stat field out of range".into()));
        Ok(Self {
            mode: narrow(d.var()?)?,
            size: d.var()?,
            mtime: d.svar()?,
            mtime_nsec: d.svar()?,
            uid: narrow(d.var()?)?,
            gid: narrow(d.var()?)?,
            dev: d.var()?,
            ino: d.var()?,
            atime: d.svar()?,
            // Not kept: -N does not go with an index.
            crtime: 0,
            flags: 0,
            differs: MetadataDiffers::default(),
        })
    }
}

impl Stat {
    /// An entry as this end has it: with `--fake-super`, what is kept in its attribute.
    pub(super) fn of(opts: &Options, path: &Path, metadata: &fs::Metadata) -> Self {
        Stat::from(metadata).seen(opts, path)
    }

    pub(super) fn seen(mut self, opts: &Options, path: &Path) -> Self {
        if let Some(kept) = crate::fake_super::read(opts, path, self.is_file() || self.is_dir()) {
            if kept.mode & S_IFMT != self.mode & S_IFMT {
                self.size = 0;
            }
            (self.mode, self.uid, self.gid) = (kept.mode, kept.uid, kept.gid);
        }
        self
    }
}

impl From<&fs::Metadata> for Stat {
    fn from(metadata: &fs::Metadata) -> Self {
        Self {
            mode: metadata.mode(),
            size: metadata.len(),
            mtime: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
            uid: metadata.uid(),
            gid: metadata.gid(),
            dev: metadata.dev(),
            ino: metadata.ino(),
            atime: metadata.atime(),
            crtime: ffi::crtime(metadata),
            flags: ffi::file_flags(metadata),
            differs: MetadataDiffers::default(),
        }
    }
}

pub(super) struct InFile {
    /// Where the data goes: a temporary name or the destination itself.
    pub(super) temp: PathBuf,
    /// Keeps the temporary file registered for signal cleanup while this exists.
    pub(super) _guard: Option<TempGuard>,
    /// `--write-devices`: the data is written into the existing device at the final name,
    /// which is never truncated, renamed, given attributes or removed.
    pub(super) device: bool,
    /// `--inplace`: a regular file at the final name. Failed transfers leave the inode in place.
    pub(super) inplace: bool,
    /// `--no-atomic`: a new file already under its final name, which is removed if it fails.
    pub(super) direct: bool,
    /// With --partial: the verified prefix a signal may keep (`kept_prefix`).
    pub(super) kept: Option<Arc<AtomicI64>>,
    /// Less than this is not worth keeping.
    pub(super) least_kept: i64,
    /// What the next run needs if this one is killed.
    pub(super) notes: super::restart::Notes,
    pub(super) file: File,
    pub(super) final_path: PathBuf,
    pub(super) ranges: Vec<(i64, i64)>,
    pub(super) total: Option<i64>,
    pub(super) attrs: Option<Attrs>,
    pub(super) status: Option<u8>,
    pub(super) finished: bool,
    /// Ranges handed to the write pool but not yet completed.
    pub(super) pending: usize,
    /// Everything the completion event needs once the last write returns.
    pub(super) entry: EntryMeta,
    pub(super) before: Option<Stat>,
    pub(super) event_path: Vec<u8>,
    pub(super) link_key: Option<HardlinkKey>,
    /// The verified destination prefix already in the output.
    pub(super) prefix: i64,
    pub(super) prefix_ok: bool,
    /// Incoming chunk ranges reserved before their writes finish, for overlap checks.
    pub(super) chunks: BTreeMap<i64, i64>,
    /// This attempt carries LITERAL/COPY records and a DELTA_END digest.
    pub(super) delta: bool,
    /// The file started as a clone of the basis, so a block that stays where it was is there.
    pub(super) cloned: bool,
    pub(super) delta_sum: xs_wire::algorithms::Sum,
    /// A basis block or temp write failed; the attempt drains but never publishes.
    pub(super) ok: bool,
    /// Its row in the progress display while it arrives.
    pub(super) slot: crate::progress::FileSlot,
}

impl InFile {
    /// The transfer of this file stopped: how much of its start to keep, if it is worth it.
    pub(super) fn worth_keeping(&self, opts: &Options) -> Option<i64> {
        self.kept.as_ref()?;
        Some(kept_prefix(&self.ranges, self.prefix, self.total.unwrap_or(0))).filter(|&length| length >= opts.least_kept())
    }

    /// Drop a failed attempt's temporary output.
    pub(super) fn discard(&mut self) {
        let _alone = settling();
        // Under its final name, a later attempt's file may have taken its place.
        let ours = !self.direct
            || match (self.file.metadata(), fs::symlink_metadata(&self.temp)) {
                (Ok(open), Ok(named)) => (open.dev(), open.ino()) == (named.dev(), named.ino()),
                _ => false,
            };
        if self.is_temporary() && ours {
            let _ = fs::remove_file(&self.temp);
        }
        self.notes.end();
    }

    /// Keep the first `length` bytes where the next run finds them.
    pub(super) fn keep(&mut self, length: i64, opts: &Options) -> bool {
        let keep_at = partial_path(opts, &self.final_path);
        let _alone = settling();
        let kept =
            self.file.set_len(length as u64).is_ok() && keep_partial(&self.temp, keep_at.as_deref().unwrap_or(&self.final_path));
        self.notes.end();
        kept
    }

    pub(super) fn is_temporary(&self) -> bool {
        !self.device && !self.inplace
    }

    pub(super) fn layout(&self) -> crate::sparse::Layout {
        use crate::sparse::Layout;
        match (crate::sparse::enabled() && !self.device, self.inplace) {
            (false, _) => Layout::Plain,
            (true, false) => Layout::SparseNew,
            (true, true) => Layout::SparseExisting,
        }
    }

    /// After a range is written: what a signal may keep under --partial, and the next run
    /// after a crash.
    pub(super) fn note_kept(&mut self) {
        if let Some(kept) = &self.kept {
            let length = kept_prefix(&self.ranges, self.prefix, self.total.unwrap_or(0));
            kept.store(if length < self.least_kept { 0 } else { length }, Ordering::Relaxed);
            self.notes.update(length, &self.temp, &self.file, &self.final_path);
        }
    }
}

pub(super) fn add_range(ranges: &mut Vec<(i64, i64)>, start: i64, end: i64) {
    let mut merged_start = start;
    let mut merged_end = end;
    ranges.retain(|&(a, b)| {
        if b < merged_start || a > merged_end {
            true
        } else {
            merged_start = merged_start.min(a);
            merged_end = merged_end.max(b);
            false
        }
    });
    ranges.push((merged_start, merged_end));
    ranges.sort_unstable();
}

pub(super) fn covered_from(ranges: &[(i64, i64)], prefix: i64, total: i64) -> bool {
    let mut position = prefix;
    for &(start, end) in ranges {
        if start > position {
            return false;
        }
        if end > position {
            position = end;
        }
    }
    position >= total
}

/// The permissions a received regular file ends with (`fs.cpp`, rsync's `dest_mode`): the
/// source's with -p. Without it, a file replacing a regular file keeps that file's mode, and
/// a new one gets the source's permission bits less the umask, with no set-id or sticky bits.
pub(super) fn file_mode(opts: &Options, source_mode: u32, before: Option<&Stat>) -> u32 {
    if opts.perms {
        return source_mode & 0o7777;
    }
    match before {
        Some(existing) if existing.is_file() && opts.executability => {
            crate::perms::execution_mode(source_mode, existing.mode()) & 0o7777
        }
        Some(existing) if existing.is_file() => existing.mode() & 0o7777,
        _ => source_mode & 0o777 & !ffi::current_umask(),
    }
}

/// What `ffi::set_times` is given: an atime, and an mtime with its nanoseconds.
pub(super) type Times = (Option<i64>, Option<(i64, i64)>);

/// The times to give a written file: the mtime with `-t`, the atime with `-U`; `None`
/// when there is nothing to set.
pub(super) fn file_times(opts: &Options, attrs: &Attrs) -> Option<Times> {
    let atime = (opts.atimes > 0).then_some(attrs.atime);
    let mtime = opts.times.then_some((attrs.mtime, attrs.mtime_ns as i64));
    (atime.is_some() || mtime.is_some()).then_some((atime, mtime))
}

/// The bytes a `--partial` file can keep: the contiguous run from its resumed prefix.
pub(super) fn kept_prefix(ranges: &[(i64, i64)], prefix: i64, total: i64) -> i64 {
    let mut position = prefix.max(0);
    for &(start, end) in ranges {
        if start > position {
            break;
        }
        position = position.max(end);
    }
    position.min(total)
}

/// A temporary file being written, so that a signal can clean it up.
struct OpenTemp {
    temp: PathBuf,
    final_path: PathBuf,
    /// With --partial: the prefix worth keeping (less than 1: none).
    keep: Option<Arc<AtomicI64>>,
    /// Its note for the next run (restart.rs), if it has one.
    note: Option<PathBuf>,
}

static OPEN_TEMPS: Mutex<Vec<(u64, OpenTemp)>> = Mutex::new(Vec::new());
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Registers a temporary file until dropped, which is after it was renamed into place or
/// removed.
pub(super) struct TempGuard(u64);

impl TempGuard {
    pub(super) fn new(temp: &Path, final_path: &Path) -> Self {
        Self::kept(temp, final_path, None, None)
    }

    pub(super) fn kept(temp: &Path, final_path: &Path, keep: Option<Arc<AtomicI64>>, note: Option<PathBuf>) -> Self {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let entry = OpenTemp { temp: temp.to_path_buf(), final_path: final_path.to_path_buf(), keep, note };
        OPEN_TEMPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((id, entry));
        Self(id)
    }
}

static STOPPED: AtomicBool = AtomicBool::new(false);
static WRITING: AtomicUsize = AtomicUsize::new(0);

/// A write to a temporary file, for as long as this exists. Once the process is stopping
/// there are none: one that came after the file was cut to its verified start would lengthen
/// it again, with a hole in between, and the next run could not use it.
pub(crate) struct Writing(());

impl Writing {
    pub(crate) fn start() -> Self {
        WRITING.fetch_add(1, Ordering::SeqCst);
        if STOPPED.load(Ordering::SeqCst) {
            WRITING.fetch_sub(1, Ordering::SeqCst);
            loop {
                std::thread::park();
            }
        }
        Self(())
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Let no write start, and wait for those that have, but not long for a disk that hangs: the
/// next run checks what it finds.
fn stop_writing() {
    STOPPED.store(true, Ordering::SeqCst);
    let started = std::time::Instant::now();
    while WRITING.load(Ordering::SeqCst) > 0 && started.elapsed() < std::time::Duration::from_secs(2) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Held while a temporary file of a stopped transfer is kept or removed. A stopped client can
/// close the connection just as the same signal reaches this end: one of the two then
/// settles the file, or each would undo what the other did. After [`abandon_temps`] this
/// waits for the process to end.
pub(super) fn settling() -> impl Drop {
    OPEN_TEMPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let mut temps = OPEN_TEMPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(at) = temps.iter().position(|(id, _)| *id == self.0) {
            temps.swap_remove(at);
        }
    }
}

/// The process is stopping on a signal: remove every temporary file, or with --partial
/// truncate it to its verified prefix and put that in place, as `cleanup_open_outputs`
/// does. The registry stays locked, so nothing is published after this.
pub(crate) fn abandon_temps() {
    stop_writing();
    let temps = OPEN_TEMPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (_, open) in temps.iter() {
        let keep = open.keep.as_ref().map_or(0, |keep| keep.load(Ordering::Relaxed));
        if keep > 0 {
            let trimmed = OpenOptions::new().write(true).open(&open.temp).and_then(|file| file.set_len(keep as u64));
            if !(trimmed.is_ok() && keep_partial(&open.temp, &open.final_path)) {
                let _ = fs::remove_file(&open.temp);
            }
        } else {
            let _ = fs::remove_file(&open.temp);
        }
        if let Some(note) = &open.note {
            let _ = fs::remove_file(note);
        }
    }
    std::mem::forget(temps);
    // --delay-updates: what was waiting goes, and the destination keeps what it had.
    let delayed = DELAYED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (temp, _, _) in delayed.iter() {
        let _ = fs::remove_file(temp);
    }
    std::mem::forget(delayed);
}

/// Reserve a chunk before its write is queued. The C++ `std::map<i64,i64>`
/// rejects any overlap, including one that arrives in the same DATA frame.
pub(super) fn reserve_chunk(chunks: &mut BTreeMap<i64, i64>, start: i64, end: i64) -> bool {
    if start >= end {
        return false;
    }
    if let Some((_, &previous_end)) = chunks.range(..=start).next_back() {
        if previous_end > start {
            return false;
        }
    }
    if let Some((&next_start, _)) = chunks.range(start..).next() {
        if next_start < end {
            return false;
        }
    }
    chunks.insert(start, end);
    true
}

/// `.name.XXXXXX`, the temporary name a file is written under before it is renamed into place.
fn temp_name(name: &[u8], attempt: u64) -> Vec<u8> {
    let mut tmp = b".".to_vec();
    let keep = name.len().min(240);
    tmp.extend_from_slice(&name[..keep]);
    tmp.push(b'.');
    let mut value = std::process::id() as u64 * 31 + attempt;
    for _ in 0..6 {
        let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        tmp.push(alphabet[(value % 62) as usize]);
        value /= 62;
    }
    tmp
}

/// Whether `temp` is a name `temp_name` gives a file `name`.
pub(super) fn is_temp_of(temp: &[u8], name: &[u8]) -> bool {
    let base = temp_name(name, 0);
    let random = base.len() - 6;
    temp.len() == base.len() && temp[..random] == base[..random] && temp[random..].iter().all(u8::is_ascii_alphanumeric)
}

/// Destination directories held open at once, and how many may be: half the open-file
/// limit, raised to its hard limit first, as `RLIMIT_NOFILE` allows.
static OPEN_DIRS: AtomicUsize = AtomicUsize::new(0);

fn open_dir_budget() -> usize {
    static BUDGET: OnceLock<usize> = OnceLock::new();
    *BUDGET.get_or_init(|| (ffi::raise_open_files() / 2).min(1 << 16) as usize)
}

/// A destination directory held open while its files are written, so each one is created,
/// timed and renamed relative to it instead of by walking its path again. Past the budget,
/// or when the directory cannot be opened, files fall back to paths.
pub(super) struct DestDir {
    pub(super) path: PathBuf,
    fd: Option<File>,
    /// The group a file created here gets: the directory's on macOS, or on Linux when it is
    /// setgid, ours otherwise (`need_dgid`, fs.cpp). A file already in that group needs no fchown.
    new_gid: Option<u32>,
    /// Run when the last holder lets the directory go: its needed files are all in place.
    done: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl DestDir {
    pub(super) fn open(path: &Path) -> Self {
        let mut dir = Self::by_path(path);
        if OPEN_DIRS.fetch_add(1, Ordering::Relaxed) < open_dir_budget() {
            if let Ok(fd) = File::open(path) {
                dir.new_gid = fd.metadata().ok().map(|metadata| {
                    if cfg!(target_os = "macos") || metadata.mode() & 0o2000 != 0 {
                        metadata.gid()
                    } else {
                        ffi::effective_gid()
                    }
                });
                dir.fd = Some(fd);
                return dir;
            }
        }
        OPEN_DIRS.fetch_sub(1, Ordering::Relaxed);
        dir
    }

    pub(super) fn by_path(path: &Path) -> Self {
        Self { path: path.to_path_buf(), fd: None, new_gid: None, done: None }
    }

    /// Call `done` once nothing holds this directory any more.
    pub(super) fn when_done(mut self, done: impl FnOnce() + Send + Sync + 'static) -> Self {
        self.done = Some(Box::new(done));
        self
    }

    pub(super) fn open_inplace(&self, name: &[u8], path: &Path, before: &Stat, read: bool) -> io::Result<File> {
        let result = (|| {
            let open = || match self.fd.as_ref() {
                Some(fd) => ffi::open_output_at(fd, name, read),
                None => OpenOptions::new().read(read).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path),
            };
            let file = match open() {
                // As rsync, a read-only file of this user's is opened up to be written; it ends
                // with the mode this transfer gives it.
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    let now = fs::symlink_metadata(path)?;
                    let same = now.is_file() && (now.dev(), now.ino()) == (before.dev(), before.ino());
                    if !same || now.mode() & 0o600 == 0o600 {
                        return Err(error);
                    }
                    let mode = now.mode() & 0o7777 | 0o600;
                    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|_| error)?;
                    open()?
                }
                result => result?,
            };
            let metadata = file.metadata()?;
            if !metadata.is_file() || (metadata.dev(), metadata.ino()) != (before.dev(), before.ino()) {
                return Err(io::Error::other("destination changed since it was listed"));
            }
            Ok(file)
        })();
        result.map_err(|error| write_error(path, error))
    }
}

impl Drop for DestDir {
    fn drop(&mut self) {
        if self.fd.take().is_some() {
            OPEN_DIRS.fetch_sub(1, Ordering::Relaxed);
        }
        if let Some(done) = self.done.take() {
            done();
        }
    }
}

pub(super) fn create_temp(dir: &Path, name: &[u8]) -> io::Result<(PathBuf, File)> {
    for attempt in 0..100u64 {
        let path = dir.join(OsString::from_vec(temp_name(name, attempt)));
        match OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "cannot create a temporary file"))
}

/// `--no-atomic`: a new file under its own name; `None` when something is there already.
pub(super) fn create_direct(path: &Path) -> io::Result<Option<File>> {
    match OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn set_dir_working_mode_with(path: &Path, metadata: &Stat) -> bool {
    let mode = metadata.mode() & 0o7777;
    if mode & 0o300 != 0o300 {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
        true
    } else {
        false
    }
}

pub(super) fn set_dir_working_mode(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(metadata) => set_dir_working_mode_with(path, &Stat::from(&metadata)),
        Err(_) => false,
    }
}

pub(super) fn finish_infile(infile: &mut InFile, opts: &Options) -> io::Result<bool> {
    let Some(total) = infile.total else { return Ok(false) };
    if infile.status != Some(0) || !covered_from(&infile.ranges, infile.prefix, total) {
        return Ok(false);
    }
    infile.finished = true;
    if infile.device {
        if opts.fsync {
            infile.file.sync_all()?;
        }
        device_attrs(&infile.file, &infile.final_path, &infile.attrs.clone().unwrap_or_default(), opts);
        return Ok(true);
    }
    if infile.inplace {
        let attrs = infile.attrs.as_ref().unwrap();
        finish_inplace(&infile.file, &infile.final_path, total as u64, attrs, opts)
            .map_err(|error| write_error(&infile.final_path, error))?;
        return Ok(true);
    }
    infile.file.set_len(total as u64)?;
    if opts.sparse {
        crate::sparse::compact(&infile.file)?;
    }
    if opts.fsync {
        infile.file.sync_all()?;
    }
    let attrs = infile.attrs.clone().unwrap_or_default();
    set_temp_attrs(&infile.file, &infile.temp, &infile.final_path, &attrs, opts);
    if infile.direct {
        // It has its name already.
        acls_late(&infile.final_path, &attrs, opts);
        return Ok(true);
    }
    match publish(&infile.temp, &infile.final_path, &attrs, opts) {
        Ok(()) => {
            infile.notes.end();
            if opts.keeps(total) {
                drop_partial(opts, &infile.final_path);
            }
            Ok(true)
        }
        Err(error) => {
            let _ = fs::remove_file(&infile.temp);
            Err(error)
        }
    }
}

/// A finished temporary file's owner, mode (`attrs.mode` is already `file_mode`'s answer),
/// times, xattrs and ACLs. It is to become `final_path`, which an error names.
pub(super) fn set_temp_attrs(file: &File, temp: &Path, final_path: &Path, attrs: &Attrs, opts: &Options) {
    let mode = idmap::chown_file(file, final_path, opts, attrs);
    perms_set(final_path, file.set_permissions(fs::Permissions::from_mode(mode)));
    if let Some((atime, mtime)) = file_times(opts, attrs) {
        times_set(final_path, ffi::set_times(temp, atime, mtime, false));
    }
    if opts.xattrs != 0 {
        let _ = xattr::apply(&attrs.xattrs, temp, crate::protocol::T_REG, &opts.filters, opts);
    }
    keep_crtime(temp, final_path, crate::protocol::T_REG, attrs, opts);
    acls_early(temp, final_path, attrs, opts);
}

/// `-A`: give `path` the source's ACLs; `named` is what an error calls it.
pub(super) fn keep_acls(path: &Path, named: &Path, kind: u8, attrs: &Attrs, opts: &Options) {
    if opts.acls {
        acls_set(named, acls::apply(&attrs.acls, path, kind, attrs.mode, opts));
    }
}

/// `-A` for a file that has yet to be renamed into place. A Mac's ACL can deny that very
/// rename, so there it is [`acls_late`]'s.
fn acls_early(temp: &Path, final_path: &Path, attrs: &Attrs, opts: &Options) {
    if !cfg!(target_os = "macos") {
        keep_acls(temp, final_path, crate::protocol::T_REG, attrs, opts);
    }
}

fn acls_late(final_path: &Path, attrs: &Attrs, opts: &Options) {
    if cfg!(target_os = "macos") {
        keep_acls(final_path, final_path, crate::protocol::T_REG, attrs, opts);
    }
}

/// `-N`: the source's creation time, after the mtime, which when older takes it back too.
pub(super) fn keep_crtime(path: &Path, named: &Path, kind: u8, attrs: &Attrs, opts: &Options) {
    if !opts.preserve_crtime(kind) {
        return;
    }
    let Ok(now) = fs::symlink_metadata(path) else { return };
    // A volume's root (inode 2) keeps its own.
    if same_secs(opts, ffi::crtime(&now), attrs.crtime) || (now.is_dir() && now.ino() == 2) {
        return;
    }
    crtime_set(named, ffi::set_crtime(path, attrs.crtime));
}

/// An entry whose flags `--fileflags` sets at the end of the run.
pub(crate) struct FlagsLater {
    path: PathBuf,
    kind: u8,
    flags: u32,
    /// Files: the size and the time that say the copy is whole.
    size: u64,
    mtime: i64,
    /// The file that was there, when it is to be replaced.
    replaces: Option<u64>,
}

/// `--fileflags`: note the flags `path` is to have. They wait for the end, because a locked entry
/// can be neither renamed, linked nor written to, and nothing can be made in a locked directory.
/// A run that stops before that leaves a difference for the next one to find.
pub(super) fn flags_later(opts: &Options, path: &Path, kind: u8, attrs: &Attrs, size: i64, before: Option<&Stat>, stays: bool) {
    let had = before.map_or(0, Stat::flags);
    if !opts.fileflags || opts.dry_run || kind == crate::protocol::T_LNK || (attrs.flags == 0 && had == 0) {
        return;
    }
    let later = FlagsLater {
        path: path.to_path_buf(),
        kind,
        flags: attrs.flags,
        size: size.max(0) as u64,
        mtime: attrs.mtime,
        replaces: before.filter(|_| !stays && !opts.inplace).map(Stat::ino),
    };
    crate::context::with(|context| context.flags_later.lock().unwrap().push(later));
}

/// Set the flags that waited, once nothing else is left to change.
pub(super) fn finish_flags(opts: &Options) {
    let waiting = crate::context::with(|context| std::mem::take(&mut *context.flags_later.lock().unwrap()));
    for later in waiting {
        let now = match fs::symlink_metadata(&later.path) {
            Ok(now) => Stat::from(&now),
            // Not made, which was said, or left out by --compare-dest.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                crate::errors::flags_set(&later.path, Err(error));
                continue;
            }
        };
        // Locking what a failed copy left behind would keep the next run from mending it.
        let whole = !now.is_file()
            || now.len() == later.size
                && later.replaces != Some(now.ino())
                && (!opts.times || same_secs(opts, now.mtime(), later.mtime));
        if whole && now.kind() == later.kind && now.flags() != later.flags {
            crate::errors::flags_set(&later.path, ffi::set_file_flags(&later.path, later.flags));
        }
    }
}

/// A symlink's own permissions, where it has any.
pub(super) fn chmod_link(path: &Path, mode: u32) {
    if fs::symlink_metadata(path).is_ok_and(|now| now.mode() & 0o7777 != mode) {
        perms_set(path, ffi::set_link_mode(path, mode));
    }
}

/// `-b`: where a replaced or deleted `path` is kept: beside it with the suffix, or in the
/// backup directory under its place in the destination.
fn backup_path(opts: &Options, path: &Path) -> PathBuf {
    let mut kept = match &opts.backup_dir {
        Some(dir) => match path.strip_prefix(&opts.backup_base) {
            Ok(rel) => dir.join(rel),
            Err(_) => dir.join(path.file_name().unwrap_or_default()),
        },
        None => path.to_path_buf(),
    }
    .into_os_string();
    kept.push(OsStr::from_bytes(&opts.backup_suffix));
    PathBuf::from(kept)
}

/// `-b`: keep what is at `path` before it is replaced or deleted, moved aside, or with
/// `copy` (a file about to be written in place) copied, with its time. A directory is not
/// kept: its files are, as rsync's. False when there was nothing to keep.
pub(super) fn backup(opts: &Options, path: &Path, copy: bool) -> io::Result<bool> {
    if !opts.backup || opts.dry_run {
        return Ok(false);
    }
    let Ok(metadata) = fs::symlink_metadata(path) else { return Ok(false) };
    if metadata.is_dir() {
        return Ok(false);
    }
    if let Some(trash) = &opts.trash {
        return trash.keep(path).map(|()| true);
    }
    let kept = backup_path(opts, path);
    make_backup_parents(opts, &kept, path)?;
    let copied = |kept: &Path| -> io::Result<()> {
        // An earlier backup may be read-only.
        let _ = fs::remove_file(kept);
        if metadata.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(path)?, kept)
        } else {
            fs::copy(path, kept)?;
            // The copy is read-only if the file is.
            File::open(kept)?.set_modified(metadata.modified()?)
        }
    };
    if copy {
        copied(&kept)?;
    } else {
        match fs::rename(path, &kept) {
            // A backup directory on another filesystem.
            Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
                copied(&kept)?;
                fs::remove_file(path)?;
            }
            result => result?,
        }
    }
    Ok(true)
}

/// `--trash`: `path`, where nothing is, is about to be made by this run.
pub(super) fn note_added(opts: &Options, path: &Path, folder: bool) -> io::Result<()> {
    opts.trash.as_ref().map_or(Ok(()), |trash| trash.added(path, folder))
}

/// `--trash`: keep what a rename over `path` replaces. (`-b` has never kept what a hard link
/// replaces, as rsync does not.)
pub(super) fn keep_replaced(opts: &Options, path: &Path) -> io::Result<()> {
    if opts.trash.is_some() {
        backup(opts, path, false).map(|_| ())
    } else {
        Ok(())
    }
}

/// The directories on the way to a file kept in `--backup-dir`. Each made here gets the owner and
/// mode of the one it mirrors, as rsync's do ([`finish_backup_dirs`]): what was private stays so.
fn make_backup_parents(opts: &Options, kept: &Path, path: &Path) -> io::Result<()> {
    let (Some(dir), Some(parent)) = (&opts.backup_dir, kept.parent()) else { return Ok(()) };
    if parent.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let Ok(rel) = path.strip_prefix(&opts.backup_base) else { return fs::create_dir_all(parent) };
    let (mut made, mut mirrored) = (dir.clone(), opts.backup_base.clone());
    for part in rel.parent().into_iter().flat_map(Path::components) {
        made.push(part);
        mirrored.push(part);
        let (mode, crtime) =
            fs::metadata(&mirrored).map_or((0o755, 0), |metadata| (metadata.mode() & 0o7777, ffi::crtime(&metadata)));
        match fs::DirBuilder::new().mode(mode | 0o700).create(&made) {
            Ok(()) => crate::context::with(|context| {
                context.backup_dirs.lock().unwrap().push((made.clone(), mirrored.clone(), mode, crtime));
            }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// At the end, when the directories themselves have theirs, give the ones made for backups the
/// owner and mode of what they mirror.
pub(super) fn finish_backup_dirs(opts: &Options) {
    let made = crate::context::with(|context| std::mem::take(&mut *context.backup_dirs.lock().unwrap()));
    for (made, mirrored, mode, crtime) in made.into_iter().rev() {
        // One that has gone since had `mode`.
        let now = fs::symlink_metadata(&mirrored).ok().filter(|metadata| metadata.is_dir());
        if let Some(metadata) = now.as_ref().filter(|_| opts.as_root() && !opts.fake_super) {
            let _ = std::os::unix::fs::lchown(&made, Some(metadata.uid()), Some(metadata.gid()));
        }
        let mode = now.as_ref().map_or(mode, |metadata| metadata.mode() & 0o7777);
        let _ = fs::set_permissions(&made, fs::Permissions::from_mode(mode));
        let crtime = now.as_ref().map_or(crtime, ffi::crtime);
        if crtime != 0 {
            keep_crtime(&made, &made, crate::protocol::T_DIR, &Attrs { crtime, ..Attrs::default() }, opts);
        }
    }
}

/// Remove a non-directory, or with `-b` keep it ([`backup`]).
pub(super) fn remove_or_keep(opts: &Options, path: &Path) -> io::Result<()> {
    if backup(opts, path, false)? {
        return Ok(());
    }
    remove_any(path)
}

/// `--copy-dest`: a matching file copied from an alternate directory instead of sent.
pub(super) fn copy_from(source: &Path, target: &Path, attrs: &Attrs, opts: &Options) -> io::Result<()> {
    let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = target.file_name().map_or(&b""[..], |name| name.as_bytes());
    let (temp, mut file) = create_temp(opts.temp_dir.as_deref().unwrap_or(dir), name)?;
    let _guard = TempGuard::new(&temp, target);
    let result = File::open(source).and_then(|mut from| io::copy(&mut from, &mut file)).and_then(|_| {
        if opts.fsync {
            file.sync_all()?;
        }
        set_temp_attrs(&file, &temp, target, attrs, opts);
        drop(file);
        publish(&temp, target, attrs, opts)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Files finished under `--delay-updates`, waiting for the end pass: the temporary name,
/// the final one, and the attributes a copy across filesystems (`-T`) sets again.
static DELAYED: Mutex<Vec<(PathBuf, PathBuf, Attrs)>> = Mutex::new(Vec::new());

/// Put a finished temporary file in place, or under `--delay-updates` note it for
/// [`publish_delayed`].
pub(super) fn publish(temp: &Path, final_path: &Path, attrs: &Attrs, opts: &Options) -> io::Result<()> {
    if opts.delay_updates {
        DELAYED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((
            temp.to_path_buf(),
            final_path.to_path_buf(),
            attrs.clone(),
        ));
        return Ok(());
    }
    place(temp, final_path, attrs, opts)
}

/// Rename `temp` over `final_path`; from a `-T` directory on another filesystem, copy it
/// beside the destination first and rename that, as rsync's `robust_rename` does.
fn place(temp: &Path, final_path: &Path, attrs: &Attrs, opts: &Options) -> io::Result<()> {
    if !backup(opts, final_path, false)? {
        note_added(opts, final_path, false)?;
    }
    let placed = match fs::rename(temp, final_path) {
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            let dir = final_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let name = final_path.file_name().map_or(&b""[..], |name| name.as_bytes());
            let (copy, mut file) = create_temp(dir, name)?;
            let result = File::open(temp).and_then(|mut from| io::copy(&mut from, &mut file)).and_then(|_| {
                if opts.fsync {
                    file.sync_all()?;
                }
                set_temp_attrs(&file, &copy, final_path, attrs, opts);
                fs::rename(&copy, final_path)
            });
            match result {
                Ok(()) => {
                    let _ = fs::remove_file(temp);
                    Ok(())
                }
                Err(error) => {
                    let _ = fs::remove_file(&copy);
                    Err(error)
                }
            }
        }
        other => other,
    };
    if placed.is_ok() {
        acls_late(final_path, attrs, opts);
    }
    placed
}

/// `--delay-updates`' end: every finished file put in place, in the order they finished.
/// Returns those that could not be, with why.
pub(super) fn publish_delayed(opts: &Options) -> Vec<(PathBuf, io::Error)> {
    let mut delayed = DELAYED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut failed = Vec::new();
    for (temp, final_path, attrs) in delayed.drain(..) {
        if let Err(error) = place(&temp, &final_path, &attrs, opts) {
            let _ = fs::remove_file(&temp);
            failed.push((final_path, error));
        }
    }
    failed
}

/// The transfer failed: the destination keeps what it had.
pub(super) fn discard_delayed() {
    for (temp, _, _) in DELAYED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).drain(..) {
        let _ = fs::remove_file(temp);
    }
}

/// Where `--partial-dir` keeps `final_path` when its transfer stops: in the directory beside
/// it, or in an absolute one.
pub(super) fn partial_path(opts: &Options, final_path: &Path) -> Option<PathBuf> {
    let dir = Path::new(OsStr::from_bytes(opts.kept_in()?));
    let name = final_path.file_name()?;
    Some(if dir.is_absolute() { dir.join(name) } else { final_path.parent().unwrap_or(Path::new("")).join(dir).join(name) })
}

/// Keep an interrupted file's verified prefix at `keep_at`: the destination with
/// `--partial`, or a file in `--partial-dir`, which is made (0700) when missing.
pub(super) fn keep_partial(temp: &Path, keep_at: &Path) -> bool {
    match fs::rename(temp, keep_at) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let made = keep_at.parent().is_some_and(|dir| fs::DirBuilder::new().mode(0o700).create(dir).is_ok());
            made && fs::rename(temp, keep_at).is_ok()
        }
        result => result.is_ok(),
    }
}

/// Go on in the very file an earlier run kept, under a temporary name of `name`'s in `dir`, so
/// that the disk never holds its start twice. `None` where it cannot be moved there, or has
/// another name or owner: its bytes are copied then.
pub(super) fn adopt_partial(kept: &Path, dir: &Path, name: &[u8], opts: &Options) -> Option<(PathBuf, File)> {
    let file = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(kept).ok()?;
    let found = file.metadata().ok()?;
    // SAFETY: geteuid has no preconditions.
    if !found.is_file() || found.nlink() != 1 || found.uid() != unsafe { libc::geteuid() } {
        return None;
    }
    // Made first: the name is then this run's own to replace.
    let (temp, _) = create_temp(dir, name).ok()?;
    if fs::rename(kept, &temp).is_err() {
        let _ = fs::remove_file(&temp);
        return None;
    }
    remove_partial_dir(opts, kept);
    Some((temp, file))
}

/// A file is in place: what `--partial-dir` kept of it goes, and its directory too once
/// empty, as rsync's `handle_partial_dir` does.
pub(super) fn drop_partial(opts: &Options, final_path: &Path) {
    let Some(partial) = partial_path(opts, final_path) else { return };
    if fs::remove_file(&partial).is_ok() {
        remove_partial_dir(opts, &partial);
    }
}

/// `kept` has left its directory, which goes too once empty, but not one given by its full path.
fn remove_partial_dir(opts: &Options, kept: &Path) {
    let given = Path::new(OsStr::from_bytes(opts.kept_in().unwrap_or_default())).is_absolute();
    if let Some(dir) = kept.parent().filter(|_| !given) {
        let _ = fs::remove_dir(dir);
    }
}

/// A whole new file's contents: reserved first with `--preallocate`, holes left with
/// `--sparse`, on disk before it is published with `--fsync`.
fn write_contents(file: &File, bytes: &[u8], opts: &Options) -> io::Result<()> {
    if opts.preallocate {
        crate::sparse::preallocate(file, bytes.len() as u64);
    }
    crate::sparse::write_at(file, bytes, 0)?;
    if opts.sparse {
        // Trailing zeros were skipped: the length must still be the source's.
        file.set_len(bytes.len() as u64)?;
    }
    if opts.fsync {
        file.sync_all()?;
    }
    Ok(())
}

fn finish_inplace(file: &File, path: &Path, length: u64, attrs: &Attrs, opts: &Options) -> io::Result<()> {
    let open = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if (open.dev(), open.ino()) != (named.dev(), named.ino()) {
        return Err(io::Error::other("destination changed during in-place write"));
    }
    file.set_len(length)?;
    let (uid, gid) = idmap::targets(opts, attrs);
    let uid = uid.filter(|&id| opts.fake_super || id != open.uid());
    let gid = gid.filter(|&id| opts.fake_super || id != open.gid());
    let mode = idmap::chown_open(file, path, (uid, gid), attrs.mode, opts);
    if open.mode() & 0o7777 != mode || mode & 0o6000 != 0 {
        perms_set(path, file.set_permissions(fs::Permissions::from_mode(mode)));
    }
    if opts.xattrs != 0 {
        let _ = xattr::apply(&attrs.xattrs, path, crate::protocol::T_REG, &opts.filters, opts);
    }
    keep_acls(path, path, crate::protocol::T_REG, attrs, opts);
    if let Some((atime, mtime)) = file_times(opts, attrs) {
        times_set(path, ffi::set_file_times(file, atime, mtime));
    }
    keep_crtime(path, path, crate::protocol::T_REG, attrs, opts);
    if opts.fsync {
        file.sync_all()?;
    }
    Ok(())
}

/// Whether a small file the destination lacks may be created under its own name, without a
/// temporary name and a rename. An interrupted copy then leaves a file whose times were never
/// set, which the next run's quick check resends; options that would accept such a file as
/// it is (`-u`, `--size-only`, `--ignore-existing`) keep the temporary name.
pub(super) fn direct_create(opts: &Options) -> bool {
    !(opts.update || opts.size_only || opts.ignore_existing || opts.delay_updates)
}

/// Write a small file in `dir` with the syscalls fs.cpp makes: create, write, fchown and
/// fchmod only when they change something, futimens, close. A file the destination lacks
/// can be created under its own name. An existing regular file can be updated in place.
pub(super) fn write_whole(
    dir: &DestDir,
    name: &[u8],
    final_path: &Path,
    attrs: &Attrs,
    bytes: &[u8],
    opts: &Options,
    before: Option<&Stat>,
) -> io::Result<()> {
    if opts.write_devices && is_device(final_path) {
        let file = crate::disk_image::open_sync_device(final_path, bytes.len() as u64)?;
        file.write_all_at(bytes, 0)?;
        if opts.fsync {
            file.sync_all()?;
        }
        device_attrs(&file, final_path, attrs, opts);
        return Ok(());
    }
    if let Some(before) = before.filter(|before| opts.inplace && before.is_file()) {
        backup(opts, final_path, true)?;
        let file = dir.open_inplace(name, final_path, before, false)?;
        if opts.preallocate {
            crate::sparse::preallocate(&file, bytes.len() as u64);
        }
        let layout = if opts.sparse { crate::sparse::Layout::SparseExisting } else { crate::sparse::Layout::Plain };
        // --append keeps what the shorter destination has, whatever it holds; --append-verify
        // writes all of it, which leaves a matching prefix as it was.
        let start = if opts.append == 1 { usize::try_from(before.len()).unwrap_or(usize::MAX).min(bytes.len()) } else { 0 };
        return layout
            .write(file.as_raw_fd(), &bytes[start..], start as u64, |run, at| file.write_all_at(run, at))
            .and_then(|()| finish_inplace(&file, final_path, bytes.len() as u64, attrs, opts))
            .map_err(|error| write_error(final_path, error));
    }
    let Some(fd) = &dir.fd else {
        return write_whole_by_path(&dir.path, name, final_path, attrs, bytes, opts);
    };
    // `attrs.mode` is already `file_mode`'s answer, with or without -p.
    let created = (attrs.mode & 0o7777) | 0o600;
    if before.is_none() && direct_create(opts) {
        note_added(opts, final_path, false)?;
        match ffi::create_at(fd, name, created) {
            Ok(file) => {
                // A signal removes the half-written file, as it would a temporary one.
                let _guard = TempGuard::new(final_path, final_path);
                let result = fill(dir, name, final_path, file, created, attrs, bytes, opts);
                match result {
                    Ok(()) => acls_late(final_path, attrs, opts),
                    Err(_) => {
                        let _ = ffi::unlink_at(fd, name);
                    }
                }
                return result;
            }
            // Made since the listing was read: replace it the usual way.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    // -T and --delay-updates put a temporary file somewhere else, or in place later; -b
    // keeps what it replaces first.
    if opts.temp_dir.is_some() || opts.delay_updates || opts.backup {
        return write_whole_by_path(&dir.path, name, final_path, attrs, bytes, opts);
    }
    let mut made = None;
    for attempt in 0..100u64 {
        let temp = temp_name(name, attempt);
        match ffi::create_at(fd, &temp, created) {
            Ok(file) => {
                made = Some((temp, file));
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let Some((temp, file)) = made else {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "cannot create a temporary file"));
    };
    let _guard = TempGuard::new(&dir.path.join(OsString::from_vec(temp.clone())), &dir.path.join(OsStr::from_bytes(name)));
    let result = fill(dir, &temp, final_path, file, created, attrs, bytes, opts).and_then(|()| ffi::rename_at(fd, &temp, name));
    match result {
        Ok(()) => acls_late(final_path, attrs, opts),
        Err(_) => {
            let _ = ffi::unlink_at(fd, &temp);
        }
    }
    result
}

/// A just-created file `written` in `dir`: its contents, then owner, mode, times (last, so a
/// file cut short never carries the source's), xattrs and ACLs. Closes it.
#[allow(clippy::too_many_arguments)]
fn fill(
    dir: &DestDir,
    written: &[u8],
    final_path: &Path,
    file: File,
    created: u32,
    attrs: &Attrs,
    bytes: &[u8],
    opts: &Options,
) -> io::Result<()> {
    write_contents(&file, bytes, opts)?;
    let (uid, gid) = idmap::targets(opts, attrs);
    let uid = uid.filter(|&id| opts.fake_super || id != ffi::effective_uid());
    let gid = gid.filter(|&id| opts.fake_super || Some(id) != dir.new_gid);
    let wanted = attrs.mode & 0o7777;
    let mode = idmap::chown_open(&file, final_path, (uid, gid), attrs.mode, opts);
    // Set-id and sticky bits are always set explicitly: create may drop them, and so does fchown.
    if (wanted & 0o7000 != 0 && !opts.fake_super) || created & 0o777 & !ffi::current_umask() != mode {
        perms_set(final_path, file.set_permissions(fs::Permissions::from_mode(mode)));
    }
    if opts.xattrs != 0 || opts.acls {
        let path = dir.path.join(OsStr::from_bytes(written));
        if opts.xattrs != 0 {
            let _ = xattr::apply(&attrs.xattrs, &path, crate::protocol::T_REG, &opts.filters, opts);
        }
        acls_early(&path, final_path, attrs, opts);
    }
    if let Some((atime, mtime)) = file_times(opts, attrs) {
        times_set(final_path, ffi::set_file_times(&file, atime, mtime));
    }
    if opts.crtimes {
        keep_crtime(&dir.path.join(OsStr::from_bytes(written)), final_path, crate::protocol::T_REG, attrs, opts);
    }
    Ok(())
}

fn write_whole_by_path(
    path_dir: &Path,
    name: &[u8],
    final_path: &Path,
    attrs: &Attrs,
    bytes: &[u8],
    opts: &Options,
) -> io::Result<()> {
    let (temp, file) = create_temp(opts.temp_dir.as_deref().unwrap_or(path_dir), name)?;
    let _guard = TempGuard::new(&temp, final_path);
    let result = (|| {
        write_contents(&file, bytes, opts)?;
        let mode = idmap::chown_file(&file, final_path, opts, attrs);
        perms_set(final_path, file.set_permissions(fs::Permissions::from_mode(mode)));
        if let Some((atime, mtime)) = file_times(opts, attrs) {
            times_set(final_path, ffi::set_times(&temp, atime, mtime, false));
        }
        if opts.xattrs != 0 {
            let _ = xattr::apply(&attrs.xattrs, &temp, crate::protocol::T_REG, &opts.filters, opts);
        }
        keep_crtime(&temp, final_path, crate::protocol::T_REG, attrs, opts);
        acls_early(&temp, final_path, attrs, opts);
        drop(file);
        publish(&temp, final_path, attrs, opts)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A device written into gets what rsync gives any file it updates, as far as it may:
/// owner and group, the source's mode with `-p` only, and times.
fn device_attrs(file: &File, path: &Path, attrs: &Attrs, opts: &Options) {
    let mode = idmap::chown_file(file, path, opts, attrs);
    if opts.perms {
        perms_set(path, file.set_permissions(fs::Permissions::from_mode(mode)));
    }
    if let Some((atime, mtime)) = file_times(opts, attrs) {
        times_set(path, ffi::set_file_times(file, atime, mtime));
    }
}

/// Whether `path` is a device node (not following a symlink): `--write-devices` writes
/// into one rather than replace it.
pub(super) fn is_device(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_char_device() || m.file_type().is_block_device())
}

pub(super) fn make_dir(path: &Path, mode: u32) -> io::Result<bool> {
    // Permission bits only: set-id and sticky bits are the final pass's to set, with -p.
    let working = (mode & 0o777) | 0o700;
    match fs::DirBuilder::new().mode(working).create(path) {
        Ok(()) => {
            // The final pass sets the real mode; until then only our own rwx matters, which
            // the umask rarely touches.
            if ffi::current_umask() & 0o700 != 0 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(working));
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            set_dir_working_mode(path);
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// macOS: one getattrlistbulk call per several hundred entries instead of an lstat each
/// (`list_dir_fd`, fs.cpp); an entry it could not describe fully is stat'ed. None when the
/// file system does not support it.
#[cfg(target_os = "macos")]
fn bulk_listing(path: &Path) -> Option<BTreeMap<Vec<u8>, Stat>> {
    let dir = File::open(path).ok()?;
    let mut entries = Vec::new();
    match ffi::list_bulk(&dir, &mut entries) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(_) => return Some(BTreeMap::new()),
    }
    let mut map = BTreeMap::new();
    for entry in entries {
        let stat = if entry.complete {
            Stat {
                mode: entry.mode,
                size: entry.size,
                mtime: entry.mtime,
                mtime_nsec: entry.mtime_nsec,
                uid: entry.uid,
                gid: entry.gid,
                dev: entry.dev,
                ino: entry.ino,
                atime: entry.atime,
                crtime: entry.crtime,
                flags: entry.flags,
                differs: MetadataDiffers::default(),
            }
        } else {
            match fs::symlink_metadata(path.join(OsString::from_vec(entry.name.clone()))) {
                Ok(metadata) => Stat::from(&metadata),
                Err(_) => continue,
            }
        };
        map.insert(entry.name, stat);
    }
    Some(map)
}

pub(super) fn destination_listing(path: &Path) -> BTreeMap<Vec<u8>, Stat> {
    #[cfg(target_os = "macos")]
    if let Some(map) = bulk_listing(path) {
        return map;
    }
    let mut map = BTreeMap::new();
    if let Ok(items) = fs::read_dir(path) {
        for item in items.flatten() {
            // Not followed, and on Linux a statx relative to the directory's fd.
            if let Ok(metadata) = item.metadata() {
                map.insert(item.file_name().as_bytes().to_vec(), Stat::from(&metadata));
            }
        }
    }
    map
}
