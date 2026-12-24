//! Parallel tree scan and the file stamps that change detection compares.
//!
//! Paths stay byte-exact (`PathBuf`, `OsStr`). Symlinks are reported, never followed.

use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, openat, statat};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fmt::Debug;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::{io, thread};

/// A timestamp with nanosecond precision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Time {
    pub secs: i64,
    pub nanos: u32,
}

/// What the files cache compares. Two equal stamps mean the file is treated
/// as unchanged, so every field that can reveal a content change is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub mtime: Time,
    pub ctime: Time,
}

#[allow(clippy::unnecessary_cast)]
impl Stamp {
    pub(crate) fn from_stat(st: &Stat) -> Self {
        let time = |secs: i64, nanos: i64| Time {
            secs,
            nanos: nanos.clamp(0, 999_999_999) as u32,
        };
        Self {
            device: st.st_dev as u64,
            inode: st.st_ino as u64,
            size: st.st_size.max(0) as u64,
            mtime: time(st.st_mtime as i64, st.st_mtime_nsec as i64),
            ctime: time(st.st_ctime as i64, st.st_ctime_nsec as i64),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    File,
    Directory,
    Symlink,
    Fifo,
    Char { major: u32, minor: u32 },
    Block { major: u32, minor: u32 },
    Socket,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    /// Not in the serialized form, because JSON cannot hold every name.
    #[serde(skip)]
    pub path: PathBuf,
    pub kind: Kind,
    pub stamp: Stamp,
    /// Low 12 permission bits.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// How many names the file has.
    pub links: u64,
    /// Bytes allocated on disk. Fewer than the size means there are holes.
    pub allocated: u64,
}

/// Something found while scanning. An unreadable entry is reported and the
/// scan continues, so one bad directory never hides the rest of the tree.
#[derive(Debug)]
pub enum Item {
    Entry(Entry),
    Error { path: PathBuf, error: io::Error },
}

#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    /// Worker threads. Zero means the available parallelism.
    pub threads: usize,
    /// Do not descend into directories on another device than the root.
    pub one_file_system: bool,
    /// Which entries to leave out. The root itself is never left out.
    pub filter: Option<Arc<dyn Filter>>,
    /// Directories to leave out by (device, inode), such as the repository.
    pub skip: Vec<(u64, u64)>,
}

/// Leaves entries out while scanning, so an excluded directory is not read.
pub trait Filter: Debug + Send + Sync {
    /// Take away names from a directory that is about to be visited.
    fn names(&self, directory: &Path, names: &mut Vec<Vec<u8>>);
    fn keep(&self, entry: &Entry) -> bool;
}

/// A source of scanned entries. `xs-scan` will implement this (xs LIB-1).
pub trait Scanner {
    /// Call `sink` for every item under `root`, root included. Order across
    /// directories is unspecified; within a directory it is by name bytes.
    /// Returning `Break` stops the scan early.
    fn scan(
        &self,
        root: &Path,
        options: &ScanOptions,
        sink: &mut dyn FnMut(Item) -> ControlFlow<()>,
    ) -> io::Result<()>;
}

// interim until xs LIB-1
/// Thread-pool walker over `openat`, `getdents` and `fstatat`. It has the
/// shape of the xs walker but not its batching or statx use.
#[derive(Clone, Copy, Debug, Default)]
pub struct InterimScanner;

const BATCH_QUEUE: usize = 64;

struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

struct QueueState {
    dirs: VecDeque<PathBuf>,
    /// Directories queued or being read. Zero means the walk is complete.
    pending: usize,
}

impl Queue {
    fn push(&self, dir: PathBuf) {
        let mut s = self.state.lock().unwrap();
        s.pending += 1;
        s.dirs.push_back(dir);
        self.ready.notify_one();
    }

    fn pop(&self, stop: &AtomicBool) -> Option<PathBuf> {
        let mut s = self.state.lock().unwrap();
        loop {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(dir) = s.dirs.pop_front() {
                return Some(dir);
            }
            if s.pending == 0 {
                return None;
            }
            s = self.ready.wait(s).unwrap();
        }
    }

    fn finish(&self) {
        let mut s = self.state.lock().unwrap();
        s.pending -= 1;
        if s.pending == 0 {
            self.ready.notify_all();
        }
    }

