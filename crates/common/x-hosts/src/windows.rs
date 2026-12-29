//! Windows process handles and user-private SSH options.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, LocalFree};
#[cfg(feature = "leases")]
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorControl, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID,
    SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, READ_CONTROL,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
#[cfg(feature = "leases")]
use windows_sys::Win32::{
    Storage::FileSystem::SYNCHRONIZE,
    System::Threading::{OpenProcess, WaitForSingleObject},
};

#[cfg(feature = "leases")]
pub(super) fn process_runs(pid: u32) -> bool {
    // No inheritance. A denied query is inconclusive, so the lease keeps its expiry.
    let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return io::Error::last_os_error().raw_os_error() != Some(ERROR_INVALID_PARAMETER as i32);
    }
    // SAFETY: OpenProcess returned a new owned handle with SYNCHRONIZE access.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    // A process handle becomes signalled on termination, even before the parent reaps it.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) != WAIT_OBJECT_0 }
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Only Windows APIs returning LocalAlloc buffers initialize this pointer.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Creates a directory with a protected DACL and refuses an existing directory with a different
/// owner or ACL. This is called for one child of the user's local application data directory.
pub(super) fn private_dir(path: &Path) -> io::Result<()> {
    // SAFETY: Output points to an initialized HANDLE slot, and a successful call returns ownership.
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    // SAFETY: The zero-length query only writes the required buffer size.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut user = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    // SAFETY: This aligned buffer holds the reported byte count and the returned TOKEN_USER.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut sid_text = null_mut();
    // SAFETY: The SID is inside the live TokenUser buffer. The returned string is NUL terminated.
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _sid_text = LocalAllocation(sid_text.cast());
    let sid_length = (0..)
        .find(|index| unsafe { *sid_text.add(*index) == 0 })
        .unwrap();
    let sid_string =
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_text, sid_length) });
    let sddl: Vec<u16> = format!("O:{sid_string}D:P(A;OICI;FA;;;{sid_string})")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = LocalAllocation(null_mut());
    // SAFETY: The input is terminated and the output receives a LocalAlloc descriptor.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor.0,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SSH options directory",
        ));
    }
    name.push(0);
    // SAFETY: The path and initialized security attributes live through the directory creation.
    if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
            return Err(error);
        }
    }
    check_directory(path, sid)
}

fn check_directory(path: &Path, sid: PSID) -> io::Result<()> {
    let refused = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH options directory is not private to this user",
        )
    };
    let directory = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_GENERIC_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(refused());
    }
    let mut owner = null_mut();
    let mut acl: *mut ACL = null_mut();
    let mut descriptor = LocalAllocation(null_mut());
    // SAFETY: The file handle is live. The owner and DACL point into the returned descriptor.
    let result = unsafe {
        GetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor.0,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let mut control = 0;
    let mut revision = 0;
    let mut ace = null_mut();
    // SAFETY: The descriptor, parsed ACL and user SID remain live through these queries.
    let private = unsafe {
        !owner.is_null()
            && EqualSid(owner, sid) != 0
            && GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) != 0
            && control & SE_DACL_PROTECTED != 0
            && !acl.is_null()
            && (*acl).AceCount == 1
            && GetAce(acl, 0, &mut ace) != 0
            && !ace.is_null()
            && private_ace(ace, sid)
    };
    if !private {
        return Err(refused());
    }
    Ok(())
}

unsafe fn private_ace(ace: *mut c_void, sid: PSID) -> bool {
    use windows_sys::Win32::Security::{ACE_HEADER, CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE};
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

    // SAFETY: GetAce returned a live ACE. Its type must be checked before reading its body.
    let header = unsafe { &*ace.cast::<ACE_HEADER>() };
    if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
        || u32::from(header.AceFlags) != CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
        || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
    {
        return false;
    }
    // SAFETY: This is a standard allow ACE, with an inline SID extending beyond SidStart.
    let body = ace.cast::<ACCESS_ALLOWED_ACE>();
    unsafe {
        (*body).Mask == FILE_ALL_ACCESS && EqualSid((&raw mut (*body).SidStart).cast(), sid) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_directory_can_be_reopened_and_refuses_an_inherited_acl() {
        let root = tempfile::tempdir().unwrap();
        let private = root.path().join("private");
        private_dir(&private).unwrap();
        std::fs::write(private.join("options"), b"keep").unwrap();
        private_dir(&private).unwrap();
        assert_eq!(std::fs::read(private.join("options")).unwrap(), b"keep");

        let ordinary = root.path().join("ordinary");
        std::fs::create_dir(&ordinary).unwrap();
        assert_eq!(
            private_dir(&ordinary).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
