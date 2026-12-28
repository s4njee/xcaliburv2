//! The parallel scanner (plan-ncdu.md §3, spike D0).
//!
//! Workers take folders from a shared stack, list and stat them, and send each folder's
//! entries to the aggregator (the calling thread), which owns the [`Tree`]. A folder's batch is
//! sent before its subfolders are queued, so a parent always reaches the aggregator first.
//! Totals are added up the tree as batches arrive, so a scan in progress can be drawn.
//!
//! Workers are detached threads: a read stuck on a hung mount never blocks the scan's end. A
//! folder that takes longer than [`ScanOptions::stall_timeout`] marks its device unresponsive;
//! the scan skips that device's other folders and finishes without waiting.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

#[cfg(unix)]
use xx_core::hidden::HiddenRules;

use crate::classes::Class;
use crate::fs::{Fs, RealFs};
use crate::mounts::MountTable;
use crate::native_name;
use crate::tree::{DeviceId, FileId, Kind, NodeData, NodeId, ROOT, Tree, flags};

/// How to scan.
#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// Don't cross into other filesystems (datasets of one ZFS pool count as one).
    pub one_filesystem: bool,
    /// What counts as hidden (S1). Hidden items are flagged; skipped if `skip_hidden`.
    #[cfg(unix)]
    pub hidden: Arc<HiddenRules>,
    pub skip_hidden: bool,
    /// Globs: a name (or, for a pattern with `/`, a full path) that matches isn't entered.
    pub exclude: Vec<String>,
    /// Worker threads; 0 = `min(32, 2 × CPUs)` (spike D0).
    pub threads: usize,
    /// A folder read taking longer than this marks its device unresponsive.
    pub stall_timeout: Duration,
    /// Folders not entered because the same folder is counted at its macOS firmlink
    /// (`/System/Volumes/Data/Users`, counted as `/Users`). [`scan_path`] fills it when the
    /// scan starts at `/` on a Mac (MAC-D8).
    pub firmlinked: Vec<PathBuf>,
}

/// Files this big or bigger are asked whether they are APFS clones (one more call each;
/// small clones change little).
pub const CLONE_CHECK_MIN: u64 = 1024 * 1024;

/// The folders under `/System/Volumes/Data` that macOS shows at `/` too (`/usr/share/firmlinks`:
/// "/Users<TAB>Users" lines).
pub fn firmlinked(firmlinks: &str) -> Vec<PathBuf> {
    firmlinks
        .lines()
        .filter_map(|line| line.split('\t').nth(1))
        .map(|target| Path::new("/System/Volumes/Data").join(target.trim()))
        .collect()
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            one_filesystem: true,
            #[cfg(unix)]
            hidden: Arc::default(),
            skip_hidden: false,
            exclude: Vec::new(),
            threads: 0,
            stall_timeout: Duration::from_secs(10),
            firmlinked: Vec::new(),
        }
    }
}

impl ScanOptions {
    pub fn thread_count(&self) -> usize {
        if self.threads > 0 {
            return self.threads;
        }
        let cpus = std::thread::available_parallelism().map_or(4, |n| n.get());
        (2 * cpus).min(32)
    }
}

/// How the scan is going, reported about every 100 ms and once at the end.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub items: u64,
    pub dirs: u64,
    pub apparent: u64,
    pub allocated: u64,
    pub errors: u64,
    /// A folder being read.
    pub current: PathBuf,
    /// Folders waiting to be read.
    pub queued: usize,
    /// Folders on devices that stopped responding.
    pub stalled: Vec<PathBuf>,
    pub elapsed: Duration,
    pub done: bool,
}

struct Job {
    path: PathBuf,
    node: NodeId,
    /// The (device, inode) the folder had when listed.
    expect: (DeviceId, FileId),
    /// The class everything below inherits (build output, VM storage).
    context: Option<Class>,
}

