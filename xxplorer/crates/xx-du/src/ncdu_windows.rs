//! Portable ncdu JSON on Windows. No file identifiers from an imported report
//! are valid for opening, rechecking or deleting native objects.

use std::{
    collections::{HashMap, hash_map::Entry},
    fmt::Write as _,
    io::{self, Write},
    path::{Component, Path},
    time::{Duration, SystemTime},
};

use serde_json::Value;

use super::{Info, ParseError, Parser, write_str};
use crate::{
    NodeId, Tree, flags, native_name,
    tree::{DeviceId, FileId},
};

const NAMES: &str = "xxplorer_windows_names";
const ESCAPED: &str = "utf16-surrogate-escape-v1";
const NCDU_NAME_BYTES: usize = 32_768;

pub(super) fn header(
    tree: &Tree,
    out: &mut impl Write,
    program: &str,
    version: &str,
) -> io::Result<()> {
    let timestamp = tree
        .info
        .started
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    writeln!(
        out,
        "[1,2,{{\"progname\":\"{program}\",\"progver\":\"{version}\",\"timestamp\":{timestamp},\"{NAMES}\":\"{ESCAPED}\"}},"
    )
}

/// Use well-formed Unicode JSON that ncdu can read. Only isolated surrogate units
/// become printable ~uXXXX~ spellings. Quotes of literal tildes make this reversible.
pub(super) fn write_name(name: &[u8], out: &mut impl Write) -> io::Result<()> {
    let (units, tail) = name.as_chunks::<2>();
    if !tail.is_empty() || name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid native ncdu name",
        ));
    }
    let mut display = String::new();
    for value in char::decode_utf16(units.iter().map(|&unit| u16::from_le_bytes(unit))) {
        match value {
            Ok('~') => display.push_str("~~"),
            Ok(character) => display.push(character),
            Err(error) => {
                write!(display, "~u{:04X}~", error.unpaired_surrogate()).expect("write to string");
            }
        }
    }
    if display.len() > NCDU_NAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows name exceeds ncdu's 32 KiB limit",
        ));
    }
    write_str(display.as_bytes(), out)
}

impl Parser<'_> {
    pub(super) fn json<T>(&mut self) -> Result<T, ParseError>
    where
        T: JsonField,
    {
        self.ws();
        let mut stream =
            serde_json::Deserializer::from_slice(&self.s[self.i..]).into_iter::<Value>();
        let value = stream
            .next()
            .ok_or_else(|| ParseError {
                offset: self.i,
                message: "expected a JSON value".into(),
            })?
            .map_err(|error| ParseError {
                offset: self.i,
                message: error.to_string(),
            })?;
        self.i += stream.byte_offset();
        T::from_value(value).ok_or_else(|| ParseError {
            offset: self.i,
            message: "unexpected JSON value type".into(),
        })
    }

    pub(super) fn unsigned(&mut self) -> Result<u64, ParseError> {
        self.json()
    }

    pub(super) fn size(&mut self) -> Result<u64, ParseError> {
        let size = self.unsigned()?;
        if size > i64::MAX as u64 {
            return self.err("size exceeds the ncdu range");
        }
        Ok(size)
    }

    pub(super) fn read_header(&mut self) -> Result<Option<SystemTime>, ParseError> {
        let value = self.json::<Value>()?;
        let Some(object) = value.as_object() else {
            return self.err("expected ncdu metadata object");
        };
        if let Some(encoding) = object.get(NAMES) {
            if encoding.as_str() != Some(ESCAPED) {
                return self.err("unknown Windows ncdu name encoding");
            }
            self.escaped_windows_names = true;
        }
        Ok(object
            .get("timestamp")
            .and_then(Value::as_u64)
            .and_then(|seconds| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))))
    }

    pub(super) fn name(&mut self) -> Result<Vec<u8>, ParseError> {
        let name = self.json::<String>()?;
        if name.len() > NCDU_NAME_BYTES || name.contains('\0') {
            return self.err("name exceeds ncdu's 32 KiB limit or contains NUL");
        }

        let units: Vec<_> = if self.escaped_windows_names {
            let mut text = name.as_str();
            let mut units = Vec::new();
            while let Some((prefix, suffix)) = text.split_once('~') {
                units.extend(prefix.encode_utf16());
                if let Some(tail) = suffix.strip_prefix('~') {
                    units.push(b'~' as u16);
                    text = tail;
                } else if let Some(tail) = suffix.strip_prefix('u')
                    && let Some(hex) = tail.get(..4)
                    && let Some(rest) = tail.get(4..).and_then(|tail| tail.strip_prefix('~'))
                    && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && let Ok(unit @ 0xd800..=0xdfff) = u16::from_str_radix(hex, 16)
                {
                    units.push(unit);
                    text = rest;
                } else {
                    return self.err("malformed Windows surrogate escape");
                }
            }
            units.extend(text.encode_utf16());
            units
        } else {
            name.encode_utf16().collect()
        };
        if units.len() > u16::MAX as usize / 2 {
            return self.err("name exceeds the Windows tree limit");
        }
        Ok(units.into_iter().flat_map(u16::to_le_bytes).collect())
    }
}

