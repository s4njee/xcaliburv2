//! The scan cache (plan-ncdu.md §3.5): the last scan of each root, kept as a zstd-compressed
//! ncdu export, so reopening a big array shows its tree at once ("Scanned 3 days ago ·
//! Rescan"). Keyed by the root's path and device; never trusted for deletes (§8 re-checks).

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::ncdu;
use crate::tree::Tree;

/// The cache file for `root` in `dir` (`~/.cache/xxplorer/du`), or `None` if `root` can't be
/// stat'ed.
pub fn file_for(dir: &Path, root: &Path) -> Option<PathBuf> {
    let dev = std::fs::metadata(root).ok()?.dev();
    // FNV-1a of the path's bytes, then the device: stable across versions and runs.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in root.as_os_str().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Some(dir.join(format!("{h:016x}-{dev:x}.ncdu.zst")))
}

/// Save `tree` (a finished scan) for its root. Written to a temporary file first and renamed
/// into place, so a crash never leaves half a cache.
pub fn save(dir: &Path, tree: &Tree) -> std::io::Result<()> {
    let Some(path) = file_for(dir, &tree.info.root) else {
        return Ok(());
    };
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
    let path = file_for(dir, root)?;
    let saved = std::fs::metadata(&path).ok()?.modified().ok()?;
    let packed = std::fs::read(&path).ok()?;
    let json = zstd::decode_all(packed.as_slice()).ok()?;
    let mut tree = ncdu::import(&json).ok()?;
    // The export names the root as scanned; a mismatch (another path, same hash) isn't ours.
    if tree.info.root != root {
        return None;
    }
    tree.info.imported = true;
    Some((tree, saved))
}
