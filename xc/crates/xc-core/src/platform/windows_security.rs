//! Owner-private staging directories on a held Windows parent handle.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::os::windows::{
    ffi::OsStrExt,
    fs::MetadataExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Component, Path};
use std::ptr::{null, null_mut};

use cap_std::fs::Dir;
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
    },
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
        OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
    },
    Security::{
        ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAclInformation, GetSecurityDescriptorControl,
        GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        CREATE_NEW, CreateFileW, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TEMPORARY, FILE_DISPOSITION_INFO, FILE_FLAG_DELETE_ON_CLOSE,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, GetVolumeInformationByHandleW, READ_CONTROL, SYNCHRONIZE,
        SetFileInformationByHandle,
    },
    System::{
        IO::IO_STATUS_BLOCK,
        SystemServices::FILE_PERSISTENT_ACLS,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

struct LocalAllocation<T>(*mut T);

impl<T> Drop for LocalAllocation<T> {
    fn drop(&mut self) {
        // SAFETY: The allocation was returned by a Windows API that frees with LocalFree.
        unsafe { LocalFree(self.0.cast()) };
    }
}

type Descriptor = LocalAllocation<std::ffi::c_void>;

fn user_sid() -> io::Result<String> {
    let mut token = null_mut();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle and the output is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: On success, OpenProcessToken returns an owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut bytes = 0;
    // SAFETY: A null, zero-length input requests the size of the TokenUser result.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes) };
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || bytes < size_of::<TOKEN_USER>() as u32
    {
        return Err(error);
    }
    // TOKEN_USER contains a pointer, so the output buffer must have pointer alignment.
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let mut length = 0;
    // SAFETY: The buffer is aligned and holds at least bytes bytes, as the size query requested.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut text = LocalAllocation::<u16>(null_mut());
    // SAFETY: TOKEN_USER and the SID it points to are valid while the output buffer is live.
    let converted = unsafe {
        let current = &*buffer.as_ptr().cast::<TOKEN_USER>();
        ConvertSidToStringSidW(current.User.Sid, &mut text.0)
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The conversion returns a valid, nul-terminated UTF-16 SID string.
    let units = unsafe {
        (0..)
            .map(|index| *text.0.add(index))
            .take_while(|&unit| unit != 0)
            .collect::<Vec<_>>()
    };
    String::from_utf16(&units).map_err(io::Error::other)
}

fn private_descriptor() -> io::Result<Descriptor> {
    // Set the owner explicitly. Elevated tokens can otherwise default to the Administrators group.
    let owner = user_sid()?;
    let sddl: Vec<_> = format!("O:{owner}D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = LocalAllocation(null_mut());
    // SAFETY: sddl is nul-terminated and the descriptor pointer is writable.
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
    Ok(descriptor)
}

impl Descriptor {
    fn owner(&self) -> io::Result<PSID> {
        let mut owner = null_mut();
        let mut defaulted = 0;
        // SAFETY: The descriptor is live and both output pointers are writable.
        if unsafe { GetSecurityDescriptorOwner(self.0, &mut owner, &mut defaulted) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if owner.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "staging directory has no owner",
            ));
        }
        Ok(owner)
    }

    fn protected_acl(&self) -> io::Result<Option<&[u8]>> {
        let mut control = 0;
        let mut revision = 0;
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl: *mut ACL = null_mut();
        let mut info = ACL_SIZE_INFORMATION::default();
        // SAFETY: The descriptor is live and each output pointer has the required type and size.
        unsafe {
            if GetSecurityDescriptorControl(self.0, &mut control, &mut revision) == 0
                || GetSecurityDescriptorDacl(self.0, &mut present, &mut acl, &mut defaulted) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if control & SE_DACL_PROTECTED == 0 || present == 0 || acl.is_null() {
                return Ok(None);
            }
            if GetAclInformation(
                acl,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                AclSizeInformation,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            // The initialized ACL is part of the Windows-owned descriptor and borrows it.
            Ok(Some(std::slice::from_raw_parts(
                acl.cast(),
                info.AclBytesInUse as usize,
            )))
        }
    }
}

pub(super) fn create_private_directory(parent: &Dir, name: &OsStr) -> io::Result<()> {
    if !matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
        || !crate::entry::safe_component(name)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut wide: Vec<_> = name.encode_wide().collect();
    if wide.len() > 255 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut filesystem_flags = 0;
    // SAFETY: The parent handle is live and the flags output is writable.
    let identified = unsafe {
        GetVolumeInformationByHandleW(
            parent.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut filesystem_flags,
            null_mut(),
            0,
        )
    };
    // Some shares accept directory creation but cannot retain the ACL or remove
    // the directory by handle when validation fails. Check before creating it.
    if identified != 0 && filesystem_flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "private staging requires Windows file permissions. Choose a different destination.",
        ));
    }
    let length = (wide.len() * size_of::<u16>()) as u16;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let security = private_descriptor()?;
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: security.0.cast(),
        ..Default::default()
    };
    let mut file = null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The live parent handle anchors a single validated name. All buffers and the
    // security descriptor outlive this synchronous, create-only call.
    let result = unsafe {
        NtCreateFile(
            &mut file,
            DELETE | FILE_READ_ATTRIBUTES | READ_CONTROL | SYNCHRONIZE,
            &attributes,
            &mut status,
            null(),
            FILE_ATTRIBUTE_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
            null(),
            0,
        )
    };
    if result < 0 {
        // SAFETY: The native status came directly from NtCreateFile.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    // SAFETY: NtCreateFile returned a newly owned handle.
    let file = unsafe { File::from_raw_handle(file) };
    let error = match has_private_security(&file, &security) {
        Ok(true) => return Ok(()),
        Ok(false) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows did not retain the private staging directory permissions",
        ),
        Err(error) => error,
    };
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: The live handle has DELETE access and the input matches FileDispositionInfo.
    // Windows can remove only this directory and only when it is empty.
    let removed = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of_val(&disposition) as u32,
        )
    };
    if removed == 0 {
        let cleanup = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("{error}. Could not remove the empty staging directory: {cleanup}"),
        ));
    }
    Err(error)
}

