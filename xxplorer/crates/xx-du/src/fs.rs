//! What the scanner needs from a filesystem, as a trait, so tests can inject faults (permission
//! errors, folders vanishing or swapped mid-scan, hung mounts; plan-ncdu.md §3.7).
//! [`RealFs`] is the real one: `openat(O_DIRECTORY|O_NOFOLLOW)`, `getdents64` and
//! `statx(AT_SYMLINK_NOFOLLOW|AT_STATX_DONT_SYNC)` on Linux, and descriptor-relative
//! directory streams and `fstatat` on macOS.

#[cfg(target_os = "linux")]
use std::cell::RefCell;
use std::io;
#[cfg(target_os = "linux")]
use std::mem::MaybeUninit;
use std::path::Path;
#[cfg(unix)]
use std::{
    ffi::OsStr,
    io::Read,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
};

#[cfg(unix)]
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
#[cfg(target_os = "linux")]
use rustix::fs::{RawDir, StatxFlags};
#[cfg(unix)]
use xx_core::cloud;

use crate::tree::{DeviceId, FileId, Kind};

#[cfg(windows)]
#[path = "fs_windows.rs"]
mod windows;

/// What the scanner records of an entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    pub apparent: u64,
    pub allocated: u64,
    /// Seconds since the Unix epoch.
    pub mtime: i64,
    pub dev: DeviceId,
    pub ino: FileId,
    pub nlink: u64,
    /// The BSD file flags (`st_flags`; macOS only, 0 elsewhere).
    pub bsd_flags: u32,
    #[cfg(windows)]
    pub hidden: bool,
    #[cfg(windows)]
    pub online_only: bool,
    #[cfg(windows)]
    pub volume_mount: bool,
    #[cfg(windows)]
    pub system_area: bool,
    #[cfg(windows)]
    pub windows_installation: bool,
}

/// macOS: the file's data is in the cloud only (an evicted iCloud Drive file).
pub const SF_DATALESS: u32 = 0x4000_0000;

/// What APFS says about a file's blocks being shared with clones (MAC-D8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloneInfo {
    /// Files made by copying the same file whole (`cp -c`) share it.
    pub id: u64,
    /// How many files share [`Self::id`].
    pub refcnt: u32,
    /// Bytes only this file has.
    pub private: u64,
}

#[cfg(windows)]
pub type Entries = Vec<(Vec<u8>, io::Result<Stat>)>;

pub trait Fs: Send + Sync + 'static {
    type Dir: Send;

    /// `lstat` of a path (the scan's root).
    fn stat_path(&self, path: &Path) -> io::Result<Stat>;
    /// Open a folder without following a symlink in its last component.
    fn open_dir(&self, path: &Path) -> io::Result<Self::Dir>;
    /// The open folder's (device, inode), to check it is the folder that was listed.
    fn dir_id(&self, dir: &Self::Dir) -> io::Result<(DeviceId, FileId)>;
    /// The folder's entry names, without `.` and `..`.
    #[cfg(unix)]
    fn read_names(&self, dir: &mut Self::Dir) -> io::Result<Vec<Vec<u8>>>;
    /// `lstat` of an entry of an open folder.
    #[cfg(unix)]
    fn stat_at(&self, dir: &Self::Dir, name: &[u8]) -> io::Result<Stat>;
    /// Up to `limit` bytes of a small file in an open folder (a `.hidden` list).
    #[cfg(unix)]
    fn read_at(&self, dir: &Self::Dir, name: &[u8], limit: usize) -> io::Result<Vec<u8>>;
    /// A file's clone information, when it may share blocks with another (APFS).
    fn clone_info(&self, _dir: &Self::Dir, _name: &[u8]) -> Option<CloneInfo> {
        None
    }

    /// Native names and metadata returned together, without opening ordinary entries or reading file data.
    #[cfg(windows)]
    fn read_entries(
        &self,
        dir: &mut Self::Dir,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> io::Result<Entries>;
}

/// The real filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

#[cfg(target_os = "linux")]
thread_local! {
    static DIRENT_BUF: RefCell<Vec<MaybeUninit<u8>>> =
        RefCell::new(vec![MaybeUninit::uninit(); 64 * 1024]);
}

#[cfg(target_os = "linux")]
const MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::INO)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::MTIME);

#[cfg(target_os = "linux")]
fn from_statx(st: &rustix::fs::Statx) -> Stat {
    Stat {
        kind: kind(u32::from(st.stx_mode)),
        apparent: st.stx_size,
        allocated: st.stx_blocks.saturating_mul(512),
        mtime: st.stx_mtime.tv_sec,
        dev: rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor),
        ino: st.stx_ino,
        nlink: u64::from(st.stx_nlink),
        bsd_flags: 0,
    }
}

#[cfg(unix)]
fn kind(mode: u32) -> Kind {
    match FileType::from_raw_mode(mode as _) {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    }
}

#[cfg(target_os = "macos")]
fn from_stat(st: &fs::Stat) -> Stat {
    Stat {
        kind: kind(u32::from(st.st_mode)),
        apparent: st.st_size.max(0) as u64,
        allocated: (st.st_blocks.max(0) as u64).saturating_mul(512),
        mtime: st.st_mtime,
        dev: st.st_dev as u32 as u64,
        ino: st.st_ino,
        nlink: u64::from(st.st_nlink),
        bsd_flags: st.st_flags,
    }
}

#[cfg(unix)]
impl Fs for RealFs {
    type Dir = OwnedFd;

