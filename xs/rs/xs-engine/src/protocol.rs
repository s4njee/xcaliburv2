//! The transfer frames after HELLO: DIR entries, NEED, DATA records and the ends.
//! Field order and limits are those of `put_file_attrs`, `Sender::walk`, `on_need`,
//! `Receiver::parse_dir`, `Sender::read_one` and `Receiver::data` in src/remote.cpp.

use std::io;

use xs_wire::algorithms::{ChecksumSuite, Sum};
use xs_wire::{Decoder, Encoder};

use crate::rsync_options::Topic;

pub use xs_wire::consts::dir_flag;
pub use xs_wire::consts::feature;
pub use xs_wire::consts::frame_type;
pub use xs_wire::consts::msg_kind;
pub use xs_wire::consts::record as rec;

/// A source that is not there, which `--delete-missing-args` deletes at the receiver.
pub const T_NONE: u8 = 0;
pub const T_REG: u8 = 1;
pub const T_DIR: u8 = 2;
pub const T_LNK: u8 = 3;
pub const T_FIFO: u8 = 4;
pub const T_SOCK: u8 = 5;
pub const T_CHR: u8 = 6;
pub const T_BLK: u8 = 7;

pub const DF_ATTRS: u8 = dir_flag::ATTRS;
pub const DF_SINGLE: u8 = dir_flag::SINGLE;
pub const DF_NODELETE: u8 = dir_flag::NODELETE;
pub const DF_ZSTD: u8 = dir_flag::ZSTD;
pub const DF_MORE: u8 = dir_flag::MORE;
pub const DF_PART: u8 = dir_flag::PART;

pub const SMALL_MAX: u64 = 512 << 10;
pub const BLOCK_TARGET: usize = 1 << 20;
pub const MAX_DATA_BODY: usize = 8 << 20;
pub const MAX_DIR_BODY: usize = 64 << 20;
pub const MAX_DIR_ENTRIES: usize = 1 << 18;
pub const MAX_DIR_ID: usize = (1 << 20) - 1;
pub const MAX_PATH_BYTES: usize = 4096;
/// Room for multibyte filesystem names, including on macOS.
pub const MAX_COMPONENT_BYTES: usize = 1024;
const MAX_CONTROL_FRAME: u32 = 8 << 20;

pub fn frame_limit(kind: u8, features: u64) -> u32 {
    match kind {
        frame_type::DIR => MAX_DIR_BODY as u32 + 31,
        frame_type::DATA => MAX_DATA_BODY as u32 + 19,
        frame_type::DELTA_SIGNATURE => crate::delta::MAX_SIGNATURE_BODY as u32 + 31,
        frame_type::DELTA_SEED => 8,
        frame_type::DIRECT_OFFER | frame_type::DIRECT_CONNECT => 128,
        frame_type::LIST_ENTRY => (3 * MAX_PATH_BYTES + 64) as u32,
        frame_type::OUTPUT => (3 * MAX_PATH_BYTES + 64) as u32,
        frame_type::KEEPALIVE => 0,
        frame_type::PROGRESS => xs_wire::output::max_progress_len(features),
        frame_type::XATTR_START => 20,
        frame_type::XATTR_CHUNK => 65536 + 32,
        frame_type::XATTR_END => 18,
        frame_type::FILES_DATA => xs_wire::config::MAX_FILES_DATA as u32,
        frame_type::FILES_END => 10,
        _ => MAX_CONTROL_FRAME,
    }
}

pub type Res<T> = io::Result<T>;

pub fn bad<T>(message: impl Into<String>) -> Res<T> {
    Err(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

pub fn decode_err(error: xs_wire::DecodeError) -> io::Error {
    let text = error.to_string();
    let text = if text.starts_with("protocol error") { text } else { format!("protocol error: {text}") };
    io::Error::new(io::ErrorKind::InvalidData, text)
}

/// Read the next frame, consuming legal keep-alives as `Conn::read_frame` does. A keep-alive
/// before `F_IO_CONFIG` is negotiated, or one carrying a payload, is a protocol error.
pub fn read_checked<R: io::Read>(input: &mut R, negotiated: bool, features: u64) -> io::Result<Option<xs_wire::Frame>> {
    let allocate = |kind, len| {
        let kept = if kind == frame_type::DATA { crate::buffers::take_filled(len) } else { None };
        kept.map_or_else(|| xs_wire::frame::allocate_payload(len), Ok)
    };
    Ok(read_checked_with(input, negotiated, features, allocate)?.map(|(kind, payload)| xs_wire::Frame::new(kind, payload)))
}

pub(crate) fn read_checked_with<R: io::Read, P: AsRef<[u8]> + AsMut<[u8]>>(
    input: &mut R,
    negotiated: bool,
    features: u64,
    mut allocate: impl FnMut(u8, usize) -> io::Result<P>,
) -> io::Result<Option<(u8, P)>> {
    loop {
        let mut kind = 0;
        let Some((kind, payload)) = xs_wire::frame::read_frame_with_payload(
            input,
            |frame_kind| {
                kind = frame_kind;
                frame_limit(kind, features)
            },
            &mut allocate,
        )
        .map_err(|error| {
            let text = match (kind, &error) {
                (frame_type::KEEPALIVE, xs_wire::FrameError::Oversized(_)) => {
                    "protocol error: invalid or unnegotiated keep-alive".into()
                }
                (frame_type::PROGRESS, xs_wire::FrameError::Oversized(_)) => {
                    "protocol error: oversized or unnegotiated progress acknowledgment".into()
                }
                (frame_type::XATTR_START..=frame_type::XATTR_END, xs_wire::FrameError::Oversized(_)) => {
                    "protocol error: oversized xattr value frame".into()
                }
                _ => error.to_string(),
            };
            // A connection that went away is not bad data: callers tell the two apart.
            let kind = match &error {
                xs_wire::FrameError::Truncated => io::ErrorKind::UnexpectedEof,
                xs_wire::FrameError::Io(error) => error.kind(),
                xs_wire::FrameError::Oversized(_) => io::ErrorKind::InvalidData,
            };
            io::Error::new(kind, text)
        })?
        else {
            return Ok(None);
        };
        if kind == frame_type::KEEPALIVE {
            if !negotiated || !payload.as_ref().is_empty() {
                return bad("protocol error: invalid or unnegotiated keep-alive");
            }
            continue;
        }
        if kind == frame_type::PROGRESS
            && (features & feature::PROGRESS_ACK == 0
                || payload.as_ref().len() > xs_wire::output::max_progress_len(features) as usize)
        {
            return bad("protocol error: oversized or unnegotiated progress acknowledgment");
        }
        if (frame_type::XATTR_START..=frame_type::XATTR_END).contains(&kind) {
            if features & feature::XATTR_STREAM == 0 {
                return bad("protocol error: unnegotiated xattr value stream");
            }
            let len = payload.as_ref().len();
            if (kind == frame_type::XATTR_START && len > 20)
                || (kind == frame_type::XATTR_CHUNK && !(4..=65536 + 32).contains(&len))
                || (kind == frame_type::XATTR_END && len > 18)
            {
                return bad("protocol error: oversized xattr value frame");
            }
        }
        return Ok(Some((kind, payload)));
    }
}

/// Read a path-like field and apply its byte bound before copying it.
pub fn path_field<'a>(d: &mut Decoder<'a>, limit: usize) -> Res<&'a [u8]> {
    let bytes = d.str().map_err(decode_err)?;
    if bytes.len() > limit {
        return bad("protocol error: oversized path field");
    }
    Ok(bytes)
}

