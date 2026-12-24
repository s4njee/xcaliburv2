//! What a path's volume says about itself, asked without opening the item.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW};

/// `DRIVE_REMOTE` of `GetDriveTypeW`.
const REMOTE: u32 = 4;

fn wide(text: &std::ffi::OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

/// Bytes the user may still write in `folder`, their quota counted, and the volume's size.
pub fn free_space(folder: &Path) -> io::Result<(u64, u64)> {
    let path = wide(folder.as_os_str())?;
    let (mut free, mut total) = (0, 0);
    // SAFETY: `path` is NUL-terminated, both results outlive the call, and the third may be null.
    let done = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, null_mut()) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((free, total))
}

/// Whether `path` is on another computer: a network path, or a drive letter given to one. The
/// other computer isn't asked.
pub fn is_remote(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` is NUL-terminated and outlives the call.
            unsafe { GetDriveTypeW(root.as_ptr()) == REMOTE }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_temporary_folder_has_space_and_shares_are_remote() {
        let folder = std::env::temp_dir();
        let (free, total) = free_space(&folder).unwrap();
        assert!(free > 0 && free <= total);
        assert!(!is_remote(&folder));
        assert!(is_remote(Path::new(r"\\server\share\folder")));
        assert!(is_remote(Path::new(r"\\?\UNC\server\share")));
        assert!(!is_remote(Path::new("relative")));
        assert!(free_space(&folder.join("not there")).is_err());
    }
}
