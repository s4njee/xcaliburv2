//! Walks a directory tree on several threads. The caller gets one [`Batch`] for each directory: its
//! entries with their metadata, sorted by name.
//!
//! ```
//! use std::ops::ControlFlow;
//! use xs_scan::{Kind, Options, Scan};
//!
//! let scan = Scan::new("src", Options { one_file_system: true, ..Options::default() })?;
//! let mut bytes = 0;
//! scan.run(|batch| {
//!     bytes += batch.entries.iter().filter(|e| e.kind == Kind::File).map(|e| e.size).sum::<u64>();
//!     for failure in &batch.failures {
//!         eprintln!("{}: {}", failure.path.display(), failure.error);
//!     }
//!     ControlFlow::Continue(())
//! });
//! assert!(bytes > 0);
//! # std::io::Result::Ok(())
//! ```
//!
//! # What a caller can rely on
//!
//! - A directory's entry is in its parent's batch, which comes before its own. Apart from that,
//!   directories come in no fixed order.
//! - Names are the bytes the file system gave, valid UTF-8 or not.
//! - What cannot be read is a [`Failure`] in a batch, and the rest is still walked.
//! - The scan only looks. What it says about a file was true at that moment: a caller that opens the
//!   file afterwards must be ready for something else at that path.
//! - A batch holds its whole directory in memory. About 64 batches wait at most for a slow caller.
//!
//! On macOS a directory's files are listed with `getattrlistbulk`, which needs one call for several
//! hundred of them; elsewhere, and on file systems without it, with `readdir` and `fstatat`.
#[cfg(target_os = "macos")]
pub mod bulk;
mod dir;
mod walk;

use std::ffi::OsString;
use std::fmt::Debug;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use walk::Scan;

/// A time in seconds since 1970 (before it: negative) and nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    pub secs: i64,
    pub nanos: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    File,
    Directory,
    Symlink,
    Fifo,
    Socket,
    CharDevice,
    BlockDevice,
    /// Something this crate has no name for.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Without the directory, which the batch names. For a scan's root, the path as given.
    pub name: OsString,
    pub kind: Kind,
    /// It was reached through a symlink; everything else here describes what that leads to.
    pub followed: bool,
    /// The low 12 permission bits.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub links: u64,
    pub device: u64,
    pub inode: u64,
    /// The device that a device file stands for (`st_rdev`), and 0 for anything else.
    pub special: u64,
    pub size: u64,
    /// Bytes on disk. Fewer than the size means that the file has holes or is compressed.
    pub allocated: u64,
    pub modified: Time,
    pub changed: Time,
}

/// Something that could not be read.
#[derive(Debug)]
pub struct Failure {
    pub path: PathBuf,
    pub error: io::Error,
}

/// One directory.
#[derive(Debug)]
pub struct Batch {
    pub directory: PathBuf,
    /// Sorted by the bytes of the name.
    pub entries: Vec<Entry>,
    /// The directory itself if it could not be opened, and entries that could not be described.
    pub failures: Vec<Failure>,
}

/// What to do with symlinks, the root among them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Symlinks {
    /// Report them as symlinks and never follow one.
    #[default]
    Report,
    /// Report what they lead to in their place, and walk into directories. A link that leads nowhere is
    /// reported as a symlink. One that leads back to a directory it is in is a failure (`ELOOP`).
    /// A directory that several links lead to is walked for each.
    Follow,
}

/// Leaves things out while scanning, so that they cost nothing further. Called from several threads.
/// The root is never left out.
pub trait Filter: Debug + Send + Sync {
    /// Take names away from a directory before its entries are described. They are sorted by their bytes.
    fn names(&self, _directory: &Path, _names: &mut Vec<OsString>) {}

    /// Whether to report this entry, and to walk it if it is a directory.
    fn keep(&self, _directory: &Path, _entry: &Entry) -> bool {
        true
    }

    /// Whether to walk this directory, which is reported either way.
    fn enter(&self, _directory: &Path, _entry: &Entry) -> bool {
        true
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Threads that read directories. 0: as many as there are processors.
    pub threads: usize,
    /// Do not walk into directories on another file system than the root's. They are reported.
    pub one_file_system: bool,
    pub symlinks: Symlinks,
    pub filter: Option<Arc<dyn Filter>>,
}