struct Entry {
    name: Vec<u8>,
    data: NodeData,
    dev: DeviceId,
    ino: FileId,
    nlink: u64,
    /// A folder on another device than its parent (recorded for export).
    dev_changed: bool,
}

enum Msg {
    Batch {
        parent: NodeId,
        base: NodeId,
        path: PathBuf,
        entries: Vec<Entry>,
        /// Listing stopped early or could not observe an entry.
        partial: bool,
    },
    DirFailed {
        node: NodeId,
        flags: u16,
        path: PathBuf,
        message: String,
    },
    EntryFailed {
        path: PathBuf,
        message: String,
    },
}

struct InFlight {
    node: NodeId,
    dev: DeviceId,
    path: PathBuf,
    since: Instant,
    abandoned: bool,
}

/// Whether `pattern`, a whole path, is `path` as people write it.
fn skips(pattern: &glob::Pattern, path: &Path) -> bool {
    #[cfg(windows)]
    return pattern.matches_with(&xx_core::windows_path::display_folder(path), NAMES);
    #[cfg(unix)]
    pattern.matches_path_with(path, NAMES)
}

/// How the names to skip are compared: as the system does.
const NAMES: glob::MatchOptions = glob::MatchOptions {
    case_sensitive: !cfg!(windows),
    require_literal_separator: false,
    require_literal_leading_dot: false,
};

struct Shared<F: Fs> {
    fs: Arc<F>,
    jobs: Mutex<Vec<Job>>,
    ready: Condvar,
    /// Folders queued or being read.
    pending: AtomicUsize,
    /// Folders given up on (a hung device) whose workers haven't returned.
    abandoned: AtomicUsize,
    /// The scan is over; idle workers leave.
    finished: AtomicBool,
    cancel: Arc<AtomicBool>,
    next: AtomicU32,
    inflight: Mutex<Vec<Option<InFlight>>>,
    unresponsive: Mutex<HashSet<DeviceId>>,
    root_dev: DeviceId,
    mounts: MountTable,
    opts: ScanOptions,
    exclude: Vec<(glob::Pattern, bool)>,
    /// APFS clone ids already counted, by device: whole copies count once.
    clones: Mutex<HashSet<(DeviceId, u64)>>,
}

/// Scan `root` on the real filesystem. Unix resolves the explicit root first.
/// Windows keeps verbatim spelling and does not follow root or descendant reparses.
pub fn scan_path(
    root: &Path,
    opts: &ScanOptions,
    cancel: &Arc<AtomicBool>,
    progress: impl FnMut(&Tree, &Progress),
) -> Tree {
    #[cfg(unix)]
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    #[cfg(windows)]
    let root =
        xx_core::windows_path::resolve_folder_argument(root).unwrap_or_else(|_| root.to_path_buf());
    let mut opts = opts.clone();
    // From `/` a Mac's data volume is reached through its firmlinks and again at
    // /System/Volumes/Data: count it once, where it is shown (MAC-D8).
    if cfg!(target_os = "macos") && root == Path::new("/") && opts.firmlinked.is_empty() {
        opts.firmlinked = std::fs::read_to_string("/usr/share/firmlinks")
            .map(|t| firmlinked(&t))
            .unwrap_or_default();
    }
    scan(
        Arc::new(RealFs),
        &root,
        &opts,
        MountTable::current(),
        cancel,
        progress,
    )
}

