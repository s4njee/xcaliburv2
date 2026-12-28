//! Who owns a file or folder.

use std::{
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        Authorization::ConvertSidToStringSidW, GetKernelObjectSecurity, GetLengthSid,
        GetSecurityDescriptorOwner, LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSID,
    },
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
    },
};

/// A security identifier: equal for everything that one account owns.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sid(Vec<u32>);

/// The account that owns the item at `path`: of a link, the link's own. Downloads nothing.
pub fn of(path: &Path) -> io::Result<Sid> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)?;
    // An owner alone takes 20 bytes and a SID of at most 68. In words, for its alignment.
    let mut record = [0u64; 32];
    let mut needed = 0;
    // SAFETY: a live handle, and a buffer as long as it says.
    if unsafe {
        GetKernelObjectSecurity(
            file.as_raw_handle(),
            OWNER_SECURITY_INFORMATION,
            record.as_mut_ptr().cast(),
            size_of_val(&record) as u32,
            &mut needed,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut sid: PSID = ptr::null_mut();
    let mut defaulted = 0;
    // SAFETY: the descriptor that Windows just wrote. The answer points into it.
    if unsafe { GetSecurityDescriptorOwner(record.as_mut_ptr().cast(), &mut sid, &mut defaulted) }
        == 0
    {
        return Err(io::Error::last_os_error());
    }
    if sid.is_null() {
        return Err(io::Error::other("Windows names no owner"));
    }
    // SAFETY: a valid SID inside `record`.
    Ok(unsafe { Sid::copy(sid) })
}

impl Sid {
    /// # Safety
    /// `sid` is a valid one that Windows wrote, at a multiple of four.
    pub(crate) unsafe fn copy(sid: PSID) -> Self {
        // SAFETY: the caller's promise. It is read for exactly its length, a multiple of four.
        Self(unsafe {
            let length = GetLengthSid(sid) as usize / 4;
            std::slice::from_raw_parts(sid.cast::<u32>(), length).to_vec()
        })
    }

    pub(crate) fn as_raw(&self) -> PSID {
        self.0.as_ptr().cast_mut().cast()
    }

    /// The part of Windows that owns Windows' own files.
    pub fn is_windows_itself(&self) -> bool {
        self.text() == "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
    }

    /// `COMPUTER\ann`, as Explorer writes it, or the identifier itself for an account that is
    /// gone. May ask another computer of the user's organisation, so it can take a while.
    pub fn name(&self) -> String {
        let sid = self.as_raw();
        let (mut name, mut domain) = ([0u16; 257], [0u16; 257]);
        let (mut name_length, mut domain_length) = (name.len() as u32, domain.len() as u32);
        let mut kind = 0;
        // SAFETY: a valid SID, and buffers as long as they say. Null asks this computer first.
        let found = unsafe {
            LookupAccountSidW(
                ptr::null(),
                sid,
                name.as_mut_ptr(),
                &mut name_length,
                domain.as_mut_ptr(),
                &mut domain_length,
                &mut kind,
            )
        };
        if found == 0 {
            return self.text();
        }
        let name = String::from_utf16_lossy(&name[..name_length as usize]);
        let domain = String::from_utf16_lossy(&domain[..domain_length as usize]);
        if domain.is_empty() {
            name
        } else {
            format!("{domain}\\{name}")
        }
    }

    /// `S-1-5-…`, the same in every language.
    pub fn text(&self) -> String {
        let mut text = ptr::null_mut();
        // SAFETY: a valid SID. Windows allocates a string that ends in NUL, copied before it is
        // freed.
        unsafe {
            if ConvertSidToStringSidW(self.as_raw(), &mut text) == 0 {
                return String::new();
            }
            let length = (0..).take_while(|at| *text.add(*at) != 0).count();
            let copy = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            copy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_this_account_makes_has_a_named_owner() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        let owner = of(&file).unwrap();
        // The account, or the Administrators if it is one of them.
        assert_eq!(owner, of(&file).unwrap());
        assert!(owner.name().contains('\\'), "{}", owner.name());
        assert!(owner.text().starts_with("S-1-5-"), "{}", owner.text());
        assert!(!of(dir.path()).unwrap().name().is_empty());
        assert!(of(&dir.path().join("missing")).is_err());
        // An account that no computer has.
        let gone = Sid(vec![0x0000_0501, 0x0500_0000, 21, 1, 2, 3, 4567]);
        assert_eq!(gone.name(), "S-1-5-21-1-2-3-4567");
    }
}
