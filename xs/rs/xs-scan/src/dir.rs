//! One directory: its names and what each of them is.
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use crate::{Entry, Failure, Filter, Kind, Symlinks, Time};

fn kind_of(mode: u32) -> Kind {
    match mode & 0o170000 {
        0o100000 => Kind::File,
        0o040000 => Kind::Directory,
        0o120000 => Kind::Symlink,
        0o010000 => Kind::Fifo,
        0o140000 => Kind::Socket,
        0o020000 => Kind::CharDevice,
        0o060000 => Kind::BlockDevice,
        _ => Kind::Other,
    }
}

// The fields' types differ between systems.
#[allow(clippy::unnecessary_cast)]
fn entry_of(name: OsString, st: &libc::stat, followed: bool) -> Entry {
    let kind = kind_of(st.st_mode as u32);
    let time = |secs: i64, nanos: i64| Time { secs, nanos: nanos.clamp(0, 999_999_999) as u32 };
    Entry {
        name,
        kind,
        followed,
        mode: st.st_mode as u32 & 0o7777,
        uid: st.st_uid,
        gid: st.st_gid,
        links: st.st_nlink as u64,
        device: st.st_dev as u64,
        inode: st.st_ino as u64,
        special: if matches!(kind, Kind::CharDevice | Kind::BlockDevice) { st.st_rdev as u64 } else { 0 },
        size: st.st_size.max(0) as u64,
        allocated: (st.st_blocks.max(0) as u64).saturating_mul(512),
        modified: time(st.st_mtime as i64, st.st_mtime_nsec as i64),
        changed: time(st.st_ctime as i64, st.st_ctime_nsec as i64),
    }
}

