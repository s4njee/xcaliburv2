//! The folders that OneDrive and other cloud providers keep in step.

use std::{ffi::c_void, os::windows::ffi::OsStrExt, path::Path};

use windows_sys::Win32::Storage::CloudFilters::{
    CF_SYNC_ROOT_INFO_PROVIDER, CF_SYNC_ROOT_PROVIDER_INFO, CfGetSyncRootInfoByPath,
};

/// The name of the provider that has `folder`, as it gave it to Windows. Downloads nothing.
/// None: no provider has it.
pub fn provider(folder: &Path) -> Option<String> {
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut info = CF_SYNC_ROOT_PROVIDER_INFO::default();
    let mut returned = 0;
    // SAFETY: the path ends in NUL, and the buffer is as long as it says.
    let code = unsafe {
        CfGetSyncRootInfoByPath(
            path.as_ptr(),
            CF_SYNC_ROOT_INFO_PROVIDER,
            (&raw mut info).cast::<c_void>(),
            size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() as u32,
            &mut returned,
        )
    };
    if code < 0 {
        return None;
    }
    let name = &info.ProviderName;
    let length = name
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..length]))
}
