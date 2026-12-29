//! Filesystem operations with different desktop platform APIs.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) use std::fs::Metadata;
#[cfg(unix)]
pub(crate) use std::os::unix::fs::{FileExt as FileReadAt, MetadataExt};
#[cfg(windows)]
pub(crate) use windows::*;
#[cfg(windows)]
mod windows_security;

/// A private scratch file that supports independent read cursors.
pub(crate) fn temporary_file() -> io::Result<File> {
    #[cfg(unix)]
    return tempfile::tempfile();
    #[cfg(windows)]
    windows_security::temporary_file()
}

#[cfg(windows)]
pub(crate) fn create_private_directory(parent: &cap_std::fs::Dir, name: &OsStr) -> io::Result<()> {
    windows_security::create_private_directory(parent, name)
}

#[cfg(windows)]
pub(crate) fn is_private_directory(file: &File) -> io::Result<bool> {
    windows_security::is_private_directory(file)
}

#[cfg(unix)]
pub(crate) fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    fs::metadata(path)
}

#[cfg(unix)]
pub(crate) fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    fs::symlink_metadata(path)
}

#[cfg(unix)]
pub(crate) fn file_metadata(file: &File) -> io::Result<Metadata> {
    file.metadata()
}

pub(crate) fn os_str(bytes: &[u8]) -> Cow<'_, OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Cow::Borrowed(OsStr::new(text));
        }
        // Keep distinct byte names distinct when a legacy archive has no Unicode name.
        // Standard UTF-8 never contains surrogate code points.
        let mut name = Vec::new();
        for chunk in bytes.utf8_chunks() {
            name.extend(chunk.valid().encode_utf16());
            name.extend(chunk.invalid().iter().map(|byte| 0xdc00 + u16::from(*byte)));
        }
        Cow::Owned(OsString::from_wide(&name))
    }
}

pub(crate) fn os_string(bytes: &[u8]) -> OsString {
    os_str(bytes).into_owned()
}

pub(crate) fn cap_metadata(path: &Path, follow: bool) -> io::Result<cap_std::fs::Metadata> {
    #[cfg(unix)]
    {
        if follow {
            metadata(path)
        } else {
            symlink_metadata(path)
        }
        .map(cap_std::fs::Metadata::from_just_metadata)
    }
    #[cfg(windows)]
    {
        windows::path_metadata(path, follow)
    }
}

#[cfg(windows)]
pub(crate) fn no_follow(options: &mut cap_std::fs::OpenOptions, directory: bool) {
    use cap_primitives::fs::FollowSymlinks;
    use cap_std::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    options._cap_fs_ext_follow(FollowSymlinks::No);
    let flags = FILE_FLAG_OPEN_REPARSE_POINT
        | if directory {
            FILE_FLAG_BACKUP_SEMANTICS
        } else {
            0
        };
    options.custom_flags(flags);
}

#[cfg(windows)]
pub(crate) fn plain_file(file: &File, directory: bool) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        let kind = if directory {
            io::ErrorKind::NotADirectory
        } else {
            io::ErrorKind::InvalidInput
        };
        return Err(io::Error::new(
            kind,
            "expected an ordinary entry without a reparse point",
        ));
    }
    Ok(())
}

#[cfg(windows)]
mod windows_paths;
#[cfg(windows)]
pub(crate) use windows_paths::*;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::{FileExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile,
    };

    pub(crate) use cap_std::fs::Metadata;

    pub(crate) fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
        path_metadata(path.as_ref(), true)
    }

    pub(crate) fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
        path_metadata(path.as_ref(), false)
    }

    pub(super) fn path_metadata(path: &Path, follow: bool) -> io::Result<Metadata> {
        let flags = FILE_FLAG_BACKUP_SEMANTICS
            | if follow {
                0
            } else {
                FILE_FLAG_OPEN_REPARSE_POINT
            };
        let file = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(flags)
            .open(path)?;
        file_metadata(&file)
    }

    pub(crate) fn file_metadata(file: &File) -> io::Result<Metadata> {
        Metadata::from_file(file)
    }

    /// Reopen the same file object with an independent cursor. Duplicating its
    /// existing handle would make sequential readers share the position.
    pub(crate) fn reopen_for_read(file: &File) -> io::Result<File> {
        // SAFETY: File keeps the original handle alive throughout ReOpenFile.
        let handle = unsafe {
            ReOpenFile(
                file.as_raw_handle(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: ReOpenFile returned an owned handle on success.
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    pub(crate) trait FileReadAt {
        fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize>;

        fn read_exact_at(&self, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
            while !buffer.is_empty() {
                match self.read_at(buffer, offset) {
                    Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                    Ok(read) => {
                        offset += read as u64;
                        buffer = &mut buffer[read..];
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        }
    }

    impl FileReadAt for File {
        fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
            // Windows seek_read moves its file position even with an explicit offset.
            reopen_for_read(self)?.seek_read(buffer, offset)
        }
    }

    pub(crate) trait MetadataExt {
        fn dev(&self) -> u64;
        fn ino(&self) -> u64;
        fn mode(&self) -> u32;
        fn nlink(&self) -> u64;
        fn uid(&self) -> u32;
        fn gid(&self) -> u32;
        fn atime(&self) -> i64;
        fn atime_nsec(&self) -> i64;
        fn mtime(&self) -> i64;
        fn mtime_nsec(&self) -> i64;
        fn ctime(&self) -> i64;
        fn ctime_nsec(&self) -> i64;
    }

    impl MetadataExt for Metadata {
        fn dev(&self) -> u64 {
            use cap_primitives::fs::_WindowsByHandle;
            u64::from(
                self.volume_serial_number()
                    .expect("metadata from an open file"),
            )
        }

        fn ino(&self) -> u64 {
            use cap_primitives::fs::_WindowsByHandle;
            self.file_index().expect("metadata from an open file")
        }

        fn mode(&self) -> u32 {
            let writable = if self.permissions().readonly() {
                0
            } else {
                0o222
            };
            let searchable = if self.is_dir() { 0o111 } else { 0 };
            0o444 | writable | searchable
        }

        fn nlink(&self) -> u64 {
            use cap_primitives::fs::_WindowsByHandle;
            u64::from(self.number_of_links().expect("metadata from an open file"))
        }

        fn uid(&self) -> u32 {
            0
        }

        fn gid(&self) -> u32 {
            0
        }

        fn atime(&self) -> i64 {
            timestamp(cap_std::fs::MetadataExt::last_access_time(self)).0
        }

        fn atime_nsec(&self) -> i64 {
            timestamp(cap_std::fs::MetadataExt::last_access_time(self)).1
        }

        fn mtime(&self) -> i64 {
            timestamp(cap_std::fs::MetadataExt::last_write_time(self)).0
        }

        fn mtime_nsec(&self) -> i64 {
            timestamp(cap_std::fs::MetadataExt::last_write_time(self)).1
        }

        fn ctime(&self) -> i64 {
            self.mtime()
        }

        fn ctime_nsec(&self) -> i64 {
            self.mtime_nsec()
        }
    }

    fn timestamp(ticks: u64) -> (i64, i64) {
        const UNIX_EPOCH: i64 = 11_644_473_600;
        const TICKS_PER_SECOND: u64 = 10_000_000;
        (
            (ticks / TICKS_PER_SECOND) as i64 - UNIX_EPOCH,
            ((ticks % TICKS_PER_SECOND) * 100) as i64,
        )
    }
}