#[derive(Clone, Debug, Default)]
pub struct Attrs {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: i64,
    pub mtime_ns: u32,
    #[allow(dead_code)]
    pub atime: i64,
    /// When it was made (a Mac's), sent with `PF_CRTIMES`.
    pub crtime: i64,
    /// Its flags (a Mac's `chflags`), sent with `PF_FILEFLAGS`.
    pub flags: u32,
    /// `st_size`, sent for directories and non-regular entries with `PF_OUTPUT`.
    pub size: i64,
    /// The source inode fields `PF_HLINK` carries, in `put_file_attrs` order.
    pub hdev: u64,
    pub ino: u64,
    pub nlink: u64,
    pub ctime: i64,
    pub ctime_ns: u32,
    /// Extended attributes in protocol order, sent with `PF_XATTRS`.
    pub xattrs: Sparse<crate::xattr::XattrSet>,
    /// POSIX ACL values, sent with `PF_ACL_POSIX`.
    pub acls: Sparse<crate::acls::AclSet>,
}

/// A part of [`Attrs`] that most entries leave empty, boxed only when it is not: every
/// listed entry on both ends carries an `Attrs`, and an empty set reads as the shared
/// [`EmptySet::empty`] (M4). Writing through it makes the box.
#[derive(Clone, Default)]
pub struct Sparse<T>(Option<Box<T>>);

/// A set with a shared empty value, for [`Sparse`].
pub trait EmptySet: Default + PartialEq + 'static {
    fn empty() -> &'static Self;
}

impl<T: EmptySet> std::ops::Deref for Sparse<T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self.0.as_deref() {
            Some(set) => set,
            None => T::empty(),
        }
    }
}

impl<T: EmptySet> std::ops::DerefMut for Sparse<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.get_or_insert_with(Default::default)
    }
}

impl<T: EmptySet> From<T> for Sparse<T> {
    fn from(set: T) -> Self {
        Self((set != *T::empty()).then(|| Box::new(set)))
    }
}

impl<T: EmptySet> PartialEq for Sparse<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl<T: EmptySet + Eq> Eq for Sparse<T> {}

impl<T: EmptySet + std::fmt::Debug> std::fmt::Debug for Sparse<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

/// What the C++ calls an entry's identity for hard-link grouping. Directories
/// are never hard-linked; a symlink's target keeps its aliases apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HardlinkKey {
    pub dev: u64,
    pub ino: u64,
    pub kind: u8,
    pub target: Vec<u8>,
}

impl Attrs {
    pub fn hardlink_key(&self, kind: u8, target: &[u8]) -> Option<HardlinkKey> {
        if self.nlink < 2 || kind == T_DIR || kind == T_NONE {
            return None;
        }
        Some(HardlinkKey {
            dev: self.hdev,
            ino: self.ino,
            kind,
            target: if kind == T_LNK { target.to_vec() } else { Vec::new() },
        })
    }
}

pub fn put_hlink(e: &mut Encoder, a: &Attrs) {
    e.var(a.hdev).var(a.ino).var(a.nlink).svar(a.ctime).var(a.ctime_ns as u64);
}

pub fn get_hlink(d: &mut Decoder<'_>) -> Res<(u64, u64, u64, i64, u32)> {
    let hdev = d.var().map_err(decode_err)?;
    let ino = d.var().map_err(decode_err)?;
    let nlink = d.var().map_err(decode_err)?;
    let ctime = d.svar().map_err(decode_err)?;
    let ctime_ns = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("ctime nanoseconds"))?;
    Ok((hdev, ino, nlink, ctime, ctime_ns))
}

/// A directory's `rdev` under `--no-implied-dirs`: one a path only passes through.
pub const IMPLIED_DIR: u64 = 2;
/// Set by a receiver on an entry whose name it cannot write (`--iconv`); not on the wire.
pub const UNWRITABLE: u64 = 3;

#[derive(Clone, Debug)]
pub struct EntryMeta {
    pub name: Vec<u8>,
    pub kind: u8,
    pub attrs: Attrs,
    pub size: i64,
    pub link: Vec<u8>,
    /// A device's number ([`ffi::device_number`]); of a directory, 1 for a mount point that -x
    /// does not descend into, or [`IMPLIED_DIR`].
    pub rdev: u64,
    /// The sender's source path, carried by every entry when `PF_OUTPUT` is negotiated. Only
    /// a receiver fills it (from the wire): a sender encodes `SourceEntry::path` instead, so it
    /// does not hold every path in the tree twice more.
    pub output_source: Vec<u8>,
    /// Whether a selected directory must be descended into (`IF_SELECTED_CHILD`).
    pub selected: bool,
    /// With `-c`, a regular file's digest, sent after its size. Boxed, as few runs have them.
    pub sum: Option<Box<Sum>>,
}

/// A file's flags: only those that are kept, whatever the other side sent.
fn get_flags(d: &mut Decoder<'_>, features: u64) -> Res<u32> {
    if features & feature::FILEFLAGS == 0 {
        return Ok(0);
    }
    let flags = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file flags"))?;
    Ok(flags & crate::ffi::KEPT_FILE_FLAGS)
}

/// DIR header attributes, in `put_var(mode), put_svar(mtime), put_var(mtime_ns), uid, gid` order.
pub fn put_dir_attrs(e: &mut Encoder, a: &Attrs, features: u64) {
    e.var(a.mode as u64).svar(a.mtime).var(a.mtime_ns as u64).var(a.uid as u64).var(a.gid as u64);
    if features & feature::ATIMES != 0 {
        e.svar(a.atime);
    }
    if features & feature::CRTIMES != 0 {
        e.svar(a.crtime);
    }
    if features & feature::FILEFLAGS != 0 {
        e.var(u64::from(a.flags));
    }
}

pub fn get_dir_attrs(d: &mut Decoder<'_>, features: u64) -> Res<Attrs> {
    let mode = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("directory mode"))? & 0o7777;
    let mtime = d.svar().map_err(decode_err)?;
    let mtime_ns = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("directory mtime nanoseconds"))?;
    let uid = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("directory uid"))?;
    let gid = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("directory gid"))?;
    let atime = if features & feature::ATIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let crtime = if features & feature::CRTIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let flags = get_flags(d, features)?;
    Ok(Attrs { mode, uid, gid, mtime, mtime_ns, atime, crtime, flags, size: 0, ..Attrs::default() })
}

