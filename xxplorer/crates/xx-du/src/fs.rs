//! What the scanner needs from a filesystem, as a trait, so tests can inject faults (permission
//! errors, folders vanishing or swapped mid-scan, hung mounts; plan-ncdu.md §3.7).
//! [`RealFs`] is the real one: `openat(O_DIRECTORY|O_NOFOLLOW)`, `getdents64` and
//! `statx(AT_SYMLINK_NOFOLLOW|AT_STATX_DONT_SYNC)`, as spike D0 chose.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, StatxFlags};

use crate::tree::Kind;

/// What the scanner records of an entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub kind: Kind,
    pub apparent: u64,
    pub allocated: u64,
    /// Seconds since the Unix epoch.
    pub mtime: i64,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
}

pub trait Fs: Send + Sync + 'static {
    type Dir: Send;

    /// `lstat` of a path (the scan's root).
    fn stat_path(&self, path: &Path) -> io::Result<Stat>;
    /// Open a folder without following a symlink in its last component.
    fn open_dir(&self, path: &Path) -> io::Result<Self::Dir>;
    /// The open folder's (device, inode), to check it is the folder that was listed.
    fn dir_id(&self, dir: &Self::Dir) -> io::Result<(u64, u64)>;
    /// The folder's entry names, without `.` and `..`.
    fn read_names(&self, dir: &mut Self::Dir) -> io::Result<Vec<Vec<u8>>>;
    /// `lstat` of an entry of an open folder.
    fn stat_at(&self, dir: &Self::Dir, name: &[u8]) -> io::Result<Stat>;
    /// Up to `limit` bytes of a small file in an open folder (a `.hidden` list).
    fn read_at(&self, dir: &Self::Dir, name: &[u8], limit: usize) -> io::Result<Vec<u8>>;
}

/// The real filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct RealFs;

thread_local! {
    static DIRENT_BUF: RefCell<Vec<MaybeUninit<u8>>> =
        RefCell::new(vec![MaybeUninit::uninit(); 64 * 1024]);
}

const MASK: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::INO)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::MTIME);

fn from_statx(st: &rustix::fs::Statx) -> Stat {
    let kind = match FileType::from_raw_mode(u32::from(st.stx_mode)) {
        FileType::Directory => Kind::Dir,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Symlink,
        _ => Kind::Other,
    };
    Stat {
        kind,
        apparent: st.stx_size,
        allocated: st.stx_blocks.saturating_mul(512),
        mtime: st.stx_mtime.tv_sec,
        dev: rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor),
        ino: st.stx_ino,
        nlink: u64::from(st.stx_nlink),
    }
}

impl Fs for RealFs {
    type Dir = OwnedFd;

    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        let st = rustix::fs::statx(
            rustix::fs::CWD,
            path,
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
            MASK,
        )?;
        Ok(from_statx(&st))
    }

    fn open_dir(&self, path: &Path) -> io::Result<OwnedFd> {
        Ok(rustix::fs::openat(
            rustix::fs::CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    }

    fn dir_id(&self, dir: &OwnedFd) -> io::Result<(u64, u64)> {
        let st = rustix::fs::fstat(dir)?;
        Ok((st.st_dev, st.st_ino))
    }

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

    fn stat_at(&self, dir: &OwnedFd, name: &[u8]) -> io::Result<Stat> {
        let st = rustix::fs::statx(
            dir,
            OsStr::from_bytes(name),
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
            MASK,
        )?;
        Ok(from_statx(&st))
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
}
