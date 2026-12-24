//! Totals for Properties: how much a folder (or a selection) holds, counted in parallel.
//!
//! The same walk as the disk-usage scanner ([`crate::scan`]: `openat`, `getdents64`, `statx`
//! with `DONT_SYNC`, `min(32, 2 × CPUs)` threads, a ZFS pool or btrfs filesystem counted as
//! one), but it keeps only running totals, not a tree, so it costs no memory per item. Spike
//! D0 measured this walk 4–10× faster than one thread (`spikes/du-scan/RESULTS.md`); the
//! benchmark is `cargo run --release -p xx-du --example total -- DIR`.
//!
//! Workers are detached threads: cancelling returns at once with the partial totals, even
//! while a read is stuck on a hung mount.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use xx_core::info::DirSize;

use crate::fs::{Fs, RealFs, Stat};
use crate::mounts::MountTable;
use crate::native_name;
use crate::scan::ScanOptions;
use crate::tree::{DeviceId, FileId, Kind};

/// Progress is reported about this often.
const TICK: Duration = Duration::from_millis(100);

/// Count everything under `roots` (folders and files; a selection's items, or one folder) on
/// `threads` workers (0: the scanner's default). Symlinks are counted, not followed; hard
/// links take disk space once; folders on other filesystems are skipped and counted in
/// `other_fs`. The roots themselves aren't counted as folders. `progress` gets the running
/// totals about every 100 ms; setting `cancel` returns the partial totals at once.
pub fn total_size(
    roots: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
    progress: impl FnMut(&DirSize),
) -> DirSize {
    #[cfg(windows)]
    let roots = &roots
        .iter()
        .map(|root| {
            xx_core::windows_path::resolve_folder_argument(root).unwrap_or_else(|_| root.clone())
        })
        .collect::<Vec<_>>();
    total_with(
        Arc::new(RealFs),
        MountTable::current(),
        roots,
        threads,
        cancel,
        progress,
    )
}

/// [`total_size`] over any [`Fs`] (tests inject faults).
pub fn total_with<F: Fs>(
    fs: Arc<F>,
    mounts: MountTable,
    roots: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&DirSize),
) -> DirSize {
    let shared = Arc::new(Shared {
        fs,
        mounts,
        queue: Mutex::new(Queue::default()),
        ready: Condvar::new(),
        stop: AtomicBool::new(false),
        counts: Counts::default(),
        links: Mutex::new(HashSet::new()),
    });
    let mut seen = HashSet::new();
    for root in roots.iter().filter(|r| seen.insert(r.as_path())) {
        shared.add_root(root);
    }
    if shared.lock_queue().jobs.is_empty() {
        return shared.counts.snapshot();
    }
    let threads = if threads == 0 {
        ScanOptions::default().thread_count()
    } else {
        threads
    };
    // Each worker holds a sender; when the last one exits, `recv` reports the walk is over.
    let (done, finished) = mpsc::channel::<()>();
    for _ in 0..threads {
        let shared = shared.clone();
        let done = done.clone();
        let spawned = std::thread::Builder::new()
            .name("xx-du-total".into())
            .spawn(move || {
                shared.work();
                drop(done);
            });
        if spawned.is_err() {
            break;
        }
    }
    drop(done);
    loop {
        match finished.recv_timeout(TICK) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    shared.stop.store(true, Ordering::Relaxed);
                    shared.ready.notify_all();
                    break;
                }
                progress(&shared.counts.snapshot());
            }
        }
    }
    shared.counts.snapshot()
}

struct Shared<F> {
    fs: Arc<F>,
    mounts: MountTable,
    queue: Mutex<Queue>,
    ready: Condvar,
    stop: AtomicBool,
    counts: Counts,
    /// (device, inode) of files with more than one link, so their blocks count once.
    links: Mutex<HashSet<(DeviceId, FileId)>>,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    /// Folders being read: the walk is over when none are and `jobs` is empty.
    busy: usize,
}

struct Job {
    path: PathBuf,
    /// The (device, inode) the folder had when listed: a folder swapped since isn't counted.
    expect: (DeviceId, FileId),
    /// The device of the root it's under, for "same filesystem".
    root_dev: DeviceId,
}

#[derive(Default)]
struct Counts {
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    allocated: AtomicU64,
    unreadable: AtomicU64,
    other_fs: AtomicU64,
}