    fn wake_all(&self) {
        let _guard = self.state.lock().unwrap();
        self.ready.notify_all();
    }
}

#[allow(clippy::unnecessary_cast)]
fn entry_of(path: PathBuf, st: &Stat) -> Entry {
    Entry {
        path,
        kind: kind_of(st),
        stamp: Stamp::from_stat(st),
        mode: st.st_mode as u32 & 0o7777,
        uid: st.st_uid as u32,
        gid: st.st_gid as u32,
        links: st.st_nlink as u64,
        allocated: (st.st_blocks.max(0) as u64).saturating_mul(512),
    }
}

/// What `path` is, with symlinks followed.
pub(crate) fn followed(path: &Path) -> io::Result<Entry> {
    let st = statat(CWD, path, AtFlags::empty()).map_err(errno)?;
    Ok(entry_of(path.to_path_buf(), &st))
}

#[allow(clippy::unnecessary_cast)]
fn kind_of(st: &Stat) -> Kind {
    let major = || rustix::fs::major(st.st_rdev as _) as u32;
    let minor = || rustix::fs::minor(st.st_rdev as _) as u32;
    match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => Kind::File,
        FileType::Directory => Kind::Directory,
        FileType::Symlink => Kind::Symlink,
        FileType::Fifo => Kind::Fifo,
        FileType::CharacterDevice => Kind::Char {
            major: major(),
            minor: minor(),
        },
        FileType::BlockDevice => Kind::Block {
            major: major(),
            minor: minor(),
        },
        _ => Kind::Socket,
    }
}

fn errno(e: rustix::io::Errno) -> io::Error {
    io::Error::from_raw_os_error(e.raw_os_error())
}

/// Read one directory. Returns its items and the subdirectories to visit.
fn read_dir(dir: &Path, root_device: u64, options: &ScanOptions) -> (Vec<Item>, Vec<PathBuf>) {
    let mut items = Vec::new();
    let mut subdirs = Vec::new();
    let fail = |items: &mut Vec<Item>, e| {
        items.push(Item::Error {
            path: dir.to_path_buf(),
            error: errno(e),
        });
    };
    let fd = match openat(
        CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(e) => {
            fail(&mut items, e);
            return (items, subdirs);
        }
    };
    let reader = match Dir::read_from(&fd) {
        Ok(r) => r,
        Err(e) => {
            fail(&mut items, e);
            return (items, subdirs);
        }
    };
    let mut names = Vec::new();
    for entry in reader {
        match entry {
            Ok(entry) => {
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    names.push(name.to_vec());
                }
            }
            Err(e) => fail(&mut items, e),
        }
    }
    if let Some(filter) = &options.filter {
        filter.names(dir, &mut names);
    }
    names.sort_unstable();
    for name in names {
        let name = OsStr::from_bytes(&name);
        let path = dir.join(name);
        match statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => {
                let entry = entry_of(path, &st);
                let id = (entry.stamp.device, entry.stamp.inode);
                if options.filter.as_ref().is_some_and(|f| !f.keep(&entry))
                    || (entry.kind == Kind::Directory && options.skip.contains(&id))
                {
                    continue;
                }
                if entry.kind == Kind::Directory
                    && (!options.one_file_system || entry.stamp.device == root_device)
                {
                    subdirs.push(entry.path.clone());
                }
                items.push(Item::Entry(entry));
            }
            Err(e) => items.push(Item::Error {
                path,
                error: errno(e),
            }),
        }
    }
    (items, subdirs)
}

impl Scanner for InterimScanner {
    fn scan(
        &self,
        root: &Path,
        options: &ScanOptions,
        sink: &mut dyn FnMut(Item) -> ControlFlow<()>,
    ) -> io::Result<()> {
        let st = statat(CWD, root, AtFlags::SYMLINK_NOFOLLOW).map_err(errno)?;
        let root_entry = entry_of(root.to_path_buf(), &st);
        let (kind, stamp) = (root_entry.kind, root_entry.stamp);
        if sink(Item::Entry(root_entry)).is_break() || kind != Kind::Directory {
            return Ok(());
        }
        let threads = match options.threads {
            0 => thread::available_parallelism().map_or(4, |n| n.get()),
            n => n,
        };
        let queue = Queue {
            state: Mutex::new(QueueState {
                dirs: VecDeque::new(),
                pending: 0,
            }),
            ready: Condvar::new(),
        };
        queue.push(root.to_path_buf());
        let stop = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel::<Vec<Item>>(BATCH_QUEUE);
        thread::scope(|scope| {
            for _ in 0..threads {
                let tx = tx.clone();
                let (queue, stop) = (&queue, &stop);
                scope.spawn(move || {
                    while let Some(dir) = queue.pop(stop) {
                        let (items, subdirs) = read_dir(&dir, stamp.device, options);
                        for sub in subdirs {
                            queue.push(sub);
                        }
                        if !items.is_empty() && tx.send(items).is_err() {
                            stop.store(true, Ordering::Relaxed);
                            queue.wake_all();
                        }
                        queue.finish();
                    }
                });
            }
            drop(tx);
            while let Ok(batch) = rx.recv() {
                if batch.into_iter().any(|item| sink(item).is_break()) {
                    stop.store(true, Ordering::Relaxed);
                    queue.wake_all();
                    // Dropping the receiver unblocks workers waiting on a full channel.
                    drop(rx);
                    return;
                }
            }
        });
        Ok(())
    }
}