/// Scan `root` through `fs`. Never fails: errors are recorded in the tree.
pub fn scan<F: Fs>(
    fs: Arc<F>,
    root: &Path,
    opts: &ScanOptions,
    mounts: MountTable,
    cancel: &Arc<AtomicBool>,
    mut progress: impl FnMut(&Tree, &Progress),
) -> Tree {
    let started = Instant::now();
    let root_bytes = native_name::encode(root.as_os_str());
    let st = match fs.stat_path(root) {
        Ok(st) => st,
        Err(e) => {
            let mut t = Tree::new(
                &root_bytes,
                NodeData {
                    kind: Kind::Dir,
                    flags: flags::READ_ERROR,
                    ..NodeData::default()
                },
                DeviceId::default(),
            );
            t.push_error(root.to_path_buf(), e.to_string());
            t.info.started = Some(SystemTime::now());
            return t;
        }
    };
    let mut tree = Tree::new(
        &root_bytes,
        NodeData {
            kind: st.kind,
            apparent: st.apparent,
            allocated: st.allocated,
            mtime: st.mtime,
            flags: root_flags(st),
            class: if st.kind == Kind::Dir {
                Class::Other
            } else {
                entry_class(st, &root_bytes, None)
            },
        },
        st.dev,
    );
    #[cfg(windows)]
    {
        tree.root_id = Some(st.ino);
    }
    tree.info.started = Some(SystemTime::now());
    if st.kind != Kind::Dir || tree.flags(ROOT) & flags::SYSTEM_AREA != 0 {
        tree.info.complete = true;
        tree.info.duration = started.elapsed();
        return tree;
    }
    let threads = opts.thread_count();
    let exclude = opts
        .exclude
        .iter()
        .filter_map(|p| {
            glob::Pattern::new(p)
                .ok()
                .map(|g| (g, p.contains(std::path::is_separator)))
        })
        .collect();
    let shared = Arc::new(Shared {
        fs,
        jobs: Mutex::new(vec![Job {
            path: root.to_path_buf(),
            node: ROOT,
            expect: (st.dev, st.ino),
            context: root
                .file_name()
                .and_then(|n| class_folder(&native_name::encode(n))),
        }]),
        ready: Condvar::new(),
        pending: AtomicUsize::new(1),
        abandoned: AtomicUsize::new(0),
        finished: AtomicBool::new(false),
        cancel: cancel.clone(),
        next: AtomicU32::new(1),
        inflight: Mutex::new((0..threads).map(|_| None).collect()),
        unresponsive: Mutex::new(HashSet::new()),
        root_dev: st.dev,
        mounts,
        opts: opts.clone(),
        exclude,
        clones: Mutex::new(HashSet::new()),
    });
    let (tx, rx) = mpsc::channel::<Msg>();
    for w in 0..threads {
        let shared = shared.clone();
        let tx = tx.clone();
        std::thread::Builder::new()
            .name(format!("xx-du-{w}"))
            .spawn(move || worker(&shared, w, &tx))
            .expect("spawn a scan worker");
    }
    drop(tx);

    let mut p = Progress::default();
    let mut last_report = Instant::now();
    let mut reported = false;
    let mut cancel_seen: Option<Instant> = None;
    let mut stalled_nodes: HashMap<NodeId, ()> = HashMap::new();
    let mut links = LinkTally::default();
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(msg) => apply(&mut tree, &mut p, msg, &stalled_nodes, &mut links),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        // Drain whatever else is waiting before checking for the end.
        while let Ok(msg) = rx.try_recv() {
            apply(&mut tree, &mut p, msg, &stalled_nodes, &mut links);
        }
        watchdog(&shared, &mut tree, &mut p, &mut stalled_nodes);
        let running = shared.pending.load(Ordering::Acquire);
        let given_up = shared.abandoned.load(Ordering::Acquire);
        if running <= given_up {
            // Everything left is stuck on unresponsive devices.
            while let Ok(msg) = rx.try_recv() {
                apply(&mut tree, &mut p, msg, &stalled_nodes, &mut links);
            }
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            // Give folders being read a moment to send what they have, never longer.
            let since = *cancel_seen.get_or_insert_with(Instant::now);
            let queued = shared.jobs.lock().unwrap().len();
            if running - queued <= given_up || since.elapsed() > Duration::from_millis(300) {
                while let Ok(msg) = rx.try_recv() {
                    apply(&mut tree, &mut p, msg, &stalled_nodes, &mut links);
                }
                break;
            }
        }
        // The first report comes early so a view can show a map within 100 ms (§11).
        let interval = if reported { 100 } else { 40 };
        if last_report.elapsed() >= Duration::from_millis(interval) {
            reported = true;
            last_report = Instant::now();
            report(&tree, &shared, &mut p, started);
            progress(&tree, &p);
        }
    }
    shared.finished.store(true, Ordering::Release);
    shared.ready.notify_all();
    // Folders never read: queued ones, and ones still being read (cancelled or hung).
    let cancelled = cancel.load(Ordering::Relaxed);
    for job in shared.jobs.lock().unwrap().drain(..) {
        tree.set_flags(job.node, flags::INCOMPLETE);
    }
    for slot in shared.inflight.lock().unwrap().iter().flatten() {
        if !slot.abandoned {
            tree.set_flags(slot.node, flags::INCOMPLETE);
        }
    }
    tree.info.cancelled = cancelled;
    tree.info.complete =
        !cancelled && stalled_nodes.is_empty() && (cfg!(unix) || tree.info.errors == 0);
    tree.info.duration = started.elapsed();
    report(&tree, &shared, &mut p, started);
    p.done = true;
    progress(&tree, &p);
    tree
}

