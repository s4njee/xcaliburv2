//! Archives in a build without the `archives` feature: their journals are known, and nothing opens
//! them. Such a build does not need libarchive.

use std::convert::Infallible;
use std::ffi::OsStr;
use std::path::Path;
use std::time::SystemTime;

use crate::undo::{LastOperation, StampAliases};

pub(crate) fn is_archive_journal(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("jsonl"))
        && path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"archive-"))
}

/// Never made.
pub(crate) struct ArchiveJob(Infallible);

impl ArchiveJob {
    pub(crate) fn open(path: &Path) -> anyhow::Result<Self> {
        anyhow::bail!(
            "{} was made by a build with archives, which this one has not",
            path.display()
        )
    }

    pub(crate) fn last_operation(&self) -> LastOperation {
        match self.0 {}
    }

    pub(crate) fn undo_candidate(&self) -> Option<SystemTime> {
        match self.0 {}
    }

    pub(crate) fn undo(
        &mut self,
        _: &crate::Trash,
        _: &StampAliases,
        _: &mut crate::redo::Collector,
    ) -> anyhow::Result<usize> {
        match self.0 {}
    }
}
