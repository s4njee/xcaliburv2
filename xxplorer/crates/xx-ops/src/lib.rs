//! Headless file operations for xxplorer.

mod acl;
mod admin;
#[cfg(feature = "archives")]
pub mod archive;
#[cfg(not(feature = "archives"))]
#[path = "no_archives.rs"]
mod archive;
mod attributes;
mod control;
mod coordinate;
pub mod downloads;
pub mod draft;
pub mod import;
mod journal;
mod lock;
mod locked;
mod mutations;
#[cfg(target_os = "macos")]
mod native;
mod publish;
mod quirks;
mod redo;
mod remove;
#[cfg(test)]
mod share_tests;
mod trash;
mod trash_limits;
mod tree;
mod undo;

#[cfg(test)]
fn test_tempdir() -> tempfile::TempDir {
    // Trash opens each component without following links. macOS normally puts TMPDIR under /var.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

pub use acl::{Acl, AclChange, AclEntry, AclLevel, AclLists, AclWho, acl_lists};
pub use admin::{
    AdminItem, AdminName, AdminReport, AdminRequest, admin_available, admin_helper_main,
    run_as_admin,
};
pub use attributes::{
    AttributeFailure, AttributeJob, AttributeOutcome, PendingAttributeJob, pending_attribute_jobs,
};
pub use control::JobControl;
pub use journal::{
    Conflict, EntryDetails, Job, JobError, JobOutcome, JobProgress, MergeRequest, NoSpace,
    OverwritePermit, PendingJob, UnlockPermit, pending_jobs,
};
pub use locked::{Locked, locked_items};
#[cfg(target_os = "macos")]
pub use mutations::repair_alias;
pub use mutations::{
    AttributeEdit as AttributeChange, AttributeReport, EntryAttributes, ErasePlan, make_file,
    make_folder,
};
#[cfg(target_os = "macos")]
pub use native::rules::{
    AccessLevel, AccessRule, RuleChange, RuleReport, access_rules, change_rules, set_locked,
};
pub use publish::{finish_publications, publish_complete, publish_noreplace};
pub use remove::{RemoveProgress, Removed, erase_items, trash_items};
pub use trash::{NoTrash, Trash, TrashEntry, TrashHidden, without_trash};
pub use trash_limits::{Expired, TrashLimits, WhenFull, expire_trash};
pub use tree::without_companions;
pub use undo::{
    AclReport, ConversionUndo, EditBatch, LastOperation, OperationKind, TrashSnapshot, UndoHistory,
};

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
