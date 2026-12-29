//! Directory watching (plan §4.4): non-recursive watches on the visible directories,
//! events coalesced for [`COALESCE`] and delivered as batches of [`Change`]s.
//!
//! Changes carry paths, not event kinds: the consumer re-stats each path and upserts or removes
//! it. That makes create/modify/rename/delete uniform and robust to reordering.

#[cfg(target_os = "macos")]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
#[cfg(target_os = "macos")]
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use notify::Watcher;
use notify::{EventKind, RecursiveMode};

#[cfg(any(windows, test))]
mod keep;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::{Native, native};

#[cfg(not(windows))]
type Native = notify::RecommendedWatcher;

#[cfg(not(windows))]
fn native(events: mpsc::Sender<notify::Result<notify::Event>>) -> notify::Result<Native> {
    notify::recommended_watcher(move |event| {
        let _ = events.send(event);
    })
}

pub const COALESCE: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Something happened to this path; re-stat it.
    Path(PathBuf),
    /// Events were lost (queue overflow) or the directory itself changed: re-list it.
    Rescan(PathBuf),
}

/// Watches are added on a thread of their own: adding one looks the folder up, and on a
/// network share whose server stopped answering that lookup can block for minutes (share
/// backlog N9). The caller never waits; the newest request wins.
pub struct DirWatcher {
    requests: mpsc::Sender<Request>,
}

#[cfg(windows)]
type Placement = Vec<std::sync::Arc<keep::InitialWatch>>;
#[cfg(not(windows))]
type Placement = ();

enum Request {
    Dirs(BTreeSet<PathBuf>),
    /// Answered once every earlier request is applied.
    Flush(mpsc::Sender<Placement>),
}

// FSEvents reports canonical paths even when a pane navigated through a symlink
// or a system alias such as /var. Keep one native watch per canonical root.
#[cfg(target_os = "macos")]
type WatchedPaths = Arc<RwLock<BTreeMap<PathBuf, Vec<PathBuf>>>>;

impl DirWatcher {
    /// `deliver` is called from a background thread with each coalesced, de-duplicated batch.
    pub fn new(deliver: impl Fn(Vec<Change>) + Send + 'static) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
        let watcher = native(tx)?;
        #[cfg(target_os = "macos")]
        let aliases = WatchedPaths::default();
        #[cfg(target_os = "macos")]
        let event_paths = aliases.clone();
        let spawn_error = |e: std::io::Error| notify::Error::generic(&e.to_string());
        std::thread::Builder::new()
            .name("xx-watch".into())
            .spawn(move || coalesce_loop(rx, |batch| match batch {
                Ok(batch) => {
                    #[cfg(target_os = "macos")]
                    let batch = restore_paths(batch, &event_paths);
                    #[cfg(target_os = "linux")]
                    let batch: Vec<_> = batch.into_iter().filter(|change| !matches!(change, Change::Rescan(path) if path.as_os_str().is_empty())).collect();
                    if !batch.is_empty() {
                        deliver(batch);
                    }
                }
                Err(error) => tracing::warn!("watch error: {error}"),
            }))
            .map_err(spawn_error)?;
        let (requests, incoming) = mpsc::channel();
        std::thread::Builder::new()
            .name("xx-watch-dirs".into())
            .spawn(move || {
                apply_loop(
                    watcher,
                    incoming,
                    #[cfg(target_os = "macos")]
                    aliases,
                )
            })
            .map_err(spawn_error)?;
        Ok(Self { requests })
    }

    /// Watch exactly `dirs` (non-recursive), dropping watches no longer needed. Returns at
    /// once; the watches follow.
    pub fn set_dirs<'a>(&mut self, dirs: impl IntoIterator<Item = &'a Path>) {
        let want = dirs.into_iter().map(Path::to_path_buf).collect();
        let _ = self.requests.send(Request::Dirs(want));
    }

    /// Wait until the watches asked for so far are in place (or `timeout` passes).
    pub fn flush(&self, timeout: Duration) -> bool {
        self.placed().wait(timeout)
    }

    /// Answers once the watches asked for so far are in place. Whoever reads a watched folder
    /// waits for it first, on a background thread: what changes between the reading and the
    /// watch would never be heard of (MAC-T6).
    /// On Windows, a share also answers when its initial watch fails or is superseded.
    pub fn placed(&self) -> Placed {
        let (done, wait) = mpsc::channel();
        let _ = self.requests.send(Request::Flush(done));
        Placed(wait)
    }
}

