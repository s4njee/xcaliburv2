//! Directory watching (plan §4.4): non-recursive inotify watches on the visible directories,
//! events coalesced for [`COALESCE`] and delivered as batches of [`Change`]s.
//!
//! Changes carry paths, not event kinds: the consumer re-stats each path and upserts or removes
//! it. That makes create/modify/rename/delete uniform and robust to reordering.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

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

enum Request {
    Dirs(BTreeSet<PathBuf>),
    /// Answered once every earlier request is applied.
    Flush(mpsc::Sender<()>),
}

impl DirWatcher {
    /// `deliver` is called from a background thread with each coalesced, de-duplicated batch.
    pub fn new(deliver: impl Fn(Vec<Change>) + Send + 'static) -> notify::Result<Self> {
        let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
        let watcher = notify::recommended_watcher(move |ev| {
            let _ = tx.send(ev);
        })?;
        let spawn_error = |e: std::io::Error| notify::Error::generic(&e.to_string());
        std::thread::Builder::new()
            .name("xx-watch".into())
            .spawn(move || coalesce_loop(rx, deliver))
            .map_err(spawn_error)?;
        let (requests, incoming) = mpsc::channel();
        std::thread::Builder::new()
            .name("xx-watch-dirs".into())
            .spawn(move || apply_loop(watcher, incoming))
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
        let (done, wait) = mpsc::channel();
        self.requests.send(Request::Flush(done)).is_ok() && wait.recv_timeout(timeout).is_ok()
    }
}

/// Apply the newest wanted set; requests that queued meanwhile collapse into the last.
fn apply_loop(mut watcher: RecommendedWatcher, requests: mpsc::Receiver<Request>) {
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
            for gone in watched.difference(&want).cloned().collect::<Vec<_>>() {
                let _ = watcher.unwatch(&gone);
                watched.remove(&gone);
            }
            for dir in want {
                if !watched.contains(&dir) {
                    match watcher.watch(&dir, RecursiveMode::NonRecursive) {
                        Ok(()) => {
                            watched.insert(dir);
                        }
                        Err(e) => tracing::warn!("watch {}: {e}", dir.display()),
                    }
                }
            }
        }
        for done in flushes.drain(..) {
            let _ = done.send(());
        }
    }
}

fn coalesce_loop(rx: mpsc::Receiver<notify::Result<notify::Event>>, deliver: impl Fn(Vec<Change>)) {
    let mut pending: BTreeSet<Change> = BTreeSet::new();
    let mut deadline: Option<Instant> = None;
    loop {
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
                    for p in &ev.paths {
                        let dir = p.parent().unwrap_or(p).to_path_buf();
                        pending.insert(Change::Rescan(dir));
                    }
                } else {
                    pending.extend(ev.paths.into_iter().map(Change::Path));
                }
                deadline.get_or_insert_with(|| Instant::now() + COALESCE);
            }
            Ok(Err(e)) => tracing::warn!("watch error: {e}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                deadline = None;
                deliver(std::mem::take(&mut pending).into_iter().collect());
            }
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
            if all.contains(&Change::Path(a.clone())) && all.contains(&Change::Path(b.clone())) {
                // Everything happened within one coalescing window: one batch, deduplicated.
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
        let started = Instant::now();
        for _ in 0..1000 {
            w.set_dirs([Path::new("/proc/self")]);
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