pub(super) fn is_private_directory(file: &File) -> io::Result<bool> {
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(false);
    }
    has_private_security(file, &private_descriptor()?)
}

fn has_private_security(file: &File, expected: &Descriptor) -> io::Result<bool> {
    let mut actual = LocalAllocation(null_mut());
    // SAFETY: The live handle refers to the directory being checked, and actual owns the result.
    let error = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut actual.0,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let owner = actual.owner()?;
    let user = expected.owner()?;
    // SAFETY: Both security descriptors, and hence both SID pointers, are live.
    let same_owner = unsafe { EqualSid(owner, user) } != 0;
    let acl = actual.protected_acl()?;
    Ok(same_owner && acl.is_some() && acl == expected.protected_acl()?)
}

pub(super) fn temporary_file() -> io::Result<File> {
    let security = private_descriptor()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: 0,
    };
    let file = tempfile::Builder::new()
        .disable_cleanup(true)
        .make(|path| {
            let path = std::path::absolute(path)?;
            let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            wide.push(0);
            // SAFETY: The nul-terminated name and protected descriptor outlive the call. Creation
            // is no-replace, and the Windows handle itself removes the file when it closes.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    &attributes,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: CreateFileW returned a newly owned handle.
            let file = unsafe { File::from_raw_handle(handle) };
            if !has_private_security(&file, &security)? {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Windows did not retain the private temporary file permissions",
                ));
            }
            Ok(file)
        })?;
    Ok(file.into_file())
}

#[cfg(test)]
#[test]
fn private_scratch_positioned_reads_leave_the_stream_cursor_unchanged() -> io::Result<()> {
    use crate::platform::FileReadAt;
    use std::io::{Read, Seek, Write};

    let mut file = temporary_file()?;
    file.write_all(b"0123456789")?;
    file.rewind()?;
    let mut bytes = [0; 2];
    file.read_exact_at(&mut bytes, 5)?;
    assert_eq!(&bytes, b"56");
    file.read_exact(&mut bytes)?;
    assert_eq!(&bytes, b"01");
    Ok(())
}
