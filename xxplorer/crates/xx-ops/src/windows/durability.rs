//! Windows flush evidence. "Acknowledged" is what the OS reported, not a power-loss guarantee.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io;

use serde::{Deserialize, Serialize};
use xx_core::windows_path::validate_new_name;

use super::{Dir, invalid_name};

pub use xx_winapi::directory::{FinishedFile, FlushLimit, FlushStatus, StagedWriter};

impl Dir {
    /// Finish the original staging writer to obtain flush evidence and its final stamp.
    /// Dropping an unfinished writer supplies no proof.
    pub fn create_staged_file<'a>(&'a self, name: &'a OsStr) -> io::Result<StagedWriter<'a>> {
        validate_new_name(name).map_err(invalid_name)?;
        self.0.create_staged_file(name)
    }

    /// Flush a held directory's namespace. This cannot attest to file data in its subtree.
    pub fn flush_namespace(&self) -> io::Result<FlushStatus> {
        self.0.flush_namespace()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Barrier {
    FileData,
    StageDirectory,
    DestinationDirectory,
    JournalDirectory,
    SourceDirectory,
    SourceQuarantine,
    PriorJournal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Limitation {
    Remote,
    FatOrExfat,
    Removable,
    UnknownVolume,
    Unsupported(i32),
    AccessDenied,
    TreePayloadNotVerified,
    WriteHandleNotFlushed,
    NotRecorded,
}

impl From<FlushLimit> for Limitation {
    fn from(limit: FlushLimit) -> Self {
        match limit {
            FlushLimit::Remote => Self::Remote,
            FlushLimit::FatOrExfat => Self::FatOrExfat,
            FlushLimit::Removable => Self::Removable,
            FlushLimit::UnknownVolume => Self::UnknownVolume,
            FlushLimit::Unsupported(code) => Self::Unsupported(code),
            FlushLimit::AccessDenied => Self::AccessDenied,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnconfirmedBarrier {
    pub barrier: Barrier,
    pub reason: Limitation,
}

/// Sticky limitations on a job's durability. A later successful flush does not erase
/// evidence that an earlier barrier was unconfirmed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurabilityReport {
    unconfirmed: BTreeSet<UnconfirmedBarrier>,
}

impl DurabilityReport {
    pub fn cant_confirm(&self) -> bool {
        !self.unconfirmed.is_empty()
    }

    pub fn limitations(&self) -> impl Iterator<Item = UnconfirmedBarrier> + '_ {
        self.unconfirmed.iter().copied()
    }

    pub(super) fn new() -> Self {
        Self {
            unconfirmed: BTreeSet::new(),
        }
    }

    pub(super) fn note(&mut self, barrier: Barrier, status: FlushStatus) {
        if let FlushStatus::Unconfirmed(reason) = status {
            self.limit(barrier, reason.into());
        }
    }

    pub(super) fn limit(&mut self, barrier: Barrier, reason: Limitation) {
        self.unconfirmed
            .insert(UnconfirmedBarrier { barrier, reason });
    }

    pub(super) fn extend(&mut self, report: Option<&Self>) {
        if let Some(report) = report {
            self.unconfirmed.extend(report.limitations());
        } else {
            self.limit(Barrier::PriorJournal, Limitation::NotRecorded);
        }
    }
}
