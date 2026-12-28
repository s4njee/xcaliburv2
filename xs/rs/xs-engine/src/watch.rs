//! `--watch` (F3): keep a destination in step with its source as the source changes.
//!
//! The first run is an ordinary full transfer. Before it starts, inotify (on macOS FSEvents,
//! see `watch/fsevents.rs`) watches every directory of the source the filters keep, so nothing that changes during that run is
//! missed. From then on each change names its directory: once the source has been quiet
//! for `--watch-delay` (and no file in it is still being written, up to `HOLD_LIMIT`),
//! the directories that changed are listed in full and new directories are walked whole,
//! through the same partial listing `--journal` uses (`scan::build_partial`).
//!
//! Every run is a child xs with the user's own arguments and `--watch-child`: it starts
//! with fresh counters, error codes and temporary-file registry, makes its own connection,
//! and keeps the destination's records (`--dest-index`, journal marks) as any run does. A
//! run that fails for a reason that may pass (a dropped connection, a timeout, a full
//! disk) is followed by a full run, after a wait that doubles each time up to a minute.
//!
//! Some changes need a full run: an inotify queue overflow, and a file with other hard
//! links changed in place (its other names are in directories nobody named). Without
//! either (another system, a network drive on macOS, or out of watches), a full run every `POLL_INTERVAL` stands in.

use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::cli::Cli;

/// The longest a run waits for files still being written, or for a source that is never
/// quiet: something is copied at least this often.
const HOLD_LIMIT: Duration = Duration::from_secs(60);
/// Without reported changes, how often a full run checks everything.
const POLL_INTERVAL: Duration = Duration::from_secs(60);
/// The longest wait before trying a failed run again.
const RETRY_LIMIT: Duration = Duration::from_secs(60);

/// What one run lists: directories in full, and new trees walked whole. Paths are
/// relative to the source directory; the empty path is the source itself.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    pub complete: BTreeSet<Vec<u8>>,
    pub walk: BTreeSet<Vec<u8>>,
}

impl Batch {
    /// One record per path: `c` (complete) or `w` (walk), the path, a NUL. A file name
    /// cannot hold a NUL.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (tag, set) in [(b'c', &self.complete), (b'w', &self.walk)] {
            for rel in set {
                out.push(tag);
                out.extend_from_slice(rel);
                out.push(0);
            }
        }
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Option<Batch> {
        let mut batch = Batch::default();
        if bytes.is_empty() {
            return Some(batch);
        }
        for record in bytes.strip_suffix(&[0])?.split(|&b| b == 0) {
            let (&tag, rel) = record.split_first()?;
            match tag {
                b'c' => batch.complete.insert(rel.to_vec()),
                b'w' => batch.walk.insert(rel.to_vec()),
                _ => return None,
            };
        }
        Some(batch)
    }

    fn is_empty(&self) -> bool {
        self.complete.is_empty() && self.walk.is_empty()
    }
}

/// `--watch-child=FILE`: the directories the watch saw change.
pub fn read_batch(path: &OsStr) -> io::Result<Batch> {
    let bytes = std::fs::read(path)?;
    Batch::decode(&bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "malformed --watch-child file"))
}

