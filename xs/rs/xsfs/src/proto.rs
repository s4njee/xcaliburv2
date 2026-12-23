//! The xsfs wire codec, draft 1 (`docs/xsfs-protocol.md`).
//!
//! The kernel's codec is `kernel/proto.h`; both are checked against the sample frames in
//! `tests/xsfs/golden/`. Every integer is little-endian.

use std::fmt;

pub const PORT: u16 = 7470;
pub const MAGIC_HELLO: u32 = 0x3146_5358; // "XSF1"
pub const VERSION: u16 = 1;
pub const HDR_LEN: usize = 24;
pub const HANDLE_LEN: usize = 16;
pub const ATTR_LEN: usize = 104;
/// The frame limit until HELLO settles one, and the least a peer may offer.
pub const MIN_FRAME: u32 = 4096;
pub const NAME_MAX: usize = 255;
pub const FLAG_REPLY: u16 = 1;
/// The fixed part of a READDIR entry, before its name's bytes.
pub const DIRENT_FIXED: usize = 8 + 8 + 1 + 1 + 2;

pub mod op {
    pub const HELLO: u16 = 1;
    pub const MOUNT: u16 = 2;
    pub const GETATTR: u16 = 3;
    pub const LOOKUP: u16 = 4;
    pub const READDIR: u16 = 5;
    pub const READ: u16 = 6;
    pub const STATFS: u16 = 7;

    /// An operation by its lower-case name, for the server's `--stall` test hook.
    pub fn by_name(name: &str) -> Option<u16> {
        Some(match name {
            "hello" => HELLO,
            "mount" => MOUNT,
            "getattr" => GETATTR,
            "lookup" => LOOKUP,
            "readdir" => READDIR,
            "read" => READ,
            "statfs" => STATFS,
            _ => return None,
        })
    }
}

pub mod dtype {
    pub const UNKNOWN: u8 = 0;
    pub const REG: u8 = 1;
    pub const DIR: u8 = 2;
    pub const LNK: u8 = 3;
    pub const CHR: u8 = 4;
    pub const BLK: u8 = 5;
    pub const FIFO: u8 = 6;
    pub const SOCK: u8 = 7;
}

/// The protocol's error codes, independent of any system's errno numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Status {
    Ok = 0,
    Perm = 1,
    NoEnt = 2,
    Io = 5,
    Acces = 13,
    Exist = 17,
    XDev = 18,
    NotDir = 20,
    IsDir = 21,
    Inval = 22,
    FBig = 27,
    NoSpc = 28,
    RoFs = 30,
    NameTooLong = 36,
    NotEmpty = 39,
    Stale = 70,
    BadCookie = 10001,
    BadHandle = 10002,
    Proto = 10003,
    NotSupp = 10004,
    ServerFault = 10005,
}

impl Status {
    pub fn code(self) -> u32 {
        self as u32
    }

    /// The status for a Linux errno, by the draft's table; anything else is `IO`.
    pub fn from_errno(errno: i32) -> Status {
        match errno {
            libc::EPERM => Status::Perm,
            libc::ENOENT => Status::NoEnt,
            libc::EACCES => Status::Acces,
            libc::EEXIST => Status::Exist,
            libc::EXDEV => Status::XDev,
            libc::ENOTDIR => Status::NotDir,
            libc::EISDIR => Status::IsDir,
            libc::EINVAL => Status::Inval,
            libc::EFBIG => Status::FBig,
            libc::ENOSPC => Status::NoSpc,
            libc::EROFS => Status::RoFs,
            libc::ENAMETOOLONG => Status::NameTooLong,
            libc::ENOTEMPTY => Status::NotEmpty,
            libc::ESTALE => Status::Stale,
            libc::EOPNOTSUPP => Status::NotSupp,
            _ => Status::Io,
        }
    }

