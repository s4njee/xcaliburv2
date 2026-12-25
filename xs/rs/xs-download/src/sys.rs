//! What each system does its own way: the lock on a partial file's folder, writes at a place in the
//! file, and making a new name last.
use std::fs::File;
use std::io;
use std::path::Path;

#[cfg(unix)]
pub(crate) use imp::no_links;
pub(crate) use imp::{make_private_folder, open_payload, read_exact_at, sync_folder, write_all_at, Tidy};

/// The file that holds the lock where a folder can't.
pub(crate) const LOCK: &str = "lock";

/// Holds a partial file's folder for one download.
pub(crate) fn lock_folder(folder: &Path) -> io::Result<File> {
    imp::lock_folder(folder)
}

#[cfg(unix)]
mod imp {
    use std::fs::{self, DirBuilder, File, OpenOptions};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    pub fn write_all_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
        file.write_all_at(bytes, at)
    }

    pub fn read_exact_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<()> {
        file.read_exact_at(bytes, at)
    }

    pub fn make_private_folder(folder: &Path) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(folder)
    }

    pub fn lock_folder(folder: &Path) -> io::Result<File> {
        let lock = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(folder)?;
        let meta = lock.metadata()?;
        if
        // SAFETY: geteuid has no preconditions and cannot fail.
        meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "partial directory must be private and owned by the current user",
            ));
        }
        // SAFETY: lock owns a valid descriptor and is held for the entire download.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::other("could not lock partial directory (another download may be using it)"));
        }
        let named = fs::symlink_metadata(folder)?;
        if (named.dev(), named.ino()) != (meta.dev(), meta.ino()) {
            return Err(io::Error::other("partial directory changed while opening it"));
        }
        Ok(lock)
    }

    pub fn open_payload(path: &Path) -> io::Result<File> {
        let payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = payload.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(io::Error::other("partial payload is not a private regular file"));
        }
        Ok(payload)
    }

    /// Makes the names in `folder` last.
    pub fn sync_folder(folder: &Path) -> io::Result<()> {
        File::open(folder)?.sync_all()
    }

    /// The filesystem has neither a rename that refuses to replace nor hard links. macOS has two
    /// codes for that; on Linux they are one.
    pub fn no_links(e: &io::Error) -> bool {
        e.raw_os_error().is_some_and(|code| [libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS, libc::EPERM].contains(&code))
    }

    pub struct Tidy;

    impl Tidy {
        pub fn new(_folder: PathBuf) -> Self {
            Self
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::{self, File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{FileExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE};
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    pub fn write_all_at(file: &File, mut bytes: &[u8], mut at: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            match file.seek_write(bytes, at) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => (bytes, at) = (&bytes[n..], at + n as u64),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub fn read_exact_at(file: &File, mut bytes: &mut [u8], mut at: u64) -> io::Result<()> {
        while !bytes.is_empty() {
            match file.seek_read(bytes, at) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    bytes = &mut bytes[n..];
                    at += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// It gets the access list of the folder it is in, as the finished file does.
    pub fn make_private_folder(folder: &Path) -> io::Result<()> {
        fs::create_dir(folder)
    }

    /// A folder can't be locked itself, so a file in it is: whoever opens it next is refused until
    /// it is closed. It can be deleted while it is open.
    pub fn lock_folder(folder: &Path) -> io::Result<File> {
        let meta = fs::symlink_metadata(folder)?;
        if !meta.is_dir() {
            return Err(io::Error::other("the partial directory is not a folder"));
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(folder.join(super::LOCK))
            .map_err(|e| match e.raw_os_error() {
                Some(code) if code == ERROR_SHARING_VIOLATION as i32 => {
                    io::Error::other("could not lock partial directory (another download may be using it)")
                }
                _ => e,
            })
    }

    pub fn open_payload(path: &Path) -> io::Result<File> {
        let payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = payload.metadata()?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(io::Error::other("partial payload is not a private regular file"));
        }
        // Without this Windows writes zeros up to where each stream starts. Where it isn't
        // supported the file is only slower.
        let mut returned = 0;
        // SAFETY: the handle is open for the whole call, which needs no buffer.
        unsafe {
            DeviceIoControl(payload.as_raw_handle(), FSCTL_SET_SPARSE, null(), 0, null_mut(), 0, &mut returned, null_mut());
        }
        Ok(payload)
    }

    /// Windows has no call for that. NTFS records its names in order.
    pub fn sync_folder(_folder: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Removes the partial file's folder once its files are closed, if nothing is left in it. Some
    /// drives keep a deleted file's name until then.
    pub struct Tidy(PathBuf);

    impl Tidy {
        pub fn new(folder: PathBuf) -> Self {
            Self(folder)
        }
    }

    impl Drop for Tidy {
        fn drop(&mut self) {
            let _ = fs::remove_dir(&self.0);
        }
    }
}
