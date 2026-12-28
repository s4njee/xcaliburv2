//! How a folder spells an item's name.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, Prefix};
use std::ptr::null;

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, SetFileAttributesW,
    WIN32_FIND_DATAW,
};

/// The name the item at `path` has in its folder: "Notes" for "notes", and the long name for a
/// short one ("PROGRA~1"). The item isn't opened.
pub fn on_disk(path: &Path) -> io::Result<OsString> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Asking for a pattern would find another item.
    let pattern = |c| b"*?<>\"".map(u16::from).contains(&c);
    let mut wide = verbatim(path);
    if name.encode_wide().any(pattern) || wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    let mut found = WIN32_FIND_DATAW::default();
    // SAFETY: `wide` is NUL-terminated, `found` is what this level writes, and there is no filter.
    let search = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            (&raw mut found).cast(),
            FindExSearchNameMatch,
            null(),
            0,
        )
    };
    if search == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a search handle from the call above, closed once.
    unsafe { FindClose(search) };
    let name = &found.cFileName;
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok(OsString::from_wide(&name[..end]))
}

/// Set the attributes of the item at `path`, which may be a long one.
pub fn set_attributes(path: &Path, attributes: u32) -> io::Result<()> {
    let mut wide = verbatim(path);
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    if unsafe { SetFileAttributesW(wide.as_ptr(), attributes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `path` in the form that isn't cut off at 260 characters or changed on the way (a name may end
/// in a dot or a space), when it's an absolute one.
pub(crate) fn verbatim(path: &Path) -> Vec<u16> {
    let as_given = || path.as_os_str().encode_wide().collect();
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return as_given();
    };
    if parts.next() != Some(Component::RootDir) {
        return as_given();
    }
    let mut out = OsString::from(r"\\?\");
    match prefix.kind() {
        Prefix::Disk(_) => out.push(prefix.as_os_str()),
        Prefix::UNC(server, share) => {
            for part in [OsStr::new(r"UNC\"), server, OsStr::new(r"\"), share] {
                out.push(part);
            }
        }
        _ => return as_given(),
    }
    // Without a last backslash `\\?\D:` is the drive as a device, not the folder at its top.
    if parts.clone().next().is_none() {
        out.push(r"\");
    }
    for part in parts {
        out.push(r"\");
        out.push(part.as_os_str());
    }
    out.encode_wide().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_says_how_it_spells_a_name() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| folder.path().join(name);
        std::fs::write(at("Notes.txt"), "").unwrap();
        assert_eq!(on_disk(&at("nOTES.TXT")).unwrap(), "Notes.txt");
        assert_eq!(on_disk(&at("Notes.txt")).unwrap(), "Notes.txt");
        assert!(on_disk(&at("Notes")).is_err());
        assert!(on_disk(&at("*")).is_err());
        let deep = at(&"d".repeat(200)).join("e".repeat(200));
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(on_disk(&deep).unwrap(), "e".repeat(200).as_str());
    }

    #[test]
    fn long_paths_keep_their_meaning() {
        let text = |path: &str| String::from_utf16(&verbatim(Path::new(path))).unwrap();
        assert_eq!(text(r"C:\a\b. "), r"\\?\C:\a\b. ");
        assert_eq!(text(r"C:/a/b"), r"\\?\C:\a\b");
        assert_eq!(text(r"\\server\share\a"), r"\\?\UNC\server\share\a");
        assert_eq!(text(r"\\?\C:\a"), r"\\?\C:\a");
        assert_eq!(text(r"C:\"), r"\\?\C:\");
        assert_eq!(text(r"\\server\share\"), r"\\?\UNC\server\share\");
        assert_eq!(text("a"), "a");
        assert_eq!(text("C:a"), "C:a");
    }
}
