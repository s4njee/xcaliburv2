//! What kind of disk a destination is on: removable disks (USB sticks, SD cards, USB
//! drives) get their data written out as it arrives and checked at the end, as `--fsync`
//! does for every disk.
//!
//! Without that, `write` returns once the data is in the page cache. The progress bar
//! then runs ahead of a slow stick, and a write error the kernel meets later (a stick that
//! resets, or is pulled) never reaches xs-rs, which reports success.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// The destination itself if it exists, else its nearest existing ancestor: the
/// filesystem a destination still to be created will be made on.
fn existing(path: &Path) -> Option<PathBuf> {
    let mut path = if path.as_os_str().is_empty() { PathBuf::from(".") } else { path.to_path_buf() };
    loop {
        if path.symlink_metadata().is_ok() {
            return Some(path);
        }
        if !path.pop() || path.as_os_str().is_empty() {
            return Some(PathBuf::from("."));
        }
    }
}

/// Whether `path` (or where it would be created) is on a removable or USB disk, or an SD
/// card or eMMC, from sysfs. Linux only; false elsewhere and for anything not on a block
/// device (ZFS, tmpfs, NFS).
pub fn is_removable(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let Some(path) = existing(path) else { return false };
        let Ok(meta) = std::fs::metadata(&path) else { return false };
        let dev = meta.dev();
        let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
        let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
        block_is_removable(Path::new(&format!("/sys/dev/block/{major}:{minor}")))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// The sysfs node of a block device (`/sys/dev/block/M:N`): removable when it sits under
/// a USB controller, when its disk says `removable`, or when it is an MMC device.
#[cfg(target_os = "linux")]
fn block_is_removable(node: &Path) -> bool {
    let Ok(real) = std::fs::canonicalize(node) else { return false };
    let text = real.to_string_lossy();
    if text.contains("/usb") || text.contains("/mmc_host/") {
        return true;
    }
    // A partition's disk is its parent directory.
    let disk = if real.join("partition").exists() { real.parent().map(Path::to_path_buf).unwrap_or(real) } else { real };
    std::fs::read_to_string(disk.join("removable")).is_ok_and(|value| value.trim() == "1")
}

/// A handle on the destination's filesystem, opened before anything is written, so that
/// `check` sees every write error since.
pub struct Filesystem(File);

impl Filesystem {
    pub fn open(path: &Path) -> Option<Filesystem> {
        File::open(existing(path)?).ok().map(Filesystem)
    }

    /// Write out everything still in the page cache for this filesystem and report any
    /// write error since `open` (`syncfs`, Linux 5.8 and later report them).
    pub fn check(&self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn syncfs(fd: std::os::raw::c_int) -> std::os::raw::c_int;
            }
            // SAFETY: a plain syscall on a descriptor this handle owns.
            if unsafe { syncfs(self.0.as_raw_fd()) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(target_os = "linux"))]
        self.0.sync_all()?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_path_still_to_be_created_is_judged_by_its_nearest_ancestor() {
        let dir = std::env::temp_dir();
        assert_eq!(existing(&dir.join("no/such/dir/yet")), Some(dir.clone()));
        assert_eq!(existing(&dir), Some(dir));
    }

    #[test]
    fn non_block_filesystems_and_missing_nodes_are_not_removable() {
        assert!(!is_removable(Path::new("/proc/self")));
        assert!(!block_is_removable(Path::new("/sys/dev/block/does-not-exist")));
    }

    #[test]
    fn the_filesystem_check_succeeds_on_a_healthy_disk() {
        let fs = Filesystem::open(&std::env::temp_dir()).unwrap();
        fs.check().unwrap();
    }
}
