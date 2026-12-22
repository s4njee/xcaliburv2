//! Isolate tar wire details and xc's currently hidden visitor here.
use crate::{BLOCK, Kind, Metadata, Record, Sparse, TRAILER, invalid, padded, validate_path};
use std::cell::Cell;
use std::ffi::OsString;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use tar::{EntryType, Header};
use xc_core::{entry, tarball};

pub(crate) struct Pax;

pub(crate) trait Archive {
    // interim until xc LIB-1 (BKP-1)
    fn headers(path: &Path, meta: &Metadata, length: u64, digest: &str) -> io::Result<Vec<u8>>;
    // interim until xc LIB-11 (BKP-2)
    fn trailer_length(block: &[u8]) -> Option<u64>;
    fn visit<R: Read + Seek, T>(
        src: &mut R,
        start: u64,
        limit: u64,
        visit: impl FnOnce(Record, Metadata, u64, &mut dyn Read) -> io::Result<T>,
    ) -> io::Result<T>;
}

const MAX_PAX: u64 = 8 << 20;

fn field(buf: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let body = key.len() + value.len() + 3;
    let mut total = body + 1;
    while total != body + total.ilog10() as usize + 1 {
        total = body + total.ilog10() as usize + 1;
    }
    write!(buf, "{total} ").unwrap();
    buf.extend_from_slice(key);
    buf.push(b'=');
    buf.extend_from_slice(value);
    buf.push(b'\n');
}

fn fixed<const N: usize>(
    dst: &mut [u8; N],
    value: &[u8],
    key: &[u8],
    pax: &mut Vec<u8>,
) -> io::Result<()> {
    if value.is_empty() || value.contains(&0) {
        return Err(invalid("invalid tar name"));
    }
    if value.len() >= N || str::from_utf8(value).is_err() {
        field(pax, key, value);
        dst[..4].copy_from_slice(b"PAX_");
    } else {
        dst[..value.len()].copy_from_slice(value);
    }
    Ok(())
}

impl Archive for Pax {
    fn headers(path: &Path, m: &Metadata, length: u64, digest: &str) -> io::Result<Vec<u8>> {
        if m.mode > 0o7777 || (m.acl_default.is_some() && m.kind != Kind::Directory) {
            return Err(invalid("invalid permissions or default ACL"));
        }
        let mut pax = Vec::new();
        let mut h = Header::new_ustar();
        let link = match &m.kind {
            Kind::Hardlink(p) | Kind::Symlink(p) => Some(p.as_os_str()),
            _ => None,
        };
        if [
            Some(path.as_os_str()),
            link,
            m.uname.as_deref(),
            m.gname.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| s.to_str().is_none())
        {
            field(&mut pax, b"hdrcharset", b"BINARY");
        }
        field(&mut pax, b"XXBACKUP.b3", digest.as_bytes());
        let bytes = path.as_os_str().as_bytes();
        if let Some(sparse) = &m.sparse {
            h.set_path("GNUSparseFile")?;
            field(&mut pax, b"GNU.sparse.major", b"1");
            field(&mut pax, b"GNU.sparse.minor", b"0");
            field(&mut pax, b"GNU.sparse.name", bytes);
            field(
                &mut pax,
                b"GNU.sparse.realsize",
                sparse.logical_size.to_string().as_bytes(),
            );
        } else {
            fixed(&mut h.as_old_mut().name, bytes, b"path", &mut pax)?;
        }
        if let Some(target) = link {
            fixed(
                &mut h.as_old_mut().linkname,
                target.as_bytes(),
                b"linkpath",
                &mut pax,
            )?;
        }
        if let Some(name) = &m.uname {
            fixed(
                &mut h.as_ustar_mut().unwrap().uname,
                name.as_bytes(),
                b"uname",
                &mut pax,
            )?;
        }
        if let Some(name) = &m.gname {
            fixed(
                &mut h.as_ustar_mut().unwrap().gname,
                name.as_bytes(),
                b"gname",
                &mut pax,
            )?;
        }
        h.set_mode(m.mode);
        let mut owner = |key: &[u8], n: u32| {
            if n > 0o7777777 {
                field(&mut pax, key, n.to_string().as_bytes());
                0
            } else {
                u64::from(n)
            }
        };
        h.set_uid(owner(b"uid", m.uid));
        h.set_gid(owner(b"gid", m.gid));
        let ns = m.mtime_ns.unsigned_abs();
        let secs = ns / 1_000_000_000;
        let frac = ns % 1_000_000_000;
        if m.mtime_ns >= 0 && secs <= 0o77777777777 {
            h.set_mtime(secs);
        }
        if frac != 0 || m.mtime_ns < 0 || secs > 0o77777777777 {
            let sign = if m.mtime_ns < 0 { "-" } else { "" };
            field(
                &mut pax,
                b"mtime",
                format!("{sign}{secs}.{frac:09}").as_bytes(),
            );
        }
        for (name, value) in &m.xattrs {
            if name.is_empty()
                || name
                    .as_bytes()
                    .iter()
                    .any(|b| matches!(b, 0 | b'=' | b'\n'))
            {
                return Err(invalid("invalid xattr name"));
            }
            let mut key = b"SCHILY.xattr.".to_vec();
            key.extend_from_slice(name.as_bytes());
            field(&mut pax, &key, value);
        }
        for (key, acl) in [
            ("SCHILY.acl.access", &m.acl_access),
            ("SCHILY.acl.default", &m.acl_default),
        ] {
            if let Some(text) = acl {
                if text.is_empty() || text.contains('\0') {
                    return Err(invalid("invalid ACL text"));
                }
                field(&mut pax, key.as_bytes(), text.as_bytes());
            }
        }
        if pax.len() as u64 > MAX_PAX {
            return Err(invalid("pax header too large"));
        }
        if let Kind::Char { major, minor } | Kind::Block { major, minor } = m.kind {
            h.set_device_major(major)?;
            h.set_device_minor(minor)?;
        }
        h.set_entry_type(match m.kind {
            Kind::File => EntryType::Regular,
            Kind::Directory => EntryType::Directory,
            Kind::Hardlink(_) => EntryType::Link,
            Kind::Symlink(_) => EntryType::Symlink,
            Kind::Char { .. } => EntryType::Char,
            Kind::Block { .. } => EntryType::Block,
            Kind::Fifo => EntryType::Fifo,
        });
        h.set_size(length);
        h.set_cksum();
        let mut x = Header::new_ustar();
        x.set_path("PaxHeaders/xxbackup")?;
        x.set_entry_type(EntryType::XHeader);
        x.set_size(pax.len() as u64);
        x.set_mode(0o644);
        x.set_uid(0);
        x.set_gid(0);
        x.set_cksum();
        let mut out = x.as_bytes().to_vec();
        out.extend_from_slice(&pax);
        out.resize(out.len().next_multiple_of(512), 0);
        out.extend_from_slice(h.as_bytes());
        Ok(out)
    }

