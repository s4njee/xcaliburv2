//! Windows' own dialogs for a drive: Format, and the Tools page of its Properties, which checks
//! and optimizes it. Windows asks before it changes anything, and for an administrator where it
//! needs one.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, Prefix};
use std::{io, ptr};

use windows_sys::Win32::Foundation::{HWND, POINT};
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
pub(crate) fn letter(drive: &Path) -> io::Result<u32> {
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
    let root = [b'A' as u16 + letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: a string that ends with NUL.
    matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_REMOVABLE | DRIVE_FIXED
    )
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

/// Show Windows' Format dialog for `drive` (such as `E:\`), and wait until it is closed.
pub fn format(drive: &Path) -> io::Result<Formatted> {
    let letter = letter(drive)?;
    on_its_own(move || {
        let owner = Owner::new()?;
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
}
