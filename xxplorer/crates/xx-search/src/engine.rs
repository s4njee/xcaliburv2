//! The recursive walk (plan §6.8): `ignore`'s parallel walker, the query's cheap tests on every
//! entry, then tags and content only where those pass. Hits stream to the caller in batches.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::{DirEntry, ParallelVisitor, ParallelVisitorBuilder, WalkBuilder, WalkState};
use xx_core::cloud;

use crate::query::{Candidate, Probe, Query};

/// How a search walks.
#[derive(Clone, Debug)]
pub struct Options {
    /// Include dot files and folders.
    pub hidden: bool,
    /// Skip what `.gitignore` files ignore (plan §6.8: a toggle, off by default).
    pub gitignore: bool,
    /// Items with these names are passed over, with all that is in them (S35).
    pub exclude: xx_core::hidden::NameGlobs,
    /// Look at the names inside archives too, when the query suits them (S35).
    pub archives: Option<crate::Archives>,
    /// Files larger than this are not read for `content:`.
    pub content_limit: u64,
    pub threads: usize,
    /// Hits are sent in batches of this many, or of what a thread has after `latency`, and at
    /// the end of each thread's work.
    pub batch: usize,
    pub latency: std::time::Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            hidden: false,
            gitignore: false,
            exclude: Default::default(),
            archives: None,
            content_limit: 64 * 1024 * 1024,
            threads: std::thread::available_parallelism().map_or(4, |n| n.get().min(8)),
            batch: 64,
            latency: std::time::Duration::from_millis(100),
        }
    }
}

/// One match.
#[derive(Clone, Debug)]
pub struct Hit {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// For an archive found for what is in it.
    pub inside: Option<crate::Inside>,
}

/// What a finished (or cancelled) search saw.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub visited: u64,
    pub matched: u64,
    /// Entries that couldn't be read (permissions, vanished).
    pub errors: u64,
    pub cancelled: bool,
}

/// Which folders below the search root are walked, by what is mounted there.
#[cfg(unix)]
struct Mounts {
    table: xx_du::mounts::MountTable,
    root: u64,
    root_remote: bool,
}

#[cfg(unix)]
impl Mounts {
    fn below(root: &std::fs::Metadata) -> Self {
        let table = xx_du::mounts::MountTable::current();
        let root = std::os::unix::fs::MetadataExt::dev(root);
        Self {
            root_remote: table.get(root).is_some_and(|m| remote(&m.fstype)),
            table,
            root,
        }
    }

    fn walked(&self, folder: &std::fs::Metadata) -> bool {
        let dev = std::os::unix::fs::MetadataExt::dev(folder);
        dev == self.root
            || !self.table.is_kernel_fs(dev)
                && (self.root_remote || !self.table.get(dev).is_some_and(|m| remote(&m.fstype)))
    }
}

/// Windows mounts a volume at a junction, which the walk doesn't follow.
#[cfg(not(unix))]
struct Mounts;

#[cfg(not(unix))]
impl Mounts {
    fn below(_: &std::fs::Metadata) -> Self {
        Self
    }

    fn walked(&self, _: &std::fs::Metadata) -> bool {
        true
    }
}

/// Network and FUSE filesystems. Mounts of these below the search root are skipped: a dead
/// server would hang the walk (share backlog N0). Searching from inside one still works.
#[cfg(unix)]
fn remote(fstype: &str) -> bool {
    matches!(
        fstype,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "sshfs" | "9p" | "afs" | "davfs"
    ) || fstype.starts_with("fuse")
}