/// `source` is the entry's source path, sent as its output and filter source when those are
/// negotiated.
pub fn put_entry(e: &mut Encoder, entry: &EntryMeta, source: &[u8], opts: &Options, features: u64) {
    let wire = |text| crate::charset::to_wire_or_same(opts, text);
    let source = &wire(source)[..];
    e.str(wire(&entry.name))
        .byte(entry.kind)
        .var(entry.attrs.mode as u64)
        .svar(entry.attrs.mtime)
        .var(entry.attrs.mtime_ns as u64);
    if opts.owner || features & feature::CHOWN != 0 {
        e.var(entry.attrs.uid as u64);
    }
    if opts.group || features & feature::CHOWN != 0 {
        e.var(entry.attrs.gid as u64);
    }
    if features & feature::ATIMES != 0 {
        e.svar(entry.attrs.atime);
    }
    if features & feature::CRTIMES != 0 {
        e.svar(entry.attrs.crtime);
    }
    if features & feature::FILEFLAGS != 0 {
        e.var(u64::from(entry.attrs.flags));
    }
    match entry.kind {
        T_REG => {
            e.var(entry.size.max(0) as u64);
            if opts.checksum {
                ChecksumSuite::from_features(features).whole_file.put(e, entry.sum.as_deref().copied().unwrap_or_default());
            }
        }
        T_DIR => {
            // Only 1 and 2 mean something.
            e.var(if entry.rdev <= IMPLIED_DIR { entry.rdev } else { 0 });
            if features & (feature::RELATIVE | feature::FILES_FROM) != 0 {
                e.byte(u8::from(entry.selected));
            }
        }
        T_LNK => {
            e.str(wire(&entry.link));
        }
        T_CHR | T_BLK => {
            let portable = opts.extended & xs_wire::consts::extended::DEVICE_NUMBERS != 0;
            e.var(if portable { entry.rdev } else { u64::from(crate::ffi::raw_device(entry.rdev) as u32) });
        }
        _ => {}
    }
    if features & feature::HLINK != 0 {
        put_hlink(e, &entry.attrs);
    }
    if features & feature::OUTPUT != 0 {
        if entry.kind != T_REG {
            e.var(entry.size.max(0) as u64);
        }
        e.str(source);
    }
    if features & (feature::CVS_FILTERS | feature::RELATIVE | feature::FILES_FROM) != 0 {
        e.str(source);
    }
}

pub fn get_entry(d: &mut Decoder<'_>, opts: &Options, features: u64) -> Res<EntryMeta> {
    let wire_name = path_field(d, MAX_COMPONENT_BYTES)?.to_vec();
    let mut writable = crate::charset::writable(opts, "filename", &wire_name, &wire_name);
    let name = crate::charset::from_wire(opts, wire_name);
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return bad("protocol error: unsafe file name from sender");
    }
    let kind = d.byte().map_err(decode_err)?;
    let mode = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("entry mode"))? & 0o7777;
    let mtime = d.svar().map_err(decode_err)?;
    let mtime_ns = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("entry mtime nanoseconds"))?;
    let uid = if opts.owner || features & feature::CHOWN != 0 {
        u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("entry uid"))?
    } else {
        0
    };
    let gid = if opts.group || features & feature::CHOWN != 0 {
        u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("entry gid"))?
    } else {
        0
    };
    let atime = if features & feature::ATIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let crtime = if features & feature::CRTIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let flags = get_flags(d, features)?;
    let mut attrs = Attrs { mode, uid, gid, mtime, mtime_ns, atime, crtime, flags, size: 0, ..Attrs::default() };
    let mut size = 0i64;
    let mut link = Vec::new();
    let mut rdev = 0u64;
    let mut selected = false;
    let mut sum = None;
    match kind {
        T_REG => {
            size = i64::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file size"))?;
            if opts.checksum {
                sum = Some(Box::new(ChecksumSuite::from_features(features).whole_file.get(d).map_err(decode_err)?));
            }
        }
        T_DIR => {
            rdev = d.var().map_err(decode_err)?;
            if features & (feature::RELATIVE | feature::FILES_FROM) != 0 {
                let flag = d.byte().map_err(decode_err)?;
                if flag > 1 {
                    return bad("protocol error: bad selected directory flag");
                }
                selected = flag != 0;
            }
        }
        T_LNK => {
            let target = path_field(d, MAX_PATH_BYTES)?.to_vec();
            writable = writable && crate::charset::writable(opts, "symlink data for", &name, &target);
            link = crate::charset::from_wire(opts, target);
            if link.contains(&0) {
                return bad("protocol error: NUL in symlink target");
            }
        }
        T_CHR | T_BLK => {
            rdev = d.var().map_err(decode_err)?;
            if opts.extended & xs_wire::consts::extended::DEVICE_NUMBERS == 0 {
                let raw = u32::try_from(rdev).map_err(|_| io_err("device rdev"))?;
                rdev = crate::ffi::device_number(u64::from(raw));
            }
        }
        _ => {}
    }
    if features & feature::HLINK != 0 {
        (attrs.hdev, attrs.ino, attrs.nlink, attrs.ctime, attrs.ctime_ns) = get_hlink(d)?;
    }
    let mut output_source = Vec::new();
    if features & feature::OUTPUT != 0 {
        if kind != T_REG {
            size = i64::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("entry size"))?;
        }
        attrs.size = size;
        output_source = crate::charset::from_wire(opts, path_field(d, MAX_PATH_BYTES)?.to_vec());
    }
    // `FilterList::absolute_path` of the source, sent when filters, relative paths or
    // files-from are negotiated. Nothing here uses it, so it is checked and not kept.
    if features & (feature::CVS_FILTERS | feature::RELATIVE | feature::FILES_FROM) != 0 {
        let filter_source = path_field(d, MAX_PATH_BYTES)?;
        if filter_source.contains(&0) {
            return bad("protocol error: NUL in filter source path");
        }
    }
    if kind == T_DIR && rdev > IMPLIED_DIR {
        return bad("protocol error: bad directory flag");
    }
    // It keeps its place in the listing, and nothing is made of it.
    let (kind, rdev) = match (writable, kind) {
        (true, _) => (kind, rdev),
        (false, T_DIR) => (T_DIR, UNWRITABLE),
        (false, _) => (T_NONE, UNWRITABLE),
    };
    Ok(EntryMeta { name, kind, attrs, size, link, rdev, output_source, selected, sum })
}

/// File attributes inside DATA records: mode, uid, gid, mtime, nanoseconds.
pub fn put_file_attrs(e: &mut Encoder, a: &Attrs, features: u64) {
    e.var(a.mode as u64).var(a.uid as u64).var(a.gid as u64).svar(a.mtime).var(a.mtime_ns as u64);
    if features & feature::ATIMES != 0 {
        e.svar(a.atime);
    }
    if features & feature::CRTIMES != 0 {
        e.svar(a.crtime);
    }
    if features & feature::FILEFLAGS != 0 {
        e.var(u64::from(a.flags));
    }
    if features & feature::HLINK != 0 {
        put_hlink(e, a);
    }
}