    fn trailer_length(block: &[u8]) -> Option<u64> {
        if !tarball::has_modern_tar_header(block) {
            return None;
        }
        let h = Header::from_byte_slice(block);
        (h.as_ustar().is_some()
            && h.entry_type().is_file()
            && h.path_bytes().as_ref() == TRAILER.as_bytes())
        .then(|| h.entry_size().ok())
        .flatten()
    }

    fn visit<R: Read + Seek, T>(
        src: &mut R,
        start: u64,
        limit: u64,
        visit: impl FnOnce(Record, Metadata, u64, &mut dyn Read) -> io::Result<T>,
    ) -> io::Result<T> {
        // Bound extension parsing before letting the general tar parser see it.
        let x = header(src, start)?;
        let len = x.entry_size()?;
        if x.entry_type() != EntryType::XHeader
            || len == 0
            || len > MAX_PAX
            || limit.saturating_sub(start) < 2 * BLOCK + padded(len)?
        {
            return Err(invalid("missing or oversized local pax header"));
        }
        let offset = start + BLOCK + padded(len)?;
        let h = header(src, offset)?;
        if !matches!(
            h.entry_type(),
            EntryType::Regular
                | EntryType::Directory
                | EntryType::Link
                | EntryType::Symlink
                | EntryType::Fifo
                | EntryType::Char
                | EntryType::Block
        ) {
            return Err(invalid("unsupported member type"));
        }
        src.seek(SeekFrom::Start(start))?;
        let stop = Cell::new(true);
        let opts = tarball::ReadOptions {
            stop: Some(&stop),
            ..Default::default()
        };
        let mut callback = Some(visit);
        let mut result = None;
        tarball::visit_options(
            One(src.take(limit - start)),
            opts,
            || {},
            |entry, h, pax, data| {
                let (row, meta) = decode(entry, h, pax, data, offset)?;
                if row.end()? > limit {
                    return Err(invalid("truncated member").into());
                }
                let f = callback
                    .take()
                    .ok_or_else(|| invalid("unexpected extra member"))?;
                result = Some(f(row, meta, entry.size, data));
                Ok(())
            },
        )
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        result.ok_or_else(|| invalid("missing member"))?
    }
}

fn header(src: &mut (impl Read + Seek), offset: u64) -> io::Result<Header> {
    src.seek(SeekFrom::Start(offset))?;
    let mut h = Header::new_old();
    src.read_exact(h.as_mut_bytes())?;
    if h.as_ustar().is_none() || !tarball::has_modern_tar_header(h.as_bytes()) {
        return Err(invalid("invalid ustar header or checksum"));
    }
    Ok(h)
}