/// Walk `root` and send every entry `query` matches to `sink`, in batches, from the walker's
/// threads. Stops early when `cancel` is set. The root itself is not a candidate.
pub fn search(
    root: &Path,
    query: &Query,
    options: &Options,
    cancel: &AtomicBool,
    sink: &(dyn Fn(Vec<Hit>) + Sync),
) -> anyhow::Result<Stats> {
    let mounts = Mounts::below(&std::fs::metadata(root)?);
    // Rules that aren't on this computer can't apply.
    let gitignore = options.gitignore && !root.ancestors().any(online_only_rules);
    // The walker's threads read a folder before any code of ours can guard them, so what they
    // would download is kept from them: online-only folders match by name and aren't entered.
    let set_aside = Arc::new(Mutex::new(Vec::<DirEntry>::new()));
    let later = set_aside.clone();
    let exclude = options.exclude.clone();
    let with_hidden = options.hidden;
    let mut walk = WalkBuilder::new(root);
    walk.hidden(!options.hidden)
        .git_ignore(gitignore)
        .git_global(gitignore)
        .git_exclude(gitignore)
        .ignore(gitignore)
        .parents(gitignore)
        .require_git(false)
        .follow_links(false)
        .threads(options.threads.max(1))
        .filter_entry(move |entry| {
            if entry.depth() > 0 && exclude.matches(entry.file_name()) {
                return false;
            }
            if !entry.file_type().is_some_and(|ty| ty.is_dir()) {
                return true;
            }
            let Ok(meta) = entry.metadata() else {
                return true;
            };
            if !with_hidden
                && entry.depth() > 0
                && xx_core::fs::platform_hidden(entry.path(), &meta)
            {
                return false;
            }
            let walked = mounts.walked(&meta);
            if walked
                && (cloud::is_online_only(entry.path(), &meta)
                    || gitignore && online_only_rules(entry.path()))
            {
                let mut later = later.lock().unwrap_or_else(|err| err.into_inner());
                later.push(entry.clone());
                return false;
            }
            walked
        });
    let shared = Shared {
        query,
        options,
        cancel,
        sink,
        reads_content: query.reads_content(),
        archives: options.archives.as_ref().filter(|_| query.suits_archives()),
        visited: AtomicU64::new(0),
        matched: AtomicU64::new(0),
        errors: AtomicU64::new(0),
    };
    walk.build_parallel().visit(&mut Builder(&shared));
    let set_aside = std::mem::take(&mut *set_aside.lock().unwrap_or_else(|err| err.into_inner()));
    let mut below = Stats::default();
    for folder in set_aside {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let path = folder.path().to_owned();
        let _ = Builder(&shared).build().visit(Ok(folder));
        if cloud::online_only(&path) {
            continue;
        }
        // Only its ignore rules are missing: search it without any.
        let without = Options {
            gitignore: false,
            ..options.clone()
        };
        match search(&path, query, &without, cancel, sink) {
            Ok(stats) => {
                below.visited += stats.visited;
                below.matched += stats.matched;
                below.errors += stats.errors;
            }
            Err(_) => below.errors += 1,
        }
    }
    Ok(Stats {
        visited: below.visited + shared.visited.load(Ordering::Relaxed),
        matched: below.matched + shared.matched.load(Ordering::Relaxed),
        errors: below.errors + shared.errors.load(Ordering::Relaxed),
        cancelled: cancel.load(Ordering::Relaxed),
    })
}

/// Whether `dir` has ignore rules that aren't on this computer.
fn online_only_rules(dir: &Path) -> bool {
    [".gitignore", ".ignore", ".git/info/exclude"]
        .iter()
        .any(|name| cloud::online_only(&dir.join(name)))
}

struct Shared<'a> {
    query: &'a Query,
    options: &'a Options,
    cancel: &'a AtomicBool,
    sink: &'a (dyn Fn(Vec<Hit>) + Sync),
    reads_content: bool,
    archives: Option<&'a crate::Archives>,
    visited: AtomicU64,
    matched: AtomicU64,
    errors: AtomicU64,
}

struct Builder<'s, 'a>(&'s Shared<'a>);

impl<'s, 'a: 's> ParallelVisitorBuilder<'s> for Builder<'s, 'a> {
    fn build(&mut self) -> Box<dyn ParallelVisitor + 's> {
        Box::new(Visitor {
            shared: self.0,
            found: Vec::new(),
            since: std::time::Instant::now(),
            probe: FileProbe::new(self.0.options.content_limit),
        })
    }
}

/// One walker thread's state: its batch of hits (sent when full and when the thread ends) and
/// its own content searcher.
struct Visitor<'s, 'a> {
    shared: &'s Shared<'a>,
    found: Vec<Hit>,
    /// When the oldest hit in `found` was found.
    since: std::time::Instant,
    probe: FileProbe,
}

impl Visitor<'_, '_> {
    fn flush(&mut self) {
        if !self.found.is_empty() {
            (self.shared.sink)(std::mem::take(&mut self.found));
        }
    }
}

impl Drop for Visitor<'_, '_> {
    fn drop(&mut self) {
        self.flush();
    }
}

