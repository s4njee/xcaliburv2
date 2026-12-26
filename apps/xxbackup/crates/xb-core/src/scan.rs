//! The scan of a tree by xs's walker, and the file stamps that change detection compares.
//!
//! Paths stay byte-exact (`PathBuf`, `OsStr`). Symlinks are reported, never followed.

use rustix::fs::Stat;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fmt::Debug;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xs_scan::Symlinks;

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
    /// Take away names from a directory that is about to be visited. They are sorted.
    fn names(&self, directory: &Path, names: &mut Vec<OsString>);
    fn keep(&self, entry: &Entry) -> bool;
}

/// A source of scanned entries.
pub trait Scanner {
    /// Call `sink` for every item under `root`, root included. A directory comes
    /// before what is in it. Other than that the order across directories is
    /// unspecified; within a directory it is by name bytes.
    /// Returning `Break` stops the scan early.
    fn scan(
        &self,
        root: &Path,
        options: &ScanOptions,
        sink: &mut dyn FnMut(Item) -> ControlFlow<()>,
    ) -> io::Result<()>;
}

/// The files on the disk, which xs's walker reads on several threads.
#[derive(Clone, Copy, Debug, Default)]
pub struct DiskScanner;

#[allow(clippy::unnecessary_cast)]
fn entry_of(path: PathBuf, found: &xs_scan::Entry) -> Entry {
    let major = || rustix::fs::major(found.special as _) as u32;
    let minor = || rustix::fs::minor(found.special as _) as u32;
    let time = |time: xs_scan::Time| Time {
        secs: time.secs,
        nanos: time.nanos,
    };
    Entry {
        path,
        kind: match found.kind {
            xs_scan::Kind::File => Kind::File,
            xs_scan::Kind::Directory => Kind::Directory,
            xs_scan::Kind::Symlink => Kind::Symlink,
            xs_scan::Kind::Fifo => Kind::Fifo,
            xs_scan::Kind::CharDevice => Kind::Char {
                major: major(),
                minor: minor(),
            },
            xs_scan::Kind::BlockDevice => Kind::Block {
                major: major(),
                minor: minor(),
            },
            xs_scan::Kind::Socket | xs_scan::Kind::Other => Kind::Socket,
        },
        stamp: Stamp {
            device: found.device,
            inode: found.inode,
            size: found.size,
            mtime: time(found.modified),
            ctime: time(found.changed),
        },
        mode: found.mode,
        uid: found.uid,
        gid: found.gid,
        links: found.links,
        allocated: found.allocated,
    }
}

/// What `path` is, with symlinks followed.
pub(crate) fn followed(path: &Path) -> io::Result<Entry> {
    let options = xs_scan::Options {
        symlinks: Symlinks::Follow,
        ..xs_scan::Options::default()
    };
    let scan = xs_scan::Scan::new(path, options)?;
    // A link that leads nowhere is reported as itself.
    if scan.root().kind == xs_scan::Kind::Symlink {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(entry_of(path.to_path_buf(), scan.root()))
}

/// Asks the filter of a backup for xs.
#[derive(Debug)]
struct Asked {
    filter: Option<Arc<dyn Filter>>,
    skip: Vec<(u64, u64)>,
}

impl xs_scan::Filter for Asked {
    fn names(&self, directory: &Path, names: &mut Vec<OsString>) {
        if let Some(filter) = &self.filter {
            filter.names(directory, names);
        }
    }

    fn keep(&self, directory: &Path, entry: &xs_scan::Entry) -> bool {
        if entry.kind == xs_scan::Kind::Directory
            && self.skip.contains(&(entry.device, entry.inode))
        {
            return false;
        }
        self.filter
            .as_ref()
            .is_none_or(|filter| filter.keep(&entry_of(directory.join(&entry.name), entry)))
    }
}

impl Scanner for DiskScanner {
    fn scan(
        &self,
        root: &Path,
        options: &ScanOptions,
        sink: &mut dyn FnMut(Item) -> ControlFlow<()>,
    ) -> io::Result<()> {
        let asked = Asked {
            filter: options.filter.clone(),
            skip: options.skip.clone(),
        };
        let wanted = xs_scan::Options {
            threads: options.threads,
            one_file_system: options.one_file_system,
            symlinks: Symlinks::Report,
            filter: Some(Arc::new(asked)),
        };
        let scan = xs_scan::Scan::new(root, wanted)?;
        if sink(Item::Entry(entry_of(root.to_path_buf(), scan.root()))).is_break() {
            return Ok(());
        }
        // Whether the sink ended it makes no difference here.
        let _ = scan.run(|batch| {
            for failure in batch.failures {
                sink(Item::Error {
                    path: failure.path,
                    error: failure.error,
                })?;
            }
            for entry in &batch.entries {
                sink(Item::Entry(entry_of(
                    batch.directory.join(&entry.name),
                    entry,
                )))?;
            }
            ControlFlow::Continue(())
        });
        Ok(())
    }
}
