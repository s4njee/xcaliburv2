//! Threaded jobs shared by the CLI and daemon. A worker reports cumulative
//! progress, asks one question at a time and returns success or an error.
//! The runtime owns question IDs, terminal events and the final result.
//! Reading the stream is optional unless the worker needs an answer.

mod path;
mod runtime;

pub use path::JobPath;
pub use runtime::{JobContext, JobControl, JobHandle, Receiver, start};
pub use xc_core::error::{Error, ErrorKind, ErrorReport, Result};
pub use xc_core::job::{JobId, Status};
pub use xc_core::progress::{EntryOutcome, Phase, QUEUE_CAPACITY, Summary};
pub use xc_core::questions::{
    FileKind, FileState, OnConflict, QuestionId, Resolution, Scope, Timestamp,
};

use crate::drill::{self, DrillOptions};
use crate::dump::Archive;
use crate::engine::{BackupOptions, CheckOptions, ImportOptions};
use crate::prune::{self, PruneOptions};
use crate::rekey;
use crate::repair::{self, RepairOptions};
use crate::replicate;
use crate::restore::RestoreOptions;
use crate::retention::Policy;
use crate::rewrite::{self, RewriteOptions};
use crate::snapshots::{Filter, GroupBy};
use crate::thaw;
use serde::{Deserialize, Serialize};

pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A repository is a local path or a configured name. Credentials are
/// supplied separately.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Request {
    Init {
        repo: JobPath,
    },
    Backup {
        repo: JobPath,
        sources: Vec<JobPath>,
        #[serde(default)]
        dry_run: bool,
        #[serde(default, skip_serializing_if = "is_default")]
        options: Box<BackupOptions>,
    },
    Snapshots {
        repo: JobPath,
    },
    Restore {
        repo: JobPath,
        snapshot: String,
        target: JobPath,
        /// Which snapshots `latest` can mean.
        #[serde(default, skip_serializing_if = "is_default")]
        filter: Box<Filter>,
        #[serde(default, skip_serializing_if = "is_default")]
        options: Box<RestoreOptions>,
    },
    /// Put what `options` select into a new file: an archive, or the content of
    /// one file.
    Dump {
        repo: JobPath,
        snapshot: String,
        target: JobPath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive: Option<Archive>,
        #[serde(default, skip_serializing_if = "is_default")]
        filter: Box<Filter>,
        #[serde(default, skip_serializing_if = "is_default")]
        options: Box<RestoreOptions>,
    },
    /// Restore some of a snapshot to a temporary folder, to see that it works.
    Drill {
        repo: JobPath,
        snapshot: String,
        #[serde(default, skip_serializing_if = "is_default")]
        filter: Box<Filter>,
        #[serde(default, skip_serializing_if = "is_default")]
        options: Box<DrillOptions>,
    },
    Check {
        repo: JobPath,
        #[serde(default)]
        read_data: bool,
        #[serde(default, skip_serializing_if = "is_default")]
        options: CheckOptions,
    },
    Forget {
        repo: JobPath,
        snapshots: Vec<String>,
    },
    /// Forget what a policy does not keep.
    Retain {
        repo: JobPath,
        /// Only these snapshots. The policy sees no others.
        filter: Box<Filter>,
        group_by: GroupBy,
        policy: Box<Policy>,
        /// Then delete what nothing needs any more.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prune: Option<PruneOptions>,
    },
    Prune {
        repo: JobPath,
        #[serde(default)]
        dry_run: bool,
        #[serde(default, skip_serializing_if = "is_default")]
        options: PruneOptions,
    },
    /// Make the lost indexes of parts again.
    RepairIndex {
        repo: JobPath,
        #[serde(default)]
        dry_run: bool,
    },
    /// Replace snapshots that need lost data by some that do not.
    RepairSnapshots {
        repo: JobPath,
        #[serde(default)]
        dry_run: bool,
        #[serde(default, skip_serializing_if = "is_default")]
        options: RepairOptions,
    },
    /// Take files out of snapshots. All that fit if none is named.
    Rewrite {
        repo: JobPath,
        #[serde(default)]
        snapshots: Vec<String>,
        #[serde(default, skip_serializing_if = "is_default")]
        filter: Box<Filter>,
        #[serde(default)]
        dry_run: bool,
        options: Box<RewriteOptions>,
    },
    /// Encrypt what an earlier key of the repository opens for the current one.
    Rekey {
        repo: JobPath,
        #[serde(default)]
        dry_run: bool,
        /// The key for snapshots that are signed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sign: Option<JobPath>,
    },
    /// Copy a snapshot into another repository as a standalone one.
    Export {
        repo: JobPath,
        snapshot: String,
        destination: JobPath,
    },
    ImportTar {
        repo: JobPath,
        /// `-` is standard input.
        tar: JobPath,
        #[serde(default, skip_serializing_if = "is_default")]
        options: Box<ImportOptions>,
    },
    /// Copy snapshots into another repository. All that fit if none is named.
    Copy {
        repo: JobPath,
        destination: JobPath,
        snapshots: Vec<String>,
    },
    /// Bring a second copy of the repository up to date.
    Replicate {
        repo: JobPath,
        destination: JobPath,
        #[serde(default)]
        dry_run: bool,
        /// Do it again and again, with this many seconds between.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<u64>,
    },
    Unlock {
        repo: JobPath,
    },
}

