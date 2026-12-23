//! xs's browse session: one long-lived connection that lists, stats and reads a remote machine's
//! files, for a file manager (xxplorer's remote view). It is read-only.
//!
//! The remote side is `xs --browse`, started like a transfer's `xs --server`: through ssh,
//! on the remote shell's stdin and stdout. Frames are xs-wire's (a little-endian `u32` length, a
//! type byte, the payload; integers LEB128), with their own types, so a browse session can never
//! be mistaken for a transfer.
//!
//! The client opens with [`HELLO`] (protocol version, its name) and the server answers with
//! [`HELLO`] (its version, the longest read it serves, its home folder, its program version).
//! Every request then carries an id the client picks; replies carry it back, so several can be
//! in flight and a long listing never holds up a read. A request ends with exactly one of
//! [`END`], [`ENTRY`], [`SPACE`] or [`ERROR`]:
//!
//! | Request | Payload | Replies |
//! | --- | --- | --- |
//! | [`STAT`] | id, path, follow (byte) | [`ENTRY`] or [`ERROR`] |
//! | [`LIST`] | id, path | [`ENTRIES`]…, then [`END`] or [`ERROR`] |
//! | [`READ`] | id, path, offset, length | [`DATA`]…, then [`END`] or [`ERROR`] |
//! | [`STATFS`] | id, path | [`SPACE`] or [`ERROR`] |
//! | [`CANCEL`] | id of a request | that request ends early with [`ERROR`] ([`Failure::Cancelled`]) |
//!
//! Paths are absolute byte strings: filenames are bytes, as everywhere in xs.

use std::io;

use xs_wire::{DecodeError, Decoder, Encoder};

pub mod client;
pub mod server;

pub use client::{Client, Target};

/// This protocol's version. A server answers with the highest it speaks; the client refuses one
/// below [`VERSION`].
pub const VERSION: u64 = 1;

/// The option that starts the server: `xs --browse`.
pub const OPTION: &str = "--browse";

// Frame types, apart from xs-wire's transfer frames (which stay below 0x80).
pub const HELLO: u8 = 0x80;
pub const STAT: u8 = 0x81;
pub const LIST: u8 = 0x82;
pub const READ: u8 = 0x83;
pub const STATFS: u8 = 0x84;
pub const CANCEL: u8 = 0x85;
pub const ENTRY: u8 = 0x90;
pub const ENTRIES: u8 = 0x91;
pub const DATA: u8 = 0x92;
pub const SPACE: u8 = 0x93;
pub const END: u8 = 0x94;
pub const ERROR: u8 = 0x95;

/// The longest read one [`READ`] may ask for.
pub const MAX_READ: u64 = 4 << 20;
/// The most a request frame may hold (a path is at most 4 KiB).
pub const MAX_REQUEST: u32 = 64 << 10;
/// The most a reply frame may hold: well over [`BATCH_BYTES`] and an entry, or [`DATA_CHUNK`].
pub const MAX_REPLY: u32 = 8 << 20;
/// Entries per [`ENTRIES`] frame, and the bytes after which a frame is sent early.
pub const BATCH: usize = 512;
pub const BATCH_BYTES: usize = 256 << 10;
/// Bytes per [`DATA`] frame.
pub const DATA_CHUNK: usize = 256 << 10;

/// What kind of item an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    File,
    Dir,
    Symlink,
    Other,
}

impl Kind {
    fn byte(self) -> u8 {
        match self {
            Kind::File => b'f',
            Kind::Dir => b'd',
            Kind::Symlink => b'l',
            Kind::Other => b'o',
        }
    }

    fn from_byte(byte: u8) -> Kind {
        match byte {
            b'f' => Kind::File,
            b'd' => Kind::Dir,
            b'l' => Kind::Symlink,
            _ => Kind::Other,
        }
    }
}

/// One item, as `lstat` (or `stat`, when asked to follow) sees it on the remote machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The item's name: the last component of its path (the whole path for `/`).
    pub name: Vec<u8>,
    pub kind: Kind,
    /// `st_mode`, type bits included (they are the same on Linux and macOS).
    pub mode: u32,
    pub size: u64,
    /// Allocated 512-byte blocks.
    pub blocks: u64,
    pub mtime: i64,
    pub mtime_nsec: u32,
    pub ctime: i64,
    pub ino: u64,
    pub nlink: u64,
    pub uid: u32,
    pub gid: u32,
    /// A symlink's target; empty for anything else.
    pub link: Vec<u8>,
}

impl Entry {
    pub fn put(&self, e: &mut Encoder) {
        e.str(&self.name)
            .byte(self.kind.byte())
            .var(u64::from(self.mode))
            .var(self.size)
            .var(self.blocks)
            .svar(self.mtime)
            .var(u64::from(self.mtime_nsec))
            .svar(self.ctime)
            .var(self.ino)
            .var(self.nlink)
            .var(u64::from(self.uid))
            .var(u64::from(self.gid))
            .str(&self.link);
    }

    pub fn get(d: &mut Decoder<'_>) -> Result<Entry, DecodeError> {
        Ok(Entry {
            name: d.str()?.to_vec(),
            kind: Kind::from_byte(d.byte()?),
            mode: small(d.var()?)?,
            size: d.var()?,
            blocks: d.var()?,
            mtime: d.svar()?,
            mtime_nsec: small(d.var()?)?,
            ctime: d.svar()?,
            ino: d.var()?,
            nlink: d.var()?,
            uid: small(d.var()?)?,
            gid: small(d.var()?)?,
            link: d.str()?.to_vec(),
        })
    }
}

