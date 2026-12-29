//! Reading and setting file times.
//!
//! [`FileTime`] carries negative seconds and fractional seconds. Writes use
//! the native filesystem precision, including NTFS's 100-nanosecond ticks.

#[cfg(windows)]
use crate::platform::Metadata;
use crate::platform::MetadataExt;
use filetime::FileTime;
#[cfg(unix)]
use rustix::fs::{AtFlags, CWD, Nsecs, Timespec, Timestamps, UTIME_OMIT};
use std::io;
#[cfg(unix)]
use std::os::fd::AsFd;
#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::path::Path;

/// The last modification time in `meta`, to the nanosecond.
pub fn modified(#[cfg(unix)] meta: &impl MetadataExt, #[cfg(windows)] meta: &Metadata) -> FileTime {
    FileTime::from_unix_time(meta.mtime(), nanos(meta.mtime_nsec()))
}

/// The last access time in `meta`, to the nanosecond.
pub fn accessed(#[cfg(unix)] meta: &impl MetadataExt, #[cfg(windows)] meta: &Metadata) -> FileTime {
    FileTime::from_unix_time(meta.atime(), nanos(meta.atime_nsec()))
}

fn nanos(value: i64) -> u32 {
    // stat keeps nanoseconds in 0..1e9, with negative times in the seconds.
    u32::try_from(value).unwrap_or(0)
}

#[cfg(unix)]
fn spec(time: Option<FileTime>) -> Timespec {
    match time {
        Some(time) => Timespec {
            tv_sec: time.unix_seconds(),
            tv_nsec: Nsecs::from(time.nanoseconds()),
        },
        None => Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
    }
}

#[cfg(unix)]
fn stamps(atime: Option<FileTime>, mtime: Option<FileTime>) -> Timestamps {
    Timestamps {
        last_access: spec(atime),
        last_modification: spec(mtime),
    }
}

#[cfg(unix)]
fn at(
    path: &Path,
    atime: Option<FileTime>,
    mtime: Option<FileTime>,
    follow: bool,
) -> io::Result<()> {
    let flags = if follow {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    rustix::fs::utimensat(CWD, path, &stamps(atime, mtime), flags).map_err(io::Error::from)
}

#[cfg(windows)]
fn at(
    path: &Path,
    atime: Option<FileTime>,
    mtime: Option<FileTime>,
    follow: bool,
) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
    };
    let flags = FILE_FLAG_BACKUP_SEMANTICS
        | if follow {
            0
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        };
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(flags)
        .open(path)?;
    file.set_times(file_times(atime, mtime)?)
}

/// Set an open file's access and modification times. `None` leaves that
/// time as it is.
#[cfg(unix)]
pub fn set_file_handle_times(
    file: impl AsFd,
    atime: Option<FileTime>,
    mtime: Option<FileTime>,
) -> io::Result<()> {
    if atime.is_none() && mtime.is_none() {
        return Ok(());
    }
    rustix::fs::futimens(file, &stamps(atime, mtime)).map_err(io::Error::from)
}

/// Set an open file's access and modification times. `None` leaves that time as it is.
#[cfg(windows)]
pub fn set_file_handle_times(
    file: impl AsHandle,
    atime: Option<FileTime>,
    mtime: Option<FileTime>,
) -> io::Result<()> {
    use std::{fs::File, os::windows::io::FromRawHandle, ptr};
    use windows_sys::Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    };
    use windows_sys::Win32::{
        Foundation::{RtlNtStatusToDosError, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
            SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    };
    if atime.is_none() && mtime.is_none() {
        return Ok(());
    }
    let times = file_times(atime, mtime)?;
    let original = File::from(file.as_handle().try_clone_to_owned()?);
    match original.set_times(times) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
        result => return result,
    }
    // The empty counted name reopens the object held by the handle itself, including an
    // opened directory or an object that has been renamed. ReOpenFile rejects directories.
    let name = UNICODE_STRING::default();
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: original.as_raw_handle(),
        ObjectName: &name,
        ..Default::default()
    };
    let mut handle = ptr::null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: The original handle, counted name and buffers remain valid through the native open.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_WRITE_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut status,
            ptr::null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_OPEN,
            FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            ptr::null(),
            0,
        )
    };
    if result < 0 {
        // SAFETY: The status was returned by NtCreateFile.
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(result) } as i32,
        ));
    }
    // SAFETY: NtCreateFile returned a new owned handle on success.
    unsafe { File::from_raw_handle(handle) }.set_times(times)
}

