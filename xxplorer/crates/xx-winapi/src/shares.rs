//! Shares on other computers: signing in to one, and what a computer offers.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_CONNECTION_UNAVAIL, ERROR_MORE_DATA, NO_ERROR};
use windows_sys::Win32::NetworkManagement::NetManagement::NetApiBufferFree;
use windows_sys::Win32::NetworkManagement::WNet::{
    CONNECT_TEMPORARY, CONNECT_UPDATE_PROFILE, NETRESOURCEW, RESOURCETYPE_DISK,
    WNetAddConnection2W, WNetCancelConnection2W, WNetGetConnectionW,
};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_DOMAIN_PASSWORD, CREDENTIALW, CredDeleteW, CredFree,
    CredReadW, CredWriteW,
};
use windows_sys::Win32::Storage::FileSystem::{
    NetShareEnum, SHARE_INFO_1, STYPE_DISKTREE, STYPE_MASK, STYPE_SPECIAL,
};

/// A string with its NUL, wiped when dropped.
struct Wide(Vec<u16>);

impl Wide {
    fn new(text: &OsStr) -> io::Result<Self> {
        let wide: Vec<u16> = text.encode_wide().chain([0]).collect();
        if wide[..wide.len() - 1].contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(wide))
    }
}

impl Drop for Wide {
    fn drop(&mut self) {
        for unit in &mut self.0 {
            // SAFETY: a live element; volatile so the write isn't left out.
            unsafe { std::ptr::write_volatile(unit, 0) };
        }
    }
}

