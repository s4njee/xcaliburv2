//! The Windows journal lock is owned by the same non-inheritable I/O handle.

use std::{fs::File, io, os::windows::io::AsRawHandle};
use windows_sys::Win32::{
    Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT},
    Storage::FileSystem::{LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx},
    System::IO::OVERLAPPED,
};

/// Lock every byte the journal can address, including ranges beyond the current end.
/// Windows releases the lock when this synchronous file handle closes or the process dies.
pub(crate) fn try_lock(file: &File) -> io::Result<()> {
    let mut flags = 0;
    let handle = file.as_raw_handle();
    // SAFETY: file keeps the handle live and flags is a writable DWORD.
    if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & HANDLE_FLAG_INHERIT != 0 {
        return Err(io::Error::other(
            "Refusing an inheritable Windows journal handle",
        ));
    }

    let mut offset = OVERLAPPED::default();
    // SAFETY: offset zero is valid and the synchronous journal handle stays open.
    // The lock must not wait for an active worker or retain this stack allocation.
    let ok = unsafe {
        LockFileEx(
            handle,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            u32::MAX,
            i32::MAX as u32,
            &mut offset,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::Directory;
    use std::{
        ffi::OsStr,
        fs::{self, OpenOptions},
        io::{Read, Seek, SeekFrom, Write},
        os::windows::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{FromRawHandle, OwnedHandle},
        },
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{
            CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INVALID_HANDLE,
            ERROR_LOCK_VIOLATION, HANDLE,
        },
        Security::SECURITY_ATTRIBUTES,
        Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE},
        System::Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateEventW, CreateProcessW, GetCurrentProcess,
            PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
        },
    };

    #[test]
    fn native_journal_lock_rejects_a_second_lock_and_blocks_reads_until_close() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = Directory::open_verbatim(&fs::canonicalize(temp.path())?)?;
        let name = OsStr::new("journal");
        let mut journal = directory.open_journal(name, true)?;
        journal.write_all(b"locked data")?;
        let mut probe = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .open(temp.path().join(name))?;
        assert_eq!(
            try_lock(&probe).unwrap_err().raw_os_error(),
            Some(ERROR_LOCK_VIOLATION as i32)
        );
        assert_eq!(
            probe.read(&mut [0]).unwrap_err().raw_os_error(),
            Some(ERROR_LOCK_VIOLATION as i32)
        );
        assert!(directory.open_journal(name, false).is_err());
        drop(journal);
        try_lock(&probe)?;
        probe.seek(SeekFrom::Start(0))?;
        let mut content = Vec::new();
        probe.read_to_end(&mut content)?;
        assert_eq!(content, b"locked data");
        drop(probe);
        directory.open_journal(name, false)?;
        Ok(())
    }

    struct SuspendedChild {
        process: OwnedHandle,
        _thread: OwnedHandle,
    }

    impl SuspendedChild {
        fn inherit() -> io::Result<Self> {
            let exe: Vec<_> = std::env::current_exe()?
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            let start = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                ..Default::default()
            };
            let mut child = PROCESS_INFORMATION::default();
            // SAFETY: only create this known fixture binary in a suspended state. All
            // buffers are valid, parameters are default, and the two results are owned.
            let ok = unsafe {
                CreateProcessW(
                    exe.as_ptr(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    1,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW,
                    ptr::null(),
                    ptr::null(),
                    &start,
                    &mut child,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: both handles are the new owned outputs of this successful call.
            Ok(unsafe {
                Self {
                    process: OwnedHandle::from_raw_handle(child.hProcess),
                    _thread: OwnedHandle::from_raw_handle(child.hThread),
                }
            })
        }

        fn inherited_same_object(&self, handle: HANDLE) -> io::Result<bool> {
            let mut copied = ptr::null_mut();
            // SAFETY: the fixture child remains live and suspended; the parent pseudo-handle
            // and the child process handle are valid. Do not close or modify its handle slots.
            let ok = unsafe {
                DuplicateHandle(
                    self.process.as_raw_handle(),
                    handle,
                    GetCurrentProcess(),
                    &mut copied,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return if error.raw_os_error() == Some(ERROR_INVALID_HANDLE as i32) {
                    Ok(false)
                } else {
                    Err(error)
                };
            }
            // SAFETY: only the newly duplicated handle is owned and closed by this guard.
            let copy = unsafe { OwnedHandle::from_raw_handle(copied) };
            // SAFETY: the duplicated handle and original parent handle are both live here.
            Ok(unsafe { CompareObjectHandles(copy.as_raw_handle(), handle) } != 0)
        }
    }

    impl Drop for SuspendedChild {
        fn drop(&mut self) {
            // SAFETY: this is exclusively the suspended fixture child we created above.
            unsafe {
                TerminateProcess(self.process.as_raw_handle(), 0);
                WaitForSingleObject(self.process.as_raw_handle(), 5000);
            }
        }
    }

    #[test]
    fn a_child_that_inherits_handles_does_not_inherit_the_journal_or_pinned_entry() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let dir = Directory::open_verbatim(&fs::canonicalize(temp.path())?)?;
        let name = OsStr::new("journal");
        let journal = dir.open_journal(name, true)?;
        let metadata = dir.open_entry(name)?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: 1,
            ..Default::default()
        };
        // SAFETY: create an unnamed test-only event with an explicitly inheritable handle.
        let sentinel = unsafe { CreateEventW(&attrs, 0, 0, ptr::null()) };
        if sentinel.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful CreateEventW returned a new owned handle.
        let sentinel = unsafe { OwnedHandle::from_raw_handle(sentinel) };
        let child = SuspendedChild::inherit()?;
        assert!(
            child.inherited_same_object(sentinel.as_raw_handle())?,
            "test must allow real inheritance"
        );
        assert!(!child.inherited_same_object(journal.as_raw_handle())?);
        assert!(!child.inherited_same_object(metadata.0.as_raw_handle())?);
        drop(metadata);
        drop(journal);
        // The still-live child must not prolong the parent's lock/share reservation.
        dir.open_journal(name, false)?;
        Ok(())
    }
}
