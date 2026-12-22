//! `--fake-super`: what an ordinary user cannot give a file (its owner, its set-id bits, its
//! being a device or a socket) is kept beside it, in rsync's own xattr and form, so either
//! program can read back what the other wrote:
//!
//! ```text
//! user.rsync.%stat = "MODE MAJOR,MINOR UID:GID"      104755 0,0 0:5
//! ```
//!
//! A file whose own stat says it all has no xattr. A symlink, a FIFO, a socket or a device is
//! a regular file; a symlink's holds its target (a Mac keeps a real symlink, which can have
//! xattrs there). The file itself always stays readable and
//! writable to its owner.

use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::attributes;
use crate::protocol::{Attrs, Options, T_BLK, T_CHR, T_DIR, T_FIFO, T_LNK, T_SOCK};
use crate::xattr;

const STAT: &[u8] = b"user.rsync.%stat";
const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFLNK: u32 = 0o120000;

/// What the xattr says a file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fake {
    /// With the type's bits.
    pub mode: u32,
    /// As the wire has it.
    pub rdev: u32,
    pub uid: u32,
    pub gid: u32,
}

/// Whether a symlink can carry the xattr itself.
pub const REAL_LINKS: bool = cfg!(target_os = "macos");

fn parse(value: &[u8]) -> Option<Fake> {
    let text = std::str::from_utf8(value).ok()?;
    let mut parts = text.trim_end_matches('\0').split(' ');
    let mode = u32::from_str_radix(parts.next()?, 8).ok()?;
    let (major, minor) = parts.next()?.split_once(',')?;
    let (uid, gid) = parts.next()?.split_once(':')?;
    Some(Fake {
        mode,
        rdev: crate::ffi::rdev_of(major.parse().ok()?, minor.parse().ok()?),
        uid: uid.parse().ok()?,
        gid: gid.parse().ok()?,
    })
}

fn format(fake: &Fake) -> Vec<u8> {
    let (major, minor) = crate::ffi::rdev_parts(fake.rdev);
    format!("{:o} {major},{minor} {}:{}", fake.mode, fake.uid, fake.gid).into_bytes()
}

/// What `path`, whose own stat is `metadata`, stands for; `None` when it is just itself.
pub fn read(path: &Path, metadata: &fs::Metadata) -> Option<Fake> {
    if metadata.is_file() || metadata.is_dir() || REAL_LINKS && metadata.is_symlink() {
        xattr::get(path, STAT).ok().as_deref().and_then(parse)
    } else {
        None
    }
}

/// A symlink's target, from the file that stands for one too.
pub fn read_link(path: &Path) -> io::Result<PathBuf> {
    match fs::read_link(path) {
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {
            fs::read(path).map(|target| PathBuf::from(std::ffi::OsString::from_vec(target)))
        }
        result => result,
    }
}

/// Make what stands for a symlink.
pub fn make_link(path: &Path, target: &[u8]) -> io::Result<()> {
    if REAL_LINKS {
        std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), path)
    } else {
        make(path, target)
    }
}

/// Make the regular file that stands for a symlink (to `target`), a device or a special.
pub fn make(path: &Path, target: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    io::Write::write_all(&mut file, std::ffi::OsStr::from_bytes(target).as_bytes())
}

fn type_bits(kind: u8) -> u32 {
    match kind {
        T_DIR => S_IFDIR,
        T_LNK => S_IFLNK,
        T_FIFO => 0o010000,
        T_SOCK => 0o140000,
        T_CHR => 0o020000,
        T_BLK => 0o060000,
        _ => 0o100000,
    }
}

/// Record `mode` (its permission bits), the owner and group in `attrs` that this transfer
/// keeps, and a device's number, and give the file itself what of its mode is safe to have.
pub fn keep(path: &Path, kind: u8, mode: u32, attrs: &Attrs, rdev: u32, opts: &Options) {
    let failed = |error: io::Error| attributes::failed("failed to write xattr user.rsync.%stat for", path, &error);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) => return failed(error),
    };
    let before = read(path, &metadata);
    let own = before.map_or((metadata.uid(), metadata.gid()), |fake| (fake.uid, fake.gid));
    let wanted = Fake {
        mode: type_bits(kind) | (mode & 0o7777),
        rdev: if matches!(kind, T_CHR | T_BLK) { rdev } else { 0 },
        uid: if opts.owner { attrs.uid } else { own.0 },
        gid: if opts.group { attrs.gid } else { own.1 },
    };
    let real = if metadata.is_symlink() {
        metadata.mode()
    } else {
        (metadata.mode() & S_IFMT) | (mode & 0o777) | if metadata.is_dir() { 0o700 } else { 0o600 }
    };
    if metadata.mode() != real {
        attributes::chmod(path, real & 0o7777);
    }
    let itself = Fake { mode: real, rdev: 0, uid: metadata.uid(), gid: metadata.gid() };
    let result = if wanted == itself {
        if before.is_some() {
            xattr::remove(path, STAT)
        } else {
            Ok(())
        }
    } else if before != Some(wanted) {
        xattr::set(path, STAT, &format(&wanted))
    } else {
        Ok(())
    };
    if let Err(error) = result {
        failed(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_xattr_is_the_one_rsync_writes() {
        let fake = Fake { mode: 0o104755, rdev: 0, uid: 0, gid: 5 };
        assert_eq!(format(&fake), b"104755 0,0 0:5");
        assert_eq!(parse(b"104755 0,0 0:5"), Some(fake));
        let device = parse(b"60660 8,17 0:6").unwrap();
        assert_eq!(format(&device), b"60660 8,17 0:6");
        assert_eq!(parse(b"nonsense"), None);
    }
}
