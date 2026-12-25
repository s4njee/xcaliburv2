//! The Disk Usage action boundary. A scan or private cache can show what was
//! measured, but only live metadata can offer confirmation through xx-ops.

use crate::{Kind, NodeId, ROOT, SizeMode, Tree, flags};
use std::{collections::HashMap, io, path::Path, time::SystemTime};
use xx_ops::windows::{Dir, delete::PreparedDiskUsageDelete, trash::PreparedTrash};
use xx_winapi::file_identity::{FileId, Stamp};

/// Cheap menu check on the selection's displayed shape. A true value still
/// requires a live preflight before any destructive action is shown or run.
pub fn check_displayed(tree: &Tree, id: NodeId) -> io::Result<()> {
    if tree.info.imported && tree.root_id.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Imported ncdu reports are read-only",
        ));
    }
    if id as usize >= tree.len() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "No Disk Usage selection",
        ));
    }
    if id == ROOT && tree.info.root.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Disk Usage cannot delete a volume root",
        ));
    }
    let mut ancestor = Some(id);
    while let Some(node) = ancestor {
        if tree.flags(node) & flags::WINDOWS_INSTALLATION != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Disk Usage cannot delete the installed Windows directory or its contents",
            ));
        }
        ancestor = tree.parent(node);
    }
    let mut stack = vec![id];
    while let Some(node) = stack.pop() {
        if tree.flags(node)
            & (flags::SKIPPED
                | flags::ONLINE_ONLY
                | flags::READ_ERROR
                | flags::CHANGED
                | flags::INCOMPLETE
                | flags::WINDOWS_INSTALLATION
                | flags::REMOVED)
            != 0
            || !matches!(tree.kind(node), Kind::File | Kind::Dir)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Disk Usage cannot delete items or trees it did not fully scan",
            ));
        }
        stack.extend(tree.children(node));
    }
    Ok(())
}

/// Read-only command availability for a path, including Windows-system and
/// volume-root policy. This is not authorization to act on the pathname.
pub fn check_delete_path(path: &Path) -> io::Result<()> {
    Dir::prepare_disk_usage_path(path).map(drop)
}

/// Recheck a selected row and prepare the only Disk Usage delete route.
/// Confirmation must consume the returned stamp, even for a cached scan.
pub fn prepare_delete(tree: &Tree, id: NodeId) -> io::Result<PreparedDiskUsageDelete> {
    check_displayed(tree, id)?;
    let prepared = Dir::prepare_disk_usage_path(&tree.path(id))?;
    if !matches_scan(tree, id, prepared.observed()) {
        return Err(io::Error::other(
            "The item has changed since the Disk Usage scan",
        ));
    }
    Ok(prepared)
}

/// Whether `id` can be deleted and still is what the scan saw.
pub fn check(tree: &Tree, id: NodeId) -> io::Result<()> {
    prepare_delete(tree, id).map(drop)
}

/// Whether folder `id`'s own contents are no longer what the scan saw. What is inside its
/// subfolders isn't looked at. A new entry for which `skipped` is true is one the scan leaves
/// out on purpose.
pub fn contents_changed(
    tree: &Tree,
    id: NodeId,
    skipped: impl Fn(&std::ffi::OsStr) -> bool,
) -> bool {
    use crate::fs::{Fs, RealFs};
    let listed = RealFs
        .open_dir(&tree.path(id))
        .and_then(|mut dir| RealFs.read_entries(&mut dir, &false.into()));
    let entries = match listed {
        Ok(entries) => entries,
        Err(e) => return e.kind() == io::ErrorKind::NotFound,
    };
    let mut known: HashMap<&[u8], NodeId> = tree.children(id).map(|c| (tree.name(c), c)).collect();
    for (name, stat) in &entries {
        let Some(child) = known.remove(name.as_slice()) else {
            if skipped(&crate::native_name::decode(name)) {
                continue;
            }
            return true;
        };
        // What the scan couldn't read, or didn't enter, has nothing to compare.
        if tree.flags(child) & (flags::SKIPPED | flags::READ_ERROR) != 0 {
            continue;
        }
        let Ok(stat) = stat else {
            continue;
        };
        if stat.kind != tree.kind(child)
            || (stat.kind == Kind::File
                && stat.apparent != tree.own_size(child, SizeMode::Apparent))
        {
            return true;
        }
    }
    !known.is_empty()
}

/// Check the full selection before offering any of it to the Recycle Bin.
pub fn prepare_recycle(
    tree: &Tree,
    ids: impl IntoIterator<Item = NodeId>,
) -> io::Result<Vec<PreparedTrash>> {
    ids.into_iter()
        .map(|id| {
            let checked = prepare_delete(tree, id)?;
            Dir::prepare_disk_usage_trash(&tree.path(id), checked.observed())
        })
        .collect()
}

fn matches_scan(tree: &Tree, id: NodeId, stamp: Stamp) -> bool {
    let FileId::Full {
        serial,
        id: live_file,
    } = stamp.file_id
    else {
        return false;
    };
    let Some(guid) = stamp.volume_guid else {
        return false;
    };
    let Some(device) = tree.dev(id).or_else(|| tree.dev(ROOT)) else {
        return false;
    };
    let expected_file = if id == ROOT {
        tree.root_id
    } else {
        tree.hardlink(id).map(|(file, _)| file)
    };
    let modified = stamp.modified.div_euclid(10_000_000) - 11_644_473_600;
    let scanned = tree
        .mtime(id)
        .and_then(|when| when.duration_since(SystemTime::UNIX_EPOCH).ok());
    device.guid == guid.as_bytes()
        && device.serial == serial
        && expected_file
            .is_none_or(|identity| identity.id == live_file && identity.created == stamp.created)
        && stamp.directory == tree.is_dir(id)
        && (stamp.directory || stamp.len == tree.own_size(id, SizeMode::Apparent))
        && scanned.is_some_and(|when| when.as_secs() as i64 == modified)
}
