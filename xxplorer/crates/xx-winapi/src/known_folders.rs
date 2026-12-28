//! Resolve built-in Windows user and system folders without creating or probing them.

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};
use windows::core::{Error, HRESULT};
use windows_sys::Win32::{
    System::{
        Com::CoTaskMemFree,
        Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW},
    },
    UI::Shell::{
        FOLDERID_CommonTemplates, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads,
        FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
        FOLDERID_Public, FOLDERID_Recent, FOLDERID_RoamingAppData, FOLDERID_SendTo,
        FOLDERID_Templates, FOLDERID_Videos, FOLDERID_Windows, KF_FLAG_DONT_VERIFY,
        SHGetKnownFolderPath,
    },
};

#[derive(Clone, Copy, Debug)]
pub enum KnownFolder {
    Profile,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    /// Shared by everyone who uses this computer.
    Public,
    /// Shortcuts to what was used lately.
    Recent,
    /// What Explorer's Send to menu has.
    SendTo,
    RoamingAppData,
    LocalAppData,
    Templates,
    CommonTemplates,
    Windows,
}

impl KnownFolder {
    pub fn path(self) -> io::Result<PathBuf> {
        let id = match self {
            Self::Profile => &FOLDERID_Profile,
            Self::Desktop => &FOLDERID_Desktop,
            Self::Documents => &FOLDERID_Documents,
            Self::Downloads => &FOLDERID_Downloads,
            Self::Music => &FOLDERID_Music,
            Self::Pictures => &FOLDERID_Pictures,
            Self::Public => &FOLDERID_Public,
            Self::Videos => &FOLDERID_Videos,
            Self::Recent => &FOLDERID_Recent,
            Self::SendTo => &FOLDERID_SendTo,
            Self::RoamingAppData => &FOLDERID_RoamingAppData,
            Self::LocalAppData => &FOLDERID_LocalAppData,
            Self::Templates => &FOLDERID_Templates,
            Self::CommonTemplates => &FOLDERID_CommonTemplates,
            Self::Windows => &FOLDERID_Windows,
        };
        let mut raw = ptr::null_mut();
        // SAFETY: this is a known Shell ID and raw is writable. DONT_VERIFY asks
        // for the configured locator without creating or touching a redirected folder.
        let status = unsafe {
            SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, ptr::null_mut(), &mut raw)
        };
        let allocation = TaskPath(raw);
        if status < 0 {
            return Err(io::Error::other(format!(
                "Could not resolve the Windows {self:?} Known Folder ({})",
                Error::from_hresult(HRESULT(status))
            )));
        }
        if allocation.0.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Missing Windows Known Folder path",
            ));
        }
        // SAFETY: a successful lookup supplies a NUL-terminated UTF-16 allocation.
        // The allocation stays live until the native name has been copied.
        let path = unsafe {
            let len = (0..32_767)
                .find(|&index| *allocation.0.add(index) == 0)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Windows Known Folder path is too long",
                    )
                })?;
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(
                allocation.0,
                len,
            )))
        };
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Windows Known Folder path is not absolute",
            ));
        }
        Ok(path)
    }
}

/// Whether Windows may keep and show what was used lately: Settings > Personalization > Start can
/// turn that off, and so can an administrator.
pub fn keeps_recent() -> bool {
    use windows_sys::w;
    let number = |root: HKEY, key, name| {
        let mut value = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: both names are NUL-terminated, and value has room for the only type asked for.
        let status = unsafe {
            RegGetValueW(
                root,
                key,
                name,
                RRF_RT_REG_DWORD,
                ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        };
        (status == 0).then_some(value)
    };
    let policies = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer");
    let forbidden = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .any(|root| number(root, policies, w!("NoRecentDocsHistory")).is_some_and(|on| on != 0));
    let settings = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
    !forbidden && number(HKEY_CURRENT_USER, settings, w!("Start_TrackDocs")) != Some(0)
}

struct TaskPath(*mut u16);

impl Drop for TaskPath {
    fn drop(&mut self) {
        // SAFETY: the pointer is null or the allocation returned by the Shell API.
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}
