//! What kind of disk a destination is on: removable disks (USB sticks, SD cards, USB
//! drives) get their data written out as it arrives and checked at the end, as `--fsync`
//! does for every disk.
//!
//! Without that, `write` returns once the data is in the page cache. The progress bar
//! then runs ahead of a slow stick, and a write error the kernel meets later (a stick that
//! resets, or is pulled) never reaches xs, which reports success.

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

/// The bytes an ordinary user may still write where `path` is or would be created. `None` when
/// the filesystem does not say.
pub fn free_space(path: &Path) -> Option<u64> {
    #[cfg(target_os = "macos")] // whose statvfs counts blocks in 32 bits
    let (blocks, free, size) = statfs(path).map(|info| (info.f_blocks, info.f_bavail, u64::from(info.f_bsize)))?;
    #[cfg(not(target_os = "macos"))]
    let (blocks, free, size) = {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(existing(path)?.as_os_str().as_bytes()).ok()?;
        // SAFETY: statvfs is plain data that the call fills when it succeeds; the path is a C string.
        let info = unsafe {
            let mut info: libc::statvfs = std::mem::zeroed();
            (libc::statvfs(path.as_ptr(), &mut info) == 0).then_some(info)?
        };
        (info.f_blocks, info.f_bavail, info.f_frsize)
    };
    (blocks > 0).then(|| free.saturating_mul(size))
}

/// Whether copying `source` to `dest` is likely to share its blocks: both are on one filesystem
/// of a kind that can.
pub fn shares_blocks(source: &Path, dest: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |path: PathBuf| std::fs::metadata(path).ok().map(|meta| meta.dev());
    let Some(there) = existing(dest) else { return false };
    if dev(source.to_path_buf()).is_none_or(|source| Some(source) != dev(there)) {
        return false;
    }
    let Some(info) = statfs(dest) else { return false };
    #[cfg(target_os = "macos")]
    {
        info.f_fstypename.iter().zip(b"apfs\0").all(|(&have, &want)| have as u8 == want)
    }
    #[cfg(not(target_os = "macos"))]
    {
        // btrfs, XFS, bcachefs, ZFS and overlayfs, which may be over one of them.
        #[allow(clippy::unnecessary_cast)] // f_type is narrower on some systems
        [0x9123_683e, 0x5846_5342, 0xca45_1a4e, 0x2fc1_2fc1, 0x794c_7630].contains(&(info.f_type as u32))
    }
}

fn statfs(path: &Path) -> Option<libc::statfs> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(existing(path)?.as_os_str().as_bytes()).ok()?;
    // SAFETY: statfs is plain data that the call fills when it succeeds; the path is a C string.
    unsafe {
        let mut info: libc::statfs = std::mem::zeroed();
        (libc::statfs(path.as_ptr(), &mut info) == 0).then_some(info)
    }
}

/// A filesystem that keeps names, contents and times only: no owners or permissions, nor on
/// Linux links or special files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plain {
    /// Times are even seconds, and a file is smaller than 4 GiB.
    Fat,
    ExFat,
}

impl Plain {
    /// The one `path` is or would be created on, if it is one.
    pub fn of(path: &Path) -> Option<Plain> {
        let info = statfs(path)?;
        #[cfg(target_os = "macos")]
        {
            let named = |name: &[u8]| info.f_fstypename.iter().zip(name).all(|(&have, &want)| have as u8 == want);
            if named(b"msdos\0") {
                Some(Plain::Fat)
            } else {
                named(b"exfat\0").then_some(Plain::ExFat)
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            #[allow(clippy::unnecessary_cast)] // f_type is narrower on some systems
            match info.f_type as u32 {
                0x4d44 => Some(Plain::Fat),
                0x2011_bab0 => Some(Plain::ExFat),
                _ => None,
            }
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Plain::Fat => "FAT",
            Plain::ExFat => "exFAT",
        }
    }

    /// Why a file of this name and size cannot be kept there.
    pub fn refuses(self, name: &[u8], size: u64) -> Option<String> {
        // macOS stores such a name under others and shows it as it was.
        let banned = |byte: &&u8| **byte < 0x20 || b"\"*:<>?\\|".contains(byte);
        if let Some(byte) = name.iter().find(banned).filter(|_| !cfg!(target_os = "macos")) {
            return Some(format!("{} keeps no name with '{}'", self.name(), char::from(*byte).escape_default()));
        }
        (self == Plain::Fat && size > u64::from(u32::MAX)).then(|| "FAT keeps no file of 4 GiB or more; exFAT does".into())
    }
}

/// Whether `path` (or where it would be created) is on a removable or USB disk, or an SD
/// card or eMMC, from sysfs, or on macOS on what it calls removable media. False for anything
/// not on a block device (ZFS, tmpfs, NFS).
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
    #[cfg(target_os = "macos")]
    {
        const MNT_REMOVABLE: u32 = 0x200;
        statfs(path).is_some_and(|info| info.f_flags & MNT_REMOVABLE != 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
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
pub struct Filesystem(
    #[cfg_attr(target_os = "macos", allow(dead_code))] File,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))] PathBuf,
);

impl Filesystem {
    pub fn open(path: &Path) -> Option<Filesystem> {
        let path = existing(path)?;
        Some(Filesystem(File::open(&path).ok()?, path))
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
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            extern "C" {
                fn sync_volume_np(path: *const std::os::raw::c_char, flags: std::os::raw::c_int) -> std::os::raw::c_int;
            }
            const FULLSYNC_AND_WAIT: std::os::raw::c_int = 1 | 2;
            let path = std::ffi::CString::new(self.1.as_os_str().as_bytes())?;
            // SAFETY: the path is a C string.
            if unsafe { sync_volume_np(path.as_ptr(), FULLSYNC_AND_WAIT) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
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

#[cfg(test)]
mod plain_tests {
    use super::Plain;

    #[test]
    fn fat_keeps_no_file_of_four_gibibytes() {
        assert_eq!(Plain::Fat.refuses(b"film", u64::from(u32::MAX)), None);
        assert!(Plain::Fat.refuses(b"film", 1 << 32).is_some());
        assert_eq!(Plain::ExFat.refuses(b"film", 1 << 32), None);
    }

    #[test]
    fn neither_keeps_some_characters_in_a_name() {
        let refused = !cfg!(target_os = "macos");
        for name in [&b"what?"[..], b"a:b", b"tab\there", b"back\\slash"] {
            assert_eq!(Plain::ExFat.refuses(name, 0).is_some(), refused);
        }
        assert_eq!(Plain::ExFat.refuses("caf\u{e9} (1).txt".as_bytes(), 0), None);
    }
}
