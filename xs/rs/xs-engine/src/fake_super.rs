//! `--fake-super` (P2-1): what only root may set on a file is kept in an attribute of it, so that
//! a backup on a machine without root gives owners, set-id bits and devices back. The attribute
//! is rsync's, so either program can restore what the other kept.

use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::protocol::{EntryMeta, Options, T_BLK, T_CHR, T_FIFO, T_REG, T_SOCK};
use crate::xattr;

/// `MODE MAJOR,MINOR UID:GID`, the mode in octal with its type bits.
#[cfg(target_os = "linux")]
pub const NAME: &[u8] = b"user.rsync.%stat";
#[cfg(not(target_os = "linux"))]
pub const NAME: &[u8] = b"rsync.%stat";

const TYPE: u32 = 0o170000;
const DIR: u32 = 0o040000;

/// What an entry has besides its contents and times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub mode: u32,
    pub rdev: u64,
    pub uid: u32,
    pub gid: u32,
}

impl Kept {
    fn parse(text: &[u8]) -> Option<Kept> {
        let text = std::str::from_utf8(text).ok()?;
        let mut parts = text.split_ascii_whitespace();
        let mode = u32::from_str_radix(parts.next()?, 8).ok()?;
        let (major, minor) = parts.next()?.split_once(',')?;
        let (uid, gid) = parts.next()?.split_once(':')?;
        let rdev = u64::from(major.parse::<u32>().ok()?) << 32 | u64::from(minor.parse::<u32>().ok()?);
        let kept = Kept { mode, rdev, uid: uid.parse().ok()?, gid: gid.parse().ok()? };
        (parts.next().is_none() && kind_of(mode).is_some() && mode <= 0o177777).then_some(kept)
    }

    fn text(self) -> String {
        format!("{:o} {},{} {}:{}", self.mode, self.rdev >> 32, self.rdev as u32, self.uid, self.gid)
    }

    fn real(metadata: &Metadata) -> Kept {
        Kept { mode: metadata.mode(), rdev: 0, uid: metadata.uid(), gid: metadata.gid() }
    }
}

/// The types a file or folder can stand for.
fn kind_of(mode: u32) -> Option<u8> {
    Some(match mode & TYPE {
        0o100000 => T_REG,
        DIR => crate::protocol::T_DIR,
        0o010000 => T_FIFO,
        0o140000 => T_SOCK,
        0o020000 => T_CHR,
        0o060000 => T_BLK,
        _ => return None,
    })
}

/// What is kept for `path`, a file or a folder (`plain`), when this end has `--fake-super`.
pub fn read(opts: &Options, path: &Path, plain: bool) -> Option<Kept> {
    if !opts.fake_super || !plain {
        return None;
    }
    let kept = Kept::parse(&xattr::get(path, NAME).ok()?)?;
    // A folder is only ever a folder.
    let folder = fs::symlink_metadata(path).ok()?.is_dir();
    (folder == (kept.mode & TYPE == DIR)).then_some(kept)
}

/// A source entry as it was before it was kept here.
pub fn see(opts: &Options, path: &Path, entry: &mut EntryMeta) {
    let plain = matches!(entry.kind, T_REG | crate::protocol::T_DIR);
    let Some(kept) = read(opts, path, plain) else { return };
    let kind = kind_of(kept.mode).unwrap_or(entry.kind);
    if kind != entry.kind {
        entry.size = 0;
        entry.rdev = if matches!(kind, T_CHR | T_BLK) { kept.rdev } else { 0 };
        entry.kind = kind;
    }
    (entry.attrs.mode, entry.attrs.uid, entry.attrs.gid) = (kept.mode & 0o7777, kept.uid, kept.gid);
}

/// The mode the entry itself gets: nothing that needs root, and always open to its owner.
fn real_mode(mode: u32, folder: bool) -> u32 {
    mode & 0o777 | if folder { 0o700 } else { 0o600 }
}