    pub fn from_io(err: &std::io::Error) -> Status {
        err.raw_os_error().map_or(Status::Io, Status::from_errno)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Header {
    pub length: u32,
    pub opcode: u16,
    pub flags: u16,
    pub id: u64,
    pub status: u32,
}

pub type Handle = [u8; HANDLE_LEN];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attr {
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev_major: u32,
    pub rdev_minor: u32,
    pub size: u64,
    pub blocks: u64,
    pub ino: u64,
    pub change: u64,
    pub atime_sec: i64,
    pub atime_nsec: u32,
    pub blksize: u32,
    pub mtime_sec: i64,
    pub mtime_nsec: u32,
    pub ctime_sec: i64,
    pub ctime_nsec: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hello {
    pub magic: u32,
    pub min_version: u16,
    pub max_version: u16,
    pub max_frame: u32,
    pub max_io: u32,
    pub credits: u16,
    pub caps: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HelloReply {
    pub version: u16,
    pub credits: u16,
    pub max_frame: u32,
    pub max_io: u32,
    pub caps: u64,
    pub epoch: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statfs {
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub files: u64,
    pub ffree: u64,
    pub bsize: u32,
    pub namemax: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dirent {
    pub next: u64,
    pub ino: u64,
    pub kind: u8,
    pub name: Vec<u8>,
}

/// A frame body ended before a field the reader needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Short;

impl fmt::Display for Short {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("frame ends before a field")
    }
}

impl std::error::Error for Short {}

/// Writes one frame: the header first, its length filled in by [`Writer::finish`].
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new(header: &Header) -> Writer {
        let mut w = Writer { buf: Vec::with_capacity(256) };
        w.u32(header.length);
        w.u16(header.opcode);
        w.u16(header.flags);
        w.u64(header.id);
        w.u32(header.status);
        w.u32(0);
        w
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub fn zeros(&mut self, n: usize) -> &mut Self {
        self.buf.resize(self.buf.len() + n, 0);
        self
    }

    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }

    /// A string: its length as a `u16`, then its bytes. Callers keep names within NAME_MAX.
    pub fn string(&mut self, s: &[u8]) -> &mut Self {
        let len = u16::try_from(s.len()).expect("xsfs strings are shorter than 64 KiB");
        self.u16(len).bytes(s)
    }

    pub fn attr(&mut self, a: &Attr) -> &mut Self {
        self.u32(a.mode).u32(a.nlink).u32(a.uid).u32(a.gid);
        self.u32(a.rdev_major).u32(a.rdev_minor);
        self.u64(a.size).u64(a.blocks).u64(a.ino).u64(a.change);
        self.i64(a.atime_sec).u32(a.atime_nsec).u32(a.blksize);
        self.i64(a.mtime_sec).u32(a.mtime_nsec).u32(0);
        self.i64(a.ctime_sec).u32(a.ctime_nsec).u32(0)
    }

    pub fn hello(&mut self, h: &Hello) -> &mut Self {
        self.u32(h.magic).u16(h.min_version).u16(h.max_version);
        self.u32(h.max_frame).u32(h.max_io).u16(h.credits).u16(0).u64(h.caps)
    }

    pub fn hello_reply(&mut self, r: &HelloReply) -> &mut Self {
        self.u16(r.version).u16(r.credits).u32(r.max_frame).u32(r.max_io).u32(0);
        self.u64(r.caps).u64(r.epoch)
    }

    pub fn statfs(&mut self, s: &Statfs) -> &mut Self {
        self.u64(s.blocks).u64(s.bfree).u64(s.bavail).u64(s.files).u64(s.ffree);
        self.u32(s.bsize).u32(s.namemax)
    }

    pub fn dirent(&mut self, d: &Dirent) -> &mut Self {
        self.u64(d.next).u64(d.ino).u8(d.kind).u8(0).string(&d.name)
    }

    /// Bytes written so far, header included.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn finish(mut self) -> Vec<u8> {
        let len = u32::try_from(self.buf.len()).expect("xsfs frames are shorter than 4 GiB");
        self.buf[..4].copy_from_slice(&len.to_le_bytes());
        self.buf
    }
}

/// Reads fields from a frame, refusing to run past its end.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Short> {
        let end = self.pos.checked_add(n).filter(|&end| end <= self.buf.len()).ok_or(Short)?;
        let at = &self.buf[self.pos..end];
        self.pos = end;
        Ok(at)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Short> {
        Ok(self.take(N)?.try_into().expect("take returns N bytes"))
    }

    pub fn u8(&mut self) -> Result<u8, Short> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16, Short> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32, Short> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64, Short> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn i64(&mut self) -> Result<i64, Short> {
        self.array().map(i64::from_le_bytes)
    }

    pub fn string(&mut self) -> Result<&'a [u8], Short> {
        let len = self.u16()?;
        self.take(usize::from(len))
    }

    pub fn handle(&mut self) -> Result<Handle, Short> {
        self.array()
    }

    pub fn header(&mut self) -> Result<Header, Short> {
        let h = Header { length: self.u32()?, opcode: self.u16()?, flags: self.u16()?, id: self.u64()?, status: self.u32()? };
        self.u32()?;
        Ok(h)
    }

    pub fn attr(&mut self) -> Result<Attr, Short> {
        let mut a = Attr {
            mode: self.u32()?,
            nlink: self.u32()?,
            uid: self.u32()?,
            gid: self.u32()?,
            rdev_major: self.u32()?,
            rdev_minor: self.u32()?,
            size: self.u64()?,
            blocks: self.u64()?,
            ino: self.u64()?,
            change: self.u64()?,
            atime_sec: self.i64()?,
            atime_nsec: self.u32()?,
            blksize: self.u32()?,
            ..Attr::default()
        };
        a.mtime_sec = self.i64()?;
        a.mtime_nsec = self.u32()?;
        self.u32()?;
        a.ctime_sec = self.i64()?;
        a.ctime_nsec = self.u32()?;
        self.u32()?;
        Ok(a)
    }

    pub fn hello(&mut self) -> Result<Hello, Short> {
        let h = Hello {
            magic: self.u32()?,
            min_version: self.u16()?,
            max_version: self.u16()?,
            max_frame: self.u32()?,
            max_io: self.u32()?,
            credits: self.u16()?,
            caps: 0,
        };
        self.u16()?;
        Ok(Hello { caps: self.u64()?, ..h })
    }

    pub fn hello_reply(&mut self) -> Result<HelloReply, Short> {
        let r = HelloReply {
            version: self.u16()?,
            credits: self.u16()?,
            max_frame: self.u32()?,
            max_io: self.u32()?,
            ..HelloReply::default()
        };
        self.u32()?;
        Ok(HelloReply { caps: self.u64()?, epoch: self.u64()?, ..r })
    }

    pub fn statfs(&mut self) -> Result<Statfs, Short> {
        Ok(Statfs {
            blocks: self.u64()?,
            bfree: self.u64()?,
            bavail: self.u64()?,
            files: self.u64()?,
            ffree: self.u64()?,
            bsize: self.u32()?,
            namemax: self.u32()?,
        })
    }

    pub fn dirent(&mut self) -> Result<Dirent, Short> {
        let next = self.u64()?;
        let ino = self.u64()?;
        let kind = self.u8()?;
        self.u8()?;
        Ok(Dirent { next, ino, kind, name: self.string()?.to_vec() })
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
}

#[cfg(test)]
mod golden {
    //! The sample frames in tests/xsfs/golden/, written by make.py from the draft's tables.
    use super::*;

    fn load(name: &str) -> Vec<u8> {
        let path = format!("{}/../../tests/xsfs/golden/{name}.hex", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let digits: Vec<u8> = text
            .lines()
            .map(|line| line.split('#').next().unwrap_or(""))
            .flat_map(|line| line.bytes().filter(u8::is_ascii_hexdigit))
            .collect();
        digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
    }

    fn header(op: u16, id: u64, reply: bool, status: Status) -> Header {
        let flags = if reply { FLAG_REPLY } else { 0 };
        Header { length: 0, opcode: op, flags, id, status: status.code() }
    }

    /// Decodes `bytes`'s header and checks it against `want`, with the frame's own length.
    fn read_header<'a>(bytes: &'a [u8], want: Header) -> Reader<'a> {
        let mut r = Reader::new(bytes);
        let h = r.header().unwrap();
        assert_eq!(h, Header { length: bytes.len() as u32, ..want });
        r
    }

    fn handle_from(first: u8) -> Handle {
        std::array::from_fn(|i| first + i as u8)
    }

    fn attr() -> Attr {
        Attr {
            mode: 0o100644,
            nlink: 2,
            uid: 1000,
            gid: 100,
            rdev_major: 0,
            rdev_minor: 0,
            size: 5_000_000_000,
            blocks: 8,
            ino: 0x1_0000_002A,
            change: 0xFEED,
            atime_sec: 1_766_016_000,
            atime_nsec: 123_456_789,
            blksize: 4096,
            mtime_sec: -1,
            mtime_nsec: 999_999_999,
            ctime_sec: 0x1_0000_0000,
            ctime_nsec: 0,
        }
    }

    #[test]
    fn hello_request() {
        let bytes = load("hello_request");
        let hello = Hello {
            magic: MAGIC_HELLO,
            min_version: 1,
            max_version: 1,
            max_frame: 1_052_672,
            max_io: 1_048_576,
            credits: 64,
            caps: 0,
        };
        let h = header(op::HELLO, 1, false, Status::Ok);
        let mut w = Writer::new(&h);
        w.hello(&hello);
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.hello().unwrap(), hello);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn hello_reply() {
        let bytes = load("hello_reply");
        let reply =
            HelloReply { version: 1, credits: 32, max_frame: 266_240, max_io: 262_144, caps: 0, epoch: 0x0123_4567_89AB_CDEF };
        let h = header(op::HELLO, 1, true, Status::Ok);
        let mut w = Writer::new(&h);
        w.hello_reply(&reply);
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.hello_reply().unwrap(), reply);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn lookup_request_with_a_byte_name() {
        let bytes = load("lookup_request");
        let name = b"caf\xc3\xa9-\xff";
        let h = header(op::LOOKUP, 0x1122_3344_5566_7788, false, Status::Ok);
        let mut w = Writer::new(&h);
        w.bytes(&handle_from(1)).string(name);
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.handle().unwrap(), handle_from(1));
        assert_eq!(r.string().unwrap(), name);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn lookup_reply_with_wide_and_negative_times() {
        let bytes = load("lookup_reply");
        let h = header(op::LOOKUP, 0x1122_3344_5566_7788, true, Status::Ok);
        let mut w = Writer::new(&h);
        w.bytes(&handle_from(0xA0)).attr(&attr());
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.handle().unwrap(), handle_from(0xA0));
        assert_eq!(r.attr().unwrap(), attr());
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn readdir_reply() {
        let bytes = load("readdir_reply");
        let entries = [
            Dirent { next: 1, ino: 11, kind: dtype::DIR, name: b"sub".to_vec() },
            Dirent { next: 2, ino: 12, kind: dtype::REG, name: b"a b.txt".to_vec() },
        ];
        let h = header(op::READDIR, 9, true, Status::Ok);
        let mut w = Writer::new(&h);
        w.u64(0xDEAD_BEEF_CAFE_F00D).u32(2).u8(1).zeros(3);
        for e in &entries {
            w.dirent(e);
        }
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.u64().unwrap(), 0xDEAD_BEEF_CAFE_F00D);
        assert_eq!(r.u32().unwrap(), 2);
        assert_eq!(r.u8().unwrap(), 1);
        r.take(3).unwrap();
        assert_eq!(r.dirent().unwrap(), entries[0]);
        assert_eq!(r.dirent().unwrap(), entries[1]);
        assert_eq!(r.dirent(), Err(Short));
    }

