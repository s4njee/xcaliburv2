//! Removing several items as one job: into the Trash or for good, with progress, and stopping
//! part way when asked (DU-JOBS).

use std::path::PathBuf;

use crate::{ErasePlan, JobControl, Trash, UndoHistory};

#[cfg(windows)]
use crate::windows::delete::{PreparedDiskUsageDelete, ReadOnlyPolicy};

/// Where a removal is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveProgress {
    /// The items asked for that are done with, removed or not.
    pub items: usize,
    /// Every file and folder reached, inside those items too. Always 0 for the Trash, which
    /// takes an item whole.
    pub entries: u64,
}

/// What a removal did. Neither kind takes back what it did when it is stopped.
#[derive(Debug, Default)]
pub struct Removed {
    /// The items that are gone.
    pub items: usize,
    /// Files and folders reached when deleting, as in [`RemoveProgress`].
    pub entries: u64,
    pub errors: Vec<anyhow::Error>,
    /// Stopped by the control. A folder being deleted then may have lost some of its contents.
    pub cancelled: bool,
}

/// Move `paths` to the Trash as one undo step. When stopped, those already there stay there,
/// and Undo puts them back.
pub fn trash_items(
    history: &UndoHistory,
    trash: &Trash,
    paths: &[PathBuf],
    control: &JobControl,
    progress: &mut dyn FnMut(RemoveProgress),
) -> Removed {
    let (items, errors) = history.trash_until(trash, paths, &mut |items| {
        progress(RemoveProgress { items, entries: 0 });
        control.check().is_ok()
    });
    Removed {
        items,
        entries: 0,
        errors,
        // Not when it came after the last one.
        cancelled: control.is_cancelled() && items < paths.len(),
    }
}

/// Delete `paths` for good; `unlock` also deletes locked items, if the user agreed to that. An
/// item that can't be deleted doesn't keep the others.
pub fn erase_items(
    paths: &[PathBuf],
    unlock: bool,
    control: &JobControl,
    progress: &mut dyn FnMut(RemoveProgress),
) -> Removed {
    let mut removed = Removed::default();
    for (items, path) in paths.iter().enumerate() {
        progress(RemoveProgress {
            items,
            entries: removed.entries,
        });
        let entries = &mut removed.entries;
        let result = control.check().map_err(Into::into).and_then(|()| {
            // Planned one by one: deleting one hard link changes the others.
            let plan = ErasePlan::prepare_with(path, control)?;
            if unlock { plan.unlocking() } else { plan }.run_with(control, &mut || {
                *entries += 1;
                progress(RemoveProgress {
                    items,
                    entries: *entries,
                });
            })
        });
        match result {
            Ok(()) => removed.items += 1,
            Err(_) if control.is_cancelled() => {
                removed.cancelled = true;
                return removed;
            }
            Err(error) => removed.errors.push(error),
        }
    }
    progress(RemoveProgress {
        items: paths.len(),
        entries: removed.entries,
    });
    removed
}

/// Recycle the checked Disk Usage selection as one undo step.
#[cfg(windows)]
pub fn trash_disk_usage(
    history: &UndoHistory,
    trash: &Trash,
    paths: &[PathBuf],
    prepared: Vec<PreparedDiskUsageDelete>,
    control: &JobControl,
    progress: &mut dyn FnMut(RemoveProgress),
) -> Removed {
    let (items, errors) = history.trash_checking_until(
        trash,
        paths,
        &mut |items| {
            progress(RemoveProgress { items, entries: 0 });
            control.check().is_ok()
        },
        |index, _| {
            Ok(prepared
                .get(index)
                .ok_or_else(|| anyhow::anyhow!("Missing checked Disk Usage selection"))?
                .prepare_recycle()?)
        },
    );
    Removed {
        items,
        entries: 0,
        errors,
        cancelled: control.is_cancelled() && items < paths.len(),
    }
}

