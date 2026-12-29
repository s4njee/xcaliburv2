//! File identity and open flags used to guard changes to users' files.

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    path::Path,
};

#[cfg(unix)]
use rustix::fs::OFlags;
#[cfg(unix)]
use std::{
    fs,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
};

#[cfg(windows)]
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FileBasicInfo, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
};

pub(crate) fn network_unavailable(os_error: Option<i32>) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_CONNECTION_UNAVAIL, ERROR_NETNAME_DELETED,
            ERROR_NETWORK_UNREACHABLE, ERROR_NO_NET_OR_BAD_PATH, ERROR_NO_NETWORK,
        };
        matches!(
            os_error.map(|code| code as u32),
            Some(
                ERROR_BAD_NET_NAME
                    | ERROR_BAD_NETPATH
                    | ERROR_CONNECTION_UNAVAIL
                    | ERROR_NETNAME_DELETED
                    | ERROR_NETWORK_UNREACHABLE
                    | ERROR_NO_NET_OR_BAD_PATH
                    | ERROR_NO_NETWORK
            )
        )
    }
    #[cfg(not(windows))]
    {
        let _ = os_error;
        false
    }
}

pub(crate) fn cloud_unavailable(os_error: Option<i32>) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE, ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING,
        };
        matches!(
            os_error.map(|code| code as u32),
            Some(ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE | ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING)
        )
    }
    #[cfg(not(windows))]
    {
        let _ = os_error;
        false
    }
}

/// A missing file or directory at a reachable location.
pub(crate) fn path_missing(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound
        && !network_unavailable(error.raw_os_error())
        && !cloud_unavailable(error.raw_os_error())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    volume: u64,
    file: u128,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Stamp {
    pub(crate) identity: Identity,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

pub(crate) fn path_stamp(path: &Path, follow: bool) -> io::Result<(Metadata, Stamp)> {
    #[cfg(unix)]
    {
        let metadata = if follow {
            fs::metadata(path)?
        } else {
            fs::symlink_metadata(path)?
        };
        let stamp = unix_stamp(&metadata);
        Ok((metadata, stamp))
    }
    #[cfg(windows)]
    file_stamp(&open_for_stamp(path, follow)?)
}

#[cfg(windows)]
pub(crate) fn open_for_stamp(path: &Path, follow: bool) -> io::Result<File> {
    let flags = if follow {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    };
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags)
        .open(path)
}

pub(crate) fn file_stamp(file: &File) -> io::Result<(Metadata, Stamp)> {
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let stamp = unix_stamp(&metadata);
    #[cfg(windows)]
    let stamp = windows_stamp(file, &metadata)?;
    Ok((metadata, stamp))
}

pub(crate) fn is_reparse_point(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        metadata.is_symlink()
    }
    #[cfg(windows)]
    {
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

pub(crate) fn nonblocking(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    options.custom_flags(OFlags::NONBLOCK.bits() as i32);
    options
}

pub(crate) fn nofollow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    options.custom_flags((OFlags::NONBLOCK | OFlags::NOFOLLOW).bits() as i32);
    #[cfg(windows)]
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

pub(crate) fn private_file(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    options.mode(0o600);
    options
}

pub(crate) fn regular_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_reparse_point(&metadata) {
        return Err(io::Error::other("Expected a regular file."));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Path contains a nul character.",
        ));
    }
    wide.push(0);
    Ok(wide)
}

#[cfg(unix)]
fn unix_stamp(metadata: &Metadata) -> Stamp {
    Stamp {
        identity: Identity {
            volume: metadata.dev(),
            file: metadata.ino().into(),
        },
        bytes: metadata.len(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    }
}

#[cfg(windows)]
fn windows_stamp(file: &File, metadata: &Metadata) -> io::Result<Stamp> {
    let handle = file.as_raw_handle();
    let mut basic = FILE_BASIC_INFO::default();
    let mut id = FILE_ID_INFO::default();
    // SAFETY: The File owns the live handle and both buffers match their information classes.
    let (basic_ok, id_ok) = unsafe {
        (
            GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of_val(&basic) as u32,
            ),
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut id).cast(),
                size_of_val(&id) as u32,
            ),
        )
    };
    let identity = if id_ok != 0 {
        Identity {
            volume: id.VolumeSerialNumber,
            file: u128::from_le_bytes(id.FileId.Identifier),
        }
    } else {
        // Some FAT and network volumes only expose the legacy identity.
        let mut legacy = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: The File owns the live handle and legacy is the required output type.
        if unsafe { GetFileInformationByHandle(handle, &mut legacy) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Identity {
            volume: legacy.dwVolumeSerialNumber.into(),
            file: (u128::from(legacy.nFileIndexHigh) << 32) | u128::from(legacy.nFileIndexLow),
        }
    };
    let (modified, changed) = if basic_ok != 0 {
        (basic.LastWriteTime, basic.ChangeTime)
    } else {
        (
            metadata.last_write_time() as i64,
            metadata.creation_time() as i64,
        )
    };
    Ok(Stamp {
        identity,
        bytes: metadata.len(),
        modified: (modified, 0),
        changed: (changed, 0),
    })
}
