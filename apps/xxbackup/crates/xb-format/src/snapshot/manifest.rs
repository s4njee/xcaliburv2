use super::{SnapshotId, check_hex};
use crate::{Kind, Metadata, invalid, path_bytes, validate_path};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const VERIFY_PREFIX: &str = ".xxb-verify-";

/// Unix byte string encoded as either UTF-8 or a canonical base64 object.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ByteName(#[serde(with = "path_bytes")] pub PathBuf);

impl ByteName {
    pub(crate) fn validate(&self) -> io::Result<()> {
        let bytes = self.0.as_os_str().as_bytes();
        if bytes.is_empty() || bytes.contains(&0) {
            return Err(invalid("empty byte name or embedded NUL"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Location {
    Whole { part: String, member: ByteName },
    Chunks { chunks: Vec<String> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    File,
    Dir,
    Symlink,
    Hardlink,
    Fifo,
    Char,
    Block,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Xattr {
    pub name: ByteName,
    pub value: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acl {
    #[serde(deserialize_with = "super::required_option")]
    pub access: Option<String>,
    #[serde(deserialize_with = "super::required_option")]
    pub default: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub major: u32,
    pub minor: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extent {
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub path: ByteName,
    #[serde(rename = "type")]
    pub kind: EntryType,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    #[serde(deserialize_with = "super::required_option")]
    pub uname: Option<ByteName>,
    #[serde(deserialize_with = "super::required_option")]
    pub gname: Option<ByteName>,
    pub mtime_ns: i64,
    pub size: u64,
    pub xattrs: Vec<Xattr>,
    #[serde(deserialize_with = "super::required_option")]
    pub acl: Option<Acl>,
    #[serde(deserialize_with = "super::required_option")]
    pub target: Option<ByteName>,
    #[serde(deserialize_with = "super::required_option")]
    pub group: Option<u64>,
    #[serde(deserialize_with = "super::required_option")]
    pub device: Option<Device>,
    #[serde(deserialize_with = "super::required_option")]
    pub sparse: Option<Vec<Extent>>,
    pub b3: String,
    pub loc: Location,
}

impl Entry {
    /// Construct a tree row from source metadata. The caller supplies logical
    /// size and content digest, including the referent's values for hard links.
    pub fn new(
        path: PathBuf,
        metadata: Metadata,
        size: u64,
        b3: String,
        loc: Location,
        group: Option<u64>,
    ) -> Self {
        let (kind, target, device) = match metadata.kind {
            Kind::File => (EntryType::File, None, None),
            Kind::Directory => (EntryType::Dir, None, None),
            Kind::Symlink(target) => (EntryType::Symlink, Some(ByteName(target)), None),
            Kind::Hardlink(target) => (EntryType::Hardlink, Some(ByteName(target)), None),
            Kind::Fifo => (EntryType::Fifo, None, None),
            Kind::Char { major, minor } => (EntryType::Char, None, Some(Device { major, minor })),
            Kind::Block { major, minor } => (EntryType::Block, None, Some(Device { major, minor })),
        };
        let acl =
            (metadata.acl_access.is_some() || metadata.acl_default.is_some()).then_some(Acl {
                access: metadata.acl_access,
                default: metadata.acl_default,
            });
        Self {
            path: ByteName(path),
            kind,
            mode: metadata.mode,
            uid: metadata.uid,
            gid: metadata.gid,
            uname: metadata.uname.map(|name| ByteName(name.into())),
            gname: metadata.gname.map(|name| ByteName(name.into())),
            mtime_ns: metadata.mtime_ns,
            size,
            acl,
            target,
            group,
            device,
            b3,
            loc,
            xattrs: metadata
                .xattrs
                .into_iter()
                .map(|(name, value)| Xattr {
                    name: ByteName(name.into()),
                    value: STANDARD.encode(value),
                })
                .collect(),
            sparse: metadata.sparse.map(|map| {
                map.extents
                    .into_iter()
                    .map(|range| Extent {
                        offset: range.start,
                        length: range.end.saturating_sub(range.start),
                    })
                    .collect()
            }),
        }
    }

    pub fn is_regular(&self) -> bool {
        matches!(self.kind, EntryType::File | EntryType::Hardlink)
    }

    fn validate(&self) -> io::Result<()> {
        validate_path(&self.path.0)?;
        check_hex(&self.b3, 64)?;
        if self.mode > 0o7777
            || (!self.is_regular()
                && (self.size != 0 || self.group.is_some() || self.sparse.is_some()))
            || self.device.is_some() != matches!(self.kind, EntryType::Char | EntryType::Block)
            || self.target.is_some()
                != matches!(self.kind, EntryType::Symlink | EntryType::Hardlink)
        {
            return Err(invalid("inconsistent entry metadata"));
        }
        for name in [&self.uname, &self.gname, &self.target]
            .into_iter()
            .flatten()
        {
            name.validate()?;
        }
        if let Some(acl) = &self.acl {
            if acl.default.is_some() && self.kind != EntryType::Dir {
                return Err(invalid("default ACL on non-directory"));
            }
            for text in [&acl.access, &acl.default].into_iter().flatten() {
                if text.is_empty() || text.contains('\0') {
                    return Err(invalid("invalid ACL text"));
                }
            }
        }
        let mut attributes = HashSet::new();
        for attr in &self.xattrs {
            attr.name.validate()?;
            if !attributes.insert(&attr.name) || STANDARD.decode(&attr.value).is_err() {
                return Err(invalid("duplicate xattr or invalid base64 value"));
            }
        }
        if let Some(extents) = &self.sparse {
            let mut end = 0;
            for extent in extents {
                if extent.offset < end || extent.length == 0 {
                    return Err(invalid("empty or overlapping sparse extents"));
                }
                end = extent
                    .offset
                    .checked_add(extent.length)
                    .filter(|&n| n <= self.size)
                    .ok_or_else(|| invalid("sparse extent exceeds file size"))?;
            }
        }
        match &self.loc {
            Location::Whole { part, member } => {
                check_hex(part, 64)?;
                validate_path(&member.0)?;
            }
            Location::Chunks { chunks } if self.is_regular() && !chunks.is_empty() => {
                for chunk in chunks {
                    check_hex(chunk, 64)?;
                }
            }
            Location::Chunks { .. } => return Err(invalid("invalid chunk location")),
        }
        if !self.is_regular() {
            let bytes = self
                .target
                .as_ref()
                .map_or(b"".as_slice(), |name| name.0.as_os_str().as_bytes());
            if blake3::hash(bytes).to_hex().as_str() != self.b3 {
                return Err(invalid("special entry digest mismatch"));
            }
        }
        Ok(())
    }

    fn same_inode(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.uid == other.uid
            && self.gid == other.gid
            && self.uname == other.uname
            && self.gname == other.gname
            && self.mtime_ns == other.mtime_ns
            && self.size == other.size
            && self.acl == other.acl
            && self.sparse == other.sparse
            && self.b3 == other.b3
            && self.xattrs.len() == other.xattrs.len()
            && self.xattrs.iter().all(|x| other.xattrs.contains(x))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    pub entries: u64,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Header {
    pub format: u8,
    pub snapshot_id: SnapshotId,
}

pub(crate) fn validate(entries: &[Entry]) -> io::Result<Stats> {
    let mut by_path = HashMap::<&Path, &Entry>::new();
    let mut groups = HashMap::<u64, (&Entry, bool)>::new();
    for entry in entries.iter().filter(|row| row.kind == EntryType::File) {
        if let Some(group) = entry.group
            && groups.insert(group, (entry, false)).is_some()
        {
            return Err(invalid("duplicate hard-link primary"));
        }
    }
    let mut prev = None;
    let mut stats = Stats {
        entries: entries.len() as u64,
        ..Stats::default()
    };
    for entry in entries {
        entry.validate()?;
        let path = entry.path.0.as_path();
        let bytes = path.as_os_str().as_bytes();
        if prev.is_some_and(|p| p >= bytes) {
            return Err(invalid("manifest paths are duplicate or out of order"));
        }
        prev = Some(bytes);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
            && !by_path
                .get(parent)
                .is_some_and(|row| row.kind == EntryType::Dir)
        {
            return Err(invalid("manifest parent must be a directory"));
        }
        by_path.insert(path, entry);
        if entry.is_regular() {
            stats.files += 1;
            stats.bytes = stats
                .bytes
                .checked_add(entry.size)
                .ok_or_else(|| invalid("snapshot byte count overflow"))?;
        }
        if entry.kind == EntryType::Hardlink {
            let (primary, linked) = entry
                .group
                .and_then(|group| groups.get_mut(&group))
                .ok_or_else(|| invalid("hard link without a primary"))?;
            if entry.target.as_ref() != Some(&primary.path) || !entry.same_inode(primary) {
                return Err(invalid("hard-link target or metadata differs from primary"));
            }
            *linked = true;
        }
    }
    if groups.values().any(|&(_, linked)| !linked) {
        return Err(invalid("hard-link group without aliases"));
    }
    Ok(stats)
}

/// One temporary hard-link name used by stock b3sum for a path outside its
/// accepted UTF-8 name set.
#[derive(Debug, Eq, PartialEq)]
pub struct VerificationAlias {
    pub path: PathBuf,
    pub alias: PathBuf,
}

pub(crate) fn file_checksums(
    entries: &[Entry],
    mut out: impl Write,
) -> io::Result<Vec<VerificationAlias>> {
    let roots: HashSet<_> = entries
        .iter()
        .filter_map(|e| e.path.0.iter().next())
        .collect();
    let directory = (0..=roots.len())
        .map(|n| format!("{VERIFY_PREFIX}{n}"))
        .find(|n| !roots.contains(std::ffi::OsStr::new(n)))
        .expect("a fresh alias directory exists");
    let mut aliases = Vec::new();
    for (i, row) in entries
        .iter()
        .enumerate()
        .filter(|(_, row)| row.is_regular())
    {
        let path = &row.path.0;
        if let Some(text) = path.to_str().filter(|text| !text.contains('\u{fffd}')) {
            write_checksum(&mut out, &row.b3, text)?;
        } else {
            let name = format!("{directory}/{}", i + 1);
            write_checksum(&mut out, &row.b3, &name)?;
            aliases.push(VerificationAlias {
                path: path.clone(),
                alias: name.into(),
            });
        }
    }
    Ok(aliases)
}

pub(crate) fn write_checksum(mut out: impl Write, hash: &str, path: &str) -> io::Result<()> {
    if path.contains(['\\', '\n', '\r']) {
        writeln!(
            out,
            "\\{hash}  {}",
            path.replace('\\', "\\\\")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
        )
    } else {
        writeln!(out, "{hash}  {path}")
    }
}