impl Request {
    /// Check the request before spawning a thread or doing any I/O.
    pub fn validate(&self) -> Result<()> {
        let repo = match self {
            Self::Backup {
                sources, options, ..
            } if options.apps.is_empty() && options.input.is_some() != sources.is_empty()
                || sources.iter().any(JobPath::is_empty) =>
            {
                return Err(Error::invalid_request(
                    "backup needs nonempty source paths, applications or one input",
                ));
            }
            Self::Restore {
                snapshot, target, ..
            }
            | Self::Dump {
                snapshot, target, ..
            } if snapshot.is_empty() || target.is_empty() => {
                return Err(Error::invalid_request(
                    "restore needs a snapshot and target",
                ));
            }
            Self::Drill { snapshot, .. } if snapshot.is_empty() => {
                return Err(Error::invalid_request("a drill needs a snapshot"));
            }
            Self::Export {
                snapshot,
                destination,
                ..
            } if snapshot.is_empty() || destination.is_empty() => {
                return Err(Error::invalid_request(
                    "export needs a snapshot and a destination",
                ));
            }
            Self::ImportTar { tar, .. } if tar.is_empty() => {
                return Err(Error::invalid_request("import-tar needs a tar"));
            }
            Self::Copy { destination, .. } | Self::Replicate { destination, .. }
                if destination.is_empty() =>
            {
                return Err(Error::invalid_request("a copy needs a destination"));
            }
            Self::Retain { policy, .. } if policy.is_empty() => {
                return Err(Error::invalid_request("the policy would keep nothing"));
            }
            Self::Forget { snapshots, .. } if snapshots.is_empty() => {
                return Err(Error::invalid_request("forget needs at least one snapshot"));
            }
            Self::Copy { snapshots, .. }
            | Self::Forget { snapshots, .. }
            | Self::Rewrite { snapshots, .. }
                if snapshots.iter().any(String::is_empty) =>
            {
                return Err(Error::invalid_request("empty snapshot identifier"));
            }
            Self::Init { repo }
            | Self::Backup { repo, .. }
            | Self::Snapshots { repo }
            | Self::Restore { repo, .. }
            | Self::Dump { repo, .. }
            | Self::Check { repo, .. }
            | Self::Drill { repo, .. }
            | Self::Forget { repo, .. }
            | Self::Prune { repo, .. }
            | Self::Retain { repo, .. }
            | Self::RepairIndex { repo, .. }
            | Self::RepairSnapshots { repo, .. }
            | Self::Rewrite { repo, .. }
            | Self::Rekey { repo, .. }
            | Self::Export { repo, .. }
            | Self::ImportTar { repo, .. }
            | Self::Copy { repo, .. }
            | Self::Replicate { repo, .. }
            | Self::Unlock { repo } => repo,
        };
        if repo.is_empty() {
            return Err(Error::invalid_request("a repository is required"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub path: Option<JobPath>,
    pub message: String,
}

/// The same event envelope as xc. Bytes, scan and dedup figures are
/// cumulative. Per-part sizes are the bytes actually stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    Totals {
        entries: Option<u64>,
        bytes: Option<u64>,
    },
    Scan {
        files: u64,
        bytes: u64,
    },
    Phase(Phase),
    EntryStarted {
        id: u64,
        path: JobPath,
        size: Option<u64>,
    },
    Bytes {
        input: u64,
        output: u64,
    },
    EntryFinished {
        id: u64,
        outcome: EntryOutcome,
        entries_done: u64,
    },
    Warning(Warning),
    Question(Question),
    PartSealed {
        part: String,
        bytes: u64,
    },
    PartUploaded {
        part: String,
        bytes: u64,
    },
    Dedup {
        chunks_reused: u64,
        bytes_saved: u64,
    },
    SnapshotCommitted {
        snapshot: String,
    },
    /// What a policy did.
    Forgotten {
        kept: u64,
        forgotten: u64,
    },
    Pruned(prune::Report),
    /// A restore waits for what is in cold storage.
    Thawing(thaw::Report),
    /// A repair cannot bring back this file of a snapshot.
    Lost {
        snapshot: String,
        path: JobPath,
        size: u64,
    },
    /// A repair or a rewrite has written `new` in the place of `old`, without
    /// these files. A dry run gives no new ID.
    Replaced {
        old: String,
        new: Option<String>,
        lost_files: u64,
        lost_bytes: u64,
    },
    Repaired(repair::Report),
    Rewritten(rewrite::Report),
    Rekeyed(rekey::Report),
    Drilled(drill::Report),
    Replicated(replicate::Report),
    /// What a dry run of a backup found.
    Estimated(Estimate),
    Finished(Summary),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Estimate {
    pub files: u64,
    pub bytes: u64,
    /// What was not known from the files cache.
    pub read_files: u64,
    pub read_bytes: u64,
    /// Content that the repository does not have, before compression.
    pub new_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    #[serde(flatten)]
    pub kind: QuestionKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "question", rename_all = "snake_case")]
#[non_exhaustive]
pub enum QuestionKind {
    Conflict {
        path: JobPath,
        existing: FileState,
        incoming: FileState,
        keep_both_name: JobPath,
    },
    Confirmation {
        message: String,
    },
    Password {
        repo: JobPath,
        attempt: u32,
    },
}

/// A zeroizing value with no formatting or serialization traits.
pub struct Secret(xc_core::questions::Secret);

impl Secret {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(xc_core::questions::Secret::new(bytes))
    }

    pub fn expose(&self) -> &[u8] {
        self.0.expose()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Answer {
    Conflict {
        resolution: Resolution,
        #[serde(default)]
        scope: Scope,
    },
    Confirm {
        yes: bool,
    },
    Skip,
    /// In-process only. A job transcript must never contain credentials.
    #[serde(skip)]
    Password {
        password: Secret,
    },
}

impl Answer {
    fn fits(&self, question: &QuestionKind) -> bool {
        match (question, self) {
            (
                QuestionKind::Conflict { .. },
                Self::Conflict {
                    resolution: Resolution::Rename { name },
                    scope,
                },
            ) => {
                *scope == Scope::Item
                    && !matches!(name.as_str(), "" | "." | "..")
                    && !name.contains(['/', '\0'])
            }
            (QuestionKind::Conflict { .. }, Self::Conflict { .. })
            | (QuestionKind::Confirmation { .. }, Self::Confirm { .. })
            | (QuestionKind::Password { .. }, Self::Password { .. } | Self::Skip) => true,
            _ => false,
        }
    }
}

/// Where an operation reports progress and learns that it should stop. A job
/// has its [`JobContext`], and a caller without a job has [`Silent`].
pub trait Reporter {
    fn report(&mut self, event: Event) -> Result<()>;
    fn cancelled(&self) -> Result<()>;
    /// Something is missing from the result, which a warning tells of.
    fn incomplete(&mut self) {}
}

impl Reporter for JobContext {
    fn incomplete(&mut self) {
        self.mark_partial();
    }
    fn report(&mut self, event: Event) -> Result<()> {
        self.emit(event)
    }
    fn cancelled(&self) -> Result<()> {
        self.check_cancelled()
    }
}

/// Reports nothing and never stops.
#[derive(Clone, Copy, Debug, Default)]
pub struct Silent;

impl Reporter for Silent {
    fn report(&mut self, _: Event) -> Result<()> {
        Ok(())
    }
    fn cancelled(&self) -> Result<()> {
        Ok(())
    }
}

/// Authoritative counters and diagnostics, including progress lost by a slow reader.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobResult {
    pub status: Status,
    pub summary: Summary,
    pub failed_entries: u64,
    pub snapshot: Option<String>,
    pub warnings: Vec<Warning>,
    pub error: Option<ErrorReport>,
}

impl JobResult {
    pub fn succeeded(&self) -> bool {
        self.status == Status::Succeeded
    }
}