/// xc drains unread payloads by default. Seek past them for metadata-only reads.
struct One<'a, R>(io::Take<&'a mut R>);
impl<R: Read> Read for One<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}
impl<R: Read + Seek> tarball::input::Input for One<'_, R> {
    fn drain_after_read(&self) -> bool {
        false
    }
    fn skip_records(&mut self, _: u64, n: u64) -> io::Result<u64> {
        let left = self
            .0
            .limit()
            .checked_sub(n)
            .ok_or_else(|| invalid("truncated member"))?;
        self.0
            .get_mut()
            .seek_relative(i64::try_from(n).map_err(|_| invalid("offset overflow"))?)?;
        self.0.set_limit(left);
        Ok(n)
    }
}

fn decode(
    e: &entry::Entry,
    h: &Header,
    p: &tarball::Pax,
    data: &mut tarball::Payload<'_>,
    offset: u64,
) -> io::Result<(Record, Metadata)> {
    let mut name = e.path.clone();
    let kind = match &e.kind {
        entry::Kind::File => Kind::File,
        entry::Kind::Directory => {
            if let Some(bytes) = name.as_os_str().as_bytes().strip_suffix(b"/") {
                name = OsString::from_vec(bytes.to_vec()).into();
            }
            Kind::Directory
        }
        entry::Kind::Hardlink(t) => {
            validate_path(t)?;
            Kind::Hardlink(t.clone())
        }
        entry::Kind::Symlink(t) => Kind::Symlink(t.clone()),
        entry::Kind::Unsupported => {
            if h.entry_type() == EntryType::Fifo {
                Kind::Fifo
            } else {
                let major = h.device_major()?.ok_or_else(|| invalid("missing major"))?;
                let minor = h.device_minor()?.ok_or_else(|| invalid("missing minor"))?;
                if h.entry_type() == EntryType::Char {
                    Kind::Char { major, minor }
                } else {
                    Kind::Block { major, minor }
                }
            }
        }
    };
    validate_path(&name)?;
    let mut digests = p.records().filter(|(k, _)| *k == b"XXBACKUP.b3");
    let digest = digests
        .next()
        .ok_or_else(|| invalid("missing pax digest"))?
        .1;
    if digests.next().is_some() {
        return Err(invalid("duplicate pax digest"));
    }
    let b3 = str::from_utf8(digest)
        .map_err(|_| invalid("invalid pax digest"))?
        .to_owned();
    let length = match p.get(b"size") {
        Some(raw) => str::from_utf8(raw)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| invalid("invalid pax size"))?,
        None => h.entry_size()?,
    };
    let row = Record {
        member: name,
        header_offset: offset,
        data_offset: offset + BLOCK,
        length,
        id: b3.clone(),
        b3,
    };
    let time = e.mtime.ok_or_else(|| invalid("invalid mtime"))?;
    let ns = i128::from(time.unix_seconds()) * 1_000_000_000 + i128::from(time.nanoseconds());
    let acl = |key: &[u8]| {
        p.get(key)
            .map(|v| String::from_utf8(v.to_vec()).map_err(|_| invalid("invalid ACL")))
            .transpose()
    };
    let owner = |key: &[u8], raw: Option<&[u8]>| {
        p.get(key)
            .or(raw)
            .filter(|v| !v.is_empty())
            .map(|b| OsString::from_vec(b.to_vec()))
    };
    let mut meta = Metadata {
        kind,
        mode: h.mode()?,
        uid: h.uid()?.try_into().map_err(|_| invalid("uid overflow"))?,
        gid: h.gid()?.try_into().map_err(|_| invalid("gid overflow"))?,
        uname: owner(b"uname", h.username_bytes()),
        gname: owner(b"gname", h.groupname_bytes()),
        mtime_ns: ns.try_into().map_err(|_| invalid("mtime overflow"))?,
        acl_access: acl(b"SCHILY.acl.access")?,
        acl_default: acl(b"SCHILY.acl.default")?,
        sparse: data.sparse_output().map(|s| Sparse {
            logical_size: e.size,
            extents: s
                .extents
                .iter()
                .map(|r| r.offset..r.offset + r.length)
                .collect(),
        }),
        ..Metadata::default()
    };
    if (row.member.starts_with(".xxb/c") && (meta.kind != Kind::File || meta.sparse.is_some()))
        || (meta.acl_default.is_some() && meta.kind != Kind::Directory)
        || meta.mode > 0o7777
        || (meta.kind != Kind::File && (length != 0 || meta.sparse.is_some()))
        || (meta.sparse.is_some() && p.get(b"GNU.sparse.major") != Some(b"1"))
    {
        return Err(invalid("invalid v1 member metadata"));
    }
    for (k, v) in p.records() {
        if let Some(k) = k.strip_prefix(b"SCHILY.xattr.")
            && (k.is_empty()
                || meta
                    .xattrs
                    .insert(OsString::from_vec(k.to_vec()), v.to_vec())
                    .is_some())
        {
            return Err(invalid("invalid or duplicate xattr"));
        }
    }
    Ok((row, meta))
}
