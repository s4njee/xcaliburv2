//! WIN-O07: native file-operation errors and retries for individual safe I/O calls.

use std::{io, time::Duration};
use windows_sys::Win32::Foundation as win;

/// For calls that answer with an HRESULT.
pub(crate) fn check(result: windows_sys::core::HRESULT) -> io::Result<()> {
    if result < 0 {
        // An HRESULT that wraps a Win32 error reads as that error.
        let code = if (result as u32) >> 16 == 0x8007 {
            result & 0xffff
        } else {
            result
        };
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileFailure {
    AccessDenied,
    SharingViolation,
    RangeLocked,
    ReadOnlyFile,
    WriteProtectedVolume,
    AlreadyExists,
    NotFound,
    DirectoryNotEmpty,
    OutOfSpace,
    DiskQuota,
    AcrossVolumes,
    NetworkUnavailable,
    MediaUnavailable,
    OfflineFile,
    InvalidName,
    NameTooLong,
    FileTooLarge,
    NotSupported,
    Cancelled,
    DeviceIo,
    /// Keep unrecognized native codes separate when offering to skip similar failures.
    Other(i32),
}

impl FileFailure {
    pub fn from_win32(code: i32) -> Self {
        match code as u32 {
            win::ERROR_ACCESS_DENIED => Self::AccessDenied,
            win::ERROR_SHARING_VIOLATION => Self::SharingViolation,
            win::ERROR_LOCK_VIOLATION => Self::RangeLocked,
            win::ERROR_FILE_READ_ONLY => Self::ReadOnlyFile,
            win::ERROR_WRITE_PROTECT => Self::WriteProtectedVolume,
            win::ERROR_FILE_EXISTS | win::ERROR_ALREADY_EXISTS => Self::AlreadyExists,
            win::ERROR_FILE_NOT_FOUND | win::ERROR_PATH_NOT_FOUND => Self::NotFound,
            win::ERROR_DIR_NOT_EMPTY => Self::DirectoryNotEmpty,
            win::ERROR_HANDLE_DISK_FULL | win::ERROR_DISK_FULL => Self::OutOfSpace,
            win::ERROR_DISK_QUOTA_EXCEEDED => Self::DiskQuota,
            win::ERROR_NOT_SAME_DEVICE => Self::AcrossVolumes,
            win::ERROR_BAD_NETPATH
            | win::ERROR_BAD_NET_NAME
            | win::ERROR_NETNAME_DELETED
            | win::ERROR_NETWORK_UNREACHABLE
            | win::ERROR_UNEXP_NET_ERR => Self::NetworkUnavailable,
            win::ERROR_NOT_READY | win::ERROR_NO_MEDIA_IN_DRIVE | win::ERROR_MEDIA_CHANGED => {
                Self::MediaUnavailable
            }
            win::ERROR_FILE_OFFLINE => Self::OfflineFile,
            win::ERROR_INVALID_NAME | win::ERROR_BAD_PATHNAME => Self::InvalidName,
            win::ERROR_FILENAME_EXCED_RANGE => Self::NameTooLong,
            win::ERROR_FILE_TOO_LARGE => Self::FileTooLarge,
            win::ERROR_INVALID_FUNCTION
            | win::ERROR_CALL_NOT_IMPLEMENTED
            | win::ERROR_NOT_SUPPORTED => Self::NotSupported,
            win::ERROR_OPERATION_ABORTED | win::ERROR_CANCELLED => Self::Cancelled,
            win::ERROR_IO_DEVICE
            | win::ERROR_CRC
            | win::ERROR_READ_FAULT
            | win::ERROR_WRITE_FAULT => Self::DeviceIo,
            _ => Self::Other(code),
        }
    }

    pub fn is_lock(self) -> bool {
        matches!(self, Self::SharingViolation | Self::RangeLocked)
    }
}

const BACKOFF_MS: [u64; 3] = [20, 40, 80];

pub(crate) fn retry_lock<T>(call: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_with(call, std::thread::sleep)
}

fn retry_with<T>(
    mut call: impl FnMut() -> io::Result<T>,
    mut wait: impl FnMut(Duration),
) -> io::Result<T> {
    for ms in BACKOFF_MS {
        match call() {
            Err(error)
                if error
                    .raw_os_error()
                    .is_some_and(|code| FileFailure::from_win32(code).is_lock()) =>
            {
                wait(Duration::from_millis(ms));
            }
            result => return result,
        }
    }
    call()
}

/// Retry one read call at a time. A failed `Read::read` has reported no bytes consumed.
/// Never replay `read_exact`, which can fail after advancing the cursor on a short read.
pub(crate) fn read_exact(mut source: impl io::Read, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        match retry_lock(|| source.read(buf)) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => buf = &mut buf[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(code: u32) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    #[test]
    fn sharing_and_range_locks_retry_at_most_three_times() {
        for code in [win::ERROR_SHARING_VIOLATION, win::ERROR_LOCK_VIOLATION] {
            let mut calls = 0;
            let mut delays = Vec::new();
            let result = retry_with(
                || {
                    calls += 1;
                    Err::<(), _>(error(code))
                },
                |delay| delays.push(delay.as_millis()),
            );
            assert_eq!(result.unwrap_err().raw_os_error(), Some(code as i32));
            assert_eq!(calls, 4);
            assert_eq!(delays, [20, 40, 80]);
        }
    }

    #[test]
    fn backoff_stops_when_the_lock_clears_or_the_failure_changes() {
        let mut results = [Err(error(win::ERROR_SHARING_VIOLATION)), Ok(42)].into_iter();
        let mut slept = 0;
        assert_eq!(
            retry_with(|| results.next().unwrap(), |_| slept += 1).unwrap(),
            42
        );
        assert_eq!(slept, 1);
        let mut results = [
            Err(error(win::ERROR_SHARING_VIOLATION)),
            Err(error(win::ERROR_ACCESS_DENIED)),
        ]
        .into_iter();
        let mut slept = 0;
        let result: io::Result<()> = retry_with(|| results.next().unwrap(), |_| slept += 1);
        assert_eq!(result.unwrap_err().raw_os_error(), Some(5));
        assert_eq!(slept, 1);
        let denied = retry_with(
            || Err::<(), _>(error(win::ERROR_ACCESS_DENIED)),
            |_| panic!("access denied is not transient"),
        );
        assert_eq!(denied.unwrap_err().raw_os_error(), Some(5));
    }

    #[test]
    fn a_locked_read_resumes_after_the_bytes_already_read() -> io::Result<()> {
        struct ShortReader(u8);
        impl io::Read for ShortReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0 += 1;
                match self.0 {
                    1 => {
                        buf[0] = b'a';
                        Ok(1)
                    }
                    2 => Err(error(win::ERROR_LOCK_VIOLATION)),
                    3 => {
                        assert_eq!(buf.len(), 1);
                        buf[0] = b'b';
                        Ok(1)
                    }
                    _ => panic!("unexpected read"),
                }
            }
        }
        let mut buf = [0; 2];
        read_exact(ShortReader(0), &mut buf)?;
        assert_eq!(&buf, b"ab");
        Ok(())
    }
}