/// Sign in to `share` (`\\server\name`) until Windows signs out. Nothing is remembered, and
/// Windows asks nothing itself. Without a `user`, as the user of this session.
pub fn connect(share: &OsStr, user: Option<&str>, password: Option<&str>) -> io::Result<()> {
    let mut remote = Wide::new(share)?;
    let user = user.map(|user| Wide::new(user.as_ref())).transpose()?;
    let password = password.map(|text| Wide::new(text.as_ref())).transpose()?;
    let resource = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        lpRemoteName: remote.0.as_mut_ptr(),
        ..Default::default()
    };
    let text = |text: &Option<Wide>| text.as_ref().map_or(null(), |text| text.0.as_ptr());
    // SAFETY: each string is NUL-terminated or null, and lives until the call returns.
    let error =
        unsafe { WNetAddConnection2W(&resource, text(&password), text(&user), CONNECT_TEMPORARY) };
    match error {
        NO_ERROR => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// End this session's connection to `share`, unless a file on it is open.
pub fn leave(share: &OsStr) -> io::Result<()> {
    let share = Wide::new(share)?;
    // SAFETY: a NUL-terminated name that outlives the call.
    match unsafe { WNetCancelConnection2W(share.0.as_ptr(), 0, 0) } {
        NO_ERROR => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// Keep `user`'s password for `server` (a bare name) in Credential Manager, on this computer only.
/// Windows signs in with it from then on, for Explorer too, and the user can delete it there.
pub fn remember(server: &str, user: &str, password: &str) -> io::Result<()> {
    let (mut target, mut user) = (Wide::new(server.as_ref())?, Wide::new(user.as_ref())?);
    let mut password = Wide::new(password.as_ref())?;
    let credential = CREDENTIALW {
        Type: CRED_TYPE_DOMAIN_PASSWORD,
        TargetName: target.0.as_mut_ptr(),
        // Without its NUL.
        CredentialBlobSize: ((password.0.len() - 1) * 2) as u32,
        CredentialBlob: password.0.as_mut_ptr().cast(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.0.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: the strings end in NUL, the password is as long as it says, and all of them live
    // until the call returns.
    done(unsafe { CredWriteW(&credential, 0) })
}

/// Whose password Credential Manager has for `server`. Windows doesn't tell the password.
pub fn remembered(server: &str) -> Option<String> {
    let target = Wide::new(server.as_ref()).ok()?;
    let mut found = null_mut();
    // SAFETY: a NUL-terminated name. What is found has a NUL-terminated name or none, and is freed
    // once that is copied.
    unsafe {
        if CredReadW(target.0.as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0, &mut found) == 0 {
            return None;
        }
        let user = (*found).UserName;
        let name = (!user.is_null()).then(|| {
            let length = (0..).take_while(|&at| *user.add(at) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(user, length))
        });
        CredFree(found.cast());
        name
    }
}

/// Delete what [`remember`] kept.
pub fn forget(server: &str) -> io::Result<()> {
    let target = Wide::new(server.as_ref())?;
    // SAFETY: a NUL-terminated name.
    done(unsafe { CredDeleteW(target.0.as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0) })
}

fn done(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The share (`\\server\name`) that has this drive letter. Its server isn't asked.
pub fn mapped(letter: char) -> io::Result<OsString> {
    if !letter.is_ascii_alphabetic() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = [letter as u16, u16::from(b':'), 0];
    // Windows' NFS client fails when it is offered 1024 characters or more.
    let mut remote = vec![0_u16; 512];
    loop {
        let mut length = remote.len() as u32;
        // SAFETY: a NUL-terminated name, and a buffer of the length given.
        match unsafe { WNetGetConnectionW(name.as_ptr(), remote.as_mut_ptr(), &mut length) } {
            // The second comes with the name too: a share that is offline, or that Windows has just
            // given the letter to.
            NO_ERROR | ERROR_CONNECTION_UNAVAIL if remote[0] != 0 => {
                let end = remote.iter().position(|&unit| unit == 0);
                return Ok(OsString::from_wide(&remote[..end.unwrap_or(0)]));
            }
            ERROR_MORE_DATA if length as usize > remote.len() && length <= 65_536 => {
                remote.resize(length as usize, 0);
            }
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

/// Give back the drive letter of a mapped share, now and at the next sign-in, as Explorer's
/// Disconnect does. Refused while a file on it is open.
pub fn disconnect(letter: char) -> io::Result<()> {
    if !letter.is_ascii_alphabetic() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let name = [letter as u16, u16::from(b':'), 0];
    // SAFETY: a NUL-terminated name that outlives the call.
    match unsafe { WNetCancelConnection2W(name.as_ptr(), CONNECT_UPDATE_PROFILE, 0) } {
        NO_ERROR => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    }
}

/// The folders `server` (`\\name`) shares, and whether each is an administrative one.
pub fn list(server: &OsStr) -> io::Result<Vec<(OsString, bool)>> {
    let server = Wide::new(server)?;
    let (mut buffer, mut read, mut total) = (null_mut(), 0, 0);
    // SAFETY: a NUL-terminated name and out pointers. With no preferred length it is one answer,
    // of `read` records of level 1, in memory that is freed below.
    let error = unsafe {
        NetShareEnum(
            server.0.as_ptr(),
            1,
            &mut buffer,
            u32::MAX,
            &mut read,
            &mut total,
            null_mut(),
        )
    };
    if error != NO_ERROR {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    let mut shares = Vec::new();
    if !buffer.is_null() {
        // SAFETY: as above; every name is a NUL-terminated string in the same memory.
        unsafe {
            for share in std::slice::from_raw_parts(buffer.cast::<SHARE_INFO_1>(), read as usize) {
                if share.shi1_type & STYPE_MASK != STYPE_DISKTREE || share.shi1_netname.is_null() {
                    continue;
                }
                let length = (0..)
                    .take_while(|&i| *share.shi1_netname.add(i) != 0)
                    .count();
                let name = std::slice::from_raw_parts(share.shi1_netname, length);
                shares.push((
                    OsString::from_wide(name),
                    share.shi1_type & STYPE_SPECIAL != 0,
                ));
            }
            NetApiBufferFree(buffer.cast());
        }
    }
    Ok(shares)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_kept_for_its_server_until_it_is_forgotten() {
        let server = format!("xxplorer-test-{}.invalid", std::process::id());
        assert_eq!(remembered(&server), None);
        remember(&server, "ann", "one").unwrap();
        remember(&server, r"HOME\bea", "two").unwrap();
        assert_eq!(remembered(&server).as_deref(), Some(r"HOME\bea"));
        forget(&server).unwrap();
        assert_eq!(remembered(&server), None);
        assert!(forget(&server).is_err());
    }

    #[test]
    fn this_computers_shares_are_listed_and_a_missing_one_refused() {
        let shares = list(OsStr::new(r"\\localhost")).unwrap();
        assert!(shares.iter().all(|(name, _)| !name.is_empty()));
        assert!(shares.iter().all(|(name, _)| name != "IPC$"));
        assert!(
            connect(
                OsStr::new(r"\\localhost\xxplorer-no-such-share"),
                None,
                None
            )
            .is_err()
        );
        assert!(connect(OsStr::new("\\\\a\0b\\c"), None, None).is_err());
    }
}