/// What `--watch` needs, checked before anything runs.
pub fn usage(cli: &Cli) -> Result<(), String> {
    if cli.options.list_only {
        return Err("--watch does not work with --list-only".into());
    }
    if cli.paths.len() < 2 {
        return Err("usage: xs --watch [options] SRC/ DEST".into());
    }
    let sources = &cli.paths[..cli.paths.len() - 1];
    if sources.iter().any(|source| crate::cli::object_url(source)) {
        return Err("--watch needs a folder to watch: a bucket does not say what changes in it".into());
    }
    if sources.iter().any(|source| crate::cli::parse_remote(source).remote) {
        return Err("--watch runs on the source's host: run it there, as a local copy or a push".into());
    }
    if !cli.options.recursive {
        return Err("--watch needs -r (or -a)".into());
    }
    if cli.options.relative || cli.files_from.is_some() {
        return Err("--watch does not work with --relative or --files-from".into());
    }
    if sources.len() != 1 || !sources[0].as_bytes().ends_with(b"/") {
        return Err("--watch needs exactly one source directory, ending in '/' (SRC/ DEST)".into());
    }
    if cli.options.journal {
        return Err("--watch does not work with --journal: a watch already knows what changed".into());
    }
    if cli.options.copy_links {
        return Err("--watch does not work with -L (--copy-links): it does not watch where symlinks lead".into());
    }
    let source = std::fs::canonicalize(&sources[0])
        .map_err(|error| format!("cannot watch {}: {}", sources[0].to_string_lossy(), crate::errors::describe(&error)))?;
    if !source.is_dir() {
        return Err(format!("cannot watch {}: not a directory", sources[0].to_string_lossy()));
    }
    let dest = cli.paths.last().unwrap();
    if !crate::cli::parse_remote(dest).remote && existing_canonical(Path::new(dest)).starts_with(&source) {
        return Err("--watch: the destination is inside the source, so each run would set off the next".into());
    }
    Ok(())
}

