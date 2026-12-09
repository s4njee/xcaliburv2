//! Headless file operations for xxplorer.

pub mod archive;
mod attributes;
mod control;
mod journal;
mod lock;
mod mutations;
mod publish;
mod quirks;
#[cfg(test)]
mod share_tests;
mod trash;
mod tree;
mod undo;

pub use attributes::{
    AttributeFailure, AttributeJob, AttributeOutcome, PendingAttributeJob, pending_attribute_jobs,
};
pub use control::JobControl;
pub use journal::{
    Conflict, EntryDetails, Job, JobError, JobOutcome, JobProgress, MergeRequest, NoSpace,
    OverwritePermit, PendingJob, pending_jobs,
};
pub use mutations::{
    AttributeEdit as AttributeChange, AttributeReport, EntryAttributes, ErasePlan, make_file,
    make_folder,
};
pub use publish::publish_noreplace;
pub use trash::{Trash, TrashEntry};
pub use undo::{ConversionUndo, TrashSnapshot, UndoHistory};

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Transfer {
    Copy,
    Move,
    Link,
}

impl Transfer {
    pub fn completed(self) -> &'static str {
        match self {
            Self::Copy => "Copied",
            Self::Move => "Moved",
            Self::Link => "Linked",
        }
    }
}
