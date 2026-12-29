//! xs's browse session: one long-lived connection that lists, stats and reads a remote machine's
//! files, for a file manager (xxplorer's remote view). It is read-only unless the client asks to
//! write as it starts the server: [`WRITE_ENV`] is set in the server's environment then. An ssh
//! key restricted to `xs --browse` (a forced command) therefore stays read-only.
//!
//! The remote side is `xs --browse`, started like a transfer's `xs --server`: through ssh,
//! on the remote shell's stdin and stdout. Frames are xs-wire's (a little-endian `u32` length, a
//! type byte, the payload; integers LEB128), with their own types, so a browse session can never
//! be mistaken for a transfer.
//!
//! The client opens with [`HELLO`] (protocol version, its name) and the server answers with
//! [`HELLO`] (its version, the longest read it serves, its home folder, its program version and,
//! from version 2, whether it takes changes).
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
//! In a session that may write, and nowhere else (each ends with [`END`] or [`ERROR`]):
//!
//! | Request | Payload | Does |
//! | --- | --- | --- |
//! | [`OPEN`] | id, path, [`OpenHow`] (byte), mode | opens or makes a file; replies [`OPENED`] with a handle |
//! | [`WRITE`] | id, handle, offset, the data | writes all of it |
//! | [`COPY`] | id, path, offset, handle, offset, length | copies part of a file on the server, up to [`MAX_COPY`]; replies [`COPIED`] with how much |
//! | [`SYNC`] | id, handle | brings the file to the disk |
//! | [`CLOSE`] | id, handle | |
//! | [`SYNCDIR`] | id, path | brings the folder's names to the disk |
//! | [`SETATTR`] | id, path, handle (0: none), [`Attributes`] | |
//! | [`MKDIR`] | id, path, mode | |
//! | [`REMOVE`] | id, path, folder (byte) | removes a file or link, or an empty folder |
//! | [`RENAME`] | id, from, to, [`Replace`] (byte) | |
//! | [`SYMLINK`] | id, path, target | makes a link at path |
//! | [`HARDLINK`] | id, from, to | |
//!
//! A link at the end of a path is never followed by these. A change that was cancelled before it
//! began is not made. Requests run side by side, so a client waits for one before it sends
//! another that depends on it.
//!
//! Paths are absolute byte strings: filenames are bytes, as everywhere in xs.
//! Clients on Windows use the same byte paths when connecting to a Unix server.

use std::io;

use xs_wire::{DecodeError, Decoder, Encoder};

#[cfg(unix)]
mod change;
pub mod client;
#[cfg(unix)]
pub mod server;

pub use client::{Client, Target};

/// This protocol's version. A server answers with the highest it speaks.
pub const VERSION: u64 = 2;
/// The oldest version either end still talks to. Version 1 had no changes.
pub const OLDEST: u64 = 1;

/// Set in the server's environment, to anything: the session may change files.
pub const WRITE_ENV: &str = "XS_BROWSE_WRITE";

/// The option that starts the server: `xs --browse`.
pub const OPTION: &str = "--browse";

// Frame types, apart from xs-wire's transfer frames (which stay below 0x80).
pub const HELLO: u8 = 0x80;
pub const STAT: u8 = 0x81;
pub const LIST: u8 = 0x82;
pub const READ: u8 = 0x83;
pub const STATFS: u8 = 0x84;
pub const CANCEL: u8 = 0x85;
pub const OPEN: u8 = 0x86;
pub const WRITE: u8 = 0x87;
pub const SYNC: u8 = 0x88;
pub const CLOSE: u8 = 0x89;
pub const SYNCDIR: u8 = 0x8a;
pub const SETATTR: u8 = 0x8b;
pub const MKDIR: u8 = 0x8c;
pub const REMOVE: u8 = 0x8d;
pub const RENAME: u8 = 0x8e;
pub const SYMLINK: u8 = 0x8f;
pub const ENTRY: u8 = 0x90;
pub const ENTRIES: u8 = 0x91;
pub const DATA: u8 = 0x92;
pub const SPACE: u8 = 0x93;
pub const END: u8 = 0x94;
pub const ERROR: u8 = 0x95;
pub const OPENED: u8 = 0x96;
pub const COPIED: u8 = 0x97;
pub const HARDLINK: u8 = 0xa0;
pub const COPY: u8 = 0xa1;