/// `path` made absolute through its nearest existing ancestor.
fn existing_canonical(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path.to_path_buf();
    loop {
        if let Ok(found) = std::fs::canonicalize(&at) {
            return rest.iter().rev().fold(found, |path: PathBuf, name: &OsString| path.join(name));
        }
        match (at.file_name().map(OsStr::to_os_string), at.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                at = if parent.as_os_str().is_empty() { PathBuf::from(".") } else { parent.to_path_buf() };
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// What the watcher has seen since the last run started.
#[derive(Default)]
struct Pending {
    full: bool,
    batch: Batch,
    /// Regular files written: one with other hard links needs a full run.
    files: BTreeSet<Vec<u8>>,
    /// Files written to and not yet closed. Kept across runs, until they are closed.
    writing: HashSet<Vec<u8>>,
    first: Option<Instant>,
    last: Option<Instant>,
    /// The source directory itself was removed, moved or unmounted.
    root_gone: bool,
    /// Changes are not reported, or inotify ran out: full runs every `POLL_INTERVAL` stand in.
    polling: bool,
}

impl Pending {
    fn complete(&mut self, rel: &[u8]) {
        self.batch.complete.insert(rel.to_vec());
    }

    fn walk(&mut self, rel: &[u8]) {
        self.batch.walk.insert(rel.to_vec());
    }

    fn any(&self) -> bool {
        self.full || !self.batch.is_empty()
    }
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    changed: Condvar,
}

/// The parent of a relative path; the source's own parent is itself (its attributes go
/// with its own listing).
fn parent(rel: &[u8]) -> &[u8] {
    rel.iter().rposition(|&b| b == b'/').map_or(&[][..], |at| &rel[..at])
}

/// Tell at `-v`.
fn note(verbose: i64, text: &str) {
    if verbose > 0 {
        crate::output::info(&format!("watch: {text}"));
    }
}

/// Say on stderr, unless `-q`.
fn warn(verbose: i64, text: &str) {
    if verbose >= 0 {
        eprintln!("xs: watch: {text}");
    }
}

/// Starts each run of `--watch` or `--reconnect`: this program again, with the user's arguments.
pub(crate) struct Runner<'a> {
    program: PathBuf,
    arg0: OsString,
    args: Vec<OsString>,
    filter_stdin: Option<&'a [u8]>,
    batches: u64,
}

impl<'a> Runner<'a> {
    pub(crate) fn new(filter_stdin: Option<&'a [u8]>) -> Self {
        let arg0 = std::env::args_os().next().unwrap_or_else(|| OsString::from("xs"));
        // The running program, even if a newer one has been installed over it since.
        let program = if cfg!(target_os = "linux") {
            PathBuf::from("/proc/self/exe")
        } else {
            std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&arg0))
        };
        Runner { program, arg0, args: crate::defaults::args(), filter_stdin, batches: 0 }
    }

    /// Runs of this program with only the arguments each is started with.
    pub(crate) fn bare(filter_stdin: Option<&'a [u8]>) -> Self {
        Runner { args: Vec::new(), ..Runner::new(filter_stdin) }
    }

    /// One run: full without a batch. Its exit code, or 12 if it could not start or was
    /// killed.
    fn run(&mut self, batch: Option<&Batch>, first: bool, verbose: i64) -> i32 {
        let mut child = OsString::from("--watch-child");
        let file = match batch {
            Some(batch) => match self.write_batch(batch) {
                Ok(file) => {
                    child.push("=");
                    child.push(&file);
                    Some(file)
                }
                Err(error) => {
                    warn(verbose, &format!("cannot write the list of changes: {}", crate::errors::describe(&error)));
                    None
                }
            },
            None => None,
        };
        // Progress bars for the first run as asked; later runs only with --progress given
        // (it comes after this, and wins).
        let defaults: &[OsString] = if first { &[] } else { &["--no-progress".into()] };
        let code = self.start(child, defaults, verbose);
        if let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
        code
    }

    /// Run this program with `child`, which marks it as a run of this one, then `defaults`,
    /// then the user's arguments. Its exit code, or 12 if it could not start or was killed.
    pub(crate) fn start(&self, child: OsString, defaults: &[OsString], verbose: i64) -> i32 {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new(&self.program);
        command.arg0(&self.arg0).arg(child);
        if let Some(content) = self.filter_stdin {
            match crate::fallback::replay(content) {
                Ok(input) => {
                    command.stdin(input);
                }
                Err(error) => {
                    warn(verbose, &format!("cannot replay filter input: {}", crate::errors::describe(&error)));
                    return 11;
                }
            }
        }
        // `mirror` is a command only as the first argument.
        let command_word = usize::from(self.args.first().is_some_and(|arg| arg == "mirror"));
        command.args(&self.args[..command_word]).args(defaults).args(&self.args[command_word..]);
        match command.spawn() {
            Ok(mut child) => {
                crate::signals::watch_child(Some(child.id()));
                let status = child.wait();
                crate::signals::watch_child(None);
                status.ok().and_then(|status| status.code()).unwrap_or(12)
            }
            Err(error) => {
                warn(verbose, &format!("cannot start a run: {}", crate::errors::describe(&error)));
                12
            }
        }
    }

    fn write_batch(&mut self, batch: &Batch) -> io::Result<PathBuf> {
        self.batches += 1;
        let path = std::env::temp_dir().join(format!("xs-watch-{}-{}", std::process::id(), self.batches));
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        file.write_all(&batch.encode())?;
        Ok(path)
    }
}

enum Outcome {
    /// Finished, perhaps with files it could not copy (23, 24) or deletions held back (25).
    Done,
    /// Wrong usage or an incompatible peer (1, 2, 4), or stopped by a signal (20): trying
    /// again would only fail again.
    Stop,
    /// Anything else may pass: a dropped connection, a timeout, a full disk.
    Retry,
}

fn outcome(code: i32) -> Outcome {
    match code {
        0 | 23 | 24 | 25 => Outcome::Done,
        1 | 2 | 4 | 20 => Outcome::Stop,
        _ => Outcome::Retry,
    }
}

