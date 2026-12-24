//! Earlier versions of a document (MAC-F12). macOS keeps them on the file's own disk, for apps that
//! save as you go. Linux has none.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// An earlier version of a file.
#[derive(Clone, Debug)]
pub struct Version {
    pub saved: SystemTime,
    /// What iCloud couldn't merge, and the computer it came from.
    pub conflict: Option<String>,
    /// Where its contents are. Only to be read.
    pub contents: PathBuf,
}

/// The versions of `file` that are on this computer, the newest first. The one in use isn't among
/// them.
#[cfg(target_os = "macos")]
pub fn of(file: &Path) -> Vec<Version> {
    use objc2_foundation::{NSFileVersion, NSURL};
    objc2::rc::autoreleasepool(|_| {
        let Some(found) = NSURL::from_file_path(file)
            .and_then(|url| NSFileVersion::otherVersionsOfItemAtURL(&url))
        else {
            return Vec::new();
        };
        let mut versions: Vec<_> = (found.iter())
            // Looking must not download anything.
            .filter(|version| version.hasLocalContents())
            .filter_map(|version| {
                let since = version.modificationDate()?.timeIntervalSince1970();
                let since = std::time::Duration::try_from_secs_f64(since).ok()?;
                Some(Version {
                    saved: SystemTime::UNIX_EPOCH + since,
                    conflict: version.isConflict().then(|| {
                        version
                            .localizedNameOfSavingComputer()
                            .map_or_else(|| "another computer".into(), |name| name.to_string())
                    }),
                    contents: version.URL().to_file_path()?,
                })
            })
            .collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.saved));
        versions
    })
}

#[cfg(not(target_os = "macos"))]
pub fn of(_: &Path) -> Vec<Version> {
    Vec::new()
}