/// The longest read one [`READ`] may ask for.
pub const MAX_READ: u64 = 4 << 20;
/// The most data one [`WRITE`] may carry.
pub const MAX_WRITE: usize = 1 << 20;
/// The most a request frame may hold (a path is at most 4 KiB), and with a [`WRITE`]'s data.
pub const MAX_REQUEST: u32 = 64 << 10;
pub const MAX_WRITE_REQUEST: u32 = MAX_REQUEST + MAX_WRITE as u32;
/// The most one [`COPY`] copies, so that one request never takes long.
pub const MAX_COPY: u64 = 64 << 20;
/// Files a session may have open for changes at once.
pub const MAX_OPEN: usize = 1024;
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

/// How to open a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OpenHow {
    pub read: bool,
    pub write: bool,
    /// Make it if it isn't there.
    pub create: bool,
    /// With `create`: refuse one that is there.
    pub exclusive: bool,
    pub truncate: bool,
}

impl OpenHow {
    fn byte(self) -> u8 {
        [self.read, self.write, self.create, self.exclusive, self.truncate]
            .iter()
            .enumerate()
            .fold(0, |byte, (bit, on)| byte | (u8::from(*on) << bit))
    }

    #[cfg(any(unix, test))]
    fn from_byte(byte: u8) -> Option<OpenHow> {
        let on = |bit: u8| byte & (1 << bit) != 0;
        (byte < 1 << 5).then(|| OpenHow { read: on(0), write: on(1), create: on(2), exclusive: on(3), truncate: on(4) })
    }
}

/// What a rename does with an item already at the new name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replace {
    No,
    Yes,
    /// The two change places.
    Exchange,
}

impl Replace {
    fn byte(self) -> u8 {
        self as u8
    }

    #[cfg(any(unix, test))]
    fn from_byte(byte: u8) -> Option<Replace> {
        [Replace::No, Replace::Yes, Replace::Exchange].into_iter().find(|r| r.byte() == byte)
    }
}

/// A time to set: the serving machine's now, or seconds and nanoseconds since 1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stamp {
    Now,
    At(i64, u32),
}

/// What to change about an item; `None` leaves it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attributes {
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub atime: Option<Stamp>,
    pub mtime: Option<Stamp>,
}

impl Attributes {
    pub fn put(&self, e: &mut Encoder) {
        for value in [self.size, self.mode.map(u64::from), self.uid.map(u64::from), self.gid.map(u64::from)] {
            match value {
                None => e.byte(0),
                Some(value) => e.byte(1).var(value),
            };
        }
        for stamp in [self.atime, self.mtime] {
            match stamp {
                None => e.byte(0),
                Some(Stamp::Now) => e.byte(1),
                Some(Stamp::At(seconds, nanos)) => e.byte(2).svar(seconds).var(u64::from(nanos)),
            };
        }
    }