impl Counts {
    fn add(&self, d: &DirSize) {
        let add = |a: &AtomicU64, v: u64| {
            if v > 0 {
                a.fetch_add(v, Ordering::Relaxed);
            }
        };
        add(&self.files, d.files);
        add(&self.dirs, d.dirs);
        add(&self.bytes, d.bytes);
        add(&self.allocated, d.allocated);
        add(&self.unreadable, d.unreadable);
        add(&self.other_fs, d.other_fs);
    }

    fn snapshot(&self) -> DirSize {
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        DirSize {
            files: get(&self.files),
            dirs: get(&self.dirs),
            bytes: get(&self.bytes),
            allocated: get(&self.allocated),
            unreadable: get(&self.unreadable),
            other_fs: get(&self.other_fs),
        }
    }
}

impl<F: Fs> Shared<F> {
    fn lock_queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add_root(&self, root: &Path) {
        let mut local = DirSize::default();
        match self.fs.stat_path(root) {
            Err(_) => local.unreadable += 1,
            Ok(st) if st.kind == Kind::Dir => self.lock_queue().jobs.push(Job {
                path: root.to_path_buf(),
                expect: (st.dev, st.ino),
                root_dev: st.dev,
            }),
            Ok(st) => self.count_file(&st, &mut local),
        }
        self.counts.add(&local);
    }

    fn count_file(&self, st: &Stat, local: &mut DirSize) {
        local.files += 1;
        local.bytes = local.bytes.saturating_add(st.apparent);
        // Windows doesn't say how many links a file has, so each is looked up.
        if (cfg!(unix) && st.nlink <= 1)
            || self
                .links
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((st.dev, st.ino))
        {
            local.allocated = local.allocated.saturating_add(st.allocated);
        }
    }

    fn work(&self) {
        let _local = xx_core::cloud::no_downloads();
        loop {
            let job = {
                let mut q = self.lock_queue();
                loop {
                    if self.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some(job) = q.jobs.pop() {
                        q.busy += 1;
                        break job;
                    }
                    if q.busy == 0 {
                        drop(q);
                        self.ready.notify_all();
                        return;
                    }
                    q = self
                        .ready
                        .wait_timeout(q, TICK)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            };
            let children = self.list(&job);
            let mut q = self.lock_queue();
            q.jobs.extend(children);
            q.busy -= 1;
            drop(q);
            self.ready.notify_all();
        }
    }

    /// Count one folder's entries; returns its subfolders to walk.
    fn list(&self, job: &Job) -> Vec<Job> {
        let mut local = DirSize::default();
        let mut children = Vec::new();
        let names = self.fs.open_dir(&job.path).and_then(|mut dir| {
            if self.fs.dir_id(&dir)? != job.expect {
                return Err(std::io::Error::other("folder changed while counting"));
            }
            #[cfg(unix)]
            let names = self.fs.read_names(&mut dir)?;
            #[cfg(windows)]
            let names = self.fs.read_entries(&mut dir, &self.stop)?;
            Ok((dir, names))
        });
        #[cfg_attr(windows, allow(unused_variables))]
        let Ok((dir, names)) = names else {
            local.unreadable += 1;
            self.counts.add(&local);
            return children;
        };
        for (i, entry) in names.into_iter().enumerate() {
            // A huge folder on a slow disk can take seconds: stop inside it too.
            if i % 256 == 255 && self.stop.load(Ordering::Relaxed) {
                break;
            }
            #[cfg(unix)]
            let (name, st) = (&entry, self.fs.stat_at(&dir, &entry));
            #[cfg(windows)]
            let (name, st) = (&entry.0, entry.1);
            let st = match st {
                Ok(st) => st,
                // Deleted since it was listed: it's simply gone, not unreadable.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    local.unreadable += 1;
                    continue;
                }
            };
            let elsewhere = st.dev != job.root_dev
                && (self.mounts.is_kernel_fs(st.dev) || !self.mounts.same_fs(job.root_dev, st.dev));
            #[cfg(windows)]
            if st.volume_mount {
                local.other_fs += 1;
                continue;
            }
            if st.kind == Kind::Dir {
                if elsewhere {
                    local.other_fs += 1;
                } else {
                    local.dirs += 1;
                    children.push(Job {
                        path: job.path.join(&*native_name::decode(name)),
                        expect: (st.dev, st.ino),
                        root_dev: job.root_dev,
                    });
                }
            } else if !elsewhere {
                self.count_file(&st, &mut local);
            }
        }
        self.counts.add(&local);
        children
    }
}