pub(super) trait JsonField: Sized {
    fn from_value(value: Value) -> Option<Self>;
}

impl JsonField for Value {
    fn from_value(value: Value) -> Option<Self> {
        Some(value)
    }
}
impl JsonField for u64 {
    fn from_value(value: Value) -> Option<Self> {
        value.as_u64()
    }
}
impl JsonField for i64 {
    fn from_value(value: Value) -> Option<Self> {
        value.as_i64()
    }
}
impl JsonField for String {
    fn from_value(value: Value) -> Option<Self> {
        if let Value::String(text) = value {
            Some(text)
        } else {
            None
        }
    }
}

pub(super) fn is_component(name: &[u8]) -> bool {
    let native = native_name::decode(name);
    let mut parts = Path::new(&*native).components();
    matches!(parts.next(), Some(Component::Normal(name)) if name == &*native)
        && parts.next().is_none()
        && !name
            .as_chunks::<2>()
            .0
            .iter()
            .any(|&unit| u16::from_le_bytes(unit) == b':' as u16)
}

#[derive(Default)]
pub(super) struct WireIds {
    devs: HashMap<DeviceId, u64>,
    links: HashMap<(DeviceId, FileId), u64>,
}

impl WireIds {
    pub(super) fn write(
        &mut self,
        tree: &Tree,
        id: NodeId,
        out: &mut impl Write,
    ) -> io::Result<()> {
        if let Some(dev) = tree.dev(id) {
            let next = self.devs.len() as u64 + 1;
            let wire = self.devs.entry(dev).or_insert(next);
            write!(out, ",\"dev\":{wire}")?;
        }
        if let Some(link) = tree.links.get(&id) {
            let (_, nlink) = tree.hardlink(id).expect("link metadata");
            let next = self.links.len() as u64 + 1;
            let wire = self.links.entry((link.dev, link.ino)).or_insert(next);
            write!(out, ",\"ino\":{wire},\"hlnkc\":true,\"nlink\":{nlink}")?;
        }
        Ok(())
    }
}

pub(super) fn device(raw: u64) -> DeviceId {
    DeviceId {
        guid: [0; 16],
        serial: raw,
    }
}

pub(super) fn inode(raw: u64) -> FileId {
    FileId {
        id: u128::from(raw).to_le_bytes(),
        created: 0,
    }
}

pub(super) struct Totals {
    apparent: u64,
    allocated: u64,
    links: HashMap<(u64, u64), (u64, u64)>,
}

impl Totals {
    pub(super) fn root(info: &Info, tree: &mut Tree, started: Option<SystemTime>) -> Self {
        tree.info.started = started;
        tree.info.errors = u64::from(info.read_error);
        Self {
            apparent: info.asize,
            allocated: info.dsize,
            links: HashMap::new(),
        }
    }

    pub(super) fn add(
        &mut self,
        p: &Parser<'_>,
        info: &Info,
        dev: u64,
        linked: bool,
    ) -> Result<(), ParseError> {
        if linked {
            match self.links.entry((dev, info.ino)) {
                Entry::Vacant(entry) => {
                    entry.insert((info.asize, info.dsize));
                }
                Entry::Occupied(entry) if *entry.get() == (info.asize, info.dsize) => return Ok(()),
                Entry::Occupied(_) => return p.err("conflicting sizes in one hard-link group"),
            }
        }
        if let (Some(a), Some(d)) = (
            self.apparent.checked_add(info.asize),
            self.allocated.checked_add(info.dsize),
        ) {
            self.apparent = a;
            self.allocated = d;
            Ok(())
        } else {
            p.err("ncdu totals exceed the supported range")
        }
    }
}

pub(super) fn projected_flags(mut f: u16) -> u16 {
    if f & flags::SYSTEM_AREA != 0 {
        f = f & !flags::SYSTEM_AREA | flags::KERNEL_FS;
    }
    if f & (flags::STALLED | flags::INCOMPLETE) != 0 {
        f = f & !(flags::STALLED | flags::INCOMPLETE) | flags::READ_ERROR;
    }
    f
}