    pub fn get(d: &mut Decoder<'_>) -> Result<Attributes, DecodeError> {
        let invalid = |byte: u8| DecodeError::Invalid(format!("{byte} doesn't say what to change"));
        let mut value = || match d.byte()? {
            0 => Ok(None),
            1 => d.var().map(Some),
            byte => Err(invalid(byte)),
        };
        let size = value()?;
        let mode = value()?.map(small).transpose()?;
        let uid = value()?.map(small).transpose()?;
        let gid = value()?.map(small).transpose()?;
        let mut stamp = || match d.byte()? {
            0 => Ok(None),
            1 => Ok(Some(Stamp::Now)),
            2 => Ok(Some(Stamp::At(d.svar()?, small(d.var()?)?))),
            byte => Err(invalid(byte)),
        };
        Ok(Attributes { size, mode, uid, gid, atime: stamp()?, mtime: stamp()? })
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
    Exists,
    NotEmpty,
    NoSpace,
    OtherFilesystem,
    ReadOnly,
    Busy,
    Unsupported,
    OverQuota,
    TooLarge,
    BadHandle,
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
            Failure::Exists => 9,
            Failure::NotEmpty => 10,
            Failure::NoSpace => 11,
            Failure::OtherFilesystem => 12,
            Failure::ReadOnly => 13,
            Failure::Busy => 14,
            Failure::Unsupported => 15,
            Failure::OverQuota => 16,
            Failure::TooLarge => 17,
            Failure::BadHandle => 18,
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
            9 => Failure::Exists,
            10 => Failure::NotEmpty,
            11 => Failure::NoSpace,
            12 => Failure::OtherFilesystem,
            13 => Failure::ReadOnly,
            14 => Failure::Busy,
            15 => Failure::Unsupported,
            16 => Failure::OverQuota,
            17 => Failure::TooLarge,
            18 => Failure::BadHandle,
            _ => Failure::Other,
        }
    }

    /// The failure an I/O error on the serving machine stands for.
    #[cfg(unix)]
    pub fn of(error: &io::Error) -> Failure {
        match error.raw_os_error() {
            Some(libc::ENOENT) => Failure::NotFound,
            Some(libc::EACCES | libc::EPERM) => Failure::PermissionDenied,
            Some(libc::ENOTDIR) => Failure::NotADirectory,
            Some(libc::EISDIR) => Failure::IsADirectory,
            Some(libc::ELOOP) => Failure::TooManyLinks,
            Some(libc::ENAMETOOLONG) => Failure::NameTooLong,
            Some(libc::EINVAL) => Failure::InvalidRequest,
            Some(libc::EEXIST) => Failure::Exists,
            Some(libc::ENOTEMPTY) => Failure::NotEmpty,
            Some(libc::ENOSPC) => Failure::NoSpace,
            Some(libc::EXDEV) => Failure::OtherFilesystem,
            Some(libc::EROFS) => Failure::ReadOnly,
            Some(libc::EBUSY) => Failure::Busy,
            Some(libc::EDQUOT) => Failure::OverQuota,
            Some(libc::EFBIG) => Failure::TooLarge,
            Some(libc::EBADF) => Failure::BadHandle,
            // The same number on Linux, two on macOS.
            Some(code) if [libc::EOPNOTSUPP, libc::ENOTSUP, libc::ENOSYS].contains(&code) => Failure::Unsupported,
            _ => match error.kind() {
                io::ErrorKind::NotFound => Failure::NotFound,
                io::ErrorKind::PermissionDenied => Failure::PermissionDenied,
                io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData => Failure::InvalidRequest,
                _ => Failure::Other,
            },
        }
    }

    /// This machine's errno for it.
    #[cfg(unix)]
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
            Failure::Exists => libc::EEXIST,
            Failure::NotEmpty => libc::ENOTEMPTY,
            Failure::NoSpace => libc::ENOSPC,
            Failure::OtherFilesystem => libc::EXDEV,
            Failure::ReadOnly => libc::EROFS,
            Failure::Busy => libc::EBUSY,
            Failure::Unsupported => libc::EOPNOTSUPP,
            Failure::OverQuota => libc::EDQUOT,
            Failure::TooLarge => libc::EFBIG,
            Failure::BadHandle => libc::EBADF,
            Failure::Other => libc::EIO,
        }
    }

    /// An I/O error on this machine, keeping the server's words.
    pub fn into_error(self, message: &str) -> io::Error {
        #[cfg(unix)]
        {
            let errno = io::Error::from_raw_os_error(self.errno());
            if message.is_empty() {
                errno
            } else {
                io::Error::new(errno.kind(), Refused { failure: self, message: format!("{message} ({errno})") })
            }
        }
        #[cfg(windows)]
        {
            use io::ErrorKind;
            let kind = match self {
                Failure::NotFound => ErrorKind::NotFound,
                Failure::PermissionDenied => ErrorKind::PermissionDenied,
                Failure::NotADirectory => ErrorKind::NotADirectory,
                Failure::IsADirectory => ErrorKind::IsADirectory,
                Failure::NameTooLong => ErrorKind::InvalidFilename,
                Failure::InvalidRequest => ErrorKind::InvalidInput,
                Failure::Cancelled => ErrorKind::Interrupted,
                Failure::Exists => ErrorKind::AlreadyExists,
                Failure::NotEmpty => ErrorKind::DirectoryNotEmpty,
                Failure::NoSpace => ErrorKind::StorageFull,
                Failure::OtherFilesystem => ErrorKind::CrossesDevices,
                Failure::ReadOnly => ErrorKind::ReadOnlyFilesystem,
                Failure::Busy => ErrorKind::ResourceBusy,
                Failure::Unsupported => ErrorKind::Unsupported,
                Failure::OverQuota => ErrorKind::QuotaExceeded,
                Failure::TooLarge => ErrorKind::FileTooLarge,
                Failure::TooManyLinks | Failure::BadHandle | Failure::Other => ErrorKind::Other,
            };
            let message = if message.is_empty() { io::Error::from(kind).to_string() } else { message.to_owned() };
            io::Error::new(kind, Refused { failure: self, message })
        }
    }
}

