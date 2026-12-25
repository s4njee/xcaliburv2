//! Reveal a literal filesystem path in Explorer, or ask the Shell for its Properties.

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};
use windows_sys::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    UI::{
        Shell::{
            Common::ITEMIDLIST, GPFIDL_DEFAULT, OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO,
            SEE_MASK_IDLIST, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW,
            SHGetPathFromIDListEx, SHOpenFolderAndSelectItems, SHOpenWithDialog,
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

/// `path` as the Shell takes it, on a drive or a share. Names it would read as another item's (a dot
/// or space at the end) are refused.
pub(crate) fn ordinary(path: &Path) -> io::Result<PathBuf> {
    let refused = || io::Error::new(io::ErrorKind::Unsupported, "Windows can't open this name");
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(refused());
    };
    let mut plain = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            OsString::from(format!("{}:", char::from(letter)))
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            let mut root = OsString::from(r"\\");
            root.push(server);
            root.push(r"\");
            root.push(share);
            root
        }
        _ => return Err(refused()),
    };
    if !path.is_absolute() {
        return Err(refused());
    }
    for part in parts {
        let Component::Normal(name) = part else {
            continue;
        };
        let last = name.as_encoded_bytes().last();
        if !crate::file_identity::valid_component(name) || matches!(last, Some(b'.' | b' ')) {
            return Err(refused());
        }
        plain.push(r"\");
        plain.push(name);
    }
    Ok(plain.into())
}

/// The folder Explorer opens for a name such as `shell:startup`, or `shell:downloads\\sub`. Some
/// aren't on a disk, as the Recycle Bin.
pub fn named_folder(name: &str) -> io::Result<PathBuf> {
    if name.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    std::thread::spawn(move || {
        // SAFETY: this thread is new and the reserved argument is null.
        checked(unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) })?;
        let _apartment = Apartment;
        let mut item = ptr::null_mut();
        // SAFETY: the name is live and NUL-terminated, and item points to writable storage.
        let parsed = unsafe {
            SHParseDisplayName(
                name.as_ptr(),
                ptr::null_mut(),
                &mut item,
                0,
                ptr::null_mut(),
            )
        };
        if parsed < 0 || item.is_null() {
            return Err(io::Error::other("Windows knows no folder of this name"));
        }
        let item = Item(item);
        let mut path = [0u16; 1024];
        // SAFETY: the item is owned until this returns, and the buffer is as long as it says.
        let found = unsafe {
            SHGetPathFromIDListEx(item.0, path.as_mut_ptr(), path.len() as u32, GPFIDL_DEFAULT)
        };
        let length = path.iter().position(|&unit| unit == 0).unwrap_or(0);
        if found == 0 || length == 0 {
            return Err(io::Error::other("This isn't a folder on a disk"));
        }
        Ok(PathBuf::from(OsString::from_wide(&path[..length])))
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

/// Open a file as Explorer does: with its app, or by running it, after the system's own warnings.
/// It runs in its own folder and gets no arguments.
pub fn open(path: &Path) -> io::Result<()> {
    let path = ordinary(path)?;
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let folder = wide(path.parent().unwrap_or(&path));
    let path = wide(&path);
    std::thread::spawn(move || {
        // SAFETY: this thread is new and the reserved argument is null.
        checked(unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) })?;
        let _apartment = Apartment;
        let mut item = ptr::null_mut();
        // The item itself, not its name: for a name that is gone the Shell would try `NAME.exe`.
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
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_IDLIST | SEE_MASK_NOASYNC,
            lpIDList: item.0.cast(),
            lpDirectory: folder.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        // SAFETY: the item, the folder's NUL-terminated name and the structure stay live for the
        // call.
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let error = io::Error::last_os_error();
            // The user said no to one of Windows' own questions.
            if error.raw_os_error() != Some(windows_sys::Win32::Foundation::ERROR_CANCELLED as i32)
            {
                return Err(error);
            }
        }
        Ok(())
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

/// Windows' own window of apps for a file, which then opens it with the one picked. Closing the
/// window is not an error.
pub fn choose_app(path: &Path) -> io::Result<()> {
    const CANCELLED: i32 = 0x8007_04C7_u32 as i32;
    let path = ordinary(path)?;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    std::thread::spawn(move || {
        // SAFETY: this thread is new and the reserved argument is null.
        checked(unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) })?;
        let _apartment = Apartment;
        let info = OPENASINFO {
            pcszFile: path.as_ptr(),
            pcszClass: ptr::null(),
            oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC,
        };
        // SAFETY: the NUL-terminated name and the structure stay live for the call, and a null
        // window means no owner.
        match unsafe { SHOpenWithDialog(ptr::null_mut(), &info) } {
            CANCELLED => Ok(()),
            status => checked(status),
        }
    })
    .join()
    .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

pub(crate) fn checked(status: i32) -> io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_gets_ordinary_names_only() {
        let of = |path: &str| ordinary(Path::new(path)).ok();
        assert_eq!(of(r"\\?\C:\a\100%.txt"), Some(r"C:\a\100%.txt".into()));
        assert_eq!(of(r"\\?\UNC\nas\s\a.txt"), Some(r"\\nas\s\a.txt".into()));
        assert_eq!(of(r"\\nas\s\a.txt"), Some(r"\\nas\s\a.txt".into()));
        for refused in [
            r"a.txt",
            r"C:a.txt",
            r"\\?\C:\a.",
            r"\\?\C:\a \b",
            r"\\.\pipe\x",
        ] {
            assert_eq!(of(refused), None, "{refused}");
        }
    }

    #[test]
    fn names_that_explorer_knows_are_folders() {
        let folder =
            |name: &str| named_folder(name).map(|path| path.to_string_lossy().to_lowercase());
        assert!(
            folder("shell:startup")
                .unwrap()
                .ends_with(r"\start menu\programs\startup")
        );
        let windows = std::env::var("windir").unwrap().to_lowercase();
        assert_eq!(folder("shell:Windows").unwrap(), windows);
        assert_eq!(
            folder(r"shell:windows\system32").unwrap(),
            format!(r"{windows}\system32")
        );
        for none in ["shell:RecycleBinFolder", "shell:xxplorer-none", "shell:"] {
            assert!(named_folder(none).is_err(), "{none}");
        }
    }

    /// Runs a script of its own in its own folder; a missing one doesn't become its neighbour.
    #[test]
    fn a_script_runs_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("two words.cmd");
        std::fs::write(&script, "@echo off\r\necho ran> ran.txt\r\n").unwrap();
        assert!(open(&dir.path().join("two words")).is_err());
        open(&script).unwrap();
        let ran = dir.path().join("ran.txt");
        let start = std::time::Instant::now();
        while !std::fs::read(&ran).is_ok_and(|text| text.starts_with(b"ran")) {
            assert!(start.elapsed().as_secs() < 30, "it never ran");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // Let it end, so its folder can be deleted.
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