pub fn get_file_attrs(d: &mut Decoder<'_>, features: u64) -> Res<Attrs> {
    let mode = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file mode"))? & 0o7777;
    let uid = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file uid"))?;
    let gid = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file gid"))?;
    let mtime = d.svar().map_err(decode_err)?;
    let mtime_ns = u32::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("file mtime nanoseconds"))?;
    let atime = if features & feature::ATIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let crtime = if features & feature::CRTIMES != 0 { d.svar().map_err(decode_err)? } else { 0 };
    let flags = get_flags(d, features)?;
    let mut attrs = Attrs { mode, uid, gid, mtime, mtime_ns, atime, crtime, flags, size: 0, ..Attrs::default() };
    if features & feature::HLINK != 0 {
        (attrs.hdev, attrs.ino, attrs.nlink, attrs.ctime, attrs.ctime_ns) = get_hlink(d)?;
    }
    Ok(attrs)
}

pub(crate) fn io_err(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("protocol error: bad {what}"))
}

/// `--chown` and the `F_CHOWN_CONFIG` fields, as `OwnershipOverride` in ownership.h.
#[derive(Clone, Debug, Default)]
pub struct Ownership {
    pub user: Vec<u8>,
    pub group: Vec<u8>,
    pub user_set: bool,
    pub group_set: bool,
    /// `--usermap` and `--groupmap` as given; `init` reads them into the rules.
    pub user_map: Vec<u8>,
    pub group_map: Vec<u8>,
    pub user_rules: Vec<crate::idmap::Rule>,
    pub group_rules: Vec<crate::idmap::Rule>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

impl Ownership {
    pub fn maps(&self) -> bool {
        !self.user_map.is_empty() || !self.group_map.is_empty()
    }

    pub fn requested(&self) -> bool {
        self.user_set || self.group_set
    }

    /// Resolve names and numeric ids once, as `init_ownership` does. An unknown
    /// name leaves that field unset; an id above a `u32` is a syntax error.
    pub fn init(&mut self) -> Result<(), String> {
        self.uid = None;
        self.gid = None;
        self.user_rules = crate::idmap::rules(&self.user_map, "usermap", crate::ffi::user_id)?;
        self.group_rules = crate::idmap::rules(&self.group_map, "groupmap", crate::ffi::group_id)?;
        if self.user_set {
            self.uid = resolve(&self.user, crate::ffi::user_id)?;
            if self.uid.is_none() {
                eprintln!("xs: Unknown --usermap name on receiver: {}", String::from_utf8_lossy(&self.user));
            }
        }
        if self.group_set {
            self.gid = resolve(&self.group, crate::ffi::group_id)?;
            if self.gid.is_none() {
                eprintln!("xs: Unknown --groupmap name on receiver: {}", String::from_utf8_lossy(&self.group));
            }
        }
        Ok(())
    }

    pub fn uid_for(&self, source: u32) -> u32 {
        self.uid.unwrap_or(source)
    }

