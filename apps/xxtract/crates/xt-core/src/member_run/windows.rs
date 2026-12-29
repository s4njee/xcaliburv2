use std::{
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::null_mut,
};

use windows_sys::{
    Win32::{
        Foundation::LocalFree,
        Security::{
            ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
                SDDL_REVISION_1, SE_FILE_OBJECT,
            },
            DACL_SECURITY_INFORMATION, GetAclInformation, GetSecurityDescriptorControl,
            GetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR, SE_DACL_PROTECTED,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, READ_CONTROL,
        },
    },
    core::w,
};

use crate::filesystem;

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: Both APIs that populate this wrapper allocate with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

impl Descriptor {
    fn private() -> io::Result<Self> {
        let mut descriptor = Self(null_mut());
        // A protected ACL grants access only to the owner and SYSTEM, including children.
        // SAFETY: The string is nul-terminated and the descriptor is a writable out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"),
                SDDL_REVISION_1,
                &mut descriptor.0,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(descriptor)
    }

    fn protected_acl(&self) -> io::Result<&[u8]> {
        let mut control = 0;
        let mut revision = 0;
        let mut present = 0;
        let mut acl: *mut ACL = null_mut();
        let mut defaulted = 0;
        let mut info = ACL_SIZE_INFORMATION::default();
        // SAFETY: The descriptor is live and all out pointers have the required types.
        unsafe {
            if GetSecurityDescriptorControl(self.0, &mut control, &mut revision) == 0
                || GetSecurityDescriptorDacl(self.0, &mut present, &mut acl, &mut defaulted) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if control & SE_DACL_PROTECTED == 0 || present == 0 || acl.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Temporary directory ACL is not private.",
                ));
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
            // The ACL resides in self and the API reports the initialized portion.
            Ok(std::slice::from_raw_parts(
                acl.cast(),
                info.AclBytesInUse as usize,
            ))
        }
    }
}

pub(super) fn create_private_directory(path: &Path) -> io::Result<()> {
    let descriptor = Descriptor::private()?;
    let path = filesystem::wide_path(path)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: The path is nul-terminated and the descriptor outlives the call.
    if unsafe { CreateDirectoryW(path.as_ptr(), &attributes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn private_directory(path: &Path) -> bool {
    let check = || -> io::Result<bool> {
        let directory = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || filesystem::is_reparse_point(&metadata) {
            return Ok(false);
        }
        let mut actual = Descriptor(null_mut());
        // SAFETY: The handle is live and actual will own the returned descriptor.
        let error = unsafe {
            GetSecurityInfo(
                directory.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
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
        Ok(actual.protected_acl()? == Descriptor::private()?.protected_acl()?)
    };
    check().unwrap_or(false)
}