fn small(value: u64) -> Result<u32, DecodeError> {
    u32::try_from(value).map_err(|_| DecodeError::Invalid(format!("{value} is out of range")))
}

/// A filesystem's space, as `statvfs` reports it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Space {
    pub block_size: u64,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
    pub files: u64,
    pub files_free: u64,
    pub name_max: u64,
}

impl Space {
    pub fn put(&self, e: &mut Encoder) {
        e.var(self.block_size)
            .var(self.blocks)
            .var(self.free)
            .var(self.available)
            .var(self.files)
            .var(self.files_free)
            .var(self.name_max);
    }

    pub fn get(d: &mut Decoder<'_>) -> Result<Space, DecodeError> {
        Ok(Space {
            block_size: d.var()?,
            blocks: d.var()?,
            free: d.var()?,
            available: d.var()?,
            files: d.var()?,
            files_free: d.var()?,
            name_max: d.var()?,
        })
    }
}

/// Why a request failed, in words both ends agree on (errno numbers differ between Linux and
/// macOS).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    NotFound,
    PermissionDenied,
    NotADirectory,
    IsADirectory,
    TooManyLinks,
    NameTooLong,
    InvalidRequest,
    Cancelled,
    Other,
}

impl Failure {
    pub fn code(self) -> u64 {
        match self {
            Failure::NotFound => 1,
            Failure::PermissionDenied => 2,
            Failure::NotADirectory => 3,
            Failure::IsADirectory => 4,
            Failure::TooManyLinks => 5,
            Failure::NameTooLong => 6,
            Failure::InvalidRequest => 7,
            Failure::Cancelled => 8,
            _ => 0,
        }
    }

    pub fn from_code(code: u64) -> Failure {
        match code {
            1 => Failure::NotFound,
            2 => Failure::PermissionDenied,
            3 => Failure::NotADirectory,
            4 => Failure::IsADirectory,
            5 => Failure::TooManyLinks,
            6 => Failure::NameTooLong,
            7 => Failure::InvalidRequest,
            8 => Failure::Cancelled,
            _ => Failure::Other,
        }
    }

    /// The failure an I/O error on the serving machine stands for.
    pub fn of(error: &io::Error) -> Failure {
        match error.raw_os_error() {
            Some(libc::ENOENT) => Failure::NotFound,
            Some(libc::EACCES | libc::EPERM) => Failure::PermissionDenied,
            Some(libc::ENOTDIR) => Failure::NotADirectory,
            Some(libc::EISDIR) => Failure::IsADirectory,
            Some(libc::ELOOP) => Failure::TooManyLinks,
            Some(libc::ENAMETOOLONG) => Failure::NameTooLong,
            _ => match error.kind() {
                io::ErrorKind::NotFound => Failure::NotFound,
                io::ErrorKind::PermissionDenied => Failure::PermissionDenied,
                io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => Failure::InvalidRequest,
                _ => Failure::Other,
            },
        }
    }

    /// This machine's errno for it.
    pub fn errno(self) -> i32 {
        match self {
            Failure::NotFound => libc::ENOENT,
            Failure::PermissionDenied => libc::EACCES,
            Failure::NotADirectory => libc::ENOTDIR,
            Failure::IsADirectory => libc::EISDIR,
            Failure::TooManyLinks => libc::ELOOP,
            Failure::NameTooLong => libc::ENAMETOOLONG,
            Failure::InvalidRequest => libc::EINVAL,
            Failure::Cancelled => libc::ECANCELED,
            Failure::Other => libc::EIO,
        }
    }

    /// An I/O error on this machine, keeping the server's words.
    pub fn into_error(self, message: &str) -> io::Error {
        let errno = io::Error::from_raw_os_error(self.errno());
        if message.is_empty() {
            errno
        } else {
            io::Error::new(errno.kind(), format!("{message} ({errno})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_and_space_round_trip() {
        let entry = Entry {
            name: b"caf\xe9 \xff".to_vec(),
            kind: Kind::Symlink,
            mode: 0o120777,
            size: 7,
            blocks: 0,
            mtime: -5,
            mtime_nsec: 999_999_999,
            ctime: 1_800_000_000,
            ino: u64::MAX,
            nlink: 1,
            uid: 501,
            gid: 20,
            link: b"../target".to_vec(),
        };
        let mut e = Encoder::new();
        entry.put(&mut e);
        let space = Space { block_size: 4096, blocks: 10, free: 5, available: 4, files: 100, files_free: 50, name_max: 255 };
        space.put(&mut e);
        let bytes = e.into_bytes();
        let mut d = Decoder::new(&bytes);
        assert_eq!(Entry::get(&mut d).unwrap(), entry);
        assert_eq!(Space::get(&mut d).unwrap(), space);
        assert!(d.is_empty());
    }

    #[test]
    fn failures_cross_between_machines_by_name() {
        for failure in [
            Failure::NotFound,
            Failure::PermissionDenied,
            Failure::NotADirectory,
            Failure::IsADirectory,
            Failure::TooManyLinks,
            Failure::NameTooLong,
            Failure::InvalidRequest,
            Failure::Cancelled,
            Failure::Other,
        ] {
            assert_eq!(Failure::from_code(failure.code()), failure);
            let error = failure.into_error("");
            if failure != Failure::Cancelled && failure != Failure::Other {
                assert_eq!(Failure::of(&error), failure);
            }
        }
        let error = Failure::NotFound.into_error("/x/y");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().starts_with("/x/y ("));
    }
}
