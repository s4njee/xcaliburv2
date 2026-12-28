//! The folders that OneDrive and other cloud providers keep in step, and how what is in them
//! stands (WIN-P06). Nothing here downloads.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::{ffi::c_void, path::Path};

use windows_sys::Win32::Foundation::{ERROR_NOT_A_CLOUD_FILE, HANDLE};
use windows_sys::Win32::Storage::CloudFilters::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_PINNED, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
};

use crate::errors::check;

/// The identity a provider gives an item is at most 4 KiB, after the rest.
const INFO: usize = size_of::<CF_PLACEHOLDER_STANDARD_INFO>() + 4096;

/// What Windows knows of a provider's item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    /// The provider has it as it is here.
    pub in_sync: bool,
    /// It is to be always on this computer.
    pub kept: bool,
    /// The provider leaves it out.
    pub excluded: bool,
}

fn open(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)
}

/// How the item at `path` stands. None: no provider has it, or not yet.
pub fn standing(path: &Path) -> io::Result<Option<Standing>> {
    let file = open(path, FILE_READ_ATTRIBUTES)?;
    // As whole numbers, for the alignment.
    let mut buffer = [0_u64; INFO.div_ceil(8)];
    let mut returned = 0;
    // SAFETY: a live handle, and a buffer that is as long as it says.
    let result = check(unsafe {
        CfGetPlaceholderInfo(
            file.as_raw_handle(),
            CF_PLACEHOLDER_INFO_STANDARD,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &mut returned,
        )
    });
    match result {
        Err(error) if error.raw_os_error() == Some(ERROR_NOT_A_CLOUD_FILE as i32) => {
            return Ok(None);
        }
        result => result?,
    }
    // SAFETY: Windows wrote one there, any bits of which are valid.
    let info = unsafe { &*buffer.as_ptr().cast::<CF_PLACEHOLDER_STANDARD_INFO>() };
    Ok(Some(Standing {
        in_sync: info.InSyncState == CF_IN_SYNC_STATE_IN_SYNC,
        kept: info.PinState == CF_PIN_STATE_PINNED,
        excluded: info.PinState == CF_PIN_STATE_EXCLUDED,
    }))
}

/// Whether the item is to be always on this computer, as Explorer's menu sets it.
pub fn is_kept(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_PINNED != 0)
}

/// Set or clear that for the item, and for all that is in it.
pub fn set_kept(path: &Path, kept: bool) -> io::Result<()> {
    let file = open(path, FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)?;
    let state = if kept {
        CF_PIN_STATE_PINNED
    } else {
        CF_PIN_STATE_UNSPECIFIED
    };
    let flags = if file.metadata()?.is_dir() {
        CF_SET_PIN_FLAG_RECURSE
    } else {
        CF_SET_PIN_FLAG_NONE
    };
    // SAFETY: a live handle, and no overlapped call.
    check(unsafe { CfSetPinState(file.as_raw_handle(), state, flags, std::ptr::null_mut()) })
}

/// Give back the space the file's contents take here. Windows refuses if the provider doesn't have
/// them as they are, or if a program has the file open.
pub fn free_space(file: &Path) -> io::Result<()> {
    struct Protected(HANDLE);
    impl Drop for Protected {
        fn drop(&mut self) {
            // SAFETY: CfOpenFileWithOplock gave it to us.
            unsafe { CfCloseHandle(self.0) };
        }
    }
    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut handle = std::ptr::null_mut();
    // Alone, so that nobody writes to the file meanwhile.
    let flags = CF_OPEN_FILE_FLAG_EXCLUSIVE | CF_OPEN_FILE_FLAG_WRITE_ACCESS;
    // SAFETY: the path ends in NUL, and the handle is writable.
    check(unsafe { CfOpenFileWithOplock(path.as_ptr(), flags, &mut handle) })?;
    let handle = Protected(handle);
    // SAFETY: a live handle, the whole file, and no overlapped call.
    check(unsafe {
        CfDehydratePlaceholder(
            handle.0,
            0,
            -1,
            CF_DEHYDRATE_FLAG_NONE,
            std::ptr::null_mut(),
        )
    })
}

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
