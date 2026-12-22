//! The scan cache (plan-ncdu.md §3.5): the last scan of each root, kept as a zstd-compressed
//! ncdu export, so reopening a big array shows its tree at once ("Scanned 3 days ago ·
//! Rescan"). Keyed by the root's path and device, or for a folder on a share by its address
//! (N19); never trusted for deletes (§8 re-checks).

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::ncdu;
use crate::tree::Tree;

/// FNV-1a: stable across versions and runs.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The cache file for `root` in `dir` (`~/.cache/xxplorer/du`), or `None` if `root` can't be
/// stat'ed.
pub fn file_for(dir: &Path, root: &Path) -> Option<PathBuf> {
    let dev = std::fs::metadata(root).ok()?.dev();
    let h = fnv(root.as_os_str().as_bytes());
    Some(dir.join(format!("{h:016x}-{dev:x}.ncdu.zst")))
}

/// The cache file for a folder on a share, by its address (`smb://nas/media/Films`): the same
/// after a remount, which gives the mount a new device and, for xxplorer's own mounts, a new
/// path (N19).
pub fn file_for_share(dir: &Path, address: &str) -> PathBuf {
    let h = fnv(address.as_bytes());
    dir.join(format!("{h:016x}-share.ncdu.zst"))
}

/// Save `tree` (a finished scan) for its root. Written to a temporary file first and renamed
/// into place, so a crash never leaves half a cache.
pub fn save(dir: &Path, tree: &Tree) -> std::io::Result<()> {
    let Some(path) = file_for(dir, &tree.info.root) else {
        return Ok(());
    };
    write(dir, &path, tree)
}

/// Save `tree`, a scan of a folder on a share, under the folder's `address` (N19).
pub fn save_for_share(dir: &Path, tree: &Tree, address: &str) -> std::io::Result<()> {
    write(dir, &file_for_share(dir, address), tree)
}

fn write(dir: &Path, path: &Path, tree: &Tree) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut json = Vec::new();
    ncdu::export(tree, &mut json)?;
    let packed = zstd::encode_all(json.as_slice(), 3)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, packed)?;
    std::fs::rename(tmp, path)
}

/// The cached scan of `root` and when it was saved, if there is one that reads.
pub fn load(dir: &Path, root: &Path) -> Option<(Tree, SystemTime)> {
    let (mut tree, saved) = read(&file_for(dir, root)?)?;
    // The export names the root as scanned; a mismatch (another path, same hash) isn't ours.
    if tree.info.root != root {
        return None;
    }
    tree.info.imported = true;
    Some((tree, saved))
}

/// The cached scan of the share folder at `address`, now mounted at `root`: the scan was
/// perhaps made where it was mounted before, and is moved to `root` (N19).
pub fn load_for_share(dir: &Path, address: &str, root: &Path) -> Option<(Tree, SystemTime)> {
    let (mut tree, saved) = read(&file_for_share(dir, address))?;
    if tree.info.root != root {
        tree.reroot(root);
    }
    tree.info.imported = true;
    Some((tree, saved))
}

fn read(path: &Path) -> Option<(Tree, SystemTime)> {
    let saved = std::fs::metadata(path).ok()?.modified().ok()?;
    let packed = std::fs::read(path).ok()?;
    let json = zstd::decode_all(packed.as_slice()).ok()?;
    Some((ncdu::import(&json).ok()?, saved))
}
