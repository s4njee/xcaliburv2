//! Finding a path below a root without ever leaving it.
//!
//! The path is walked one name at a time from the root's own descriptor, and no step follows a
//! link: a link is read and its target walked in the same way, so that one that leads out of the
//! root is refused, whoever changes the tree meanwhile.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::{Code, Entry, Error, Kind, Result};

/// As many links as Linux follows in one path.
const MOST_LINKS: usize = 40;

pub(crate) fn error(error: &io::Error) -> Error {
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ENOTDIR | libc::ENAMETOOLONG) => Error::new(Code::NotFound, "no such file or folder"),
        Some(libc::EACCES | libc::EPERM) => Error::new(Code::Denied, "the server may not read it"),
        // Changed into a link since it was looked at.
        Some(libc::ELOOP) => Error::new(Code::Outside, "it leads through too many links"),
        _ => Error::new(Code::Failed, format!("the server cannot read it: {error}")),
    }
}

fn outside() -> Error {
    Error::new(Code::Outside, "it is outside the folder that the server offers")
}

/// What a path leads to: a name in an open folder, which is no link, or that folder itself.
pub(crate) struct Found {
    folder: OwnedFd,
    name: Option<CString>,
    /// A link was followed to get here.
    pub(crate) linked: bool,
}

fn open_at(folder: &OwnedFd, name: &CStr, flags: i32) -> io::Result<OwnedFd> {
    // SAFETY: an open descriptor and a string that ends in NUL; the result is checked.
    let fd =
        unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags | libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just opened, and nobody else's.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn stat_at(folder: &OwnedFd, name: &CStr) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: `stat` is written before it is read, as the call says that it worked.
    unsafe {
        if libc::fstatat(folder.as_raw_fd(), name.as_ptr(), stat.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat.assume_init())
    }
}

fn link_at(folder: &OwnedFd, name: &CStr) -> io::Result<Vec<u8>> {
    let mut target = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: the buffer is as long as it says.
    let length = unsafe { libc::readlinkat(folder.as_raw_fd(), name.as_ptr(), target.as_mut_ptr().cast(), target.len()) };
    if length < 0 {
        return Err(io::Error::last_os_error());
    }
    target.truncate(length as usize);
    Ok(target)
}

fn file_type(stat: &libc::stat) -> libc::mode_t {
    stat.st_mode & libc::S_IFMT
}

/// The names of `path`, last first.
fn names(path: &[u8]) -> Result<Vec<CString>> {
    let names = path.split(|&byte| byte == b'/').filter(|name| !name.is_empty() && *name != b".");
    let names: std::result::Result<Vec<_>, _> = names.rev().map(CString::new).collect();
    names.map_err(|_| Error::new(Code::BadRequest, "a path holds a NUL"))
}

/// The root folder, itself opened as the owner wrote it, links and all.
pub(crate) fn open_root(root: &Path) -> io::Result<OwnedFd> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).custom_flags(libc::O_DIRECTORY);
    options.open(std::ffi::OsStr::from_bytes(root.as_os_str().as_bytes())).map(OwnedFd::from)
}

/// Find `path` in `root`.
pub(crate) fn find(root: &Path, path: &[u8]) -> Result<Found> {
    // A client has no use for these: only a link may hold `..`.
    if path.starts_with(b"/") || path.split(|&byte| byte == b'/').any(|name| name == b"..") {
        return Err(outside());
    }
    find_from(vec![open_root(root).map_err(|why| error(&why))?], names(path)?)
}

/// Find `name`, which a listing of `folder` gave, following a link in it. `folder` is
/// `above.len()` names below the root, and `above` are the folders on the way.
pub(crate) fn find_from(mut folders: Vec<OwnedFd>, mut left: Vec<CString>) -> Result<Found> {
    let mut links = 0;
    while let Some(name) = left.pop() {
        let folder = folders.last().expect("the root stays");
        if name.as_bytes() == b".." {
            folders.pop();
            if folders.is_empty() {
                return Err(outside());
            }
            continue;
        }
        let stat = stat_at(folder, &name).map_err(|why| error(&why))?;
        if file_type(&stat) == libc::S_IFLNK {
            links += 1;
            let target = link_at(folder, &name).map_err(|why| error(&why))?;
            if target.starts_with(b"/") {
                return Err(outside());
            }
            if links > MOST_LINKS {
                return Err(Error::new(Code::NotFound, "it leads through too many links"));
            }
            left.extend(names(&target)?);
            continue;
        }
        if left.is_empty() {
            return Ok(Found { folder: folders.pop().expect("the root stays"), name: Some(name), linked: links > 0 });
        }
        let next = open_at(folder, &name, libc::O_DIRECTORY).map_err(|why| error(&why))?;
        folders.push(next);
    }
    Ok(Found { folder: folders.pop().expect("the root stays"), name: None, linked: links > 0 })
}