    #[cfg(target_os = "linux")]
    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        let st = rustix::fs::statx(
            rustix::fs::CWD,
            path,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
            MASK,
        )?;
        Ok(from_statx(&st))
    }

    #[cfg(target_os = "macos")]
    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        Ok(from_stat(&fs::lstat(path)?))
    }

    fn open_dir(&self, path: &Path) -> io::Result<OwnedFd> {
        cloud::local(path)?;
        rustix::fs::openat(
            rustix::fs::CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| cloud::explain(error.into()))
    }

    fn dir_id(&self, dir: &OwnedFd) -> io::Result<(u64, u64)> {
        let st = fs::fstat(dir)?;
        #[cfg(target_os = "linux")]
        let dev = st.st_dev;
        #[cfg(target_os = "macos")]
        let dev = st.st_dev as u32 as u64;
        Ok((dev, st.st_ino))
    }

    #[cfg(target_os = "linux")]
    fn read_names(&self, dir: &mut OwnedFd) -> io::Result<Vec<Vec<u8>>> {
        DIRENT_BUF.with(|buf| {
            let mut buf = buf.borrow_mut();
            let mut raw = RawDir::new(&*dir, &mut buf);
            let mut names = Vec::new();
            while let Some(entry) = raw.next() {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if name != b"." && name != b".." {
                    names.push(name.to_vec());
                }
            }
            Ok(names)
        })
    }

    #[cfg(target_os = "macos")]
    fn read_names(&self, dir: &mut OwnedFd) -> io::Result<Vec<Vec<u8>>> {
        let mut names = Vec::new();
        for entry in fs::Dir::read_from(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name != b"." && name != b".." {
                names.push(name.to_vec());
            }
        }
        Ok(names)
    }

    #[cfg(target_os = "linux")]
    fn stat_at(&self, dir: &OwnedFd, name: &[u8]) -> io::Result<Stat> {
        let st = rustix::fs::statx(
            dir,
            OsStr::from_bytes(name),
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
            MASK,
        )?;
        Ok(from_statx(&st))
    }

    #[cfg(target_os = "macos")]
    fn stat_at(&self, dir: &OwnedFd, name: &[u8]) -> io::Result<Stat> {
        Ok(from_stat(&fs::statat(
            dir,
            OsStr::from_bytes(name),
            AtFlags::SYMLINK_NOFOLLOW,
        )?))
    }

    fn read_at(&self, dir: &OwnedFd, name: &[u8], limit: usize) -> io::Result<Vec<u8>> {
        let fd = rustix::fs::openat(
            dir,
            OsStr::from_bytes(name),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut out = Vec::new();
        std::fs::File::from(fd)
            .take(limit as u64)
            .read_to_end(&mut out)?;
        Ok(out)
    }

    #[cfg(target_os = "macos")]
    fn clone_info(&self, dir: &OwnedFd, name: &[u8]) -> Option<CloneInfo> {
        mac::clone_info(dir, name)
    }
}

/// `getattrlistat` for APFS clone information (measured on macOS 26: two `cp -c` copies share
/// a clone id with a count of 2 and no private bytes; a copy changed after cloning has its own
/// id and its changed bytes as private).
#[cfg(target_os = "macos")]
mod mac {
    use std::os::fd::{AsRawFd, OwnedFd};

    use super::CloneInfo;

    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
    const ATTR_CMNEXT_PRIVATESIZE: u32 = 0x0000_0008;
    const ATTR_CMNEXT_CLONEID: u32 = 0x0000_0100;
    const ATTR_CMNEXT_EXT_FLAGS: u32 = 0x0000_0200;
    const ATTR_CMNEXT_CLONE_REFCNT: u32 = 0x0000_1000;
    const FSOPT_NOFOLLOW: u64 = 0x1;
    const FSOPT_ATTR_CMN_EXTENDED: u64 = 0x20;
    const EF_MAY_SHARE_BLOCKS: u64 = 0x1;

    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    unsafe extern "C" {
        fn getattrlistat(
            fd: i32,
            path: *const std::ffi::c_char,
            list: *mut AttrList,
            buf: *mut u8,
            size: usize,
            options: u64,
        ) -> i32;
    }

    pub(super) fn clone_info(dir: &OwnedFd, name: &[u8]) -> Option<CloneInfo> {
        let name = std::ffi::CString::new(name).ok()?;
        let wanted = ATTR_CMNEXT_PRIVATESIZE
            | ATTR_CMNEXT_CLONEID
            | ATTR_CMNEXT_EXT_FLAGS
            | ATTR_CMNEXT_CLONE_REFCNT;
        let mut list = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS,
            volattr: 0,
            dirattr: 0,
            fileattr: 0,
            forkattr: wanted,
        };
        let mut buf = [0u8; 128];
        // SAFETY: the list and buffer outlive the call, and the buffer's size is passed.
        let r = unsafe {
            getattrlistat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut list,
                buf.as_mut_ptr(),
                buf.len(),
                FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
            )
        };
        if r != 0 {
            return None;
        }
        // u32 length, then the returned attribute_set_t (five u32), then the values in order.
        let u32_at = |at: usize| Some(u32::from_ne_bytes(buf.get(at..at + 4)?.try_into().ok()?));
        let u64_at = |at: usize| Some(u64::from_ne_bytes(buf.get(at..at + 8)?.try_into().ok()?));
        let returned = u32_at(4 + 16)?;
        if returned & wanted != wanted {
            return None;
        }
        let at = 4 + 20;
        let private = u64_at(at)?;
        let id = u64_at(at + 8)?;
        let ext_flags = u64_at(at + 16)?;
        let refcnt = u32_at(at + 24)?;
        (ext_flags & EF_MAY_SHARE_BLOCKS != 0).then_some(CloneInfo {
            id,
            refcnt,
            private,
        })
    }
}