/// Permanently delete checked Disk Usage items through the protected Windows route.
#[cfg(windows)]
pub fn erase_disk_usage(
    prepared: Vec<PreparedDiskUsageDelete>,
    unlock: bool,
    control: &JobControl,
    progress: &mut dyn FnMut(RemoveProgress),
) -> Removed {
    let policy = if unlock {
        ReadOnlyPolicy::DeleteConfirmed
    } else {
        ReadOnlyPolicy::Keep
    };
    let total = prepared.len();
    let mut removed = Removed::default();
    for (items, item) in prepared.into_iter().enumerate() {
        if control.is_cancelled() {
            removed.cancelled = true;
            return removed;
        }
        let prior = removed.entries;
        match item.confirm(policy, |_, step| {
            progress(RemoveProgress {
                items,
                entries: prior + step.removed,
            });
            control.check()
        }) {
            Ok(done) => {
                removed.entries += done.removed;
                removed.items += 1;
            }
            Err(error) => {
                removed.entries += error.progress.removed;
                if control.is_cancelled() {
                    removed.cancelled = true;
                    return removed;
                }
                removed.errors.push(error.into());
            }
        }
    }
    progress(RemoveProgress {
        items: total,
        entries: removed.entries,
    });
    removed
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    fn folder(root: &Path, name: &str, files: usize) -> PathBuf {
        let folder = root.join(name);
        fs::create_dir(&folder).unwrap();
        for i in 0..files {
            fs::write(folder.join(i.to_string()), b"data").unwrap();
        }
        folder
    }

    #[test]
    fn deleting_counts_what_is_inside_and_goes_on_after_a_failure() {
        let temp = crate::test_tempdir();
        let a = folder(temp.path(), "a", 3);
        let gone = temp.path().join("gone");
        let b = folder(temp.path(), "b", 1);
        let mut seen = Vec::new();
        let removed = erase_items(
            &[a.clone(), gone, b.clone()],
            false,
            &JobControl::default(),
            &mut |p| seen.push(p),
        );
        assert_eq!((removed.items, removed.errors.len()), (2, 1));
        assert!(!removed.cancelled && !a.exists() && !b.exists());
        // The two folders and their files.
        let last = RemoveProgress {
            items: 3,
            entries: 6,
        };
        assert_eq!(seen.last(), Some(&last));
    }

    #[test]
    fn a_stopped_delete_leaves_the_rest() {
        let temp = crate::test_tempdir();
        let a = folder(temp.path(), "a", 10);
        let b = folder(temp.path(), "b", 1);
        let control = JobControl::default();
        // Asked to stop at the fourth entry: the folder, then three files.
        let removed = erase_items(&[a.clone(), b.clone()], false, &control, &mut |p| {
            if p.entries == 4 {
                control.cancel();
            }
        });
        assert!(removed.cancelled && removed.errors.is_empty());
        assert_eq!((removed.items, removed.entries), (0, 4));
        assert_eq!(fs::read_dir(&a).unwrap().count(), 7);
        assert_eq!(fs::read_dir(&b).unwrap().count(), 1);
    }

    #[test]
    fn a_folder_swapped_while_it_is_deleted_is_left_alone() {
        let temp = crate::test_tempdir();
        let a = folder(temp.path(), "a", 2);
        let moved = temp.path().join("moved");
        let removed = erase_items(
            std::slice::from_ref(&a),
            false,
            &JobControl::default(),
            &mut |p| {
                if p.entries == 3 && !moved.exists() {
                    fs::rename(&a, &moved).unwrap();
                    fs::create_dir(&a).unwrap();
                    fs::write(a.join("new"), b"new").unwrap();
                }
            },
        );
        assert_eq!((removed.items, removed.errors.len()), (0, 1));
        assert_eq!(fs::read(a.join("new")).unwrap(), b"new");
    }

    #[test]
    fn a_stopped_trash_can_be_undone() {
        let temp = crate::test_tempdir();
        let paths: Vec<_> = (0..3)
            .map(|i| folder(temp.path(), &format!("f{i}"), 1))
            .collect();
        let trash = Trash::new(&temp.path().join("data"));
        let history = UndoHistory::new(temp.path().join("jobs"));
        let control = JobControl::default();
        let removed = trash_items(&history, &trash, &paths, &control, &mut |p| {
            if p.items == 2 {
                control.cancel();
            }
        });
        assert!(removed.cancelled && removed.errors.is_empty());
        assert_eq!(removed.items, 2);
        assert!(!paths[0].exists() && !paths[1].exists() && paths[2].exists());
        assert_eq!(history.undo(&trash).unwrap(), Some(2));
        assert!(paths.iter().all(|path| path.join("0").exists()));
    }
}