fn c_string(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn stat_at(dir: RawFd, name: &CStr, flags: i32) -> io::Result<libc::stat> {
    // SAFETY: an all-zero stat is valid, the name ends in a NUL, and the call fills in the struct.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { libc::fstatat(dir, name.as_ptr(), &mut st, flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

/// What `name` in `dir` is.
fn describe(dir: RawFd, name: OsString, symlinks: Symlinks) -> io::Result<Entry> {
    let path = c_string(&name)?;
    let st = stat_at(dir, &path, libc::AT_SYMLINK_NOFOLLOW)?;
    if symlinks == Symlinks::Follow && kind_of(st.st_mode as u32) == Kind::Symlink {
        match stat_at(dir, &path, 0) {
            Ok(target) => return Ok(entry_of(name, &target, true)),
            // It leads nowhere, or round in a circle of links: it is what there is.
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(entry_of(name, &st, false))
}

pub fn describe_path(path: &Path, symlinks: Symlinks) -> io::Result<Entry> {
    describe(libc::AT_FDCWD, path.as_os_str().to_owned(), symlinks)
}

/// Open a directory, and say which one it is: (device, inode).
#[allow(clippy::unnecessary_cast)]
pub fn open(path: &Path, follow: bool) -> io::Result<(File, (u64, u64))> {
    let name = c_string(path.as_os_str())?;
    let nofollow = if follow { 0 } else { libc::O_NOFOLLOW };
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | nofollow;
    loop {
        // SAFETY: the name ends in a NUL; a descriptor that comes back is ours alone.
        let fd = unsafe { libc::open(name.as_ptr(), flags) };
        if fd >= 0 {
            // SAFETY: as above.
            let file = unsafe { File::from_raw_fd(fd) };
            let st = stat_file(&file)?;
            return Ok((file, (st.st_dev as u64, st.st_ino as u64)));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn stat_file(file: &File) -> io::Result<libc::stat> {
    // SAFETY: an all-zero stat is valid, and the descriptor is live.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

/// The names in a directory, without `.` and `..`. An error in the middle ends the list.
fn names(dir: &File) -> (Vec<OsString>, Option<io::Error>) {
    let mut names = Vec::new();
    let fd = match dir.try_clone() {
        Ok(copy) => copy.into_raw_fd(),
        Err(e) => return (names, Some(e)),
    };
    // SAFETY: the descriptor is live and ours; fdopendir takes it over if it succeeds.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: fdopendir failed, so the descriptor is still ours to close.
        drop(unsafe { File::from_raw_fd(fd) });
        return (names, Some(error));
    }
    // The copy shares its place in the directory with `dir`, which a listing that failed has moved.
    // SAFETY: the stream is open.
    unsafe { libc::rewinddir(stream) };
    let mut failed = None;
    loop {
        // readdir returns null both at the end and on an error, and only errno tells them apart.
        // SAFETY: errno's address is valid in every thread; the stream is open and used only here.
        let entry = unsafe {
            *errno() = 0;
            libc::readdir(stream)
        };
        if entry.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(0) {
                failed = Some(error);
            }
            break;
        }
        // SAFETY: readdir's entry holds a NUL-terminated name until the next call.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if !matches!(name, b"" | b"." | b"..") {
            names.push(OsString::from_vec(name.to_vec()));
        }
    }
    // SAFETY: the stream is open, and nothing uses it afterwards.
    unsafe { libc::closedir(stream) };
    (names, failed)
}

#[cfg(target_os = "macos")]
unsafe fn errno() -> *mut i32 {
    libc::__error()
}

#[cfg(not(target_os = "macos"))]
unsafe fn errno() -> *mut i32 {
    libc::__errno_location()
}

/// The entries of an open directory that the filter lets through, sorted by name.
pub fn read(dir: &File, path: &Path, symlinks: Symlinks, filter: Option<&dyn Filter>, failures: &mut Vec<Failure>) -> Vec<Entry> {
    #[cfg(target_os = "macos")]
    if let Some(entries) = read_bulk(dir, path, symlinks, filter, failures) {
        return entries;
    }
    let (mut names, failed) = names(dir);
    if let Some(error) = failed {
        failures.push(Failure { path: path.to_owned(), error });
    }
    names.sort_unstable();
    if let Some(filter) = filter {
        filter.names(path, &mut names);
    }
    names.into_iter().filter_map(|name| described(dir, path, name, symlinks, filter, failures)).collect()
}

fn described(
    dir: &File,
    path: &Path,
    name: OsString,
    symlinks: Symlinks,
    filter: Option<&dyn Filter>,
    failures: &mut Vec<Failure>,
) -> Option<Entry> {
    let full = path.join(&name);
    match describe(dir.as_raw_fd(), name, symlinks) {
        Ok(entry) => filter.is_none_or(|f| f.keep(path, &entry)).then_some(entry),
        Err(error) => {
            failures.push(Failure { path: full, error });
            None
        }
    }
}

/// With getattrlistbulk. Only regular files are taken from it: it describes the directory under a
/// mount point, not what is mounted there. None: this file system does not have it, or it failed.
#[cfg(target_os = "macos")]
fn read_bulk(
    dir: &File,
    path: &Path,
    symlinks: Symlinks,
    filter: Option<&dyn Filter>,
    failures: &mut Vec<Failure>,
) -> Option<Vec<Entry>> {
    let mut listed = Vec::new();
    if !crate::bulk::list(dir, &mut listed).ok()? {
        return None;
    }
    listed.retain(|e| !matches!(&e.name[..], b"" | b"." | b".."));
    listed.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if let Some(filter) = filter {
        let mut names: Vec<OsString> = listed.iter().map(|e| OsString::from_vec(e.name.clone())).collect();
        let before = names.len();
        filter.names(path, &mut names);
        if names.len() != before {
            let kept: std::collections::HashSet<&[u8]> = names.iter().map(|n| n.as_bytes()).collect();
            listed.retain(|e| kept.contains(&e.name[..]));
        }
    }
    let mut entries = Vec::with_capacity(listed.len());
    for e in listed {
        let name = OsString::from_vec(e.name);
        let (Some(links), true) = (e.nlink, e.complete && kind_of(e.mode) == Kind::File) else {
            entries.extend(described(dir, path, name, symlinks, filter, failures));
            continue;
        };
        let time = |secs, nanos: i64| Time { secs, nanos: nanos.clamp(0, 999_999_999) as u32 };
        let entry = Entry {
            name,
            kind: Kind::File,
            followed: false,
            mode: e.mode & 0o7777,
            uid: e.uid,
            gid: e.gid,
            links,
            device: e.dev,
            inode: e.ino,
            special: 0,
            size: e.size,
            allocated: e.allocated,
            modified: time(e.mtime, e.mtime_nsec),
            changed: time(e.ctime, e.ctime_nsec),
        };
        if filter.is_none_or(|f| f.keep(path, &entry)) {
            entries.push(entry);
        }
    }
    Some(entries)
}
