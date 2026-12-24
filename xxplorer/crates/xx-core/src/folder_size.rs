//! Folder sizes for the Size column (settings S4). Measured in the background by the UI; kept
//! here, per folder, until the folder's modification time changes, for as long as the app runs.
//!
//! A folder's time changes when something is added to it, removed or renamed in it, not when a
//! file deeper down grows: refreshing the folder (F5) measures what is in it again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// More folders than this and the oldest half is let go.
const LIMIT: usize = 50_000;

#[derive(Default)]
pub struct SizeCache {
    sizes: Mutex<HashMap<PathBuf, (SystemTime, u64, u64)>>,
    stamp: std::sync::atomic::AtomicU64,
}

/// The app's cache.
pub fn cache() -> &'static SizeCache {
    static CACHE: OnceLock<SizeCache> = OnceLock::new();
    CACHE.get_or_init(SizeCache::default)
}

impl SizeCache {
    /// The size measured for `folder` when it had this modification time.
    pub fn get(&self, folder: &Path, modified: Option<SystemTime>) -> Option<u64> {
        let modified = modified?;
        let sizes = self.sizes.lock().ok()?;
        let (at, bytes, _) = sizes.get(folder)?;
        (*at == modified).then_some(*bytes)
    }

    pub fn put(&self, folder: &Path, modified: Option<SystemTime>, bytes: u64) {
        let (Some(modified), Ok(mut sizes)) = (modified, self.sizes.lock()) else {
            return;
        };
        let stamp = self
            .stamp
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if sizes.len() >= LIMIT && !sizes.contains_key(folder) {
            let mut stamps: Vec<u64> = sizes.values().map(|(_, _, s)| *s).collect();
            stamps.sort_unstable();
            let keep_from = stamps[stamps.len() / 2];
            sizes.retain(|_, (_, _, s)| *s >= keep_from);
        }
        sizes.insert(folder.to_path_buf(), (modified, bytes, stamp));
    }

    /// Forgets `folder` and every folder inside it, so they are measured again.
    pub fn forget_within(&self, folder: &Path) {
        if let Ok(mut sizes) = self.sizes.lock() {
            sizes.retain(|path, _| !path.starts_with(folder));
        }
    }
}

/// Whether a folder's contents are measured: a real folder (a link to one is not followed),
/// and on a network drive only when `network` allows it (previews of network files are on).
pub fn measurable(path: &Path, network: bool) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
        && (network || !crate::fs::on_network_mount(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_size_is_kept_until_the_folder_changes_or_is_refreshed() {
        let cache = SizeCache::default();
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let later = then + Duration::from_secs(1);
        let a = Path::new("/data/a");
        cache.put(a, Some(then), 4096);
        cache.put(Path::new("/data/a/inner"), Some(then), 10);
        cache.put(Path::new("/data/ab"), Some(then), 20);
        assert_eq!(cache.get(a, Some(then)), Some(4096));
        assert_eq!(cache.get(a, Some(later)), None, "changed since");
        assert_eq!(cache.get(a, None), None);
        cache.put(Path::new("/data/x"), None, 1);
        assert_eq!(
            cache.get(Path::new("/data/x"), None),
            None,
            "no time, not kept"
        );
        cache.forget_within(a);
        assert_eq!(cache.get(a, Some(then)), None);
        assert_eq!(cache.get(Path::new("/data/a/inner"), Some(then)), None);
        assert_eq!(
            cache.get(Path::new("/data/ab"), Some(then)),
            Some(20),
            "a sibling stays"
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_real_folders_are_measured() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(dir.path().join("file"), b"x").unwrap();
        std::os::unix::fs::symlink(&folder, dir.path().join("link")).unwrap();
        assert!(measurable(&folder, false));
        assert!(!measurable(&dir.path().join("file"), true));
        assert!(!measurable(&dir.path().join("link"), true));
        assert!(!measurable(&dir.path().join("gone"), true));
    }
}