#[cfg(windows)]
fn file_times(atime: Option<FileTime>, mtime: Option<FileTime>) -> io::Result<std::fs::FileTimes> {
    use std::time::{Duration, SystemTime};
    fn system(time: FileTime) -> io::Result<SystemTime> {
        let seconds = time.unix_seconds();
        let nanos = Duration::from_nanos(u64::from(time.nanoseconds()));
        let time = if seconds >= 0 {
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds as u64))
        } else {
            SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(seconds.unsigned_abs()))
        };
        time.and_then(|time| time.checked_add(nanos))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "time is out of range"))
    }
    let mut times = std::fs::FileTimes::new();
    if let Some(atime) = atime {
        times = times.set_accessed(system(atime)?);
    }
    if let Some(mtime) = mtime {
        times = times.set_modified(system(mtime)?);
    }
    Ok(times)
}

/// Set both times of `path`, following a symbolic link.
pub fn set_file_times(path: impl AsRef<Path>, atime: FileTime, mtime: FileTime) -> io::Result<()> {
    at(path.as_ref(), Some(atime), Some(mtime), true)
}

/// Set both times of `path` itself, not of what a symbolic link points to.
pub fn set_symlink_file_times(
    path: impl AsRef<Path>,
    atime: FileTime,
    mtime: FileTime,
) -> io::Result<()> {
    at(path.as_ref(), Some(atime), Some(mtime), false)
}

/// Set the modification time of `path`, following a symbolic link.
pub fn set_file_mtime(path: impl AsRef<Path>, mtime: FileTime) -> io::Result<()> {
    at(path.as_ref(), None, Some(mtime), true)
}

/// Set the access time of `path`, following a symbolic link.
pub fn set_file_atime(path: impl AsRef<Path>, atime: FileTime) -> io::Result<()> {
    at(path.as_ref(), Some(atime), None, true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn times_round_trip_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"x").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();

        let old = FileTime::from_unix_time(-1, 999_999_999);
        set_file_times(&path, FileTime::from_unix_time(42, 7), old).unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(modified(&meta), old);
        assert_eq!(accessed(&meta), FileTime::from_unix_time(42, 7));

        // Leaving a time out leaves it alone.
        set_file_mtime(&path, FileTime::from_unix_time(100, 5)).unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(accessed(&meta), FileTime::from_unix_time(42, 7));
        assert_eq!(modified(&meta), FileTime::from_unix_time(100, 5));

        let file = fs::File::open(&path).unwrap();
        set_file_handle_times(&file, Some(FileTime::from_unix_time(9, 0)), None).unwrap();
        set_file_handle_times(&file, None, None).unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(accessed(&meta), FileTime::from_unix_time(9, 0));
        assert_eq!(modified(&meta), FileTime::from_unix_time(100, 5));

        // The link changes; its target does not.
        let stamp = FileTime::from_unix_time(1_000, 0);
        set_symlink_file_times(&link, stamp, stamp).unwrap();
        assert_eq!(modified(&fs::symlink_metadata(&link).unwrap()), stamp);
        assert_eq!(
            modified(&fs::metadata(&path).unwrap()),
            FileTime::from_unix_time(100, 5)
        );
    }
}

#[cfg(all(test, windows))]
#[test]
fn handle_time_changes_follow_the_open_file_after_rename() {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    let renamed = dir.path().join("renamed");
    fs::write(&path, b"original").unwrap();
    let file = fs::File::open(&path).unwrap();
    fs::rename(&path, &renamed).unwrap();
    fs::write(&path, b"replacement").unwrap();
    let previous = crate::platform::metadata(&path).unwrap();
    let access = FileTime::from_unix_time(1_000_000_000, 200);
    let write = FileTime::from_unix_time(1_000_000_002, 300);
    set_file_handle_times(&file, Some(access), Some(write)).unwrap();
    let moved = crate::platform::metadata(&renamed).unwrap();
    assert_eq!(accessed(&moved), access);
    assert_eq!(modified(&moved), write);
    assert_eq!(
        modified(&crate::platform::metadata(&path).unwrap()),
        modified(&previous)
    );
}

#[cfg(all(test, windows))]
#[test]
fn access_and_modification_times_can_be_restored_on_a_capability_directory() {
    let temp = tempfile::tempdir().unwrap();
    let directory = cap_std::fs::Dir::open_ambient_dir(temp.path(), cap_std::ambient_authority())
        .unwrap()
        .into_std_file();
    let access = FileTime::from_unix_time(1_000_000_000, 200);
    let write = FileTime::from_unix_time(1_000_000_002, 300);
    set_file_handle_times(&directory, Some(access), Some(write)).unwrap();
    let metadata = crate::platform::file_metadata(&directory).unwrap();
    assert_eq!(accessed(&metadata), access);
    assert_eq!(modified(&metadata), write);
}