impl ParallelVisitor for Visitor<'_, '_> {
    fn visit(&mut self, result: Result<DirEntry, ignore::Error>) -> WalkState {
        let shared = self.shared;
        if shared.cancel.load(Ordering::Relaxed) {
            return WalkState::Quit;
        }
        // A rare match shouldn't wait for a full batch: send what's waited `latency`.
        if !self.found.is_empty() && self.since.elapsed() >= shared.options.latency {
            self.flush();
        }
        let Ok(entry) = result else {
            shared.errors.fetch_add(1, Ordering::Relaxed);
            return WalkState::Continue;
        };
        if entry.depth() == 0 {
            return WalkState::Continue;
        }
        shared.visited.fetch_add(1, Ordering::Relaxed);
        let Ok(meta) = entry.metadata() else {
            shared.errors.fetch_add(1, Ordering::Relaxed);
            return WalkState::Continue;
        };
        // Folders were left out before they were read.
        if !shared.options.hidden && xx_core::fs::platform_hidden(entry.path(), &meta) {
            return WalkState::Continue;
        }
        let is_symlink = meta.file_type().is_symlink();
        // Content is only read from regular files, never through a link.
        if shared.reads_content && is_symlink {
            return WalkState::Continue;
        }
        let candidate = Candidate {
            path: entry.path(),
            name: entry.file_name(),
            is_dir: meta.is_dir(),
            is_symlink,
            size: meta.len(),
            modified: meta.modified().ok(),
        };
        let mut inside = None;
        let matched = shared.query.matches(&candidate, &mut self.probe) || {
            let archive = shared.archives.filter(|archives| {
                meta.is_file()
                    && (archives.named)(entry.path())
                    && !cloud::is_online_only(entry.path(), &meta)
            });
            if let Some(archives) = archive {
                let (query, options) = (shared.query, shared.options);
                match crate::archives::look(entry.path(), archives, query, options, shared.cancel) {
                    Ok(found) => inside = found,
                    Err(_) => {
                        shared.errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            inside.is_some()
        };
        if matched {
            shared.matched.fetch_add(1, Ordering::Relaxed);
            if self.found.is_empty() {
                self.since = std::time::Instant::now();
            }
            self.found.push(Hit {
                path: entry.path().to_owned(),
                is_dir: candidate.is_dir,
                size: candidate.size,
                modified: candidate.modified,
                inside,
            });
            if self.found.len() >= shared.options.batch.max(1) {
                self.flush();
            }
        }
        WalkState::Continue
    }
}

/// Tags from `user.xdg.tags` (comma-separated, as Dolphin and Baloo write them) and content
/// through ripgrep's searcher: case-insensitive literal, binary files skipped at the first NUL.
pub struct FileProbe {
    limit: u64,
    searcher: Searcher,
    matcher: Option<(String, RegexMatcher)>,
}

impl FileProbe {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            searcher: SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(b'\x00'))
                .line_number(false)
                .build(),
            matcher: None,
        }
    }

    fn matcher(&mut self, needle: &str) -> Option<&RegexMatcher> {
        if self.matcher.as_ref().is_none_or(|(have, _)| have != needle) {
            let matcher = RegexMatcherBuilder::new()
                .case_insensitive(true)
                .fixed_strings(true)
                .build(needle)
                .ok()?;
            self.matcher = Some((needle.to_owned(), matcher));
        }
        self.matcher.as_ref().map(|(_, matcher)| matcher)
    }
}

impl Probe for FileProbe {
    fn tags(&mut self, path: &Path) -> Vec<String> {
        xx_core::tags::read(path)
    }

    fn contains(&mut self, path: &Path, needle: &str) -> bool {
        let _local = cloud::no_downloads();
        if cloud::online_only(path) {
            return false;
        }
        let limit = self.limit;
        if std::fs::symlink_metadata(path)
            .map_or(true, |meta| !meta.is_file() || meta.len() > limit)
        {
            return false;
        }
        let Some(matcher) = self.matcher(needle).cloned() else {
            return false;
        };
        let mut first = First(false);
        let _ = self.searcher.search_path(&matcher, path, &mut first);
        first.0
    }

    /// Spotlight's value on a Mac, which asks the file's importer for a file the index hasn't
    /// seen. On Linux only the comment, from `user.xdg.comment`.
    fn meta(&mut self, path: &Path, field: crate::query::Field) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let parts: Vec<String> = field
                .spotlight()
                .iter()
                .filter_map(|name| xx_sys::spotlight::attribute(path, name))
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        #[cfg(windows)]
        {
            let _ = (path, field);
            None
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if field != crate::query::Field::Comment {
                return None;
            }
            let mut buf = vec![0u8; 4096];
            let n = rustix::fs::getxattr(path, "user.xdg.comment", &mut buf[..]).ok()?;
            buf.truncate(n);
            String::from_utf8(buf).ok()
        }
    }
}

/// Stops the searcher at the first match.
struct First(bool);

impl Sink for First {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, _: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        self.0 = true;
        Ok(false)
    }
}
