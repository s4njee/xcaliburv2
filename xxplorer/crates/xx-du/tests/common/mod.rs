//! Test doubles shared by the scanner's and the totals' tests (plan-ncdu.md §3.7).
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use xx_du::fs::{CloneInfo, Fs, RealFs, Stat};

/// The real filesystem with faults injected by path.
#[derive(Default)]
pub struct FaultFs {
    /// Opening this folder fails with this error (deleted, permission changed).
    pub open_fails: HashMap<PathBuf, io::ErrorKind>,
    /// This folder's (dev, ino) changes once opened (replaced by another).
    pub swapped: HashSet<PathBuf>,
    /// Reading this folder hangs this long (a dead FUSE or network mount).
    pub hangs: HashMap<PathBuf, Duration>,
    /// Extra names listed in a folder that vanish before they're stat'ed.
    pub phantoms: HashMap<PathBuf, Vec<Vec<u8>>>,
    /// Stat of this path fails with EIO.
    pub stat_io_error: HashSet<PathBuf>,
    /// Stat of this path reports this device (a mount point).
    pub dev_of: HashMap<PathBuf, u64>,
    /// This file is an APFS clone (MAC-D8).
    pub clones: HashMap<PathBuf, CloneInfo>,
    /// Stat of this file reports these BSD flags (a dataless iCloud file).
    pub bsd_flags: HashMap<PathBuf, u32>,
}

pub struct FaultDir {
    fd: OwnedFd,
    path: PathBuf,
}

impl Fs for FaultFs {
    type Dir = FaultDir;

    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        RealFs.stat_path(path)
    }

    fn open_dir(&self, path: &Path) -> io::Result<FaultDir> {
        if let Some(kind) = self.open_fails.get(path) {
            return Err(io::Error::from(*kind));
        }
        Ok(FaultDir {
            fd: RealFs.open_dir(path)?,
            path: path.to_path_buf(),
        })
    }

    fn dir_id(&self, dir: &FaultDir) -> io::Result<(u64, u64)> {
        let (dev, ino) = RealFs.dir_id(&dir.fd)?;
        let dev = self.dev_of.get(&dir.path).copied().unwrap_or(dev);
        Ok(if self.swapped.contains(&dir.path) {
            (dev, ino + 1_000_000)
        } else {
            (dev, ino)
        })
    }

    fn read_names(&self, dir: &mut FaultDir) -> io::Result<Vec<Vec<u8>>> {
        if let Some(d) = self.hangs.get(&dir.path) {
            std::thread::sleep(*d);
        }
        let mut names = RealFs.read_names(&mut dir.fd)?;
        names.extend(self.phantoms.get(&dir.path).cloned().unwrap_or_default());
        Ok(names)
    }

    fn stat_at(&self, dir: &FaultDir, name: &[u8]) -> io::Result<Stat> {
        let path = dir.path.join(OsStr::from_bytes(name));
        if self.stat_io_error.contains(&path) {
            return Err(io::Error::other("I/O error (injected)"));
        }
        let mut st = RealFs.stat_at(&dir.fd, name)?;
        if let Some(dev) = self.dev_of.get(&path) {
            st.dev = *dev;
        }
        if let Some(flags) = self.bsd_flags.get(&path) {
            st.bsd_flags = *flags;
        }
        Ok(st)
    }

    fn clone_info(&self, dir: &FaultDir, name: &[u8]) -> Option<CloneInfo> {
        self.clones
            .get(&dir.path.join(OsStr::from_bytes(name)))
            .copied()
    }

    fn read_at(&self, dir: &FaultDir, name: &[u8], limit: usize) -> io::Result<Vec<u8>> {
        RealFs.read_at(&dir.fd, name, limit)
    }
}
