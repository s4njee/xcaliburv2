//! Security descriptor for a temporary Shell handoff directory.

use std::{
    ffi::c_void,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows::core::PWSTR;
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub(super) struct PrivateDirectory(*mut c_void);

impl PrivateDirectory {
    pub(super) fn for_user() -> io::Result<Self> {
        let user = user_sid()?;
        // Prevent the parent's permission list from extending access to the handoff
        // directory. The object being moved retains its existing permissions.
        let sddl = format!("D:P(A;;FA;;;{user})(A;;FA;;;SY)");
        let wide: Vec<_> = sddl.encode_utf16().chain([0]).collect();
        let mut out = ptr::null_mut();
        // SAFETY: the terminated input and output pointer are live. The returned
        // descriptor is self-relative and allocated with LocalAlloc.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut out,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(out))
    }

    pub(super) fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        // SAFETY: only an allocation made by ConvertString... is stored here.
        unsafe { LocalFree(self.0) };
    }
}

fn user_sid() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: the process is our own and the output slot is valid for one HANDLE.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken returned an owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut bytes = 0;
    // SAFETY: the zero-sized request queries the required size for TOKEN_USER.
    let first = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut bytes,
        )
    };
    let error = io::Error::last_os_error();
    if first != 0
        || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
        || !(size_of::<TOKEN_USER>()..=65536).contains(&(bytes as usize))
    {
        return Err(io::Error::other(
            "Could not size the Windows user token record",
        ));
    }
    // Pointer-aligned backing for the TOKEN_USER header and the SID it points to.
    let mut buffer = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    // SAFETY: this buffer is aligned and holds at least the returned capacity.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut text = ptr::null_mut();
    // SAFETY: successful TokenUser returned a populated TOKEN_USER and a valid SID
    // inside the buffer. ConvertSid... allocates a terminated UTF-16 result.
    let ok = unsafe {
        let record = buffer.as_ptr().cast::<TOKEN_USER>().read();
        ConvertSidToStringSidW(record.User.Sid, &mut text)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the terminated string remains live until the matching LocalFree.
    let sid = unsafe {
        let sid = PWSTR(text).to_string();
        LocalFree(text.cast());
        sid
    }
    .map_err(io::Error::other)?;
    Ok(sid)
}
