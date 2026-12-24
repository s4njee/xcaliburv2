//! Reveal a literal filesystem path in Explorer, or ask the Shell for its Properties.

use std::{io, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows_sys::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::{
        Shell::{
            Common::ITEMIDLIST, GPFIDL_DEFAULT, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC,
            SHELLEXECUTEINFOW, SHGetPathFromIDListEx, SHOpenFolderAndSelectItems,
            SHParseDisplayName, ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: the guard is only created on the fresh, successfully initialized STA.
        unsafe { CoUninitialize() }
    }
}

struct Item(*mut ITEMIDLIST);
impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: this is the PIDL returned by SHParseDisplayName, owned until the call returns.
        unsafe { CoTaskMemFree(self.0.cast()) }
    }
}

pub fn show(path: &Path, properties: bool) -> io::Result<()> {
    let ordinary = crate::shell_recycle::drive_path(path)?;
    let path: Vec<_> = ordinary.as_os_str().encode_wide().chain([0]).collect();
    std::thread::spawn(move || {
        // SAFETY: this thread is new and the reserved argument is null.
        checked(unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) })?;
        let _apartment = Apartment;
        let mut item = ptr::null_mut();
        // SAFETY: path is live and NUL-terminated, item points to writable PIDL storage,
        // and no optional inputs or outputs are supplied.
        checked(unsafe {
            SHParseDisplayName(
                path.as_ptr(),
                ptr::null_mut(),
                &mut item,
                0,
                ptr::null_mut(),
            )
        })?;
        if item.is_null() {
            return Err(io::Error::other("The Windows Shell returned no item"));
        }
        let item = Item(item);
        let mut resolved = [0u16; 260];
        // SAFETY: item remains owned until this call returns and resolved is writable
        // for the stated number of UTF-16 code units.
        if unsafe {
            SHGetPathFromIDListEx(
                item.0,
                resolved.as_mut_ptr(),
                resolved.len() as u32,
                GPFIDL_DEFAULT,
            )
        } == 0
            || resolved.get(..path.len()) != Some(path.as_slice())
        {
            return Err(io::Error::other(
                "The Windows Shell did not preserve the selected path",
            ));
        }
        if properties {
            let verb: Vec<_> = "properties".encode_utf16().chain([0]).collect();
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC,
                lpVerb: verb.as_ptr(),
                lpIDList: item.0.cast(),
                nShow: SW_SHOWNORMAL,
                ..Default::default()
            };
            // SAFETY: all pointers in the initialized structure stay live for the call.
            // The properties verb uses the PIDL, with no command line or arguments.
            if unsafe { ShellExecuteExW(&mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        } else {
            // SAFETY: with zero children the Shell opens the item's parent and selects
            // the fully qualified PIDL itself. The optional array must be null.
            checked(unsafe { SHOpenFolderAndSelectItems(item.0, 0, ptr::null(), 0) })
        }
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

fn checked(status: i32) -> io::Result<()> {
    if status < 0 {
        let code = status as u32;
        if code >> 16 == 0x8007 {
            Err(io::Error::from_raw_os_error((code & 0xffff) as i32))
        } else {
            Err(io::Error::other(format!(
                "Windows Shell error 0x{code:08x}"
            )))
        }
    } else {
        Ok(())
    }
}
