//! Secrets of the user's in Credential Manager, on this computer only.

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
use windows_sys::Win32::Security::Credentials::{
    CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    CredDeleteW, CredFree, CredReadW, CredWriteW,
};

/// The longest secret Windows takes, in bytes.
pub const LONGEST: usize = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;

fn wide(text: &str) -> io::Result<Vec<u16>> {
    if text.contains('\0') {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(text.encode_utf16().chain([0]).collect())
}

/// Keep `secret` as `name`, instead of the one there. Credential Manager lists the name.
pub fn keep(name: &str, secret: &[u8]) -> io::Result<()> {
    keep_tagged(name, "xxplorer", "", secret)
}

/// Store a credential with an application label and a non-secret version tag.
pub fn keep_tagged(name: &str, user: &str, tag: &str, secret: &[u8]) -> io::Result<()> {
    if secret.len() > LONGEST {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut target = wide(name)?;
    let mut user = wide(user)?;
    let mut comment = wide(tag)?;
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: comment.as_mut_ptr(),
        CredentialBlobSize: secret.len() as u32,
        // Windows only reads it.
        CredentialBlob: secret.as_ptr().cast_mut(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: the strings end in NUL, the secret is as long as it says, and all of them live
    // until the call returns.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The secret kept as `name`.
pub fn find(name: &str) -> io::Result<Option<Vec<u8>>> {
    read(name, |_, bytes| bytes.to_vec())
}

/// Read a secret only when the stored version tag matches.
pub fn find_tagged(name: &str, tag: &str) -> io::Result<Option<Vec<u8>>> {
    let tag = wide(tag)?;
    read(name, |credential, bytes| {
        let comment = credential.Comment;
        // SAFETY: Credential Manager returns a NUL-terminated comment when present.
        // A mismatch or the expected trailing NUL stops the comparison.
        let matches = !comment.is_null()
            && tag
                .iter()
                .enumerate()
                .all(|(index, value)| unsafe { comment.add(index).read() == *value });
        matches.then(|| bytes.to_vec())
    })
    .map(Option::flatten)
}

/// Check whether a credential exists without copying its secret.
pub fn exists(name: &str) -> io::Result<bool> {
    read(name, |_, _| ()).map(|found| found.is_some())
}

fn read<T>(name: &str, inspect: impl FnOnce(&CREDENTIALW, &[u8]) -> T) -> io::Result<Option<T>> {
    let target = wide(name)?;
    let mut found: *mut CREDENTIALW = null_mut();
    // SAFETY: a NUL-terminated name. What is found is as long as it says, and it is copied, wiped
    // and freed here.
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 {
            return none_if_missing(io::Error::last_os_error()).map(|()| None);
        }
        let (at, length) = (
            (*found).CredentialBlob,
            (*found).CredentialBlobSize as usize,
        );
        let bytes = if length == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(at, length)
        };
        let value = inspect(&*found, bytes);
        for index in 0..length {
            at.add(index).write_volatile(0);
        }
        CredFree(found.cast());
        Ok(Some(value))
    }
}

/// Delete the secret kept as `name`, if there is one.
pub fn forget(name: &str) -> io::Result<()> {
    let target = wide(name)?;
    // SAFETY: a NUL-terminated name.
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
        return none_if_missing(io::Error::last_os_error());
    }
    Ok(())
}

fn none_if_missing(error: io::Error) -> io::Result<()> {
    if error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
        return Ok(());
    }
    Err(error)
}