    #[test]
    fn read_reply() {
        let bytes = load("read_reply");
        let h = header(op::READ, 10, true, Status::Ok);
        let mut w = Writer::new(&h);
        w.u32(5).u8(1).zeros(3).bytes(b"hello");
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.u32().unwrap(), 5);
        assert_eq!(r.u8().unwrap(), 1);
        r.take(3).unwrap();
        assert_eq!(r.take(5).unwrap(), b"hello");
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn statfs_reply() {
        let bytes = load("statfs_reply");
        let s = Statfs { blocks: 1000, bfree: 400, bavail: 300, files: 64, ffree: 32, bsize: 4096, namemax: 255 };
        let h = header(op::STATFS, 11, true, Status::Ok);
        let mut w = Writer::new(&h);
        w.statfs(&s);
        assert_eq!(w.finish(), bytes);
        let mut r = read_header(&bytes, h);
        assert_eq!(r.statfs().unwrap(), s);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn an_error_reply_has_no_body() {
        let bytes = load("getattr_stale");
        let h = header(op::GETATTR, 3, true, Status::Stale);
        assert_eq!(Writer::new(&h).finish(), bytes);
        let r = read_header(&bytes, h);
        assert_eq!(r.remaining(), 0);
        assert_eq!(Reader::new(&bytes[..HDR_LEN - 1]).header(), Err(Short));
    }
}