fn report<F: Fs>(tree: &Tree, shared: &Shared<F>, p: &mut Progress, started: Instant) {
    p.items = tree.items(ROOT);
    p.apparent = tree.size(ROOT, crate::SizeMode::Apparent);
    p.allocated = tree.size(ROOT, crate::SizeMode::Allocated);
    p.errors = tree.info.errors;
    p.queued = shared.jobs.lock().map(|j| j.len()).unwrap_or(0);
    p.elapsed = started.elapsed();
}

fn apply(
    tree: &mut Tree,
    p: &mut Progress,
    msg: Msg,
    stalled: &HashMap<NodeId, ()>,
    links: &mut LinkTally,
) {
    match msg {
        Msg::Batch {
            parent,
            base,
            path,
            entries,
            partial,
        } => {
            if stalled.contains_key(&parent) {
                return;
            }
            let n = entries.len() as u32;
            let (mut apparent, mut allocated, mut newest) = (0i128, 0i128, 0u32);
            for (i, e) in entries.into_iter().enumerate() {
                let id = base + i as u32;
                let mut data = e.data;
                if e.nlink > 1 && data.kind != Kind::Dir {
                    data.flags |= flags::HARDLINK;
                }
                tree.write(id, parent, &e.name, data);
                if data.flags & flags::HARDLINK != 0 {
                    let nlink = e.nlink.min(u64::from(u32::MAX)) as u32;
                    tree.add_link(id, e.dev, e.ino, nlink);
                }
                links.note(id, &e);
                if e.dev_changed {
                    tree.set_dev(id, e.dev);
                }
                if data.kind == Kind::Dir {
                    p.dirs += 1;
                }
                let (a, b) = tree.counted_own(id);
                apparent += i128::from(a);
                allocated += i128::from(b);
                newest = newest.max(crate::tree::mtime_u32(data.mtime));
            }
            tree.set_children(parent, base..base + n);
            tree.add_totals(parent, apparent, allocated, i64::from(n), newest);
            links.reconcile(tree);
            if partial {
                tree.set_flags(parent, flags::INCOMPLETE);
            }
            p.current = path;
        }
        Msg::DirFailed {
            node,
            flags: f,
            path,
            message,
        } => {
            tree.set_flags(node, f);
            tree.push_error(path, message);
        }
        Msg::EntryFailed { path, message } => tree.push_error(path, message),
    }
}

#[derive(Default)]
struct LinkTally {
    #[cfg(windows)]
    seen: HashMap<(DeviceId, FileId), NodeId>,
    #[cfg(windows)]
    pending: Vec<((DeviceId, FileId), NodeId)>,
}