/// Wait until a run is due, and take what it should list. `wake` is when a run is due
/// whatever happens (a retry, or a poll); `events` says whether changes may start one sooner.
fn next_run(shared: &Shared, delay: Duration, wake: Option<Instant>, events: bool) -> Pending {
    let hold = HOLD_LIMIT.max(delay);
    let mut pending = shared.pending.lock().unwrap();
    loop {
        let now = Instant::now();
        if pending.root_gone || wake.is_some_and(|at| now >= at) {
            break;
        }
        let mut until = wake;
        if events && pending.any() {
            let first = pending.first.unwrap_or(now);
            let last = pending.last.unwrap_or(now);
            let quiet = now.duration_since(last) >= delay;
            if (quiet && pending.writing.is_empty()) || now.duration_since(first) >= hold {
                break;
            }
            let due = if quiet { first + hold } else { (last + delay).min(first + hold) };
            until = Some(until.map_or(due, |at| at.min(due)));
        }
        pending = match until {
            Some(at) => shared.changed.wait_timeout(pending, at.saturating_duration_since(now)).unwrap().0,
            None => shared.changed.wait(pending).unwrap(),
        };
    }
    let writing = std::mem::take(&mut pending.writing);
    let polling = pending.polling;
    let taken = std::mem::take(&mut *pending);
    pending.writing = writing;
    pending.polling = polling;
    taken
}

/// A file written in place that has other hard links: their directories were not named.
fn hard_linked(source: &Path, files: &BTreeSet<Vec<u8>>) -> Option<PathBuf> {
    files
        .iter()
        .map(|rel| source.join(OsStr::from_bytes(rel)))
        .find(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.nlink() > 1))
}

