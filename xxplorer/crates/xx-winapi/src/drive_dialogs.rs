//! Windows' own dialogs for a drive: Format, and the Tools page of its Properties, which checks
//! and optimizes it. Windows asks before it changes anything, and for an administrator where it
//! needs one.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::{io, ptr};

use windows_sys::Win32::Foundation::{ERROR_UNRECOGNIZED_VOLUME, HWND, POINT};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows_sys::Win32::UI::Shell::{
    SHFMT_CANCEL, SHFMT_ERROR, SHFMT_ID_DEFAULT, SHFMT_NOFORMAT, SHFormatDrive, SHOP_FILEPATH,
    SHObjectProperties,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetCursorPos, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::drive_health::{disk_numbers, mount_volume, open_volume};
use crate::known_folders::KnownFolder;
use crate::volumes::{root_of, volume_info, volume_name};

/// What became of [`format()`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Formatted {
    Done,
    /// It was closed, or Windows failed, and said so itself. It doesn't tell the two apart.
    Not,
    /// Windows says that this drive can't be formatted.
    Refused,
}

/// The number of a drive's letter, for the drive itself and no folder on it.
fn letter(drive: &Path) -> io::Result<u32> {
    let mut parts = drive.components();
    let letter = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter.to_ascii_uppercase(),
            _ => 0,
        },
        _ => 0,
    };
    let alone = matches!(
        (parts.next(), parts.next()),
        (Some(Component::RootDir), None)
    );
    if !letter.is_ascii_uppercase() || !alone {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "This drive has no letter",
        ));
    }
    Ok(u32::from(letter - b'A'))
}

/// Whether Windows can check or optimize it: a disk or a stick with a letter.
pub fn has_tools(drive: &Path) -> bool {
    let Ok(letter) = letter(drive) else {
        return false;
    };
    let root = letter_root(letter);
    // SAFETY: a string that ends with NUL.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_REMOVABLE | DRIVE_FIXED
    )
}

fn letter_root(letter: u32) -> [u16; 4] {
    [b'A' as u16 + letter as u16, b':' as u16, b'\\' as u16, 0]
}

fn require_volume(root: &[u16; 4], selected_name: &str) -> io::Result<String> {
    let live = volume_name(root)?;
    if !live.eq_ignore_ascii_case(selected_name) {
        return Err(io::Error::other(
            "The drive letter now refers to a different volume",
        ));
    }
    Ok(live)
}

fn check_format_target(drive: &Path, letter: u32, selected_name: &str) -> io::Result<()> {
    if !has_tools(drive) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Format requires a local disk",
        ));
    }
    let root = letter_root(letter);
    let live = require_volume(&root, selected_name)?;
    let system = root_of(&KnownFolder::Windows.path()?)?;
    let system = mount_volume(&system)
        .ok_or_else(|| io::Error::other("Couldn't identify the disk that runs Windows"))?;
    let target = live
        .strip_suffix('\\')
        .ok_or_else(|| io::Error::other("Windows didn't return a volume device path"))?;
    let system_disks = disk_numbers(&open_volume(&system)?)?;
    let target_disks = disk_numbers(&open_volume(target.as_ref())?)?;
    if system_disks.is_empty() || target_disks.is_empty() {
        return Err(io::Error::other(
            "Couldn't identify the disks backing both volumes",
        ));
    }
    if target_disks.iter().any(|disk| system_disks.contains(disk)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "This disk runs Windows",
        ));
    }
    match volume_info(&root) {
        Ok(info) if info.read_only => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The volume is read-only",
            ));
        }
        Ok(_) => {}
        Err(error) if error.raw_os_error() == Some(ERROR_UNRECOGNIZED_VOLUME as i32) => {}
        Err(error) => return Err(error),
    }
    require_volume(&root, selected_name)?;
    Ok(())
}

/// Windows wants an owner for the dialog, and puts it beside that. One of another thread would
/// stand still for as long as the dialog is open.
struct Owner(HWND);

impl Owner {
    fn new() -> io::Result<Self> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let mut at = POINT::default();
        // SAFETY: a live class name and output, and a hidden window without a parent or data.
        let window = unsafe {
            GetCursorPos(&mut at);
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                at.x,
                at.y,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null::<c_void>(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(window))
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: this thread made the window.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Run `dialog` on a thread of its own, as dialogs of the Shell want it.
fn on_its_own<T: Send + 'static>(
    dialog: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    std::thread::spawn(move || {
        // SAFETY: this thread is new, and what succeeded is undone at its end.
        let com = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if com < 0 {
            return Err(io::Error::from_raw_os_error(com));
        }
        let result = dialog();
        // SAFETY: as above.
        unsafe { CoUninitialize() };
        result
    })
    .join()
    .map_err(|_| io::Error::other("The Windows dialog failed"))?
}

/// Show Windows' Format dialog for the selected volume, and wait until it is closed.
pub fn format(drive: &Path, selected_name: &str) -> io::Result<Formatted> {
    let letter = letter(drive)?;
    let drive = drive.to_owned();
    let selected_name = selected_name.to_owned();
    on_its_own(move || {
        let owner = Owner::new()?;
        check_format_target(&drive, letter, &selected_name)?;
        // SAFETY: a live window of this thread.
        let result = unsafe { SHFormatDrive(owner.0, letter, SHFMT_ID_DEFAULT, 0) };
        match result {
            SHFMT_CANCEL | SHFMT_ERROR => Ok(Formatted::Not),
            SHFMT_NOFORMAT => Ok(Formatted::Refused),
            _ => Ok(Formatted::Done),
        }
    })
}

/// Show Windows' Properties for `drive`, open at the page Tools: Check and Optimize. In a language
/// where that page has another name, they open at the first page.
pub fn tools(drive: &Path) -> io::Result<()> {
    letter(drive)?;
    if !has_tools(drive) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows drive tools require a local disk",
        ));
    }
    let drive: Vec<u16> = drive.as_os_str().encode_wide().chain([0]).collect();
    on_its_own(move || {
        let page: Vec<u16> = "Tools\0".encode_utf16().collect();
        // SAFETY: strings that end with NUL. The dialog needs no owner, and lives on a thread that
        // Windows makes for it.
        let shown = unsafe {
            SHObjectProperties(
                ptr::null_mut(),
                SHOP_FILEPATH as u32,
                drive.as_ptr(),
                page.as_ptr(),
            )
        };
        if shown == 0 {
            return Err(io::Error::other("Windows couldn't show it"));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_drive_with_a_letter_is_taken() {
        assert_eq!(letter(Path::new(r"C:\")).unwrap(), 2);
        assert_eq!(letter(Path::new(r"\\?\e:\")).unwrap(), 4);
        for other in [
            "",
            "E:",
            r"E:\folder",
            r"\\server\share\",
            "/",
            r"\\?\Volume{1}\",
        ] {
            assert!(letter(Path::new(other)).is_err(), "{other}");
        }
    }

    #[test]
    fn format_refuses_a_stale_selection_and_the_windows_disk() {
        let root = root_of(&KnownFolder::Windows.path().unwrap()).unwrap();
        let number = letter(&root).unwrap();
        let name = volume_name(&letter_root(number)).unwrap();
        let stale = check_format_target(&root, number, "different volume").unwrap_err();
        assert!(stale.to_string().contains("different volume"));
        let system = check_format_target(&root, number, &name).unwrap_err();
        assert_eq!(system.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(system.to_string(), "This disk runs Windows");
    }
}
