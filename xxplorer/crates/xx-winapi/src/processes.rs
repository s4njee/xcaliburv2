//! What other processes there are, without opening them.

use std::collections::HashMap;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// Whether a running process says `parent` started it. Windows reuses process numbers, so this can
/// be wrong about one that outlived its own parent.
pub fn has_children(parent: u32) -> io::Result<bool> {
    let mut any = false;
    each(|entry| {
        any |= entry.th32ParentProcessID == parent && entry.th32ProcessID != parent;
    })?;
    Ok(any)
}

/// The running processes: the file name of each one's program, by its number.
pub fn names() -> io::Result<HashMap<u32, String>> {
    let mut names = HashMap::new();
    each(|entry| {
        let end = entry.szExeFile.iter().position(|&unit| unit == 0);
        let name = &entry.szExeFile[..end.unwrap_or(entry.szExeFile.len())];
        names.insert(entry.th32ProcessID, String::from_utf16_lossy(name));
    })?;
    Ok(names)
}

fn each(mut see: impl FnMut(&PROCESSENTRY32W)) -> io::Result<()> {
    // SAFETY: the call takes no pointers.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is valid, new and ours alone.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is open, and the entry is writable and says its size.
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        see(&entry);
        // SAFETY: as above.
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
        return Ok(());
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_child_is_seen_until_it_ends() {
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/c", "set /p x="])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(has_children(std::process::id()).unwrap());
        assert!(!has_children(u32::MAX).unwrap());
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}