/// See [`DirWatcher::placed`].
pub struct Placed(mpsc::Receiver<Placement>);

impl Placed {
    /// False if `timeout` passed first.
    pub fn wait(&self, timeout: Duration) -> bool {
        #[cfg(not(windows))]
        {
            self.0.recv_timeout(timeout).is_ok()
        }
        #[cfg(windows)]
        {
            let start = Instant::now();
            let Ok(placement) = self.0.recv_timeout(timeout) else {
                return false;
            };
            placement
                .iter()
                .all(|watch| watch.wait(timeout.saturating_sub(start.elapsed())))
        }
    }
}

/// Apply the newest wanted set; requests that queued meanwhile collapse into the last.
fn apply_loop(
    mut watcher: Native,
    requests: mpsc::Receiver<Request>,
    #[cfg(target_os = "macos")] aliases: WatchedPaths,
) {
    let mut watched: BTreeSet<PathBuf> = BTreeSet::new();
    let mut flushes = Vec::new();
    while let Ok(first) = requests.recv() {
        let mut want = None;
        for request in std::iter::once(first).chain(requests.try_iter()) {
            match request {
                Request::Dirs(dirs) => want = Some(dirs),
                Request::Flush(done) => flushes.push(done),
            }
        }
        if let Some(want) = want {
            #[cfg(target_os = "macos")]
            let want = {
                let mut paths = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
                for path in want {
                    if let Ok(canonical) = path.canonicalize() {
                        paths.entry(canonical).or_default().push(path);
                    }
                }
                let roots = paths.keys().cloned().collect::<BTreeSet<_>>();
                *aliases.write().unwrap_or_else(|error| error.into_inner()) = paths;
                roots
            };
            for gone in watched.difference(&want).cloned().collect::<Vec<_>>() {
                let _ = watcher.unwatch(&gone);
                watched.remove(&gone);
            }
            for dir in want {
                if !watched.contains(&dir) {
                    #[cfg(windows)]
                    let result = watcher.watch_dir(&dir);
                    #[cfg(not(windows))]
                    let result = watcher.watch(&dir, RecursiveMode::NonRecursive);
                    match result {
                        Ok(()) => {
                            watched.insert(dir);
                        }
                        Err(e) => tracing::warn!("watch {}: {e}", dir.display()),
                    }
                }
            }
        }
        #[cfg(windows)]
        let placement = if flushes.is_empty() {
            Vec::new()
        } else {
            watcher.initial_watches()
        };
        for done in flushes.drain(..) {
            #[cfg(windows)]
            let _ = done.send(placement.clone());
            #[cfg(not(windows))]
            let _ = done.send(());
        }
    }
}

#[cfg(target_os = "macos")]
fn restore_paths(batch: Vec<Change>, aliases: &WatchedPaths) -> Vec<Change> {
    let aliases = aliases.read().unwrap_or_else(|error| error.into_inner());
    let mut changes = BTreeSet::new();
    for change in batch {
        match change {
            Change::Path(path) => {
                if let Some(names) = aliases.get(&path) {
                    changes.extend(names.iter().cloned().map(Change::Path));
                }
                if let Some(names) = path.parent().and_then(|parent| aliases.get(parent))
                    && let Some(name) = path.file_name()
                {
                    changes.extend(names.iter().map(|dir| Change::Path(dir.join(name))));
                }
            }
            Change::Rescan(path) => {
                for (root, names) in aliases.iter() {
                    if path.as_os_str().is_empty()
                        || root.starts_with(&path)
                        || path.starts_with(root)
                    {
                        changes.extend(names.iter().cloned().map(Change::Rescan));
                    }
                }
            }
        }
    }
    changes.into_iter().collect()
}

/// Watches files or directory trees and reports backend errors to the caller.
/// Registration is synchronous, so a successful return means every watch is ready.
pub struct PathWatcher {
    watcher: Native,
}