    pub fn gid_for(&self, source: u32) -> u32 {
        self.gid.unwrap_or(source)
    }
}

pub(crate) fn resolve(name: &[u8], lookup: fn(&[u8]) -> Option<u32>) -> Result<Option<u32>, String> {
    if !name.is_empty() && name.iter().all(u8::is_ascii_digit) {
        let mut value = 0u64;
        for &byte in name {
            value = value * 10 + u64::from(byte - b'0');
            if value > u32::MAX as u64 {
                return Err(format!("Invalid ID number: {}", String::from_utf8_lossy(name)));
            }
        }
        Ok(Some(value as u32))
    } else {
        Ok(lookup(name))
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The sole root entry allowed by the fixed inbox protocol. Never read from an xs hello.
    pub(crate) inbox_name: Option<Vec<u8>>,
    /// Sender-side exclusion for a destination on the same filesystem host.
    pub(crate) source_guard: Option<crate::source_guard::SourceGuard>,
    pub recursive: bool,
    pub dir_requested: bool,
    /// `--list-only`: list the sources, every file type, and transfer nothing.
    pub list_only: bool,
    /// `-C`/`--cvs-exclude`, which a pulling client asks the sender to apply itself.
    pub cvs_exclude: bool,
    /// `--log-file-format` while a log file is open: each item is logged in it.
    pub log_format: Option<Vec<u8>>,
    /// rsync's "created directory DEST" line, with `-v` or itemized output. `-q` keeps it
    /// off stdout; a server learns it from HELLO's verbose level, which `-q` makes -1.
    pub announce_created: bool,
    pub relative: bool,
    pub files_from_set: bool,
    pub from0: bool,
    pub file_names: Vec<Vec<u8>>,
    pub filters: crate::filter::FilterList,
    pub links: bool,
    pub copy_links: bool,
    /// Leave destination names alone when a preserved symlink points outside the transfer root.
    pub safe_links: bool,
    /// The sender sends what a symlink pointing outside the transfer refers to (`--copy-unsafe-links`).
    pub copy_unsafe_links: bool,
    /// The sender sends a symlink to a directory as the directory (`-k`, `--copy-dirlinks`).
    pub copy_dirlinks: bool,
    /// The receiver keeps a symlink to a directory where the sender has a directory, and
    /// writes into what it points to (`-K`, `--keep-dirlinks`).
    pub keep_dirlinks: bool,
    /// This side munges symlinks it receives and unmunges those it sends (`--munge-links`);
    /// never asked of the peer.
    pub munge_links: bool,
    /// The receiver writes its temporary files here (`-T`), relative to the destination;
    /// `run_receiver` makes it absolute.
    pub temp_dir: Option<std::path::PathBuf>,
    /// The receiver keeps an interrupted file here (`--partial-dir`), relative to the file's
    /// directory unless absolute, and resumes from it.
    pub partial_dir: Option<Vec<u8>>,
    /// The receiver puts every updated file in place at the end (`--delay-updates`).
    pub delay_updates: bool,
    /// 1: `--append`, the receiver sends what a shorter destination file lacks and skips
    /// one as long; 2: `--append-verify`, which the sender checks first.
    pub append: u8,
    /// `--link-dest` (1), `--compare-dest` (2) or `--copy-dest` (3): the receiver looks for a
    /// file it needs in `alt_dirs`, relative to the destination unless absolute, and links it,
    /// leaves it out, or copies it from there when it matches.
    pub alt_dest: u8,
    pub alt_dirs: Vec<std::path::PathBuf>,
    /// The receiver's: what `alt_dirs` are when the destination turns out to be the new name of
    /// one entry, and they are its parent's.
    pub beside: Option<std::sync::Arc<Beside>>,
    /// `-b`: the receiver keeps what it replaces or deletes, as name + `backup_suffix`, or in
    /// `backup_dir` (relative to the destination unless absolute) under its own path.
    pub backup: bool,
    /// `--remove-source-files`: the sender removes each non-directory the receiver has in
    /// place, sent or already up to date.
    pub remove_source: bool,
    pub backup_dir: Option<std::path::PathBuf>,
    pub backup_suffix: Vec<u8>,
    /// Set by the receiver: the directory `backup_dir` mirrors.
    pub backup_base: std::path::PathBuf,
    pub perms: bool,
    pub times: bool,
    pub omit_dir_times: bool,
    pub omit_link_times: bool,
    pub group: bool,
    pub owner: bool,
    pub devices: bool,
    pub specials: bool,
    /// `--copy-devices`: a sender sends a device's contents as a regular file.
    pub copy_devices: bool,
    /// `--write-devices`: a receiver writes into an existing device rather than replace it.
    pub write_devices: bool,
    /// A sender lists every type, links and specials its options leave out included, for a
    /// receiver that skips them itself (`feature::ALL_TYPES`).
    pub all_types: bool,
    pub compress: bool,
    pub numeric_ids: bool,
    /// `-j/--jobs`; zero means the default worker budget (four), as the wire's
    /// INT_OPTIONS value does for the C++ engine.
    pub jobs: i64,
    pub compress_level: i64,
    pub compress_level_explicit: bool,
    pub skip_compress: Vec<u8>,
    pub skip_compress_set: bool,
    pub ownership: Ownership,
    pub bwlimit: u64,
    /// A `--bwlimit` that follows the time of day; `bwlimit` is then the rate at the start.
    pub rates: Option<xs_wire::io_control::Schedule>,
    /// `--nice`: low priority for the processor and the disks, at both ends.
    pub nice: bool,
    pub timeout: u32,
    pub itemize_level: u32,
    pub out_format: Vec<u8>,
    pub out_format_set: bool,
    pub output_attrs: bool,
    pub output_unchanged: bool,
    /// `-vv`: files left as they are get a line too.
    pub name_unchanged: bool,
    /// `--ignore-missing-args` (1) and `--delete-missing-args` (2).
    pub missing_args: u8,
    /// `--iconv`: this side's charset, when names must be converted. They travel in UTF-8.
    pub iconv: Option<Vec<u8>>,
    /// `--iconv`'s charset for the far side, at the client.
    pub peer_iconv: Option<Vec<u8>>,
    /// `--no-implied-dirs`, which only `-R` makes use of.
    pub no_implied_dirs: bool,
    /// `--info` and `--debug`.
    pub info: crate::rsync_options::Info,
    pub mkpath: bool,
    pub prune_empty: bool,
    pub delete_before: bool,
    pub progress: bool,
    /// `-n/--dry-run`: the receiver compares and reports, but writes nothing and asks for no data.
    pub dry_run: bool,
    /// Update the existing inode when a regular file already occupies the destination.
    pub inplace: bool,
    pub partial: bool,
    pub whole_file: bool,
    /// Nonzero after a seeded delta handshake. This never changes the ordinary file checks.
    pub(crate) delta_seed: u64,
    pub ignore_times: bool,
    pub raw_names: bool,
    pub hard_links: bool,
    /// `-X` once, twice to include the rsync internal namespace.
    pub xattrs: u8,
    /// `-N/--crtimes`, on a Mac.
    pub crtimes: bool,
    /// `--fileflags`, on a Mac.
    pub fileflags: bool,
    /// The client wants a Mac's ACLs of another Mac; agreed in `extended`.
    pub want_mac_acls: bool,
    /// The other end keeps ACLs of another sort, so those here are left alone.
    pub foreign_acls: bool,
    /// `-A/--acls`, negotiated with `PF_ACL_POSIX`.
    pub acls: bool,
    /// `--chmod`: applied by the client where it stands, never sent (see `perms`).
    pub chmod_rules: Vec<crate::perms::PermissionRule>,
    /// `-E` without `-p`, negotiated with `PF_EXECUTABILITY`.
    pub executability: bool,
    /// `-U` (twice also implies `--open-noatime`), negotiated with `PF_ATIMES`.
    pub atimes: u8,
    /// `--open-noatime`, negotiated with `PF_OPEN_NOATIME`: the sender reads with O_NOATIME.
    pub open_noatime: bool,
    /// `-S`: the receiver leaves runs of zeros as holes (`PF_SPARSE`, then `F_SPARSE_CONFIG`).
    pub sparse: bool,
    /// `--fsync` and `--preallocate`, on the receiver (xs-only feature bits).
    pub fsync: bool,
    pub preallocate: bool,
    pub am_server: bool,
    /// The server named its destination with its HELLO, a round trip before the usual place.
    pub dest_told: bool,
    pub pushing: bool,
    pub local_peer: bool,
    pub(crate) receiver_namespace: Option<crate::source_guard::ReceiverNamespace>,
    /// `--object-store`: this server keeps the files in an S3 bucket (objstore.rs). A client
    /// sets it for itself when a path is `s3://`, and starts its server with it.
    pub object_store: bool,
    /// Without `-z`, a pushing client still compresses what it sends while the link is slower
    /// than compression (`--no-auto-compress` turns it off). Local: never on the wire, and
    /// never a server's choice.
    pub auto_compress: bool,
    /// `-u/--update`: keep a destination file that is newer than the source.
    pub update: bool,
    /// `--checksum-choice=blake3`: `feature::BLAKE3`, which the peer must have.
    pub blake3: bool,
    /// `-c/--checksum`: compare regular files by a digest of their contents.
    pub checksum: bool,
    /// `--size-only`: a file of the same size is up to date.
    pub size_only: bool,
    pub max_size: i64,
    pub min_size: i64,
    /// `--ignore-existing`: create only what the destination lacks.
    pub ignore_existing: bool,
    /// `--existing`: update only what the destination has.
    pub existing: bool,
    /// `--modify-window=N`: mtimes this many seconds apart are the same.
    pub modify_window: i64,
    /// `-x` once (do not descend into other filesystems) or twice (skip their mount points).
    pub one_fs: u8,
    /// `--delete` and its timings: remove what the source does not have.
    pub del: bool,
    pub delete_after: bool,
    /// `--delete-delay` or `-after`: rsync lists deletions after the files, else before them.
    pub deletions_last: bool,
    pub delete_excluded: bool,
    /// `--force`: a directory in the way of a non-directory may be removed with its contents.
    pub force: bool,
    /// `--max-delete=N`, or -1 for no limit.
    pub max_delete: i64,
    /// `--max-delete=N%`: the share of the destination, in hundredths of a percent, above
    /// which `--delete` removes nothing at all (UX-U6).
    pub max_delete_share: Option<u32>,
    /// `xs mirror`: refuse, before writing anything, a non-empty destination whose top level
    /// shares no name with the source's (a wrong path or direction; UX-U5).
    pub refuse_unrelated: bool,
    /// `--no-clone`: a local copy always writes its files' bytes anew.
    pub no_clone: bool,
    /// `--no-atomic`: the receiver writes a new file under its own name, not a temporary one.
    pub direct_new: bool,
    /// `--newer-than` and `--older-than`: files changed from the first moment on and before the
    /// second.
    pub age: Option<(i64, i64)>,
    /// `--block-size`: the bytes in a block of a delta, 0 to go by the file's size.
    pub block_size: u32,
    /// `--fuzzy`: compare a file that is new here with one of a similar name.
    pub fuzzy: bool,
    /// `--detect-renames`: compare a file that is new here with one of the same size and time
    /// elsewhere in the destination.
    pub detect_renames: bool,
    /// `--dedup`: send files with the same contents once.
    pub dedup: bool,
    /// `--immutable`: a file whose name is a BLAKE3 (`immutable.rs`) must have that content. It
    /// comes with `ignore_existing`.
    pub immutable: bool,
    /// `--super` or `--no-super`: whether to do what only root may, whoever this is.
    pub super_user: Option<bool>,
    /// `--fake-super`: this end keeps what only root may set in an attribute (fake_super.rs).
    pub fake_super: bool,
    /// Keep the start of a large file whose copy stops (UX-U30): what a client asks for when
    /// its options say nothing of such files. `keeps_large` is whether both ends do.
    pub keep_large: bool,
    /// The client wants device numbers sent as major and minor; agreed in `extended`.
    pub device_numbers: bool,
    /// The client wants the destination's missing parents made, and to be told (UX-U3).
    pub make_parents: bool,
    /// The client wants a copy to fit the destination's disk (`extended::FIT_DISK`).
    pub fit_disk: bool,
    /// The receiver's: the destination is on such a disk.
    pub plain_disk: Option<crate::device::Plain>,
    /// The client says when a copy will not fit (UX-U23).
    pub free_space: bool,
    /// Say which files go on from where an earlier run stopped.
    pub announce_resumed: bool,
    /// `--memory`: what this end's buffers may take, in bytes (`memory`). 0 is for it to choose.
    pub memory: u64,
    /// `--trash`: which run this is, for the receiver to name its folder by.
    pub trash_request: Option<crate::trash::run::Request>,
    /// Set by the receiver: where what it replaces and deletes goes, with `backup` on.
    pub trash: Option<std::sync::Arc<crate::trash::run::Trash>>,
    /// The second pass of `xs mv` (`extended::VERIFY`), with `dry_run`, `checksum` and
    /// `remove_source`: the receiver writes nothing, and the sender removes what it confirms.
    /// The run's name is also that of the file that shows both ends to be the same folder.
    pub verify: Option<crate::trash::run::Request>,
    /// The `extended` feature bits both ends have (`feature::EXTENDED`).
    pub extended: u64,
    /// `--ignore-errors`: delete even after the sender reported an I/O error.
    pub ignore_errors: bool,
    /// `--journal`: on a local copy or a push, ask the source's filesystem what changed
    /// since the destination's journal mark (journal.rs). The client's alone, not on the wire.
    pub journal: bool,
    /// The destination as the client named it, for the journal's snapshot names.
    pub journal_dest: Vec<u8>,
    /// `--watch-child=FILE`: on a local copy or a push, list only the directories a watch
    /// saw change (watch.rs). The client's alone, not on the wire.
    pub watch_changes: Option<std::sync::Arc<crate::watch::Batch>>,
    /// `--dest-index`: the receiver lists unchanged directories from its index of the
    /// destination. A client's option; a receiving server learns it from `DEST_INDEX`.
    pub dest_index: bool,
    /// `--direct` and `--direct-port=N`: file data on direct TCP connections (direct.rs).
    /// The client's alone; the server learns of it from the feature bit.
    pub direct: bool,
    pub direct_port: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            inbox_name: None,
            source_guard: None,
            recursive: false,
            dir_requested: false,
            list_only: false,
            cvs_exclude: false,
            log_format: None,
            announce_created: false,
            relative: false,
            files_from_set: false,
            from0: false,
            file_names: Vec::new(),
            filters: crate::filter::FilterList::default(),
            links: false,
            copy_links: false,
            safe_links: false,
            copy_unsafe_links: false,
            copy_dirlinks: false,
            keep_dirlinks: false,
            munge_links: false,
            temp_dir: None,
            partial_dir: None,
            delay_updates: false,
            append: 0,
            alt_dest: 0,
            alt_dirs: Vec::new(),
            beside: None,
            backup: false,
            remove_source: false,
            backup_dir: None,
            backup_suffix: b"~".to_vec(),
            backup_base: std::path::PathBuf::new(),
            perms: false,
            times: false,
            omit_dir_times: false,
            omit_link_times: false,
            group: false,
            owner: false,
            devices: false,
            specials: false,
            copy_devices: false,
            write_devices: false,
            all_types: false,
            compress: false,
            numeric_ids: false,
            jobs: 0,
            compress_level: 3,
            compress_level_explicit: false,
            skip_compress: xs_wire::DEFAULT_SKIP_COMPRESS.as_bytes().to_vec(),
            skip_compress_set: false,
            ownership: Ownership::default(),
            bwlimit: 0,
            rates: None,
            nice: false,
            timeout: 0,
            itemize_level: 0,
            out_format: Vec::new(),
            out_format_set: false,
            output_attrs: false,
            output_unchanged: false,
            name_unchanged: false,
            missing_args: 0,
            iconv: None,
            peer_iconv: None,
            no_implied_dirs: false,
            info: Default::default(),
            mkpath: false,
            prune_empty: false,
            delete_before: false,
            progress: false,
            dry_run: false,
            inplace: false,
            partial: false,
            whole_file: false,
            delta_seed: 0,
            ignore_times: false,
            raw_names: false,
            hard_links: false,
            xattrs: 0,
            acls: false,
            chmod_rules: Vec::new(),
            executability: false,
            atimes: 0,
            crtimes: false,
            fileflags: false,
            want_mac_acls: false,
            foreign_acls: false,
            open_noatime: false,
            sparse: false,
            fsync: false,
            preallocate: false,
            am_server: false,
            dest_told: false,
            pushing: false,
            local_peer: false,
            receiver_namespace: None,
            object_store: false,
            auto_compress: true,
            update: false,
            blake3: false,
            checksum: false,
            size_only: false,
            max_size: 0,
            min_size: 0,
            ignore_existing: false,
            existing: false,
            modify_window: 0,
            one_fs: 0,
            del: false,
            delete_after: false,
            deletions_last: false,
            delete_excluded: false,
            force: false,
            max_delete: -1,
            max_delete_share: None,
            refuse_unrelated: false,
            no_clone: false,
            direct_new: false,
            age: None,
            block_size: 0,
            fuzzy: false,
            detect_renames: false,
            dedup: false,
            immutable: false,
            super_user: None,
            fake_super: false,
            keep_large: false,
            device_numbers: false,
            make_parents: false,
            fit_disk: false,
            plain_disk: None,
            free_space: false,
            announce_resumed: false,
            memory: 0,
            trash_request: None,
            trash: None,
            verify: None,
            extended: 0,
            ignore_errors: false,
            journal: false,
            journal_dest: Vec::new(),
            watch_changes: None,
            dest_index: false,
            direct: false,
            direct_port: 0,
        }
    }
}

