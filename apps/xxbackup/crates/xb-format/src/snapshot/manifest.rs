use super::{SnapshotId, check_hex};
use crate::sort::Sorter;
use crate::{Kind, Metadata, Sparse, invalid, path_bytes, validate_path};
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

    /// What a tar says about this entry: the reverse of `new`.
    pub fn metadata(&self) -> io::Result<Metadata> {
        let device = || {
            let device = self.device.as_ref();
            device.ok_or_else(|| invalid("inconsistent entry metadata"))
        };
        let target = || {
            let target = self.target.as_ref().map(|target| target.0.clone());
            target.ok_or_else(|| invalid("inconsistent entry metadata"))
        };
        let name = |name: &Option<ByteName>| name.clone().map(|name| name.0.into_os_string());
        let mut xattrs = std::collections::BTreeMap::new();
        for xattr in &self.xattrs {
            let value = STANDARD.decode(&xattr.value);
            let value = value.map_err(|_| invalid("invalid base64 value"))?;
            xattrs.insert(xattr.name.0.clone().into_os_string(), value);
        }
        Ok(Metadata {
            kind: match self.kind {
                EntryType::File => Kind::File,
                EntryType::Dir => Kind::Directory,
                EntryType::Symlink => Kind::Symlink(target()?),
                EntryType::Hardlink => Kind::Hardlink(target()?),
                EntryType::Fifo => Kind::Fifo,
                EntryType::Char => Kind::Char {
                    major: device()?.major,
                    minor: device()?.minor,
                },
                EntryType::Block => Kind::Block {
                    major: device()?.major,
                    minor: device()?.minor,
                },
            },
            mode: self.mode,
            uid: self.uid,
            gid: self.gid,
            uname: name(&self.uname),
            gname: name(&self.gname),
            mtime_ns: self.mtime_ns,
            xattrs,
            acl_access: self.acl.as_ref().and_then(|acl| acl.access.clone()),
            acl_default: self.acl.as_ref().and_then(|acl| acl.default.clone()),
            sparse: self.sparse.as_ref().map(|extents| Sparse {
                logical_size: self.size,
                extents: extents
                    .iter()
                    .map(|extent| extent.offset..extent.offset.saturating_add(extent.length))
                    .collect(),
            }),
        })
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

/// Checks rows one after the other, in manifest order.
#[derive(Default)]
pub(crate) struct Checker {
    prev: Option<Vec<u8>>,
    /// Hashes of directory paths. Whole paths would take too much memory.
    dirs: HashSet<[u8; 16]>,
    last_parent: PathBuf,
    groups: HashMap<u64, Group>,
    stats: Stats,
}

#[derive(Default)]
struct Group {
    primary: Option<Entry>,
    linked: bool,
    /// Other names that came before the primary.
    early: Vec<Entry>,
}

fn path_hash(path: &Path) -> [u8; 16] {
    let hash = blake3::hash(path.as_os_str().as_bytes());
    *hash.as_bytes().first_chunk().expect("a hash has 32 bytes")
}

fn check_link(link: &Entry, primary: &Entry) -> io::Result<()> {
    if link.target.as_ref() != Some(&primary.path) || !link.same_inode(primary) {
        return Err(invalid("hard-link target or metadata differs from primary"));
    }
    Ok(())
}

impl Checker {
    pub fn add(&mut self, entry: &Entry) -> io::Result<()> {
        entry.validate()?;
        let path = entry.path.0.as_path();
        let bytes = path.as_os_str().as_bytes();
        if self.prev.as_deref().is_some_and(|prev| prev >= bytes) {
            return Err(invalid("manifest paths are duplicate or out of order"));
        }
        let prev = self.prev.get_or_insert_default();
        prev.clear();
        prev.extend_from_slice(bytes);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
            && parent != self.last_parent
        {
            if !self.dirs.contains(&path_hash(parent)) {
                return Err(invalid("manifest parent must be a directory"));
            }
            parent.clone_into(&mut self.last_parent);
        }
        if entry.kind == EntryType::Dir {
            self.dirs.insert(path_hash(path));
        }
        self.stats.entries += 1;
        if entry.is_regular() {
            self.stats.files += 1;
            self.stats.bytes = self
                .stats
                .bytes
                .checked_add(entry.size)
                .ok_or_else(|| invalid("snapshot byte count overflow"))?;
        }
        match (entry.group, entry.kind == EntryType::Hardlink) {
            (Some(group), false) => {
                let group = self.groups.entry(group).or_default();
                if group.primary.is_some() {
                    return Err(invalid("duplicate hard-link primary"));
                }
                for link in group.early.drain(..) {
                    check_link(&link, entry)?;
                }
                group.primary = Some(entry.clone());
            }
            (Some(group), true) => {
                let group = self.groups.entry(group).or_default();
                group.linked = true;
                match &group.primary {
                    Some(primary) => check_link(entry, primary)?,
                    None => group.early.push(entry.clone()),
                }
            }
            (None, true) => return Err(invalid("hard link without a primary")),
            (None, false) => {}
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<Stats> {
        for group in self.groups.values() {
            if group.primary.is_none() {
                return Err(invalid("hard link without a primary"));
            }
            if !group.linked {
                return Err(invalid("hard-link group without aliases"));
            }
        }
        Ok(self.stats)
    }
}

/// The rows of a new manifest. They can come in any order and do not stay in
/// memory.
#[derive(Default)]
pub struct EntryList {
    pub(crate) rows: Sorter,
    pub(crate) alias_root: AliasRoot,
    line: Vec<u8>,
}

impl EntryList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, entry: &Entry) -> io::Result<()> {
        self.alias_root.add(&entry.path.0);
        self.line.clear();
        serde_json::to_writer(&mut self.line, entry)?;
        self.rows
            .push(entry.path.0.as_os_str().as_bytes(), &self.line)
    }

    /// To read them back, sorted by path. Of one path the first comes first.
    pub fn finish(self) -> io::Result<Entries> {
        Ok(Entries(self.rows.finish()?))
    }
}

/// Entries that can be read any number of times.
pub struct Entries(crate::sort::Sorted);

impl Entries {
    pub fn iter(&self) -> io::Result<impl Iterator<Item = io::Result<Entry>>> {
        let rows = self.0.iter()?;
        Ok(rows.map(|row| Ok(serde_json::from_slice(&row?.1)?)))
    }
}

/// One temporary hard-link name used by stock b3sum for a path outside its
/// accepted UTF-8 name set.
#[derive(Debug, Eq, PartialEq)]
pub struct VerificationAlias {
    pub path: PathBuf,
    pub alias: PathBuf,
}

/// Finds a directory for aliases that is not in the snapshot.
#[derive(Default)]
pub(crate) struct AliasRoot(HashSet<std::ffi::OsString>);

impl AliasRoot {
    pub fn add(&mut self, path: &Path) {
        if let Some(root) = path.iter().next()
            && root.as_bytes().starts_with(VERIFY_PREFIX.as_bytes())
            && !self.0.contains(root)
        {
            self.0.insert(root.to_owned());
        }
    }

    /// The same for a manifest line, which is parsed only if it can matter.
    /// JSON writes this name as it is, but any character can be escaped.
    pub fn add_line(&mut self, line: &[u8]) -> io::Result<()> {
        #[derive(Deserialize)]
        struct Row {
            path: Option<ByteName>,
        }
        let known = line
            .windows(VERIFY_PREFIX.len())
            .any(|window| window == VERIFY_PREFIX.as_bytes());
        if known || line.windows(2).any(|window| window == b"\\u") {
            let row: Row = serde_json::from_slice(line)?;
            if let Some(path) = row.path {
                self.add(&path.0);
            }
        }
        Ok(())
    }

    pub fn finish(self) -> String {
        (0..=self.0.len())
            .map(|n| format!("{VERIFY_PREFIX}{n}"))
            .find(|n| !self.0.contains(std::ffi::OsStr::new(n)))
            .expect("a fresh alias directory exists")
    }
}

/// Writes files.b3, one row after the other.
pub(crate) struct Checksums {
    directory: String,
    row: u64,
    pub aliases: Vec<VerificationAlias>,
}

impl Checksums {
    pub fn new(directory: String) -> Self {
        Self {
            directory,
            row: 0,
            aliases: Vec::new(),
        }
    }

    pub fn add(&mut self, out: impl Write, entry: &Entry) -> io::Result<()> {
        self.row += 1;
        if !entry.is_regular() {
            return Ok(());
        }
        let path = &entry.path.0;
        if let Some(text) = path.to_str().filter(|text| !text.contains('\u{fffd}')) {
            return write_checksum(out, &entry.b3, text);
        }
        let name = format!("{}/{}", self.directory, self.row);
        write_checksum(out, &entry.b3, &name)?;
        self.aliases.push(VerificationAlias {
            path: path.clone(),
            alias: name.into(),
        });
        Ok(())
    }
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
