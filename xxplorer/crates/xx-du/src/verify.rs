//! Re-checking a node before acting on it (plan-ncdu.md §8): a scan can be minutes old, or
//! cached for days, so nothing is trashed or deleted until a fresh `lstat` agrees with what
//! the scan saw. Data safety beats speed (AGENTS.md).

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use crate::fs::{Fs, RealFs};
use crate::tree::{Kind, NodeId, SizeMode, Tree, flags};

/// Why a node no longer matches its scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    Gone,
    /// A file became a folder, a link, …
    Kind,
    /// Modified since the scan (a folder: an entry added or removed in it).
    Modified,
    /// A file's length differs.
    Size,
    /// A folder is now another device's (a mount came or went over it).
    Device,
    /// The path couldn't be checked.
    Unreadable(String),
}

impl fmt::Display for Changed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Changed::Gone => f.write_str("is no longer there"),
            Changed::Kind => f.write_str("has become a different kind of item"),
            Changed::Modified => f.write_str("was modified after the scan"),
            Changed::Size => f.write_str("changed size after the scan"),
            Changed::Device => f.write_str("now has another drive mounted on it"),
            Changed::Unreadable(e) => write!(f, "can't be checked ({e})"),
        }
    }
}

impl std::error::Error for Changed {}

/// Check node `id` against the real filesystem.
pub fn check(tree: &Tree, id: NodeId) -> Result<(), Changed> {
    check_with(&RealFs, tree, id, &tree.path(id))
}

/// [`check`] through `fs`, for `id` at `path`. The tree keeps no inode per node (40 bytes a
/// node, §4), so identity is kind, modified time, a file's length, and a folder's device:
/// a replacement has to match all of them to pass, which an unrelated item won't.
pub fn check_with(fs: &impl Fs, tree: &Tree, id: NodeId, path: &Path) -> Result<(), Changed> {
    let stat = match fs.stat_path(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Changed::Gone),
        Err(e) => return Err(Changed::Unreadable(e.to_string())),
    };
    if stat.kind != tree.kind(id) {
        return Err(Changed::Kind);
    }
    let scanned = tree
        .mtime(id)
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    if scanned.is_some_and(|m| m != stat.mtime) {
        return Err(Changed::Modified);
    }
    if stat.kind == Kind::File && stat.apparent != tree.own_size(id, SizeMode::Apparent) {
        return Err(Changed::Size);
    }
    if stat.kind == Kind::Dir
        && let Some(dev) = tree.dev(id)
        && dev != stat.dev
    {
        return Err(Changed::Device);
    }
    Ok(())
}

/// Whether folder `id`'s own contents are no longer what the scan saw: an entry came, went,
/// or became another kind, or a file changed length. What is inside its subfolders isn't looked
/// at. A new entry for which `skipped` is true is one the scan leaves out on purpose.
///
/// The folder's modified time isn't enough: it doesn't change when a file grows, and it does
/// when the view itself removes something.
pub fn contents_changed(
    tree: &Tree,
    id: NodeId,
    skipped: impl Fn(&std::ffi::OsStr) -> bool,
) -> bool {
    let fs = RealFs;
    let listed = fs
        .open_dir(&tree.path(id))
        .and_then(|mut dir| Ok((fs.read_names(&mut dir)?, dir)));
    let (names, dir) = match listed {
        Ok(listed) => listed,
        Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
    };
    let mut known: HashMap<&[u8], NodeId> = tree.children(id).map(|c| (tree.name(c), c)).collect();
    for name in &names {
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
        let Ok(stat) = fs.stat_at(&dir, name) else {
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
