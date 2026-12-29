//! What a path's volume says about itself, asked without opening the item.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_UNRECOGNIZED_VOLUME;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, QueryDosDeviceW, SetVolumeLabelW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode,
};
use windows_sys::Win32::System::SystemServices::FILE_READ_ONLY_VOLUME;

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
    let mut path = crate::names::verbatim(folder);
    if path.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    path.push(0);
    let (mut free, mut total) = (0, 0);
    // SAFETY: `path` is NUL-terminated, both results outlive the call, and the third may be null.
    let done = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, null_mut()) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((free, total))
}

/// Where the volume that holds `path` begins: a drive, a share, or the folder that a drive is
/// mounted in. Links on the way are followed, so `path` has to be there. Two paths on one volume
/// get the same answer.
pub fn root_of(path: &Path) -> io::Result<PathBuf> {
    let real = wide(crate::file_identity::real_path(path)?.as_os_str())?;
    // The root is no longer than the path, but for a last backslash.
    let mut root = vec![0; real.len() + 2];
    // SAFETY: `real` is NUL-terminated and `root` as long as it is said to be.
    let found = unsafe { GetVolumePathNameW(real.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if found == 0 {
        return Err(io::Error::last_os_error());
    }
    let end = root.iter().position(|&unit| unit == 0);
    root.truncate(end.unwrap_or(root.len()));
    Ok(OsString::from_wide(&root).into())
}

/// Name the volume of drive `letter`; empty for no name. Windows lets only an administrator name a
/// disk that isn't removable.
pub fn set_label(letter: char, label: &str) -> io::Result<()> {
    let (root, label) = (format!("{letter}:\\"), wide(label.as_ref())?);
    let root = wide(root.as_ref())?;
    // SAFETY: both strings end in NUL and outlive the call.
    if unsafe { SetVolumeLabelW(root.as_ptr(), label.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether `path` is on another computer: a network path, or a drive letter given to one. The
/// other computer isn't asked. A drive that a program makes counts too ([`is_unnamed`]): what is
/// behind it can be as far away.
pub fn is_remote(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` is NUL-terminated and outlives the call.
            unsafe { GetDriveTypeW(root.as_ptr()) == REMOTE || is_unnamed(letter) }
        }
        _ => false,
    }
}

/// Whether the drive `letter` has no `\\?\Volume{…}\` name: a program shows something there as a
/// disk, as rclone does through WinFsp. Windows doesn't know the drive again, so it is worked with
/// as a server's is.
pub fn is_unnamed(letter: u8) -> bool {
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    let mut name = [0; 64];
    // SAFETY: `root` is NUL-terminated and `name` as long as it is said to be.
    let named = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    if named != 0 {
        return false;
    }
    // One made by `subst` is a folder of another drive, and leads there.
    device(letter).is_some_and(|device| !device.starts_with(&wide_text(r"\??\")))
}

/// What the drive `letter` stands for inside Windows, such as `\Device\HarddiskVolume3`.
fn device(letter: u8) -> Option<Vec<u16>> {
    let letter = [u16::from(letter), u16::from(b':'), 0];
    let mut target = [0; 1024];
    // SAFETY: `letter` is NUL-terminated and `target` as long as it is said to be.
    let length =
        unsafe { QueryDosDeviceW(letter.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    let end = target.iter().position(|&unit| unit == 0)?;
    (length != 0 && end != 0).then(|| target[..end].to_vec())
}

fn wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `\\?\X:\folder` for `\Device\…\folder`, the path of an item on a drive that a program makes.
pub(crate) fn with_letter(path: &Path) -> Option<PathBuf> {
    let path: Vec<u16> = path.as_os_str().encode_wide().collect();
    let mask = letters();
    (b'A'..=b'Z')
        .filter(|letter| mask & (1 << (letter - b'A')) != 0)
        .find_map(|letter| {
            let rest = path.strip_prefix(&device(letter)?[..])?;
            (rest.first() == Some(&u16::from(b'\\')) && is_unnamed(letter)).then(|| {
                let mut found = wide_text(&format!(r"\\?\{}:", char::from(letter)));
                found.extend_from_slice(rest);
                OsString::from_wide(&found).into()
            })
        })
}

/// What kind of drive a letter stands for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Optical,
    Remote,
    Ram,
}

/// A drive letter in use, `C:\` and so on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriveLetter {
    pub letter: char,
    pub kind: DriveKind,
    /// What is in it. None for an empty card reader, and for another computer's drive, which
    /// isn't asked.
    pub volume: Option<VolumeInfo>,
    /// Why Windows can't open what is in it.
    pub closed: Option<Closed>,
}

/// Something is in the drive, but Windows doesn't show its files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Closed {
    /// Encrypted with BitLocker, and not unlocked.
    Locked,
    /// Not formatted, or for another system.
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VolumeInfo {
    pub label: String,
    pub filesystem: String,
    pub read_only: bool,
    /// `\\?\Volume{…}\`, which stays when the letter changes.
    pub name: Option<String>,
}

/// The letters in use, a bit each from A. Quick.
pub fn letters() -> u32 {
    // SAFETY: the call takes nothing.
    unsafe { GetLogicalDrives() }
}

/// The drives with a letter, in order. A slow drive is waited for.
pub fn drive_letters() -> Vec<DriveLetter> {
    let mask = letters();
    (0..26_u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .filter_map(|bit| {
            let letter = char::from(b'A' + bit);
            let root = [letter as u16, u16::from(b':'), u16::from(b'\\'), 0];
            // SAFETY: `root` is NUL-terminated and outlives the call.
            let kind = match unsafe { GetDriveTypeW(root.as_ptr()) } {
                2 => DriveKind::Removable,
                3 => DriveKind::Fixed,
                REMOTE => DriveKind::Remote,
                5 => DriveKind::Optical,
                6 => DriveKind::Ram,
                _ => return None,
            };
            let (volume, closed) = match kind {
                DriveKind::Remote => (None, None),
                _ => match volume_info(&root) {
                    Ok(volume) => (Some(volume), None),
                    Err(error) => (None, closed(&error)),
                },
            };
            Some(DriveLetter {
                letter,
                kind,
                volume,
                closed,
            })
        })
        .collect()
}

/// Whether the drive is locked with BitLocker.
pub fn is_locked(letter: char) -> bool {
    let root = [letter as u16, u16::from(b':'), u16::from(b'\\'), 0];
    volume_info(&root).is_err_and(|error| closed(&error) == Some(Closed::Locked))
}

/// An empty drive is not closed.
fn closed(error: &io::Error) -> Option<Closed> {
    // FVE_E_LOCKED_VOLUME
    const LOCKED: u32 = 0x8031_0000;
    match error.raw_os_error()? as u32 {
        LOCKED => Some(Closed::Locked),
        ERROR_UNRECOGNIZED_VOLUME => Some(Closed::Unknown),
        _ => None,
    }
}

/// `root` ends in NUL.
pub(crate) fn volume_info(root: &[u16]) -> io::Result<VolumeInfo> {
    let text = |wide: &[u16]| {
        let end = wide.iter().position(|&unit| unit == 0);
        String::from_utf16_lossy(&wide[..end.unwrap_or(wide.len())])
    };
    let (mut label, mut filesystem, mut name) = ([0; 261], [0; 261], [0; 64]);
    let (mut flags, mut before) = (0, 0);
    // SAFETY: `root` is NUL-terminated, every buffer is as long as it is said to be, and the
    // results that aren't wanted may be null. The error mode is this thread's, and is put back:
    // without it an empty card reader would show Windows' own "no disk" message.
    let found = unsafe {
        SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX, &mut before);
        let found = GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            null_mut(),
            null_mut(),
            &mut flags,
            filesystem.as_mut_ptr(),
            filesystem.len() as u32,
        );
        // Before anything else changes it.
        let error = (found == 0).then(io::Error::last_os_error);
        SetThreadErrorMode(before, null_mut());
        error
    };
    if let Some(error) = found {
        return Err(error);
    }
    // SAFETY: as above.
    let named = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32)
    };
    Ok(VolumeInfo {
        label: text(&label),
        filesystem: text(&filesystem),
        read_only: flags & FILE_READ_ONLY_VOLUME != 0,
        name: (named != 0).then(|| text(&name)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_drive_has_a_letter_and_a_filesystem() {
        let system = std::env::var("SystemDrive").unwrap();
        let drives = drive_letters();
        let drive = (drives.iter())
            .find(|drive| system.starts_with(drive.letter))
            .unwrap();
        assert_eq!(drive.kind, DriveKind::Fixed);
        let volume = drive.volume.as_ref().unwrap();
        assert_eq!(volume.filesystem, "NTFS");
        assert!(!volume.read_only);
        assert!(volume.name.as_ref().unwrap().starts_with(r"\\?\Volume{"));
    }

    #[test]
    fn a_closed_drive_is_told_from_an_empty_one() {
        let of = |code: u32| closed(&io::Error::from_raw_os_error(code as i32));
        assert_eq!(of(0x8031_0000), Some(Closed::Locked));
        assert_eq!(of(1005), Some(Closed::Unknown));
        // Not ready, as an empty card reader.
        assert_eq!(of(21), None);
        let system = std::env::var("SystemDrive").unwrap();
        assert!(!is_locked(system.chars().next().unwrap()));
    }

    #[test]
    fn a_folder_with_a_very_long_path_has_space() {
        let folder = tempfile::tempdir().unwrap();
        let deep = folder.path().join("d".repeat(200)).join("e".repeat(200));
        std::fs::create_dir_all(&deep).unwrap();
        assert!(free_space(&deep).unwrap().0 > 0);
    }

    #[test]
    fn the_temporary_folder_has_space_and_shares_are_remote() {
        let folder = std::env::temp_dir();
        let (free, total) = free_space(&folder).unwrap();
        assert!(free > 0 && free <= total);
        assert!(!is_remote(&folder));
        assert!(is_remote(Path::new(r"\\server\share\folder")));
        assert!(is_remote(Path::new(r"\\?\UNC\server\share")));
        assert!(!is_remote(Path::new("relative")));
        let system = std::env::var("SystemDrive").unwrap();
        assert!(!is_unnamed(system.as_bytes()[0]));
        assert!(free_space(&folder.join("not there")).is_err());
        let root = root_of(&folder).unwrap();
        assert_eq!(root.components().count(), 2);
        assert_eq!(free_space(&root).unwrap().1, total);
        assert!(root_of(&folder.join("not there")).is_err());
    }
}
