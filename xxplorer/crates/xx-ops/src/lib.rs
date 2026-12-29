//! Headless file operations for xxplorer.

#[cfg(unix)]
mod acl;
#[cfg(unix)]
mod admin;
#[cfg(feature = "archives")]
pub mod archive;
#[cfg(unix)]
#[cfg(not(feature = "archives"))]
#[path = "no_archives.rs"]
mod archive;
#[cfg(unix)]
mod attributes;
mod control;
#[cfg(unix)]
mod coordinate;
#[cfg(all(test, target_os = "macos"))]
#[path = "../tests/disk_image/mod.rs"]
mod disk_image;
pub mod downloads;
pub mod draft;
pub mod import;
#[cfg(unix)]
mod journal;
#[cfg(unix)]
mod lock;
#[cfg(unix)]
mod locked;
#[cfg(unix)]
mod mutations;
#[cfg(target_os = "macos")]
mod native;
mod patch;
#[cfg(unix)]
mod publish;
#[cfg(unix)]
mod quirks;
#[cfg(unix)]
mod redo;
mod remove;
mod report;
mod settle;
#[cfg(unix)]
#[cfg(test)]
mod share_tests;
#[cfg(unix)]
mod trash;
mod trash_limits;
#[cfg(unix)]
mod tree;
#[cfg(unix)]
mod undo;

#[cfg(all(test, unix))]
fn test_tempdir() -> tempfile::TempDir {
    // Trash opens each component without following links. macOS normally puts TMPDIR under /var.
    tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap()
}

#[cfg(all(test, windows))]
fn test_tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub use acl::{Acl, AclChange, AclEntry, AclLevel, AclLists, AclWho, acl_lists};
#[cfg(unix)]
pub use admin::{
    AdminItem, AdminName, AdminReport, AdminRequest, admin_available, admin_helper_main,
    run_as_admin,
};
#[cfg(unix)]
pub use attributes::{
    AttributeFailure, AttributeJob, AttributeOutcome, PendingAttributeJob, pending_attribute_jobs,
};
pub use control::JobControl;
#[cfg(unix)]
pub use journal::{Job, UnlockPermit, pending_jobs};
#[cfg(unix)]
pub use locked::locked_items;
#[cfg(target_os = "macos")]
pub use mutations::repair_alias;
#[cfg(unix)]
pub use mutations::{
    AttributeEdit as AttributeChange, AttributeReport, EntryAttributes, ErasePlan, make_file,
    make_folder,
};
#[cfg(target_os = "macos")]
pub use native::rules::{
    AccessLevel, AccessRule, RuleChange, RuleReport, access_rules, change_rules, set_locked,
};
#[cfg(unix)]
pub use publish::{finish_publications, publish_complete, publish_noreplace};
pub use remove::{RemoveProgress, Removed, erase_items, trash_items};
#[cfg(windows)]
pub use remove::{erase_disk_usage, trash_disk_usage};
pub use report::{
    Conflict, EntryDetails, JobError, JobOutcome, JobProgress, LastOperation, Locked, MergeRequest,
    NoSpace, NoTrash, OperationKind, OverwritePermit, PendingJob, TrashHidden,
};
pub use settle::when_free;
#[cfg(unix)]
pub use trash::{Trash, TrashEntry, without_trash};
pub use trash_limits::{Expired, TrashLimits, WhenFull, expire_trash};
#[cfg(unix)]
pub use tree::without_companions;
#[cfg(unix)]
pub use undo::{AclReport, ConversionUndo, EditBatch, ItemId, TrashSnapshot, UndoHistory};

#[cfg(windows)]
pub use windows::{
    conversion::{ConversionUndo, ItemId, TrashSnapshot},
    edit::EditBatch,
    permissions::{
        AdminItem, AdminName, AdminReport, AdminRequest, AttributeChange, AttributeFailure,
        AttributeJob, AttributeOutcome, AttributeReport, EntryAttributes, PendingAttributeJob,
        admin_available, pending_attribute_jobs, run_as_admin,
    },
    shell::{ErasePlan, TrashEntry, locked_items, without_companions, without_trash},
    transfer::{Job, UnlockPermit, pending_jobs},
    trash::Trash,
    undo::UndoHistory,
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
