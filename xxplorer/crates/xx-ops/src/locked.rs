//! Items with macOS's Locked flag (Finder's Get Info ▸ Locked). The system refuses to rename,
//! replace or delete one, even for its owner. xxplorer refuses too, with [`Locked`], until the
//! user agrees. Then it unlocks the item, acts, and locks it again wherever it ends up.
//!
//! Only that flag is ever lifted. Access rules stay: every Mac's Documents folder has one that
//! forbids deleting it. Linux has no such flag for an owner to set, so nothing is locked there.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::tree::{Dir, Stamp};

/// Something is locked and the user hasn't agreed to unlock it. Nothing was changed.
#[derive(Clone, Debug)]
pub struct Locked {
    pub path: PathBuf,
    /// How many locked items there are, when they are inside a folder.
    pub inside: usize,
}

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = name(&self.path);
        match self.inside {
            0 => write!(f, "“{name}” is locked"),
            1 => write!(f, "“{name}” contains a locked item"),
            count => write!(f, "“{name}” contains {count} locked items"),
        }
    }
}

impl std::error::Error for Locked {}

impl Locked {
    pub(crate) fn item(path: PathBuf) -> Self {
        Self { path, inside: 0 }
    }
}

fn name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

/// Which of `paths` are locked themselves. A folder that only contains locked items can be
/// moved like any other.
pub fn locked_items(paths: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let _ = paths;
        Vec::new()
    }
    #[cfg(target_os = "macos")]
    paths
        .iter()
        .filter(|path| {
            std::fs::symlink_metadata(path).is_ok_and(|meta| crate::native::locks(&meta) != 0)
        })
        .cloned()
        .collect()
}

/// The lock on `name`, or 0.
pub(crate) fn flags(dir: &Dir, name: &OsStr) -> io::Result<u32> {
    #[cfg(target_os = "linux")]
    {
        let _ = (dir, name);
        Ok(0)
    }
    #[cfg(target_os = "macos")]
    Ok(crate::native::locks(&dir.entry_metadata(name)?))
}

/// How many items are locked: `name` and everything inside it.
pub(crate) fn count(dir: &Dir, name: &OsStr) -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    {
        let _ = (dir, name);
        Ok(0)
    }
    #[cfg(target_os = "macos")]
    {
        let meta = dir.entry_metadata(name)?;
        let mut locked = usize::from(crate::native::locks(&meta) != 0);
        if meta.is_dir() {
            let children = dir.open(name)?;
            for child in children.names()? {
                locked += count(&children, &child)?;
            }
        }
        Ok(locked)
    }
}

/// Unlock `name`, which must still be `expected`. Returns its new stamp: only the ctime
/// differs.
pub(crate) fn unlock(dir: &Dir, name: &OsStr, expected: Stamp) -> anyhow::Result<Stamp> {
    #[cfg(target_os = "linux")]
    {
        let _ = (dir, name);
        Ok(expected)
    }
    #[cfg(target_os = "macos")]
    {
        use anyhow::Context;
        let file = dir.open_metadata(name)?;
        anyhow::ensure!(
            Stamp::of(&file.metadata()?)? == expected,
            "Item changed before it was unlocked"
        );
        crate::native::unlock(&file).with_context(|| {
            format!(
                "“{}” is locked, and only its owner can unlock it",
                name.to_string_lossy()
            )
        })?;
        if crate::quirks::take(crate::quirks::CRASH_AFTER_UNLOCK) {
            return Err(crate::quirks::crashed().into());
        }
        Ok(Stamp::of(&file.metadata()?)?)
    }
}

/// Lock `name` again with the `flags` it had. Returns its new stamp.
pub(crate) fn relock(dir: &Dir, name: &OsStr, flags: u32) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let _ = (dir, name, flags);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        if crate::quirks::take(crate::quirks::CRASH_BEFORE_RELOCK) {
            return Err(crate::quirks::crashed());
        }
        let file = dir.open_metadata(name)?;
        if !crate::native::lock(&file, flags)? {
            return Err(io::Error::other("The item could not be locked again"));
        }
        crate::tree::full_sync(&file)
    }
}

/// Nothing can be added to, renamed in or removed from a locked folder. Say so instead of
/// failing halfway: unlocking a folder nobody selected isn't ours to offer.
pub(crate) fn refuse_folder(dir: &Dir, path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let _ = (dir, path);
    #[cfg(target_os = "macos")]
    anyhow::ensure!(
        !crate::native::blocks_changes(&dir.metadata()?),
        "The folder “{}” is locked. To change what's in it, first unlock it in Finder's Get Info",
        name(path)
    );
    Ok(())
}

/// Put the reason in front of "Operation not permitted" when we know it.
pub(crate) fn explain(dir: &Dir, name: &OsStr, err: anyhow::Error) -> anyhow::Error {
    #[cfg(target_os = "linux")]
    {
        let _ = (dir, name);
        err
    }
    #[cfg(target_os = "macos")]
    {
        let refused = err
            .chain()
            .find_map(|cause| cause.downcast_ref::<io::Error>())
            .is_some_and(|err| matches!(err.raw_os_error(), Some(libc::EPERM | libc::EACCES)));
        match refused
            .then(|| crate::native::obstacle(dir, name).ok().flatten())
            .flatten()
        {
            Some(reason) => err.context(format!("“{}” {reason}", name.to_string_lossy())),
            None => err,
        }
    }
}