/// The smallest file whose start is kept without being asked for (UX-U30), the least of it worth
/// keeping, and the directory beside the file where it waits.
pub(crate) const KEEP_LARGE_FILE: i64 = 64 << 20;
const KEEP_LARGE_START: i64 = 8 << 20;
pub(crate) const KEEP_LARGE_DIR: &[u8] = b".xs-partial";

/// `Options::beside`.
#[derive(Debug, Default)]
pub struct Beside {
    pub renamed: std::sync::atomic::AtomicBool,
    pub alt_dirs: Vec<std::path::PathBuf>,
}

impl Options {
    fn renamed(&self) -> Option<&Beside> {
        self.beside.as_deref().filter(|beside| beside.renamed.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// The folders of `--link-dest`, `--compare-dest` and `--copy-dest`, in order.
    pub(crate) fn alternates(&self) -> &[std::path::PathBuf] {
        self.renamed().map_or(&self.alt_dirs, |beside| &beside.alt_dirs)
    }

    /// Whether the destination gets owners: `-o` alone says only that they are sent.
    pub fn sets_owner(&self) -> bool {
        self.owner && self.plain_disk.is_none()
    }

    /// Whether an entry's owner is set here, or kept for it. A symlink has no attribute to keep
    /// it in.
    pub fn gives_owner(&self, kind: u8) -> bool {
        self.sets_owner() && (self.as_root() || (self.fake_super && kind != T_LNK))
    }

    pub fn can_set_gid(&self, gid: u32) -> bool {
        match self.super_user {
            Some(true) => true,
            Some(false) => crate::ffi::in_group(gid),
            None => crate::ffi::can_set_gid(gid),
        }
    }

    /// Whether to do what only root may.
    pub fn as_root(&self) -> bool {
        self.super_user.unwrap_or_else(crate::ffi::is_root)
    }

    pub fn sets_group(&self) -> bool {
        self.group && self.plain_disk.is_none()
    }

    /// Large files are kept because both ends do so by default, not by an option.
    pub(crate) fn keeps_large(&self) -> bool {
        self.extended & xs_wire::consts::extended::KEEP_LARGE != 0
    }

    /// Whether the start of a file of `total` bytes is kept when its copy stops.
    pub(crate) fn keeps(&self, total: i64) -> bool {
        self.partial || (self.keeps_large() && total >= KEEP_LARGE_FILE)
    }

    /// The least worth keeping of such a file.
    pub(crate) fn least_kept(&self) -> i64 {
        if self.partial {
            1
        } else {
            KEEP_LARGE_START
        }
    }

    /// Where interrupted files wait: `--partial-dir`, or the default's.
    pub(crate) fn kept_in(&self) -> Option<&[u8]> {
        self.partial_dir.as_deref().or((!self.partial && self.keeps_large()).then_some(KEEP_LARGE_DIR))
    }

    /// Whether NEED and the data records carry resume prefixes, where both ends can.
    pub(crate) fn resumes(&self) -> bool {
        self.partial || self.append != 0 || self.keeps_large()
    }

    /// Say that `name` goes on after its first `bytes`, on the end that has the terminal.
    pub(crate) fn resumed(&self, name: &[u8], bytes: i64) {
        if self.announce_resumed && !self.am_server && !crate::progress::json() {
            let name = String::from_utf8_lossy(&crate::output::escape_name(name, self.raw_names)).into_owned();
            let size = crate::output::fmt_size(bytes.max(0) as u64);
            crate::progress::eprint(&format!("xs: resuming {name} ({size} already sent)"));
        }
    }

    pub(crate) fn preserve_mtime(&self, kind: u8) -> bool {
        self.times && !(kind == T_DIR && self.omit_dir_times || kind == T_LNK && self.omit_link_times)
    }

    /// Whether an entry of this kind gets its source's creation time.
    pub(crate) fn preserve_crtime(&self, kind: u8) -> bool {
        self.crtimes && !(kind == T_DIR && self.omit_dir_times || kind == T_LNK && self.omit_link_times)
    }

    /// Whether the ACL records are a Mac's: both ends are Macs that know of it.
    pub(crate) fn mac_acls(&self) -> bool {
        self.extended & xs_wire::consts::extended::MAC_ACLS != 0
    }

    /// `--newer-than` and `--older-than`.
    pub(crate) fn skips_age(&self, mtime: i64) -> bool {
        self.age.is_some_and(|(from, before)| mtime < from || mtime >= before)
    }

    /// Transfer rules leave the filename in the directory list, including for `--delete`.
    pub(crate) fn skips_file(&self, size: i64, mtime: i64) -> bool {
        self.skips_age(mtime) || (self.max_size > 0 && size > self.max_size) || (self.min_size > 0 && size < self.min_size)
    }

    /// The C++ receiver maps names only for `-o`/`-g` and not `--numeric-ids`.
    pub fn maps_names(&self) -> bool {
        (self.owner || self.group) && !self.numeric_ids
    }

    /// `output_enabled` for the flags this client implements.
    pub fn output_enabled(&self, verbose: i64) -> bool {
        self.stdout_events(verbose) || self.log_format.is_some()
    }

    /// Whether items or deletions are printed on stdout.
    pub fn stdout_events(&self, verbose: i64) -> bool {
        self.names_shown(verbose) || verbose >= 0 && self.info.at(Topic::Del, verbose) > 0
    }

    /// Whether items are printed on stdout (`-i`, `-v`, `--info=name` or `--out-format`).
    pub fn names_shown(&self, verbose: i64) -> bool {
        self.itemize_level > 0 || self.out_format_set || verbose >= 0 && self.info.at(Topic::Name, verbose) > 0
    }

    /// `output_configure`: `-i` and a format with `%i` need attributes, `-ii` and `-vv` unchanged rows.
    pub fn configure_output(&mut self) {
        self.output_attrs = self.itemize_level > 0
            || self.out_format.contains(&b'i')
            || self.log_format.as_ref().is_some_and(|format| format.contains(&b'i'));
        self.output_unchanged = self.itemize_level > 1 || self.name_unchanged;
    }
}

/// Append a compressed body when `compress` is on: `var raw_len` then one independent
/// zstd frame. This is `pack` in remote.cpp: small bodies and blocks whose sample does
/// not shrink are left raw, and compression is kept only when it is smaller.
pub fn pack_body(frame: &mut Encoder, body: &[u8], compress: bool, level: i32) -> bool {
    match compress.then(|| compress_body(body, level)).flatten() {
        Some(compressed) => {
            frame.var(body.len() as u64).raw(&compressed);
            true
        }
        None => {
            frame.raw(body);
            false
        }
    }
}

/// `body` as one zstd frame, when it is worth compressing and comes out smaller.
pub fn compress_body(body: &[u8], level: i32) -> Option<Vec<u8>> {
    if body.len() < 128 || !crate::compression::worthwhile(body) {
        return None;
    }
    let (minimum, maximum) = crate::ffi::zstd_level_bounds();
    let level = level.clamp(minimum, maximum);
    crate::ffi::zstd_compress_exact(body, level).ok().filter(|compressed| compressed.len() < body.len())
}

/// `compress_body`, appending to `out`: true if `body` went in compressed and smaller. On
/// false, `out` is as it was.
pub fn compress_body_into(body: &[u8], level: i32, out: &mut Vec<u8>) -> bool {
    if body.len() < 128 || !crate::compression::worthwhile(body) {
        return false;
    }
    let (minimum, maximum) = crate::ffi::zstd_level_bounds();
    let start = out.len();
    match crate::ffi::zstd_compress_append(body, level.clamp(minimum, maximum), out) {
        Ok(n) if n < body.len() => true,
        _ => {
            out.truncate(start);
            false
        }
    }
}

pub fn unpack_body(input: &[u8], compressed: bool, features: u64, limit: usize) -> Res<std::borrow::Cow<'_, [u8]>> {
    if !compressed {
        if input.len() > limit {
            return bad("protocol error: oversized frame body");
        }
        return Ok(std::borrow::Cow::Borrowed(input));
    }
    let mut out = Vec::new();
    unpack_into(input, features, limit, &mut out)?;
    Ok(std::borrow::Cow::Owned(out))
}

/// A compressed body (its raw size, then one zstd frame) decompressed into `out`, which is
/// reused: a buffer from [`crate::buffers`] costs no new pages.
pub fn unpack_into(input: &[u8], features: u64, limit: usize, out: &mut Vec<u8>) -> Res<()> {
    if features & feature::ZSTD == 0 {
        return bad("protocol error: compressed data without negotiated zstd support");
    }
    let mut d = Decoder::new(input);
    let raw = usize::try_from(d.var().map_err(decode_err)?).map_err(|_| io_err("compressed size"))?;
    if raw > limit {
        return bad("protocol error: oversized decompressed frame body");
    }
    crate::ffi::zstd_decompress_into(d.rest(), raw, limit, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_xattrs_and_acls_take_no_allocation() {
        let mut attrs = Attrs::default();
        assert!(attrs.xattrs.0.is_none() && attrs.acls.0.is_none());
        assert!(attrs.xattrs.complete && attrs.xattrs.values.is_empty());
        attrs.xattrs = crate::xattr::XattrSet::default().into();
        assert!(attrs.xattrs.0.is_none(), "an empty set is not boxed");
        attrs.acls.access = vec![1, 2];
        assert!(attrs.acls.0.is_some(), "writing makes the box");
        let mut empty = Attrs::default();
        empty.acls.access = vec![1, 2];
        assert_eq!(attrs.acls, empty.acls);
        empty.xattrs.complete = true;
        assert_eq!(empty.xattrs, Attrs::default().xattrs, "a boxed empty set equals none");
        assert!(std::mem::size_of::<Attrs>() <= 104, "{}", std::mem::size_of::<Attrs>());
    }

    #[test]
    fn path_fields_accept_the_boundary_without_copying() {
        let bytes = vec![b'a'; MAX_COMPONENT_BYTES];
        let mut encoded = Encoder::new();
        encoded.str(&bytes);
        let mut path = Decoder::new(&encoded.bytes);
        assert_eq!(path_field(&mut path, MAX_COMPONENT_BYTES).unwrap(), bytes);
        let mut path = Decoder::new(&encoded.bytes);
        assert_eq!(path_field(&mut path, MAX_COMPONENT_BYTES - 1).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn compressed_and_uncompressed_bodies_obey_the_same_budget() {
        let raw = b"xs records".repeat(64);
        let compressed = crate::ffi::zstd_compress_exact(&raw, 3).unwrap();
        let mut encoded = Encoder::new();
        encoded.var(raw.len() as u64).raw(&compressed);
        assert_eq!(&*unpack_body(&encoded.bytes, true, feature::ZSTD, raw.len()).unwrap(), raw);
        let error = unpack_body(&encoded.bytes, true, feature::ZSTD, raw.len() - 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(unpack_body(&raw, false, 0, raw.len() - 1).is_err());
        assert!(matches!(unpack_body(&raw, false, 0, raw.len()), Ok(std::borrow::Cow::Borrowed(_))));
    }

    fn attrs() -> Attrs {
        Attrs {
            mode: 0o644,
            uid: 1000,
            gid: 100,
            mtime: 1,
            mtime_ns: 5,
            size: 3,
            hdev: 2049,
            ino: 42,
            nlink: 2,
            ctime: -5,
            ctime_ns: 7,
            ..Attrs::default()
        }
        // Attributes start without extended attributes; tests add them explicitly.
    }

    #[test]
    fn file_attrs_carry_hlink_after_times_as_put_file_attrs_writes_them() {
        let mut e = Encoder::new();
        put_file_attrs(&mut e, &attrs(), feature::CORE | feature::HLINK);
        assert_eq!(e.bytes, [0xa4, 0x03, 0xe8, 0x07, 0x64, 0x02, 0x05, 0x81, 0x10, 0x2a, 0x02, 0x09, 0x07]);
        let mut d = Decoder::new(&e.bytes);
        let parsed = get_file_attrs(&mut d, feature::CORE | feature::HLINK).unwrap();
        assert!(d.is_empty());
        assert_eq!((parsed.hdev, parsed.ino, parsed.nlink, parsed.ctime, parsed.ctime_ns), (2049, 42, 2, -5, 7));

        let mut without = Encoder::new();
        put_file_attrs(&mut without, &attrs(), feature::CORE);
        assert_eq!(without.bytes, [0xa4, 0x03, 0xe8, 0x07, 0x64, 0x02, 0x05]);
        let mut d = Decoder::new(&without.bytes);
        let parsed = get_file_attrs(&mut d, feature::CORE).unwrap();
        assert_eq!((parsed.hdev, parsed.ino, parsed.nlink), (0, 0, 0));
    }

    #[test]
    fn a_directory_entry_puts_hlink_after_its_kind_fields_and_before_output() {
        let entry = EntryMeta {
            name: b"a".to_vec(),
            kind: T_REG,
            attrs: attrs(),
            size: 3,
            link: Vec::new(),
            rdev: 0,
            // A sender leaves this empty: the path given to put_entry is sent.
            output_source: Vec::new(),
            selected: false,
            sum: None,
        };
        let opts = Options { owner: true, group: true, ..Options::default() };
        let features = feature::CORE | feature::HLINK | feature::OUTPUT;
        let mut e = Encoder::new();
        put_entry(&mut e, &entry, b"/s/a", &opts, features);
        assert_eq!(
            e.bytes,
            [
                1, b'a', 1, 0xa4, 0x03, 0x02, 0x05, 0xe8, 0x07, 0x64, 3, 0x81, 0x10, 0x2a, 0x02, 0x09, 0x07, 4, b'/', b's', b'/',
                b'a'
            ]
        );
        let mut d = Decoder::new(&e.bytes);
        let parsed = get_entry(&mut d, &opts, features).unwrap();
        assert!(d.is_empty());
        assert_eq!(parsed.name, entry.name);
        assert_eq!(parsed.attrs.hdev, 2049);
        assert_eq!(parsed.attrs.ino, 42);
        assert_eq!(parsed.attrs.nlink, 2);
        assert_eq!(parsed.attrs.ctime, -5);
        assert_eq!(parsed.output_source, b"/s/a");
    }

    #[test]
    fn only_a_linked_non_directory_forms_a_hard_link_group() {
        let linked = attrs();
        assert!(linked.hardlink_key(T_REG, b"").is_some());
        assert!(linked.hardlink_key(T_LNK, b"target").is_some());
        assert!(linked.hardlink_key(T_DIR, b"").is_none());
        let single = Attrs { nlink: 1, ..attrs() };
        assert!(single.hardlink_key(T_REG, b"").is_none());
    }
}