impl LinkTally {
    fn note(&mut self, id: NodeId, entry: &Entry) {
        #[cfg(unix)]
        let _ = (id, entry);
        #[cfg(windows)]
        if entry.data.kind == Kind::File
            && entry.ino.id != [0; 16]
            && entry.ino.created != 0
            && entry.data.flags & (flags::EXCLUDED | flags::SYSTEM_AREA | flags::ONLINE_ONLY) == 0
            && entry.nlink == 0
        {
            self.pending.push(((entry.dev, entry.ino), id));
        }
    }

    fn reconcile(&mut self, tree: &mut Tree) {
        #[cfg(unix)]
        let _ = tree;
        #[cfg(windows)]
        for (key, id) in self.pending.drain(..) {
            use std::collections::hash_map::Entry;
            match self.seen.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert(id);
                }
                Entry::Occupied(entry) => {
                    let first = *entry.get();
                    if tree.flags(first) & flags::HARDLINK == 0 {
                        tree.promote_observed_link(first, key);
                    }
                    tree.promote_observed_link(id, key);
                }
            }
        }
    }
}

/// Give up on folders stuck longer than the stall timeout: their device is unresponsive.
fn watchdog<F: Fs>(
    shared: &Shared<F>,
    tree: &mut Tree,
    p: &mut Progress,
    stalled: &mut HashMap<NodeId, ()>,
) {
    let limit = shared.opts.stall_timeout;
    let mut inflight = shared.inflight.lock().unwrap();
    for slot in inflight.iter_mut().flatten() {
        if slot.abandoned || slot.since.elapsed() < limit {
            continue;
        }
        slot.abandoned = true;
        shared.abandoned.fetch_add(1, Ordering::AcqRel);
        shared.unresponsive.lock().unwrap().insert(slot.dev);
        tree.set_flags(slot.node, flags::STALLED);
        tree.push_error(
            slot.path.clone(),
            format!("not responding after {} s; skipped", limit.as_secs()),
        );
        stalled.insert(slot.node, ());
        p.stalled.push(slot.path.clone());
    }
}