impl PathWatcher {
    pub fn new(
        paths: impl IntoIterator<Item = (PathBuf, bool)>,
        deliver: impl Fn(notify::Result<Vec<Change>>) + Send + 'static,
    ) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let mut watcher = native(tx)?;
        for (path, recursive) in paths {
            let mode = if recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            watcher.watch(&path, mode)?;
        }
        std::thread::Builder::new()
            .name("xx-watch-paths".into())
            .spawn(move || coalesce_loop(rx, deliver))
            .map_err(|e| notify::Error::generic(&e.to_string()))?;
        Ok(Self { watcher })
    }

    /// Reattach a tree watch after the root directory has been recreated.
    pub fn watch_tree(&mut self, path: &Path) -> notify::Result<()> {
        self.watcher.watch(path, RecursiveMode::Recursive)
    }
}

fn coalesce_loop(
    rx: mpsc::Receiver<notify::Result<notify::Event>>,
    deliver: impl Fn(notify::Result<Vec<Change>>),
) {
    let mut pending: BTreeSet<Change> = BTreeSet::new();
    let mut deadline: Option<Instant> = None;
    loop {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            deadline = None;
            deliver(Ok(std::mem::take(&mut pending).into_iter().collect()));
        }
        let msg = match deadline {
            Some(d) => rx.recv_timeout(d.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(Ok(ev)) => {
                if matches!(ev.kind, EventKind::Access(_)) {
                    continue;
                }
                if ev.need_rescan() {
                    if ev.paths.is_empty() {
                        pending.insert(Change::Rescan(PathBuf::new()));
                    }
                    for p in &ev.paths {
                        #[cfg(target_os = "linux")]
                        let dir = p.parent().unwrap_or(p).to_path_buf();
                        #[cfg(not(target_os = "linux"))]
                        let dir = p.clone();
                        pending.insert(Change::Rescan(dir));
                    }
                } else {
                    pending.extend(ev.paths.into_iter().map(Change::Path));
                }
                deadline.get_or_insert_with(|| Instant::now() + COALESCE);
            }
            Ok(Err(e)) => deliver(Err(e)),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn create_rename_delete_are_reported_coalesced() {
        let dir = tempfile::tempdir().unwrap();
        let got: Arc<Mutex<Vec<Vec<Change>>>> = Arc::default();
        let sink = got.clone();
        let mut w = DirWatcher::new(move |b| sink.lock().unwrap().push(b)).unwrap();
        w.set_dirs([dir.path()]);
        assert!(w.flush(Duration::from_secs(3)));

        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        std::fs::write(&a, b"x").unwrap();
        std::fs::rename(&a, &b).unwrap();
        std::fs::remove_file(&b).unwrap();

        let start = Instant::now();
        loop {
            let all: Vec<Change> = got.lock().unwrap().iter().flatten().cloned().collect();
            #[cfg(target_os = "macos")]
            if all.contains(&Change::Path(a.clone()))
                || all.contains(&Change::Path(b.clone()))
                || all.contains(&Change::Rescan(dir.path().to_path_buf()))
            {
                // FSEvents may combine the create, rename and delete of one inode.
                break;
            }
            #[cfg(not(target_os = "macos"))]
            if all.contains(&Change::Path(a.clone())) && all.contains(&Change::Path(b.clone())) {
                // Everything happened within one coalescing window: one batch, deduplicated.
                #[cfg(target_os = "linux")]
                assert_eq!(got.lock().unwrap().len(), 1);
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "no events: {all:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A folder whose lookup never returns (a paused NFS server) must not hold up the caller.
    #[test]
    fn set_dirs_never_waits() {
        let mut w = DirWatcher::new(|_| {}).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        for _ in 0..1000 {
            w.set_dirs([dir.path()]);
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        assert!(w.flush(Duration::from_secs(3)));
    }

    #[test]
    fn unwatched_dirs_are_silent() {
        let dir = tempfile::tempdir().unwrap();
        let got: Arc<Mutex<Vec<Vec<Change>>>> = Arc::default();
        let sink = got.clone();
        let mut w = DirWatcher::new(move |b| sink.lock().unwrap().push(b)).unwrap();
        w.set_dirs([dir.path()]);
        w.set_dirs(std::iter::empty());
        assert!(w.flush(Duration::from_secs(3)));
        std::fs::write(dir.path().join("x"), b"").unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(got.lock().unwrap().is_empty());
    }
}