/// `--watch`: the first run, then one run after each burst of changes, until a signal
/// stops it (exit 0 between runs) or a run fails in a way that would only fail again.
pub fn run(cli: &Cli) -> io::Result<i32> {
    if let Err(text) = usage(cli) {
        eprintln!("xs: {text}");
        return Ok(1);
    }
    let verbose = cli.verbose;
    let delay = cli.watch_delay.unwrap_or(Duration::from_secs(1));
    let source = PathBuf::from(&cli.paths[0]);
    crate::output::set_quiet(verbose < 0);
    crate::signals::watching(verbose < 0);
    let shared = Arc::new(Shared::default());
    if let Err(text) = start_watcher(&source, &cli.options, verbose, shared.clone()) {
        warn(verbose, &format!("{text}; checking everything every {} s instead", POLL_INTERVAL.as_secs()));
        shared.pending.lock().unwrap().polling = true;
    }
    let mut runner = Runner::new(cli.filter_stdin.as_deref());
    let code = runner.run(None, true, verbose);
    if !matches!(outcome(code), Outcome::Done) {
        return Ok(code);
    }
    if verbose >= 0 {
        eprintln!("xs: watching {} for changes (Ctrl-C stops)", source.display());
    }
    let mut failures: u32 = 0;
    let mut retry_at: Option<Instant> = None;
    let mut polled = Instant::now();
    loop {
        let polling = shared.pending.lock().unwrap().polling;
        let wake = retry_at.or_else(|| polling.then(|| polled + POLL_INTERVAL));
        let taken = next_run(&shared, delay, wake, retry_at.is_none());
        if taken.root_gone {
            warn(0, &format!("{} was removed, moved or unmounted; stopping", source.display()));
            return Ok(23);
        }
        let mut full = cli.options.prune_empty || taken.full || retry_at.is_some() || !taken.any();
        if !full {
            if let Some(path) = hard_linked(&source, &taken.files) {
                note(verbose, &format!("{} changed and has other hard links: checking everything", path.display()));
                full = true;
            }
        }
        if full {
            note(verbose, "checking everything");
        } else {
            let (complete, walk) = (taken.batch.complete.len(), taken.batch.walk.len());
            note(
                verbose,
                &format!(
                    "listing {complete} director{} in full and walking {walk} tree{} whole",
                    if complete == 1 { "y" } else { "ies" },
                    if walk == 1 { "" } else { "s" }
                ),
            );
        }
        let code = runner.run((!full).then_some(&taken.batch), false, verbose);
        if full {
            polled = Instant::now();
        }
        match outcome(code) {
            Outcome::Done => {
                failures = 0;
                retry_at = None;
            }
            Outcome::Stop => return Ok(code),
            Outcome::Retry => {
                failures = failures.saturating_add(1);
                let wait = Duration::from_secs(1u64 << failures.min(6)).min(RETRY_LIMIT);
                warn(verbose, &format!("the run failed (code {code}); checking everything in {} s", wait.as_secs()));
                retry_at = Some(Instant::now() + wait);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod fsevents;

#[cfg(target_os = "macos")]
fn start_watcher(source: &Path, opts: &crate::protocol::Options, _: i64, shared: Arc<Shared>) -> Result<(), String> {
    fsevents::start(source, opts, shared)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn start_watcher(_: &Path, _: &crate::protocol::Options, _: i64, _: Arc<Shared>) -> Result<(), String> {
    Err("this system does not report changes".into())
}

#[cfg(target_os = "linux")]
fn start_watcher(source: &Path, opts: &crate::protocol::Options, verbose: i64, shared: Arc<Shared>) -> Result<(), String> {
    let mut watcher = inotify::Watcher::new(source, opts, verbose)?;
    watcher.watch_all();
    if watcher.exhausted {
        return Err(inotify::exhausted_text());
    }
    std::thread::Builder::new()
        .name("watch".into())
        .spawn(move || watcher.read_events(&shared))
        .map_err(|error| format!("cannot start watching: {error}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
mod inotify {
    use std::collections::HashMap;
    use std::ffi::CString;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Instant;

    use super::{parent, Pending, Shared};
    use crate::filter::FilterList;
    use crate::scan::join_rel;

    extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
        fn inotify_rm_watch(fd: c_int, wd: c_int) -> c_int;
    }

    const IN_CLOEXEC: c_int = 0o2000000;
    const IN_MODIFY: u32 = 0x2;
    const IN_ATTRIB: u32 = 0x4;
    const IN_CLOSE_WRITE: u32 = 0x8;
    const IN_MOVED_FROM: u32 = 0x40;
    const IN_MOVED_TO: u32 = 0x80;
    const IN_CREATE: u32 = 0x100;
    const IN_DELETE: u32 = 0x200;
    const IN_DELETE_SELF: u32 = 0x400;
    const IN_MOVE_SELF: u32 = 0x800;
    const IN_UNMOUNT: u32 = 0x2000;
    const IN_Q_OVERFLOW: u32 = 0x4000;
    const IN_IGNORED: u32 = 0x8000;
    const IN_ONLYDIR: u32 = 0x0100_0000;
    const IN_DONT_FOLLOW: u32 = 0x0200_0000;
    const IN_EXCL_UNLINK: u32 = 0x0400_0000;
    const IN_ISDIR: u32 = 0x4000_0000;
    const MASK: u32 = IN_MODIFY
        | IN_ATTRIB
        | IN_CLOSE_WRITE
        | IN_MOVED_FROM
        | IN_MOVED_TO
        | IN_CREATE
        | IN_DELETE
        | IN_DELETE_SELF
        | IN_MOVE_SELF
        | IN_ONLYDIR
        | IN_DONT_FOLLOW
        | IN_EXCL_UNLINK;
    const ENOSPC: i32 = 28;
    /// `struct inotify_event` before its name: wd, mask, cookie, len.
    const HEADER: usize = 16;

    pub fn exhausted_text() -> String {
        let limit = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches").unwrap_or_default();
        format!(
            "out of inotify watches (fs.inotify.max_user_watches is {}; raise it with sysctl)",
            limit.trim().parse::<u64>().map_or("unknown".to_string(), |limit| limit.to_string())
        )
    }

    struct Dir {
        rel: Vec<u8>,
        /// The filters in force inside this directory, as the sender's walk folds them.
        filters: Arc<FilterList>,
    }

    pub struct Watcher {
        file: File,
        base: PathBuf,
        filters: FilterList,
        /// Per-directory filter files change what is excluded below them.
        merges: Vec<Vec<u8>>,
        one_fs: Option<u64>,
        dirs: HashMap<i32, Dir>,
        wds: HashMap<Vec<u8>, i32>,
        verbose: i64,
        pub exhausted: bool,
    }

    impl Watcher {
        pub fn new(base: &Path, opts: &crate::protocol::Options, verbose: i64) -> Result<Watcher, String> {
            // SAFETY: a plain system call; the descriptor it returns is owned by `file`.
            let fd = unsafe { inotify_init1(IN_CLOEXEC) };
            if fd < 0 {
                return Err(format!("cannot use inotify: {}", crate::errors::describe(&std::io::Error::last_os_error())));
            }
            // SAFETY: `fd` is a fresh descriptor nothing else owns.
            let file = unsafe { File::from_raw_fd(fd) };
            let mut merges = opts.filters.merge_names();
            if opts.cvs_exclude {
                merges.push(b".cvsignore".to_vec());
            }
            let one_fs = if opts.one_fs > 0 { std::fs::metadata(base).ok().map(|meta| meta.dev()) } else { None };
            Ok(Watcher {
                file,
                base: base.to_path_buf(),
                filters: opts.filters.clone(),
                merges,
                one_fs,
                dirs: HashMap::new(),
                wds: HashMap::new(),
                verbose,
                exhausted: false,
            })
        }

        fn path(&self, rel: &[u8]) -> PathBuf {
            if rel.is_empty() {
                self.base.clone()
            } else {
                self.base.join(std::ffi::OsStr::from_bytes(rel))
            }
        }

        /// The filters inside `rel`, folded from the source down.
        fn context(&self, rel: &[u8]) -> Arc<FilterList> {
            if !rel.is_empty() {
                if let Some(dir) = self.wds.get(parent(rel)).and_then(|wd| self.dirs.get(wd)) {
                    return self.descend(&dir.filters, rel);
                }
            }
            let mut filters = Arc::new(self.filters.in_directory(&self.base, b"", false));
            let mut at = Vec::new();
            for name in rel.split(|&b| b == b'/').filter(|name| !name.is_empty()) {
                at = join_rel(&at, name);
                filters = self.descend(&filters, &at);
            }
            filters
        }

        fn descend(&self, filters: &Arc<FilterList>, rel: &[u8]) -> Arc<FilterList> {
            if self.merges.is_empty() {
                filters.clone()
            } else {
                Arc::new(filters.in_directory(&self.path(rel), rel, false))
            }
        }

        pub fn watch_all(&mut self) {
            self.dirs.clear();
            self.wds.clear();
            let filters = self.context(b"");
            self.watch_tree(Vec::new(), filters);
        }

        /// Watch `rel` and every directory under it that the filters keep.
        fn watch_tree(&mut self, rel: Vec<u8>, filters: Arc<FilterList>) {
            let mut stack = vec![(rel, filters)];
            while let Some((rel, filters)) = stack.pop() {
                let path = self.path(&rel);
                let Ok(name) = CString::new(path.as_os_str().as_bytes()) else { continue };
                // SAFETY: `name` is a NUL-terminated path; the descriptor is ours.
                let wd = unsafe { inotify_add_watch(self.file.as_raw_fd(), name.as_ptr(), MASK) };
                if wd < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(ENOSPC) {
                        self.exhausted = true;
                        return;
                    }
                    // Gone already, or not readable: the run says what it cannot read.
                    continue;
                }
                if let Some(old) = self.dirs.insert(wd, Dir { rel: rel.clone(), filters: filters.clone() }) {
                    if old.rel != rel && self.wds.get(&old.rel) == Some(&wd) {
                        self.wds.remove(&old.rel);
                    }
                }
                self.wds.insert(rel.clone(), wd);
                let Ok(entries) = std::fs::read_dir(&path) else { continue };
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        continue;
                    }
                    let child = join_rel(&rel, entry.file_name().as_bytes());
                    if filters.excluded(&child, true) {
                        continue;
                    }
                    if let Some(dev) = self.one_fs {
                        if !entry.metadata().is_ok_and(|meta| meta.dev() == dev) {
                            continue;
                        }
                    }
                    let inside = self.descend(&filters, &child);
                    stack.push((child, inside));
                }
            }
        }

        /// Stop watching `rel` and everything under it (moved away).
        fn forget(&mut self, rel: &[u8]) {
            let under = |at: &[u8]| at == rel || (at.starts_with(rel) && at.get(rel.len()) == Some(&b'/'));
            let gone: Vec<(Vec<u8>, i32)> =
                self.wds.iter().filter(|(at, _)| under(at)).map(|(at, wd)| (at.clone(), *wd)).collect();
            for (at, wd) in gone {
                self.wds.remove(&at);
                self.dirs.remove(&wd);
                // SAFETY: plain system call on our descriptor.
                unsafe { inotify_rm_watch(self.file.as_raw_fd(), wd) };
            }
        }

        /// One event: what it means for the next run. True if it named something to copy.
        fn handle(&mut self, wd: i32, mask: u32, name: &[u8], pending: &mut Pending) -> bool {
            if mask & IN_Q_OVERFLOW != 0 {
                // Events were lost: everything, and watches for whatever is there now.
                pending.full = true;
                self.watch_all();
                return true;
            }
            let Some(dir) = self.dirs.get(&wd) else { return false };
            let (rel, filters) = (dir.rel.clone(), dir.filters.clone());
            if mask & IN_IGNORED != 0 {
                self.dirs.remove(&wd);
                if self.wds.get(&rel) == Some(&wd) {
                    self.wds.remove(&rel);
                }
                pending.root_gone |= rel.is_empty();
                return false;
            }
            if name.is_empty() {
                // The directory itself: its attributes are listed in its parent.
                if rel.is_empty() && mask & (IN_DELETE_SELF | IN_MOVE_SELF | IN_UNMOUNT) != 0 {
                    pending.root_gone = true;
                }
                if mask & IN_ATTRIB != 0 {
                    pending.complete(parent(&rel));
                    return true;
                }
                return false;
            }
            let child = join_rel(&rel, name);
            let is_dir = mask & IN_ISDIR != 0;
            if !is_dir && self.merges.iter().any(|merge| merge == name) {
                // A per-directory filter file: what is excluded below may have changed.
                pending.walk(&rel);
                let filters = self.context(&rel);
                self.watch_tree(rel, filters);
                return true;
            }
            if filters.excluded(&child, is_dir) {
                return false;
            }
            pending.complete(&rel);
            if is_dir {
                if mask & (IN_CREATE | IN_MOVED_TO) != 0 {
                    pending.walk(&child);
                    let inside = self.descend(&filters, &child);
                    self.watch_tree(child, inside);
                } else if mask & IN_MOVED_FROM != 0 {
                    self.forget(&child);
                }
            } else {
                if mask & IN_MODIFY != 0 {
                    pending.writing.insert(child.clone());
                }
                if mask & (IN_CLOSE_WRITE | IN_DELETE | IN_MOVED_FROM) != 0 {
                    pending.writing.remove(&child);
                }
                if mask & (IN_MODIFY | IN_CLOSE_WRITE) != 0 {
                    pending.files.insert(child);
                }
            }
            true
        }

        pub fn read_events(mut self, shared: &Shared) {
            let mut buffer = vec![0u8; 64 << 10];
            loop {
                let read = match self.file.read(&mut buffer) {
                    Ok(0) => return,
                    Ok(read) => read,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        super::warn(self.verbose, &format!("cannot read inotify events: {}", crate::errors::describe(&error)));
                        let mut pending = shared.pending.lock().unwrap();
                        pending.polling = true;
                        pending.full = true;
                        shared.changed.notify_all();
                        return;
                    }
                };
                let mut pending = shared.pending.lock().unwrap();
                let was_exhausted = self.exhausted;
                let mut noted = false;
                let mut at = 0;
                while at + HEADER <= read {
                    let field = |offset: usize| u32::from_ne_bytes(buffer[at + offset..at + offset + 4].try_into().unwrap());
                    let (wd, mask, len) = (field(0) as i32, field(4), field(12) as usize);
                    let end = (at + HEADER + len).min(read);
                    let name = buffer[at + HEADER..end].split(|&b| b == 0).next().unwrap_or_default();
                    noted |= self.handle(wd, mask, name, &mut pending);
                    at = end;
                }
                if self.exhausted && !was_exhausted {
                    super::warn(
                        self.verbose,
                        &format!("{}; checking everything every {} s too", exhausted_text(), super::POLL_INTERVAL.as_secs()),
                    );
                    pending.polling = true;
                    pending.full = true;
                    noted = true;
                }
                if noted {
                    let now = Instant::now();
                    pending.first.get_or_insert(now);
                    pending.last = Some(now);
                }
                drop(pending);
                shared.changed.notify_all();
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_overflow_asks_for_everything_and_a_directory_moved_away_is_forgotten() {
            let root = std::env::temp_dir().join(format!("xs-watch-unit-{}", std::process::id()));
            std::fs::create_dir_all(root.join("a/b")).unwrap();
            std::fs::create_dir_all(root.join("c")).unwrap();
            let mut watcher = Watcher::new(&root, &crate::protocol::Options::default(), 0).unwrap();
            watcher.watch_all();
            assert_eq!(watcher.wds.len(), 4);
            // Lost track of everything, as when events were dropped.
            watcher.wds.clear();
            watcher.dirs.clear();
            let mut pending = Pending::default();
            assert!(watcher.handle(-1, IN_Q_OVERFLOW, b"", &mut pending));
            assert!(pending.full);
            assert_eq!(watcher.wds.len(), 4, "watching everything again");
            let top = watcher.wds[&Vec::new()];
            assert!(watcher.handle(top, IN_MOVED_FROM | IN_ISDIR, b"a", &mut pending));
            assert_eq!(
                watcher.wds.keys().map(|rel| rel.as_slice()).collect::<std::collections::BTreeSet<_>>(),
                [&b""[..], b"c"].into()
            );
            assert!(pending.batch.complete.contains(&Vec::new()));
            // An event from a watch it forgot names nothing.
            assert!(!watcher.handle(9999, IN_CREATE, b"x", &mut pending));
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_survives_its_file() {
        let mut batch = Batch::default();
        assert_eq!(Batch::decode(&batch.encode()), Some(Batch::default()));
        batch.complete.insert(Vec::new());
        batch.complete.insert(b"a/b c".to_vec());
        batch.walk.insert(b"new\ntree".to_vec());
        assert_eq!(Batch::decode(&batch.encode()), Some(batch));
        assert_eq!(Batch::decode(b"xoops\0"), None);
        assert_eq!(Batch::decode(b"cno-terminator"), None);
    }

    #[test]
    fn parents_of_relative_paths() {
        assert_eq!(parent(b"a/b/c"), b"a/b");
        assert_eq!(parent(b"a"), b"");
        assert_eq!(parent(b""), b"");
    }

    #[test]
    fn only_failures_that_may_pass_are_tried_again() {
        assert!(matches!(outcome(0), Outcome::Done));
        assert!(matches!(outcome(23), Outcome::Done));
        assert!(matches!(outcome(1), Outcome::Stop));
        assert!(matches!(outcome(20), Outcome::Stop));
        assert!(matches!(outcome(12), Outcome::Retry));
        assert!(matches!(outcome(255), Outcome::Retry));
    }
}
