//! WIN-T01. Send a checked local item to the Windows Recycle Bin and undo
//! without allowing Shell conflict handling to overwrite an original path.

pub mod bin;
pub mod delete_route;

use super::{Dir, PinnedDir, invalid_name};
use std::{
    ffi::{OsStr, OsString},
    fmt, io,
    path::{Path, PathBuf},
};
use xx_core::windows_path::validate_new_name;
use xx_winapi::directory::{
    disk_usage::open_delete_parent,
    rename::RenameStamp,
    trash::{Recycled, preserved},
};
use xx_winapi::file_identity::Stamp;

/// Target-specific Recycle Bin backend. This interface cannot permanently erase files.
#[derive(Clone, Default)]
pub struct Trash;

/// Observation from the selected row, made before committing the operation.
#[derive(Clone, Debug)]
pub struct PreparedTrash {
    pub(super) parent: PinnedDir,
    pub(super) display_folder: PathBuf,
    pub(super) name: OsString,
    pub(super) stamp: RenameStamp,
    pub(super) disk_usage: bool,
}

/// What Undo needs. `undo` keeps it on disk.
#[derive(Clone, Debug)]
pub struct Receipt {
    pub(super) original: PreparedTrash,
    pub(super) recycled: Recycled,
    pub(super) restored_stage: Option<PinnedDir>,
    pub(super) restored: bool,
}

impl Receipt {
    pub fn has_pending_restore(&self) -> bool {
        self.restored_stage.is_some() && !self.restored
    }

    pub fn name(&self) -> &OsStr {
        &self.original.name
    }
}

/// The item is where it was, or may be in the bin already.
#[derive(Debug)]
pub struct TrashFailure {
    pub source: io::Error,
    pub check_recycle_bin: bool,
}

impl fmt::Display for TrashFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Could not move the selection to the Recycle Bin. {}",
            self.source
        )?;
        if self.check_recycle_bin {
            f.write_str(" Check the Windows Recycle Bin before trying again.")?;
        }
        Ok(())
    }
}

impl std::error::Error for TrashFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Final publication succeeded, even if NTFS metadata repair or empty stage cleanup failed.
#[derive(Debug, Default)]
pub struct RestoreOutcome {
    pub metadata_error: Option<io::Error>,
    pub cleanup_error: Option<io::Error>,
}

impl Dir {
    pub fn prepare_trash(&self, name: &OsStr) -> io::Result<PreparedTrash> {
        // If a name cannot be safely restored, do not recycle it under this backend.
        validate_new_name(name).map_err(invalid_name)?;
        self.0.check_recycle_support(name)?;
        self.0.recycle_stage_fits(name)?;
        let stamp = self.0.inspect_batch_rename(name)?;
        if stamp.reparse_tag.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This Windows reparse point cannot be recycled safely",
            ));
        }
        let display_folder = self.0.recycle_display_folder()?;
        if xx_winapi::cloud::provider(&display_folder).is_some() {
            refuse_online_only(&display_folder.join(name))?;
        }
        Ok(PreparedTrash {
            parent: self.pin()?,
            display_folder,
            name: name.to_owned(),
            stamp,
            disk_usage: false,
        })
    }
    /// Recycle the exact Disk Usage selection previously verified against the scan.
    pub fn prepare_disk_usage_trash(path: &Path, expected: Stamp) -> io::Result<PreparedTrash> {
        let path = xx_core::windows_path::resolve_folder_argument(path)?;
        let (parent, name) = path.parent().zip(path.file_name()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot recycle a volume root",
            )
        })?;
        Self(open_delete_parent(parent)?).prepare_checked_disk_usage_trash(name, expected)
    }

    pub(super) fn prepare_checked_disk_usage_trash(
        &self,
        name: &OsStr,
        expected: Stamp,
    ) -> io::Result<PreparedTrash> {
        let changed = || io::Error::other("The item changed since the scan. Rescan first.");
        if self.0.inspect_disk_usage_delete(name)? != expected {
            return Err(changed());
        }
        let mut prepared = self.prepare_trash(name)?;
        if prepared.stamp.stamp != expected {
            return Err(changed());
        }
        prepared.disk_usage = true;
        Ok(prepared)
    }
}

