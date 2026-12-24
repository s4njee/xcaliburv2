//! Changing files on the serving machine, for a session that may write ([`crate::WRITE_ENV`]).
//!
//! Nothing here follows a link at the end of a path, and nothing is replaced unless the request
//! says so: a client that stages, publishes and recovers its work needs the serving machine's
//! own atomic calls, or a clear refusal.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::{Attributes, OpenHow, Replace, Stamp};

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Open a regular file as asked. A pipe or device is refused, not waited on.
pub fn open(path: &Path, how: OpenHow, mode: u32) -> io::Result<File> {
    let options = |new: bool| {
        let mut options = fs::OpenOptions::new();
        options
            .read(how.read)
            .write(how.write)
            .create_new(new)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .mode(mode & 0o7777);
        options.open(path)
    };
    if how.create {
        match options(true) {
            Ok(file) => {
                // This process's umask took bits from the mode that the client's already had.
                file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
                return Ok(file);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && !how.exclusive => {}
            Err(error) => return Err(error),
        }
    }
    let file = options(false)?;
    let kind = file.metadata()?.file_type();
    if kind.is_dir() {
        return Err(io::Error::from_raw_os_error(libc::EISDIR));
    }
    if !kind.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "only regular files can be opened"));
    }
    if how.truncate {
        file.set_len(0)?;
    }
    Ok(file)
}

/// Copy `len` bytes, or as many as there are. The filesystem does it where it can, which may
/// share the data instead of copying it.
pub fn copy_range(source: &File, from: u64, target: &File, to: u64, len: u64) -> io::Result<u64> {
    let mut done = 0;
    #[cfg(target_os = "linux")]
    while done < len {
        let (mut from, mut to) = ((from + done) as libc::loff_t, (to + done) as libc::loff_t);
        let want = (len - done).min(1 << 30) as usize;
        // SAFETY: two open files, and two offsets to read and move on.
        let copied = unsafe { libc::copy_file_range(source.as_raw_fd(), &mut from, target.as_raw_fd(), &mut to, want, 0) };
        // At the end, or not possible here: the loop below finds out which.
        if copied <= 0 {
            break;
        }
        done += copied as u64;
    }
    let mut buffer = Vec::new();
    while done < len {
        buffer.resize((len - done).min(1 << 20) as usize, 0);
        let got = match source.read_at(&mut buffer, from + done) {
            Ok(0) => break,
            Ok(got) => got,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        target.write_all_at(&buffer[..got], to + done)?;
        done += got as u64;
    }
    Ok(done)
}

pub fn make_dir(path: &Path, mode: u32) -> io::Result<()> {
    fs::DirBuilder::new().mode(mode & 0o7777).create(path)?;
    // For the umask, as in `open`. The folder is there whether or not this works.
    let made = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(path);
    if let Ok(made) = made {
        let _ = made.set_permissions(fs::Permissions::from_mode(mode & 0o7777));
    }
    Ok(())
}

/// Bring a folder's names to the disk.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY).open(path)?.sync_all()
}

pub fn rename(from: &Path, to: &Path, replace: Replace) -> io::Result<()> {
    if replace == Replace::Yes {
        return fs::rename(from, to);
    }
    let (from, to) = (c_path(from)?, c_path(to)?);
    atomic_rename(&from, &to, replace == Replace::Exchange)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn atomic_rename(from: &CString, to: &CString, exchange: bool) -> io::Result<()> {
    let flags = if exchange { libc::RENAME_EXCHANGE } else { libc::RENAME_NOREPLACE };
    // SAFETY: two NUL-terminated paths. By number, as not every libc has the function.
    let result = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD, to.as_ptr(), flags) };
    check(result as libc::c_int)
}

#[cfg(target_vendor = "apple")]
fn atomic_rename(from: &CString, to: &CString, exchange: bool) -> io::Result<()> {
    let flags = if exchange { libc::RENAME_SWAP } else { libc::RENAME_EXCL };
    // SAFETY: two NUL-terminated paths.
    check(unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), flags) })
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn atomic_rename(_from: &CString, _to: &CString, _exchange: bool) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

fn timespec(stamp: Option<Stamp>) -> libc::timespec {
    // SAFETY: plain numbers.
    let mut out: libc::timespec = unsafe { std::mem::zeroed() };
    match stamp {
        None => out.tv_nsec = libc::UTIME_OMIT,
        Some(Stamp::Now) => out.tv_nsec = libc::UTIME_NOW,
        Some(Stamp::At(seconds, nanos)) => {
            out.tv_sec = seconds as libc::time_t;
            out.tv_nsec = nanos.min(999_999_999) as _;
        }
    }
    out
}

/// Change what `to` names, on the open `file` if there is one, else at `path` itself.
pub fn set_attributes(path: &Path, file: Option<&File>, to: &Attributes) -> io::Result<()> {
    let name = c_path(path)?;
    if let Some(size) = to.size {
        match file {
            Some(file) => file.set_len(size)?,
            None => open(path, OpenHow { write: true, ..OpenHow::default() }, 0)?.set_len(size)?,
        }
    }
    // Before the mode: a new owner clears the set-id bits.
    if to.uid.is_some() || to.gid.is_some() {
        // -1 leaves an id as it is.
        let (uid, gid) = (to.uid.unwrap_or(u32::MAX), to.gid.unwrap_or(u32::MAX));
        // SAFETY: an open file, or a NUL-terminated path.
        check(unsafe {
            match file {
                Some(file) => libc::fchown(file.as_raw_fd(), uid, gid),
                None => libc::lchown(name.as_ptr(), uid, gid),
            }
        })?;
    }
    if let Some(mode) = to.mode {
        let mode = (mode & 0o7777) as libc::mode_t;
        // SAFETY: as above.
        check(unsafe {
            match file {
                Some(file) => libc::fchmod(file.as_raw_fd(), mode),
                None => libc::fchmodat(libc::AT_FDCWD, name.as_ptr(), mode, libc::AT_SYMLINK_NOFOLLOW),
            }
        })?;
    }
    if to.atime.is_some() || to.mtime.is_some() {
        let times = [timespec(to.atime), timespec(to.mtime)];
        // SAFETY: as above, with two times.
        check(unsafe {
            match file {
                Some(file) => libc::futimens(file.as_raw_fd(), times.as_ptr()),
                None => libc::utimensat(libc::AT_FDCWD, name.as_ptr(), times.as_ptr(), libc::AT_SYMLINK_NOFOLLOW),
            }
        })?;
    }
    Ok(())
}