impl Found {
    pub(crate) fn entry(&self) -> Result<Entry> {
        let stat = stat_at(&self.folder, self.name.as_deref().unwrap_or(c"."));
        Ok(entry(Vec::new(), self.linked, &stat.map_err(|why| error(&why))?))
    }

    /// The file, open for reading.
    pub(crate) fn file(&self) -> Result<(File, Entry)> {
        let wrong = || Error::new(Code::WrongKind, "it is no file");
        let name = self.name.as_deref().ok_or_else(wrong)?;
        // Opening a pipe waits for a writer, unless told not to.
        let file = File::from(open_at(&self.folder, name, libc::O_NONBLOCK).map_err(|why| error(&why))?);
        let entry = entry(Vec::new(), self.linked, &stat_of(&file).map_err(|why| error(&why))?);
        if entry.kind != Kind::File {
            Err(wrong())
        } else {
            Ok((file, entry))
        }
    }

    pub(crate) fn folder(self) -> Result<OwnedFd> {
        let Some(name) = &self.name else { return Ok(self.folder) };
        open_at(&self.folder, name, libc::O_DIRECTORY).map_err(|why| match why.raw_os_error() {
            Some(libc::ENOTDIR) => Error::new(Code::WrongKind, "it is no folder"),
            _ => error(&why),
        })
    }
}

fn stat_of(file: &File) -> io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: as in `stat_at`.
    unsafe {
        if libc::fstat(file.as_raw_fd(), stat.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat.assume_init())
    }
}

/// The names in `folder`, but `.` and `..`.
pub(crate) fn read_folder(folder: &OwnedFd) -> io::Result<Vec<CString>> {
    // A descriptor of its own, whose place in the folder nobody else moves.
    let own = open_at(folder, c".", libc::O_DIRECTORY)?;
    // SAFETY: fdopendir takes the descriptor over if it works, and closedir closes it.
    unsafe {
        let dir = libc::fdopendir(own.as_raw_fd());
        if dir.is_null() {
            return Err(io::Error::last_os_error());
        }
        std::mem::forget(own);
        let mut names = Vec::new();
        loop {
            clear_errno();
            let item = libc::readdir(dir);
            if item.is_null() {
                let why = io::Error::last_os_error();
                libc::closedir(dir);
                return if why.raw_os_error() == Some(0) { Ok(names) } else { Err(why) };
            }
            let name = CStr::from_ptr((*item).d_name.as_ptr());
            if name != c"." && name != c".." {
                names.push(name.to_owned());
            }
        }
    }
}

/// readdir tells its end from a failure only by errno.
fn clear_errno() {
    // SAFETY: errno is this thread's own.
    unsafe {
        #[cfg(target_os = "macos")]
        {
            *libc::__error() = 0;
        }
        #[cfg(not(target_os = "macos"))]
        {
            *libc::__errno_location() = 0;
        }
    }
}

#[allow(clippy::unnecessary_cast)] // The fields' types differ between systems.
fn entry(path: Vec<u8>, linked: bool, stat: &libc::stat) -> Entry {
    let kind = match file_type(stat) {
        libc::S_IFREG => Kind::File,
        libc::S_IFDIR => Kind::Folder,
        libc::S_IFLNK => Kind::Link,
        _ => Kind::Other,
    };
    let changed = (stat.st_ctime as i64).wrapping_mul(1_000_000_000).wrapping_add(stat.st_ctime_nsec as i64);
    Entry {
        path,
        kind,
        linked,
        size: if kind == Kind::File { stat.st_size as u64 } else { 0 },
        mtime: stat.st_mtime as i64,
        mtime_nanos: stat.st_mtime_nsec as u32,
        identity: (stat.st_dev as u64, stat.st_ino as u64, changed),
    }
}

/// `name` in `folder`, as a listing shows it. For a link that is what it leads to, which `follow`
/// finds.
pub(crate) fn listed(folder: &OwnedFd, name: &CStr, path: Vec<u8>, follow: impl FnOnce() -> Result<Found>) -> io::Result<Entry> {
    let found = entry(path, false, &stat_at(folder, name)?);
    if found.kind != Kind::Link {
        return Ok(found);
    }
    match follow().and_then(|led| led.entry()) {
        Ok(led) => Ok(Entry { path: found.path, linked: true, ..led }),
        Err(_) => Ok(Entry { linked: true, ..found }),
    }
}