fn worker<F: Fs>(shared: &Shared<F>, w: usize, tx: &mpsc::Sender<Msg>) {
    let _local = xx_core::cloud::no_downloads();
    loop {
        let job = {
            let mut jobs = shared.jobs.lock().unwrap();
            loop {
                if shared.finished.load(Ordering::Acquire) || shared.cancel.load(Ordering::Relaxed)
                {
                    return;
                }
                if let Some(job) = jobs.pop() {
                    break job;
                }
                jobs = shared
                    .ready
                    .wait_timeout(jobs, Duration::from_millis(100))
                    .unwrap()
                    .0;
            }
        };
        let skip = shared.unresponsive.lock().unwrap().contains(&job.expect.0);
        if skip {
            let _ = tx.send(Msg::DirFailed {
                node: job.node,
                flags: flags::STALLED,
                path: job.path,
                message: "its device stopped responding; skipped".into(),
            });
        } else {
            shared.inflight.lock().unwrap()[w] = Some(InFlight {
                node: job.node,
                dev: job.expect.0,
                path: job.path.clone(),
                since: Instant::now(),
                abandoned: false,
            });
            let msgs = read_folder(shared, &job);
            let abandoned = shared.inflight.lock().unwrap()[w]
                .take()
                .is_some_and(|s| s.abandoned);
            if abandoned {
                // Given up on while we were stuck: drop the results.
                shared.abandoned.fetch_sub(1, Ordering::AcqRel);
            } else {
                let mut subfolders = Vec::new();
                for m in msgs {
                    match m {
                        Step::Send(msg) => {
                            let _ = tx.send(msg);
                        }
                        Step::Queue(j) => subfolders.push(j),
                    }
                }
                if !subfolders.is_empty() && !shared.cancel.load(Ordering::Relaxed) {
                    shared.pending.fetch_add(subfolders.len(), Ordering::AcqRel);
                    shared.jobs.lock().unwrap().extend(subfolders);
                    shared.ready.notify_all();
                }
            }
        }
        shared.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

enum Step {
    Send(Msg),
    Queue(Job),
}

/// A subfolder to queue once its parent's batch is sent: (entry index, path, (dev, ino),
/// inherited class).
type Subfolder = (usize, PathBuf, (DeviceId, FileId), Option<Class>);

fn class_folder(name: &[u8]) -> Option<Class> {
    Class::of_folder(&native_name::class_bytes(name))
}

fn entry_class(st: crate::fs::Stat, name: &[u8], context: Option<Class>) -> Class {
    #[cfg(windows)]
    if st.online_only {
        return Class::OnlineOnly;
    }
    Class::of(&native_name::class_bytes(name), st.apparent, context)
}

fn root_flags(st: crate::fs::Stat) -> u16 {
    #[cfg(unix)]
    {
        let _ = st;
        0
    }
    #[cfg(windows)]
    {
        let mut f = 0;
        if st.hidden {
            f |= flags::HIDDEN;
        }
        if st.online_only {
            f |= flags::ONLINE_ONLY;
        }
        if st.volume_mount {
            f |= flags::OTHER_FS;
        }
        if st.system_area {
            f |= flags::SYSTEM_AREA;
        }
        if st.windows_installation {
            f |= flags::WINDOWS_INSTALLATION;
        }
        f
    }
}

/// List and stat one folder. The batch comes first in the result, then its subfolders' jobs.
fn read_folder<F: Fs>(shared: &Shared<F>, job: &Job) -> Vec<Step> {
    let fs = &*shared.fs;
    let failed = |flags: u16, e: &dyn std::fmt::Display| {
        vec![Step::Send(Msg::DirFailed {
            node: job.node,
            flags,
            path: job.path.clone(),
            message: e.to_string(),
        })]
    };
    let mut dir = match fs.open_dir(&job.path) {
        Ok(d) => d,
        Err(e) => return failed(flags::READ_ERROR, &e),
    };
    match fs.dir_id(&dir) {
        Ok(id) if id == job.expect => {}
        Ok(_) => {
            return failed(
                flags::READ_ERROR | flags::CHANGED,
                &"replaced while scanning",
            );
        }
        Err(e) => return failed(flags::READ_ERROR, &e),
    }
    #[cfg(unix)]
    let names = match fs.read_names(&mut dir) {
        Ok(n) => n,
        Err(e) => return failed(flags::READ_ERROR, &e),
    };
    #[cfg(unix)]
    let rules = &shared.opts.hidden;
    #[cfg(unix)]
    let listed: HashSet<String> =
        if rules.reads_hidden_file() && names.iter().any(|n| n == b".hidden") {
            fs.read_at(&dir, b".hidden", 64 * 1024)
                .map(|b| {
                    String::from_utf8_lossy(&b)
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
    #[cfg(unix)]
    let input = names.into_iter().map(|name| (name, ()));
    #[cfg(windows)]
    let input = match fs.read_entries(&mut dir, &shared.cancel) {
        Ok(entries) => entries.into_iter(),
        Err(e) => return failed(flags::READ_ERROR, &e),
    };
    let mut entries = Vec::with_capacity(input.len());
    let mut steps = Vec::new();
    let mut partial = false;
    // (entry index, path, (dev, ino), inherited class)
    let mut subfolders: Vec<Subfolder> = Vec::new();
    for (name, observed) in input {
        if shared.cancel.load(Ordering::Relaxed) {
            partial = true;
            break;
        }
        #[cfg(unix)]
        let () = observed;
        #[cfg(unix)]
        let observed = fs.stat_at(&dir, &name);
        let st = match observed {
            Ok(st) => st,
            // Gone between listing and stat: a temporary file. Not an error.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                partial |= cfg!(windows);
                steps.push(Step::Send(Msg::EntryFailed {
                    path: job.path.join(&*native_name::decode(&name)),
                    message: e.to_string(),
                }));
                continue;
            }
        };
        let lossy = native_name::textual(&name);
        #[cfg(unix)]
        let hidden = rules.is_hidden(&lossy, &listed);
        #[cfg(windows)]
        let hidden = st.hidden;
        if hidden && shared.opts.skip_hidden {
            continue;
        }
        let mut data = NodeData {
            kind: st.kind,
            apparent: st.apparent,
            allocated: st.allocated,
            mtime: st.mtime,
            flags: root_flags(st) | if hidden { flags::HIDDEN } else { 0 },
            class: Class::Other,
        };
        #[cfg(windows)]
        if st.kind == Kind::Dir && shared.mounts.is_windows_installation(st.dev, st.ino) {
            data.flags |= flags::WINDOWS_INSTALLATION;
        }
        let full = || job.path.join(&*native_name::decode(&name));
        let excluded = shared.exclude.iter().any(|(g, whole)| {
            if *whole {
                skips(g, &full())
            } else {
                g.matches_with(&lossy, NAMES)
            }
        });
        let mut descend = false;
        if excluded {
            data.flags |= flags::EXCLUDED;
            data.apparent = 0;
            data.allocated = 0;
        } else if st.kind == Kind::Dir
            && !shared.opts.firmlinked.is_empty()
            && shared.opts.firmlinked.iter().any(|f| *f == full())
        {
            data.flags |= flags::FIRMLINKED;
            data.apparent = 0;
            data.allocated = 0;
        } else if data.flags & (flags::SYSTEM_AREA | flags::OTHER_FS) != 0 {
            // A mounted folder is opaque even when one-filesystem mode is off.
            data.apparent = 0;
            data.allocated = 0;
        } else if st.kind == Kind::Dir {
            if st.dev != shared.root_dev && shared.mounts.is_kernel_fs(st.dev) {
                data.flags |= flags::KERNEL_FS;
                data.apparent = 0;
                data.allocated = 0;
            } else if shared.opts.one_filesystem && !shared.mounts.same_fs(shared.root_dev, st.dev)
            {
                data.flags |= flags::OTHER_FS;
                data.apparent = 0;
                data.allocated = 0;
            } else {
                descend = true;
            }
        } else if st.kind == Kind::File {
            data.class = entry_class(st, &name, job.context);
            if st.bsd_flags & crate::fs::SF_DATALESS != 0 {
                data.flags |= flags::DATALESS;
            } else if data.flags & flags::ONLINE_ONLY == 0
                && st.allocated.saturating_add(4096) < st.apparent
            {
                data.flags |= flags::SPARSE;
            }
            // APFS clones (MAC-D8): whole copies count once; a changed copy counts only
            // what it changed, the rest being counted at the file it was copied from.
            if st.allocated >= CLONE_CHECK_MIN
                && let Some(clone) = fs.clone_info(&dir, &name)
            {
                let first =
                    clone.refcnt > 1 && shared.clones.lock().unwrap().insert((st.dev, clone.id));
                if !first && clone.private < st.allocated {
                    data.allocated = clone.private;
                    data.flags |= flags::CLONE;
                }
            }
        }
        #[cfg(windows)]
        if st.online_only {
            data.class = Class::OnlineOnly;
        }
        if descend {
            subfolders.push((
                entries.len(),
                full(),
                (st.dev, st.ino),
                class_folder(&name).or(job.context),
            ));
        }
        entries.push(Entry {
            dev_changed: st.kind == Kind::Dir && st.dev != job.expect.0,
            name,
            data,
            dev: st.dev,
            ino: st.ino,
            nlink: st.nlink,
        });
    }
    let base = shared
        .next
        .fetch_add(entries.len() as u32, Ordering::Relaxed);
    let mut out = vec![Step::Send(Msg::Batch {
        parent: job.node,
        base,
        path: job.path.clone(),
        entries,
        partial,
    })];
    out.extend(steps);
    for (i, path, expect, context) in subfolders {
        out.push(Step::Queue(Job {
            path,
            node: base + i as u32,
            expect,
            context,
        }));
    }
    out
}
