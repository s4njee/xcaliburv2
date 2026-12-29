//! The folders that OneDrive and other cloud providers keep in step, and how what is in them
//! stands (WIN-P06). Nothing here downloads.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::{
    ffi::{OsStr, c_void},
    path::{Path, PathBuf},
};

use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::PCWSTR;

use windows_sys::Win32::Foundation::ERROR_NOT_A_CLOUD_FILE;
use windows_sys::Win32::Storage::CloudFilters::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_UNPINNED, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
};
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;

use crate::errors::check;
use crate::shell_new::Key;

/// The identity a provider gives an item is at most 4 KiB, after the rest.
const INFO: usize = size_of::<CF_PLACEHOLDER_STANDARD_INFO>() + 4096;

/// Shown when a background request skips an item whose contents are not local.
pub const ONLINE_ONLY: &str = "Online only. Open it to download it.";

/// Whether opening or reading an item with these attributes could recall its contents.
pub fn attributes_are_online_only(attributes: u32) -> bool {
    attributes
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
}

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
    Ok(placeholder_info(path)?.map(|info| Standing {
        in_sync: info.InSyncState == CF_IN_SYNC_STATE_IN_SYNC,
        kept: info.PinState == CF_PIN_STATE_PINNED,
        excluded: info.PinState == CF_PIN_STATE_EXCLUDED,
    }))
}

fn placeholder_info(path: &Path) -> io::Result<Option<CF_PLACEHOLDER_STANDARD_INFO>> {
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
    let info = unsafe {
        buffer
            .as_ptr()
            .cast::<CF_PLACEHOLDER_STANDARD_INFO>()
            .read()
    };
    Ok(Some(info))
}

/// What the Cloud Files API reports as resident for a specific placeholder during a test.
#[cfg(feature = "test-cloud")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Residency {
    pub bytes: i64,
    file_id: i64,
    root_id: i64,
}

/// A metadata-only measurement. The IDs make a replacement distinguishable in a before/after test.
#[cfg(feature = "test-cloud")]
pub fn residency(path: &Path) -> io::Result<Option<Residency>> {
    Ok(placeholder_info(path)?.map(|info| Residency {
        bytes: info.OnDiskDataSize,
        file_id: info.FileId,
        root_id: info.SyncRootFileId,
    }))
}

/// Whether the item is to be always on this computer, as Explorer's menu sets it.
pub fn is_kept(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_PINNED != 0)
}

/// Set or clear that for the item, and for all that is in it.
pub fn set_kept(path: &Path, kept: bool) -> io::Result<()> {
    let state = if kept {
        CF_PIN_STATE_PINNED
    } else {
        CF_PIN_STATE_UNSPECIFIED
    };
    set_pin(path, state)
}

fn set_pin(path: &Path, state: CF_PIN_STATE) -> io::Result<()> {
    let file = open(path, FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)?;
    let flags = if file.metadata()?.is_dir() {
        CF_SET_PIN_FLAG_RECURSE
    } else {
        CF_SET_PIN_FLAG_NONE
    };
    // SAFETY: a live handle, and no overlapped call.
    check(unsafe { CfSetPinState(file.as_raw_handle(), state, flags, std::ptr::null_mut()) })
}

/// Ask the provider to give back the space the file's contents take here, as Explorer's "Free up
/// space" does. It does so when it sees the mark, and only it knows whether it may: Windows' own
/// call for this is for providers, and **measured on Windows Server 2025** it never returns in
/// another program.
pub fn let_go(file: &Path) -> io::Result<()> {
    set_pin(file, CF_PIN_STATE_UNPINNED)
}

/// Take back what [`let_go`] asked for, or a download would be given back at once.
pub fn want(file: &Path) -> io::Result<()> {
    let attributes = std::fs::symlink_metadata(file)?.file_attributes();
    if attributes & FILE_ATTRIBUTE_UNPINNED != 0 {
        set_pin(file, CF_PIN_STATE_UNSPECIFIED)?;
    }
    Ok(())
}

/// The name of the provider that has `folder`, as it gave it to Windows. Downloads nothing.
/// None: no provider has it.
pub fn provider(folder: &Path) -> Option<String> {
    let info = provider_info(folder)?;
    let name = &info.ProviderName;
    let length = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..length]))
}

/// A root-wide problem reported by the provider. The outer `None` means Windows returned no
/// provider information.
/// The status is read without opening the file.
pub fn provider_problem(path: &Path) -> Option<Option<&'static str>> {
    let status = provider_info(path)?.ProviderStatus;
    Some(match status {
        CF_PROVIDER_STATUS_ERROR => Some("The cloud provider reports a sync error"),
        CF_PROVIDER_STATUS_TERMINATED => Some("The cloud provider stopped"),
        status if status & CF_PROVIDER_STATUS_CONNECTIVITY_LOST != 0 => {
            Some("The cloud provider lost its connection")
        }
        _ => None,
    })
}

fn provider_info(path: &Path) -> Option<CF_SYNC_ROOT_PROVIDER_INFO> {
    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return None;
    }
    path.push(0);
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
    (code >= 0 && returned as usize >= size_of::<CF_SYNC_ROOT_PROVIDER_INFO>()).then_some(info)
}

/// A folder of this user's that a provider keeps in step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    /// What Explorer calls it, such as "OneDrive - Personal".
    pub name: String,
    pub path: PathBuf,
}

/// Where providers tell Explorer of their folders:
/// <https://learn.microsoft.com/windows/win32/shell/integrate-cloud-storage>
const ROOTS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";

/// This user's cloud folders. One whose provider is gone isn't among them.
pub fn roots() -> io::Result<Vec<Root>> {
    let mut roots = Vec::new();
    let Some(list) = Key::open(HKEY_LOCAL_MACHINE, OsStr::new(ROOTS))? else {
        return Ok(roots);
    };
    let user = crate::refusal::user()?.text();
    for at in 0..1000 {
        let Some(id) = list.child_name(at)? else {
            break;
        };
        // An entry that can't be read hides no other.
        let Ok(Some(entry)) = list.inside(&id) else {
            continue;
        };
        let Ok(Some(folders)) = entry.inside(OsStr::new("UserSyncRoots")) else {
            continue;
        };
        let Ok(Some(path)) = folders.string(Some(&user)) else {
            continue;
        };
        let path = PathBuf::from(path);
        if !path.is_absolute() || provider(&path).is_none() {
            continue;
        }
        let name = (entry.string(Some("DisplayNameResource")).ok().flatten())
            .and_then(|name| resource(&name))
            .or_else(|| Some(path.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| path.display().to_string());
        roots.push(Root { name, path });
    }
    Ok(roots)
}

/// The text of a name that is either plain or a place in a program (`@file,-123`).
fn resource(name: &OsStr) -> Option<String> {
    if !name.as_encoded_bytes().starts_with(b"@") {
        return (!name.is_empty()).then(|| name.to_string_lossy().into_owned());
    }
    let name: Vec<u16> = name.encode_wide().chain([0]).collect();
    let mut text = [0; 256];
    // SAFETY: the name is NUL-terminated, and the buffer's length goes with it.
    unsafe { SHLoadIndirectString(PCWSTR(name.as_ptr()), &mut text, None) }.ok()?;
    let end = text.iter().position(|unit| *unit == 0)?;
    (end > 0).then(|| String::from_utf16_lossy(&text[..end]))
}