/// The server's refusal inside an [`io::Error`], whose kind alone can't tell every failure.
#[derive(Debug)]
pub struct Refused {
    pub failure: Failure,
    message: String,
}

impl Refused {
    /// The failure the server named in `error`, if it did.
    pub fn failure(error: &io::Error) -> Option<Failure> {
        error.get_ref()?.downcast_ref::<Refused>().map(|refused| refused.failure)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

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
            Failure::Exists,
            Failure::NotEmpty,
            Failure::NoSpace,
            Failure::OtherFilesystem,
            Failure::ReadOnly,
            Failure::Busy,
            Failure::Unsupported,
            Failure::OverQuota,
            Failure::TooLarge,
            Failure::BadHandle,
            Failure::Other,
        ] {
            assert_eq!(Failure::from_code(failure.code()), failure);
            let error = failure.into_error("");
            #[cfg(unix)]
            if failure != Failure::Cancelled && failure != Failure::Other {
                assert_eq!(Failure::of(&error), failure);
            }
            #[cfg(windows)]
            assert_eq!(Refused::failure(&error), Some(failure));
        }
        let error = Failure::NotFound.into_error("/x/y");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        #[cfg(unix)]
        assert!(error.to_string().starts_with("/x/y ("));
        #[cfg(windows)]
        assert_eq!(error.to_string(), "/x/y");
        assert_eq!(Refused::failure(&error), Some(Failure::NotFound));
    }

    #[test]
    fn changes_round_trip() {
        for to in [
            Attributes::default(),
            Attributes { size: Some(0), mode: Some(0o600), atime: Some(Stamp::Now), ..Attributes::default() },
            Attributes { uid: Some(0), gid: Some(u32::MAX), mtime: Some(Stamp::At(-3, 999_999_999)), ..Attributes::default() },
        ] {
            let mut e = Encoder::new();
            to.put(&mut e);
            let bytes = e.into_bytes();
            let mut d = Decoder::new(&bytes);
            assert_eq!(Attributes::get(&mut d).unwrap(), to);
            assert!(d.is_empty());
        }
        assert!(Attributes::get(&mut Decoder::new(&[7])).is_err());
        for byte in 0..=255 {
            assert!(OpenHow::from_byte(byte).is_none_or(|how| how.byte() == byte));
            assert!(Replace::from_byte(byte).is_none_or(|replace| replace.byte() == byte));
        }
    }
}