/// The Recycle Bin would hold only the names: once an item has left its provider's folder, its
/// contents can no longer be downloaded, not even after it is put back.
fn refuse_online_only(path: &Path) -> io::Result<()> {
    let mut left = vec![path.to_owned()];
    while let Some(path) = left.pop() {
        let kind = std::fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                left.push(entry?.path());
            }
        } else if kind.is_file() && xx_core::cloud::online_only(&path) {
            return Err(io::Error::other(format!(
                "{} is online only. Download it first.",
                path.file_name().unwrap_or_default().display()
            )));
        }
    }
    Ok(())
}

impl Trash {
    /// Recycle a prepared selection in order, stopping at the first failure.
    /// Return every completed receipt for undo. There is no permanent-delete fallback.
    pub fn put_batch(&self, originals: Vec<PreparedTrash>) -> (Vec<Receipt>, Option<TrashFailure>) {
        let mut completed = Vec::with_capacity(originals.len());
        for original in originals {
            match self.recycle(original) {
                Ok(entry) => completed.push(entry),
                Err(error) => return (completed, Some(error)),
            }
        }
        (completed, None)
    }

    pub fn recycle(&self, original: PreparedTrash) -> Result<Receipt, TrashFailure> {
        let unchanged = |source| TrashFailure {
            source,
            check_recycle_bin: false,
        };
        let parent = if original.disk_usage {
            let parent = original
                .parent
                .open_with(open_delete_parent)
                .map_err(unchanged)?;
            let seen = parent
                .0
                .inspect_disk_usage_delete(&original.name)
                .map_err(unchanged)?;
            if seen != original.stamp.stamp {
                return Err(unchanged(io::Error::other(
                    "The item changed since the scan. Rescan first.",
                )));
            }
            parent
        } else {
            original.parent.open().map_err(unchanged)?
        };
        if parent
            .0
            .inspect_batch_rename(&original.name)
            .map_err(unchanged)?
            != original.stamp
        {
            return Err(unchanged(io::Error::other(
                xx_winapi::file_identity::RecheckError::Changed,
            )));
        }
        // From where it is, so that Explorer can put it back there too. It is looked at again right
        // before Windows gets it, and what arrives in the bin is compared with it.
        match parent.0.recycle_checked(&original.name, original.stamp) {
            Ok(recycled) => Ok(Receipt {
                original,
                recycled,
                restored_stage: None,
                restored: false,
            }),
            Err(source) => match parent.0.inspect_batch_rename(&original.name) {
                Ok(current) if preserved(original.stamp, current, false).is_ok() => {
                    Err(unchanged(source))
                }
                // Never guess another Recycle Bin item by its name.
                _ => Err(TrashFailure {
                    source,
                    check_recycle_bin: true,
                }),
            },
        }
    }

    /// Retry with the same record after resolving a destination collision. The
    /// Recycle Bin's own dialog and overwrite rules are never used.
    pub fn undo_recycle(&self, entry: &mut Receipt) -> io::Result<RestoreOutcome> {
        self.restore_inner(entry, || Ok(()))
    }

    fn restore_inner(
        &self,
        entry: &mut Receipt,
        before_publish: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<RestoreOutcome> {
        if entry.restored {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "This recycle action was already undone",
            ));
        }
        let original = &entry.original;
        let parent = original.parent.open()?;
        if parent
            .0
            .rename_name_occupied(&original.name, parent.name_case()?)?
        {
            // The original can already be back if Undo stopped before recording publication.
            if let Ok(there) = parent.0.inspect_batch_rename(&original.name)
                && preserved(original.stamp, there, true).is_ok()
                && entry
                    .recycled
                    .check()
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                && let Ok(stage) = published_restore_stage(entry)
            {
                let metadata_error = settle(&parent, original).err();
                let cleanup_error =
                    stage.and_then(|(pin, stage)| clean_pinned_stage(&parent, pin, stage).err());
                entry.restored_stage = None;
                entry.restored = true;
                return Ok(RestoreOutcome {
                    metadata_error,
                    cleanup_error,
                });
            }
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The original location is occupied",
            ));
        }
        if entry.restored_stage.is_none() {
            let (stage_name, stage) = parent.0.create_restore_stage()?;
            let stage = Dir(stage);
            let pin = stage.pin()?;
            let result = stage.0.pull_recycled(&entry.recycled, &original.name);
            match stage.0.inspect_batch_rename(&original.name) {
                Ok(current) => {
                    // Keep the stage in the receipt even on a late Shell failure.
                    // If it moved the item, only the checked original may publish.
                    entry.restored_stage = Some(pin);
                    preserved(original.stamp, current, false)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    let _ = clean_stage(&parent, stage, &stage_name);
                    return result.and(Err(error));
                }
                Err(error) => {
                    entry.restored_stage = Some(pin);
                    return result.and(Err(error));
                }
            }
        }
        let stage_pin = entry
            .restored_stage
            .as_ref()
            .expect("stage saved before publication");
        let stage = stage_pin.open()?;
        let current = stage.0.inspect_batch_rename(&original.name)?;
        preserved(original.stamp, current, false)?;
        before_publish()?;
        let metadata_error = publish(&parent, &stage, original, current)?;
        entry.restored = true;
        let cleanup_error = clean_pinned_stage(&parent, stage_pin, stage).err();
        entry.restored_stage = None;
        Ok(RestoreOutcome {
            metadata_error,
            cleanup_error,
        })
    }
}