/// Keep `wanted` for an entry that is `real` and has `now` in its attribute.
fn change(real: &Metadata, now: Option<Kept>, wanted: Kept, set: impl Fn(Option<&[u8]>) -> io::Result<()>) -> io::Result<()> {
    let as_is = Kept { mode: real.mode() & TYPE | real_mode(wanted.mode, real.is_dir()), ..Kept::real(real) };
    if wanted == as_is {
        return if now.is_some() { set(None) } else { Ok(()) };
    }
    if now == Some(wanted) {
        return Ok(());
    }
    set(Some(wanted.text().as_bytes()))
}

fn said(path: &Path, result: io::Result<()>) {
    if let Err(error) = result {
        let message = format!("cannot keep the owner and mode of \"{}\": {}", path.display(), crate::errors::describe(&error));
        crate::errors::attribute_failed(path, &error, &message);
    }
}

/// Keep the owner and mode of an open file that is to be `path`. Returns the mode to give it.
pub fn keep_file(file: &File, path: &Path, uid: Option<u32>, gid: Option<u32>, mode: u32) -> u32 {
    said(
        path,
        file.metadata().and_then(|real| {
            let now = xattr::get_open(file, NAME).ok().and_then(|text| Kept::parse(&text));
            let was = now.unwrap_or(Kept::real(&real));
            let wanted = Kept {
                mode: real.mode() & TYPE | mode & 0o7777,
                rdev: 0,
                uid: uid.unwrap_or(was.uid),
                gid: gid.unwrap_or(was.gid),
            };
            change(&real, now, wanted, |value| xattr::set_open(file, NAME, value))
        }),
    );
    real_mode(mode, false)
}

/// The same for a folder, or a file that stands for something else. Its type stays.
pub fn keep(path: &Path, uid: Option<u32>, gid: Option<u32>, mode: u32) -> u32 {
    let mut folder = false;
    said(
        path,
        fs::symlink_metadata(path).and_then(|real| {
            folder = real.is_dir();
            let now = xattr::get(path, NAME).ok().and_then(|text| Kept::parse(&text));
            let was = now.unwrap_or(Kept::real(&real));
            let wanted = Kept {
                mode: was.mode & TYPE | mode & 0o7777,
                rdev: was.rdev,
                uid: uid.unwrap_or(was.uid),
                gid: gid.unwrap_or(was.gid),
            };
            change(&real, now, wanted, |value| set_path(path, value))
        }),
    );
    real_mode(mode, folder)
}

fn set_path(path: &Path, value: Option<&[u8]>) -> io::Result<()> {
    match value {
        Some(value) => xattr::set(path, NAME, value),
        None => xattr::remove(path, NAME),
    }
}

/// An empty file that stands for a device, FIFO or socket.
pub fn make_node(path: &Path, entry: &EntryMeta, (uid, gid): (Option<u32>, Option<u32>)) -> io::Result<()> {
    let kind = match entry.kind {
        T_FIFO => 0o010000,
        T_SOCK => 0o140000,
        T_CHR => 0o020000,
        _ => 0o060000,
    };
    let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    let real = file.metadata()?;
    let rdev = if matches!(entry.kind, T_CHR | T_BLK) { entry.rdev } else { 0 };
    let kept =
        Kept { mode: kind | entry.attrs.mode & 0o7777, rdev, uid: uid.unwrap_or(real.uid()), gid: gid.unwrap_or(real.gid()) };
    let result = xattr::set_open(&file, NAME, Some(kept.text().as_bytes()))
        .and_then(|()| file.set_permissions(PermissionsExt::from_mode(real_mode(entry.attrs.mode, false))));
    if result.is_err() {
        // Without its attribute it is an empty file of that name, which nobody asked for.
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_attribute_is_rsyncs() {
        let kept = Kept::parse(b"60660 8,17 0:6").unwrap();
        assert_eq!(kept, Kept { mode: 0o60660, rdev: 8 << 32 | 17, uid: 0, gid: 6 });
        assert_eq!(kept.text(), "60660 8,17 0:6");
        for bad in
            ["", "100644", "100644 0,0", "100644 0 1:2", "120777 0,0 1:2", "100644 0,0 1:2 3", "x 0,0 1:2", "700100644 0,0 1:2"]
        {
            assert_eq!(Kept::parse(bad.as_bytes()), None, "{bad}");
        }
    }
}
