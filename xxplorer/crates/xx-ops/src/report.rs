//! What a transfer job tells its caller, the same on every system: progress, conflicts, errors and
//! the outcome.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Transfer;
#[cfg(unix)]
use crate::journal::UnlockPermit;
#[cfg(unix)]
use crate::tree::Stamp;
#[cfg(windows)]
use crate::windows::{rename::Proof as Stamp, transfer::UnlockPermit};

#[derive(Clone, Debug)]
pub enum JobProgress {
    Queued,
    /// Another app has the item open, or its cloud provider is busy with it.
    WaitingForApps,
    Planning {
        entries: u64,
        bytes: u64,
    },
    Started {
        items: usize,
        bytes: u64,
        resolved: usize,
    },
    Copying {
        index: usize,
        bytes: u64,
    },
    /// The copy reaches an entry (V22), named from the item's own name down: `Photos/a.jpg`
    /// inside item `Photos`. Once for every entry `Planning` counted, folders included, so
    /// what is left can be counted; `file` says a regular file's data comes next. For showing
    /// only.
    Entering {
        index: usize,
        path: PathBuf,
        file: bool,
    },
    Ready {
        index: usize,
    },
    Published {
        index: usize,
    },
    SourceQuarantined {
        index: usize,
    },
    SourcePurgeStarted {
        index: usize,
    },
    FinishedItem {
        index: usize,
        bytes: u64,
        resolved: usize,
    },
}

#[derive(Debug)]
pub struct JobError {
    pub index: usize,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub conflict: bool,
    pub conflict_details: Option<Conflict>,
    /// Something is locked, and nothing was changed. [`Job::unlock`](crate::Job::unlock) with this, then run the
    /// job again.
    pub unlock: Option<UnlockPermit>,
    pub error: anyhow::Error,
}

impl JobError {
    /// Whether `other` failed for the same reason, so that one answer can do for both.
    pub fn is_like(&self, other: &Self) -> bool {
        #[cfg(windows)]
        {
            use crate::windows::failures::{AccessCheck, Classification, FailureKind};
            let kind =
                |error: &Self| Classification::of(error.error.as_ref(), AccessCheck::Other).kind;
            let kind = (kind(self), kind(other));
            if kind != (FailureKind::Unclassified, FailureKind::Unclassified) {
                return kind.0 == kind.1;
            }
        }
        let kind = |error: &Self| {
            (error.error.chain())
                .find_map(|cause| cause.downcast_ref::<std::io::Error>())
                .map(std::io::Error::kind)
        };
        kind(self) == kind(other)
    }
}

/// Identifies the exact entry displayed when an overwrite was offered.
#[derive(Clone, Copy, Debug)]
pub struct OverwritePermit {
    pub(crate) index: usize,
    pub(crate) expected: Stamp,
}

#[derive(Clone, Copy, Debug)]
pub struct Conflict {
    pub source: EntryDetails,
    pub destination: EntryDetails,
    pub overwrite: Option<OverwritePermit>,
}

#[derive(Clone, Copy, Debug)]
pub struct EntryDetails {
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
}

#[derive(Debug, Default)]
pub struct JobOutcome {
    pub completed: usize,
    pub skipped: usize,
    pub errors: Vec<JobError>,
    /// The destination keeps no permission bits (a GVfs SMB share): the data copied, the
    /// modes didn't.
    pub permissions_dropped: bool,
    /// macOS: other things the destination can't store, named for a message such as
    /// "creation dates not kept".
    pub metadata_dropped: Vec<&'static str>,
    /// The destination can't confirm the data reached its disk (a GVfs share, where `fsync`
    /// does nothing).
    pub cached_writes: bool,
}

/// A folder conflict resolved by merging: the incoming folder's contents become a new job into
/// the existing folder, so every merged item gets the same staging, conflict and undo handling.
#[derive(Clone, Debug)]
pub struct MergeRequest {
    pub operation: Transfer,
    /// The incoming folder's direct children.
    pub sources: Vec<PathBuf>,
    /// The existing folder they go into.
    pub destination: PathBuf,
    /// For a move: the incoming folder, removed once empty after the child job finishes.
    pub emptied_source: Option<PathBuf>,
}

/// Planning found less free space than the copy needs (§6.5 planning phase).
#[derive(Debug)]
pub struct NoSpace {
    pub destination: PathBuf,
    pub needed: u64,
    pub available: u64,
}

impl std::fmt::Display for NoSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Not enough free space in {}: needs {}, {} available",
            self.destination.display(),
            human(self.needed),
            human(self.available)
        )
    }
}

impl std::error::Error for NoSpace {}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[derive(Clone, Debug)]
pub struct PendingJob {
    pub journal: PathBuf,
    pub operation: Transfer,
    pub destination: PathBuf,
    pub completed: usize,
    pub items: usize,
}

/// What kind of operation Undo would take back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationKind {
    Copy,
    Move,
    Link,
    Rename,
    /// A new folder, file, link or alias.
    Create,
    Trash,
    Convert,
    /// Details changed inside files, such as a song's tags.
    Edit,
    /// Who may use something.
    Permissions,
    Compress,
    Extract,
}

/// The operation Undo would take back now, for naming it ("Undo Move of “Notes”").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastOperation {
    pub kind: OperationKind,
    pub count: usize,
    /// One of its items, by the name it had before.
    pub name: OsString,
}

/// The disk `.0` is on has no Trash: a read-only disk, most network shares, or on Linux a disk
/// where the user can't make one. The only way to
/// remove something there is to delete it. Nothing was changed.
#[derive(Clone, Debug)]
pub struct NoTrash(pub PathBuf);

impl std::fmt::Display for NoTrash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.0.file_name().unwrap_or(self.0.as_os_str());
        write!(f, "There is no Trash for “{}”", name.to_string_lossy())
    }
}

impl std::error::Error for NoTrash {}

/// macOS hides the Trash from apps without Full Disk Access.
#[derive(Clone, Debug)]
pub struct TrashHidden;

impl std::fmt::Display for TrashHidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("macOS shows the Trash only to apps with Full Disk Access")
    }
}

impl std::error::Error for TrashHidden {}

/// Something is locked and the user hasn't agreed to unlock it. Nothing was changed.
#[derive(Clone, Debug)]
pub struct Locked {
    pub path: PathBuf,
    /// How many locked items there are, when they are inside a folder.
    pub inside: usize,
}

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = name(&self.path);
        match self.inside {
            0 => write!(f, "“{name}” is locked"),
            1 => write!(f, "“{name}” contains a locked item"),
            count => write!(f, "“{name}” contains {count} locked items"),
        }
    }
}

impl std::error::Error for Locked {}

#[cfg(unix)]
impl Locked {
    pub(crate) fn item(path: PathBuf) -> Self {
        Self { path, inside: 0 }
    }
}

pub(crate) fn name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}
