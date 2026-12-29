//! Confirmed, non-undoable deletion of a single Windows selection.

use super::{Dir, PinnedDir};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};
pub use xx_winapi::directory::delete::{
    DeleteFailure, DeleteProgress, ReadOnlyNeedsConfirmation, ReadOnlyPolicy,
};
use xx_winapi::directory::disk_usage::open_delete_parent;
use xx_winapi::file_identity::Stamp;

/// A read-only observation for the confirmation prompt. Keeps no delete or data access
/// handle open while the user decides.
#[derive(Clone, Debug)]
pub struct PreparedDelete {
    parent: PinnedDir,
    name: OsString,
    expected: Stamp,
}

/// A selection that can only be confirmed through the protected Disk Usage route.
#[derive(Clone, Debug)]
pub struct PreparedDiskUsageDelete(PreparedDelete);

impl Dir {
    pub fn prepare_permanent_delete(&self, name: &OsStr) -> io::Result<PreparedDelete> {
        Ok(PreparedDelete {
            parent: self.pin()?,
            name: name.to_os_string(),
            expected: self.0.inspect_delete_entry(name)?,
        })
    }

    /// Prepare a delete specifically from Disk Usage. It is a stricter route than
    /// the regular file browser and refuses system areas, reparses and placeholders.
    pub fn prepare_disk_usage_path(path: &Path) -> io::Result<PreparedDiskUsageDelete> {
        let path = xx_core::windows_path::resolve_folder_argument(path)?;
        let (parent, name) = path.parent().zip(path.file_name()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Disk Usage cannot delete a volume root",
            )
        })?;
        let dir = Self(open_delete_parent(parent)?);
        Ok(PreparedDiskUsageDelete(PreparedDelete {
            parent: dir.pin()?,
            name: name.to_os_string(),
            expected: dir.0.inspect_disk_usage_delete(name)?,
        }))
    }
}

impl PreparedDelete {
    pub fn name(&self) -> &OsStr {
        &self.name
    }

    pub fn observed(&self) -> Stamp {
        self.expected
    }

    /// Call only after confirmation. A read-only override requires its own explicit choice.
    /// On failure, retain the partial progress and re-prepare before any further attempt.
    pub fn confirm(
        self,
        readonly: ReadOnlyPolicy,
        checkpoint: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        let parent = self.parent.open().map_err(|source| DeleteFailure {
            progress: DeleteProgress::default(),
            entry: PathBuf::from(&self.name),
            source,
        })?;
        parent
            .0
            .delete_confirmed(&self.name, self.expected, readonly, checkpoint)
    }
}

impl PreparedDiskUsageDelete {
    pub fn observed(&self) -> Stamp {
        self.0.expected
    }

    pub(crate) fn prepare_recycle(&self) -> io::Result<super::trash::PreparedTrash> {
        self.0
            .parent
            .open_with(open_delete_parent)?
            .prepare_checked_disk_usage_trash(&self.0.name, self.0.expected)
    }

    pub fn confirm(
        self,
        readonly: ReadOnlyPolicy,
        checkpoint: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        let PreparedDelete {
            parent,
            name,
            expected,
        } = self.0;
        let parent = parent
            .open_with(open_delete_parent)
            .map_err(|source| DeleteFailure {
                progress: DeleteProgress::default(),
                entry: PathBuf::from(&name),
                source,
            })?;
        parent
            .0
            .delete_disk_usage_confirmed(&name, expected, readonly, checkpoint)
    }
}