fn published_restore_stage(entry: &Receipt) -> io::Result<Option<(&PinnedDir, Dir)>> {
    let Some(pin) = &entry.restored_stage else {
        return Ok(None);
    };
    let stage = match pin.open() {
        Ok(stage) => stage,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match stage.0.inspect_batch_rename(&entry.original.name) {
        Ok(_) => Err(io::Error::other(
            "The original is still in its restore stage",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some((pin, stage))),
        Err(error) => Err(error),
    }
}

fn publish(
    parent: &Dir,
    stage: &Dir,
    original: &PreparedTrash,
    current: RenameStamp,
) -> io::Result<Option<io::Error>> {
    parent
        .0
        .rename_item_from(&stage.0, &original.name, current, &original.name, true)?;
    Ok(settle(parent, original).err())
}

fn settle(parent: &Dir, original: &PreparedTrash) -> io::Result<()> {
    let seen = parent.0.inspect_batch_rename(&original.name)?;
    preserved(original.stamp, seen, true)?;
    if seen.stamp.created != original.stamp.stamp.created {
        let repaired =
            parent
                .0
                .restore_rename_creation(&original.name, seen, original.stamp.stamp.created)?;
        preserved(original.stamp, repaired, false)?;
    }
    parent.flush_namespace().map(drop)
}

/// Only unlink the same owned, empty stage. Removal never touches its descendants.
fn clean_pinned_stage(parent: &Dir, pin: &PinnedDir, stage: Dir) -> io::Result<()> {
    let name = pin
        .path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("Missing Windows restore stage name"))?;
    clean_stage(parent, stage, name)
}

fn clean_stage(parent: &Dir, stage: Dir, name: &str) -> io::Result<()> {
    let stamp = stage.stamp()?;
    drop(stage);
    parent.0.remove_empty_stage(name, stamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn late_restore_collision_leaves_the_original_in_the_private_stage_for_retry() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let dir = Dir::open_absolute(path)?;
        let name = "original.txt";
        fs::write(path.join(name), b"original payload")?;
        let mut entry = Trash
            .recycle(dir.prepare_trash(OsStr::new(name))?)
            .map_err(io::Error::other)?;
        let error = Trash
            .restore_inner(&mut entry, || fs::write(path.join(name), b"late arrival"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(path.join(name))?, b"late arrival");
        assert!(entry.restored_stage.is_some());
        let mut saved = entry.clone();
        fs::rename(path.join(name), path.join("preserved.txt"))?;
        let outcome = Trash.undo_recycle(&mut entry)?;
        assert!(
            outcome.metadata_error.is_none() && outcome.cleanup_error.is_none(),
            "{outcome:?}"
        );
        assert_eq!(fs::read(path.join(name))?, b"original payload");
        assert_eq!(fs::read(path.join("preserved.txt"))?, b"late arrival");
        assert_eq!(fs::read_dir(path)?.count(), 2);
        // Retry from the record saved at the collision, as if power was lost after publication.
        let recovered = Trash.undo_recycle(&mut saved)?;
        assert!(recovered.metadata_error.is_none() && recovered.cleanup_error.is_none());
        assert!(saved.restored_stage.is_none());
        assert_eq!(fs::read_dir(path)?.count(), 2);
        Ok(())
    }
}
