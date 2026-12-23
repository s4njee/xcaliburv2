//! The second pass of `xs mv` (UX-U8): `--moving=check`, a dry run with `-c` whose receiver
//! writes no data. It compares what it has with the source by content, puts it on the disk,
//! and only once all of that is done says which sources may go. Whatever differs or is missing
//! is named, and its source stays.
//!
//! The two ends may be the same folder by two names, over NFS or through a bind mount, where
//! everything matches and removing the source would remove the only copy. So the receiver puts
//! an empty file in the folders at the top of the destination, and the sender removes nothing
//! from a folder in which it sees that file.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use crate::errors::describe;
use crate::trash::run::{Had, Request};

use super::receiver::Receiving;

/// How many missing entries are named, before only their count is.
const NAMED: u64 = 20;

/// The receiver's side.
pub(super) struct Moving {
    base: PathBuf,
    mark: String,
    /// Folders with a mark, and what they had before it.
    marked: Mutex<Vec<(PathBuf, Had)>>,
    missing: AtomicU64,
    failed: AtomicBool,
}

impl Moving {
    pub(super) fn begin(run: &Request, base: &Path) -> Moving {
        // Most of it at once, which is much faster than file by file. What that did not do,
        // or what went wrong in it, shows in the call for each file.
        let base = if base.as_os_str().is_empty() { Path::new(".") } else { base };
        let _ = crate::ffi::sync_filesystem(base);
        Moving {
            base: base.into(),
            mark: run.mark(),
            marked: Mutex::default(),
            missing: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        }
    }

    /// Put `path`, a file or folder whose contents match, on the disk. False if that failed.
    pub(super) fn sync(&self, r: &Receiving, path: &Path) -> bool {
        let synced = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path).and_then(|file| {
            // Not `sync_all`: on macOS that empties the drive's cache, which `checked` does once.
            // SAFETY: a system call on a descriptor that is open for its length.
            match unsafe { libc::fsync(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
        match synced {
            // A filesystem that has no such call.
            Err(error) if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP)) => {
                r.file_failed(
                    path,
                    Some(&error),
                    &format!("cannot make sure that \"{}\" is on the disk: {}", path.display(), describe(&error)),
                );
                false
            }
            _ => true,
        }
    }

    /// Mark `dir`, an existing folder.
    pub(super) fn mark(&self, r: &Receiving, dir: &Path) {
        let marked = dir.metadata().and_then(|meta| {
            let had = Had::from(&meta);
            let create = || OpenOptions::new().write(true).create_new(true).mode(0o600).open(dir.join(&self.mark)).map(|_| had);
            match create() {
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied && had.mode & 0o300 != 0o300 => {
                    crate::trash::keeper::set_mode(dir, had.mode | 0o700)?;
                    create().inspect_err(|_| {
                        let _ = crate::trash::keeper::set_mode(dir, had.mode);
                    })
                }
                result => result,
            }
        });
        match marked {
            Ok(had) => self.marked.lock().unwrap().push((dir.into(), had)),
            Err(error) => {
                self.failed.store(true, Ordering::Relaxed);
                let text = format!(
                    "cannot make sure that \"{}\" is not the source by another name: {}",
                    dir.display(),
                    describe(&error)
                );
                r.file_failed(dir, Some(&error), &text);
            }
        }
    }

    /// `path` is not here as the source has it.
    pub(super) fn missing(&self, r: &Receiving, path: &Path) {
        if self.missing.fetch_add(1, Ordering::Relaxed) < NAMED {
            r.file_failed(path, None, &format!("\"{}\" is not the same as its source, which stays", path.display()));
        }
    }

    /// All of it is compared: whether the sources of `held` may go now.
    pub(super) fn checked(&self, r: &Receiving, held: &[(u32, u32)]) -> bool {
        let missing = self.missing.load(Ordering::Relaxed);
        if missing > NAMED {
            crate::progress::eprint(&format!("xs: {} more are not the same as their sources, which stay", missing - NAMED));
        }
        if self.failed.load(Ordering::Relaxed) {
            return false;
        }
        if held.is_empty() {
            return true;
        }
        // The folder itself may be new in its parent.
        let parent = std::path::absolute(&self.base).ok().and_then(|base| base.parent().map(Path::to_path_buf));
        let flushed = File::open(&self.base).and_then(|base| base.sync_all());
        if let Some(parent) = parent.and_then(|parent| File::open(parent).ok()) {
            let _ = parent.sync_all();
        }
        match flushed {
            Err(error) if !matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP)) => {
                let text = format!(
                    "cannot make sure that \"{}\" is on the disk: {}; nothing was removed",
                    self.base.display(),
                    describe(&error)
                );
                r.file_failed(&self.base, Some(&error), &text);
                false
            }
            _ => true,
        }
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        for (dir, had) in self.marked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).drain(..) {
            let _ = fs::remove_file(dir.join(&self.mark));
            let _ = crate::ffi::set_mtime(&dir, had.mtime, had.nanos, false);
            if had.mode & 0o300 != 0o300 {
                let _ = crate::trash::keeper::set_mode(&dir, had.mode);
            }
        }
    }
}

/// The sender's side.
pub(super) struct Sources {
    mark: String,
    /// Folders looked at, and whether they have the mark.
    seen: Mutex<HashMap<PathBuf, bool>>,
    /// Folders to remove once everything else has gone.
    folders: Mutex<Vec<PathBuf>>,
}

impl Sources {
    pub(super) fn new(run: &Request) -> Sources {
        Sources { mark: run.mark(), seen: Mutex::default(), folders: Mutex::default() }
    }

    /// Whether `path`, `depth` names below the top of the listing, is in a folder that is the
    /// destination, however far up; which is then said once.
    pub(super) fn is_destination(&self, path: &Path, depth: usize) -> bool {
        self.same(path, depth, &mut self.seen.lock().unwrap())
    }

    fn same(&self, path: &Path, depth: usize, seen: &mut HashMap<PathBuf, bool>) -> bool {
        if depth == 0 {
            return false;
        }
        let folder = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
        if let Some(&same) = seen.get(folder) {
            return same;
        }
        // Only a clear no is one.
        let marked = !matches!(folder.join(&self.mark).symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound);
        let same = marked || self.same(folder, depth - 1, seen);
        if marked {
            let text = format!("{} is the destination by another name, so nothing in it was removed", folder.display());
            crate::errors::report(crate::errors::PARTIAL, &text);
        }
        seen.insert(folder.into(), same);
        same
    }

    pub(super) fn folder_done(&self, path: &Path) {
        self.folders.lock().unwrap().push(path.into());
    }

    /// Remove the folders that are empty now, the inner ones first.
    pub(super) fn remove_folders(&self) {
        let mut folders = std::mem::take(&mut *self.folders.lock().unwrap());
        folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
        let mut left = 0;
        for folder in folders {
            match fs::remove_dir(&folder) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                // Something was left out, stays for its own reason, or is new.
                Err(error) if matches!(error.raw_os_error(), Some(libc::ENOTEMPTY | libc::EEXIST | libc::EBUSY)) => left += 1,
                Err(error) => crate::errors::report(
                    crate::errors::PARTIAL,
                    &format!("cannot remove {}: {}", folder.display(), describe(&error)),
                ),
            }
        }
        if left > 0 {
            let (folders, they) = if left == 1 { ("folder", "it still holds") } else { ("folders", "they still hold") };
            crate::progress::eprint(&format!("xs: {left} source {folders} stayed, as {they} something"));
        }
    }
}
