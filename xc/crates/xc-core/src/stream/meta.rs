//! Everything that a tar can say about a member.
//!
//! [`MemberMeta`] comes from a file on disk or from an archive, and goes into an archive or into a
//! database of the caller's own: it can be serialized. The same description comes back from a file, from
//! the tar it was written to, and from the file that was restored from that.
//!
//! # Example
//!
//! ```
//! use xc_core::stream::meta::{Keep, MemberKind, MemberMeta};
//!
//! # fn main() -> xc_core::Result<()> {
//! let folder = tempfile::tempdir()?;
//! let path = folder.path().join("a.txt");
//! std::fs::write(&path, "text")?;
//! let mut meta = MemberMeta::read(&path, "docs/a.txt", Keep::Everyday)?;
//! assert_eq!((&meta.kind, meta.size), (&MemberKind::File, 4));
//! // Something of the program's own. Other readers pass over it.
//! meta.add_record("EXAMPLE.origin", "laptop")?;
//!
//! let text = serde_json::to_string(&meta).unwrap();
//! assert_eq!(serde_json::from_str::<MemberMeta>(&text).unwrap(), meta);
//! # Ok(())
//! # }
//! ```

pub use crate::manifest::Timestamp;

use crate::entry::{self, Source};
use crate::error::{Context, Error, Result};
use crate::platform::{self, Metadata, MetadataExt};
use crate::tarball::{Attributes, member};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Range;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};

/// What a member is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    /// A regular file.
    File,
    /// A folder.
    Directory,
    /// A symbolic link to this path, which can be anything.
    Symlink(#[serde(with = "path")] PathBuf),
    /// Another name of an earlier member.
    Hardlink(#[serde(with = "path")] PathBuf),
    /// A named pipe.
    Fifo,
    /// A character device.
    CharacterDevice {
        /// The number of its driver.
        major: u32,
        /// The number that its driver gave it.
        minor: u32,
    },
    /// A block device.
    BlockDevice {
        /// The number of its driver.
        major: u32,
        /// The number that its driver gave it.
        minor: u32,
    },
}

#[cfg(windows)]
fn special_file(_: &Metadata) -> Option<MemberKind> {
    None
}

#[cfg(unix)]
fn special_file(metadata: &Metadata) -> Option<MemberKind> {
    let kind = metadata.file_type();
    if kind.is_fifo() {
        return Some(MemberKind::Fifo);
    }
    if kind.is_char_device() || kind.is_block_device() {
        let number = metadata.rdev() as libc::dev_t;
        let (major, minor) = (libc::major(number) as u32, libc::minor(number) as u32);
        return Some(if kind.is_char_device() {
            MemberKind::CharacterDevice { major, minor }
        } else {
            MemberKind::BlockDevice { major, minor }
        });
    }
    None
}

/// Which file on disk something is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FileIdentity {
    /// The number of its filesystem.
    pub device: u64,
    /// Its number there.
    pub inode: u64,
    /// How many names it has.
    pub links: u64,
}

/// A member of a tar, or a file that can become one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MemberMeta {
    /// Its name in the archive, without a `/` at the end.
    #[serde(with = "path")]
    pub path: PathBuf,
    /// What it is.
    pub kind: MemberKind,
    /// The bytes of a file, holes included. Zero for anything else.
    pub size: u64,
    /// Its permissions, with the setuid, setgid and sticky bits.
    pub mode: u32,
    /// The number of its owner.
    pub uid: u64,
    /// The number of its group.
    pub gid: u64,
    /// The name of its owner.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub user: Option<Vec<u8>>,
    /// The name of its group.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub group: Option<Vec<u8>>,
    /// When its contents last changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<Timestamp>,
    /// When it was last read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessed: Option<Timestamp>,
    /// When its contents or its description last changed. Nothing can restore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<Timestamp>,
    /// When it was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<Timestamp>,
    /// Where a file with holes has data, in order. The rest is zeros. `None` for a file without holes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<Range<u64>>>,
    /// Extended attributes, by their names.
    #[serde(default, with = "map", skip_serializing_if = "BTreeMap::is_empty")]
    pub xattrs: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The POSIX access control list, in the text form that tar has.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub acl: Option<Vec<u8>>,
    /// The list that what is made in this folder gets.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub default_acl: Option<Vec<u8>>,
    /// The access control list of macOS, FreeBSD and NFSv4, in the text form that bsdtar has. macOS reads
    /// and restores it with [`Keep::All`].
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub nfs4_acl: Option<Vec<u8>>,
    /// The SELinux label.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub selinux: Option<Vec<u8>>,
    /// File flags, such as `hidden` on macOS, by the names that bsdtar uses, with commas between.
    #[serde(default, with = "optional", skip_serializing_if = "Option::is_none")]
    pub flags: Option<Vec<u8>>,
    /// PAX records of the caller's own, such as `ACME.digest`. See [`MemberMeta::add_record`].
    #[serde(default, with = "map", skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Which file it was on disk. An archive doesn't hold this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<FileIdentity>,
}

/// Which extended attributes, ACLs and labels to read from a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Keep {
    /// None.
    None,
    /// What `xc create` stores: what a person or a program gave the file, and ACLs. Not where it was
    /// downloaded from, and nothing of the system's.
    #[default]
    Everyday,
    /// All that can be read, for backups.
    All,
}

impl Keep {
    pub(crate) fn attributes(self) -> Attributes {
        match self {
            Self::None => Attributes::default(),
            Self::Everyday => Attributes::everyday(true, true),
            Self::All => Attributes::all(),
        }
    }
}

impl MemberMeta {
    /// A member without contents, times or an owner's name, and with the usual permissions.
    pub fn new(path: impl Into<PathBuf>, kind: MemberKind) -> Self {
        let mode = match kind {
            MemberKind::Directory => 0o755,
            MemberKind::Symlink(_) => 0o777,
            _ => 0o644,
        };
        Self {
            path: path.into(),
            kind,
            size: 0,
            mode,
            uid: 0,
            gid: 0,
            user: None,
            group: None,
            modified: None,
            accessed: None,
            changed: None,
            created: None,
            data: None,
            xattrs: BTreeMap::new(),
            acl: None,
            default_acl: None,
            nfs4_acl: None,
            selinux: None,
            flags: None,
            records: BTreeMap::new(),
            identity: None,
        }
    }

    /// The file `disk`, not what it links to, as a member called `path`. Attributes that can't be read
    /// are left out with a [warning](crate::diagnostics). Where its holes are is only known when it is
    /// read; see [`TarWriter::append_file`](super::tar::TarWriter::append_file).
    ///
    /// A socket can't be in an archive, so it is an [`UnsupportedFormat`](crate::ErrorKind) error.
    ///
    /// ```
    /// use xc_core::stream::meta::{Keep, MemberKind, MemberMeta};
    ///
    /// # fn main() -> xc_core::Result<()> {
    /// let folder = tempfile::tempdir()?;
    /// let file = folder.path().join("notes.txt");
    /// std::fs::write(&file, "text")?;
    /// let meta = MemberMeta::read(&file, "backup/notes.txt", Keep::All)?;
    /// assert_eq!((meta.size, &meta.kind), (4, &MemberKind::File));
    /// # Ok(())
    /// # }
    /// ```
    pub fn read(disk: &Path, path: impl Into<PathBuf>, keep: Keep) -> Result<Self> {
        let metadata = platform::symlink_metadata(disk)
            .with_context(|| format!("{}: Cannot stat", disk.display()))?;
        let mut meta = Self::of(disk, path.into(), &metadata)?;
        meta.read_attributes(disk, None, &metadata, keep)?;
        Ok(meta)
    }

    /// What `metadata` says, and where a link leads.
    pub(crate) fn of(disk: &Path, path: PathBuf, metadata: &Metadata) -> Result<Self> {
        let kind = metadata.file_type();
        let kind = if kind.is_symlink() {
            let target = std::fs::read_link(disk)
                .with_context(|| format!("{}: Cannot readlink", disk.display()))?;
            MemberKind::Symlink(target)
        } else if kind.is_file() {
            MemberKind::File
        } else if kind.is_dir() {
            MemberKind::Directory
        } else {
            special_file(metadata).ok_or_else(|| {
                Error::new(
                    crate::ErrorKind::UnsupportedFormat,
                    format!("unsupported file type: {}", disk.display()),
                )
            })?
        };
        let (user, group) = member::names(metadata.uid(), metadata.gid());
        Ok(Self {
            size: if kind == MemberKind::File {
                metadata.len()
            } else {
                0
            },
            mode: metadata.mode() & 0o7777,
            uid: metadata.uid().into(),
            gid: metadata.gid().into(),
            user,
            group,
            modified: Some(time(metadata.mtime(), metadata.mtime_nsec())),
            accessed: Some(time(metadata.atime(), metadata.atime_nsec())),
            changed: Some(time(metadata.ctime(), metadata.ctime_nsec())),
            created: metadata.created().ok().map(|time| {
                #[cfg(windows)]
                let time = time.into_std();
                let time = filetime::FileTime::from_system_time(time);
                stamp(time)
            }),
            identity: Some(FileIdentity {
                device: metadata.dev(),
                inode: metadata.ino(),
                links: metadata.nlink(),
            }),
            ..Self::new(path, kind)
        })
    }

    /// Fill in the attributes of `disk`, through `file` if it is open.
    pub(crate) fn read_attributes(
        &mut self,
        disk: &Path,
        file: Option<&File>,
        metadata: &Metadata,
        keep: Keep,
    ) -> Result<()> {
        let kind = match &self.kind {
            MemberKind::File => entry::Kind::File,
            MemberKind::Directory => entry::Kind::Directory,
            MemberKind::Symlink(target) => entry::Kind::Symlink(target.clone()),
            // An archive has them once, with the first name.
            MemberKind::Hardlink(_) => return Ok(()),
            _ => entry::Kind::Unsupported,
        };
        let source = Source {
            disk: disk.to_owned(),
            entry: entry::Entry {
                path: self.path.clone(),
                kind,
                size: self.size,
                mode: self.mode,
                mtime: None,
            },
            metadata: metadata.clone(),
            follow_symlinks: false,
        };
        let fields = member::attributes(&source, file, &keep.attributes())
            .with_context(|| format!("reading metadata for {}", disk.display()))?;
        for (key, value) in fields {
            self.set_attribute(key, value);
        }
        Ok(())
    }

    /// Take an attribute from its PAX record. False when it is something else.
    pub(crate) fn set_attribute(&mut self, key: Vec<u8>, value: Vec<u8>) -> bool {
        let slot = match &key[..] {
            b"SCHILY.acl.access" => &mut self.acl,
            b"SCHILY.acl.default" => &mut self.default_acl,
            b"SCHILY.acl.ace" => &mut self.nfs4_acl,
            b"RHT.security.selinux" => &mut self.selinux,
            b"SCHILY.fflags" => &mut self.flags,
            _ => {
                if let Some(name) = key.strip_prefix(b"SCHILY.xattr.") {
                    self.xattrs.insert(name.to_vec(), value);
                    return true;
                }
                return false;
            }
        };
        *slot = Some(value);
        true
    }

    /// Leave out what a tar doesn't say about this kind of member, and add what it always says.
    pub(crate) fn as_stored(&mut self) {
        self.modified.get_or_insert(Timestamp {
            seconds: 0,
            nanos: 0,
        });
        if let MemberKind::Hardlink(_) = self.kind {
            // The first name has them.
            self.xattrs.clear();
            for attribute in [
                &mut self.acl,
                &mut self.default_acl,
                &mut self.nfs4_acl,
                &mut self.selinux,
                &mut self.flags,
            ] {
                *attribute = None;
            }
        }
    }

    /// The attributes as PAX records.
    pub(crate) fn attributes(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let single = [
            (&b"SCHILY.acl.access"[..], &self.acl),
            (b"SCHILY.acl.default", &self.default_acl),
            (b"SCHILY.acl.ace", &self.nfs4_acl),
            (b"RHT.security.selinux", &self.selinux),
            (b"SCHILY.fflags", &self.flags),
        ];
        single
            .into_iter()
            .filter_map(|(key, value)| Some((key.to_vec(), value.clone()?)))
            .chain(
                self.xattrs
                    .iter()
                    .map(|(name, value)| ([b"SCHILY.xattr.", &name[..]].concat(), value.clone())),
            )
            .collect()
    }

    /// Store `value` as the PAX record `key` of this member. Readers that don't know it pass over it. It
    /// has the form `VENDOR.name`, with a vendor in capital letters that isn't one that tar programs use.
    pub fn add_record(&mut self, key: &str, value: impl Into<Vec<u8>>) -> Result<()> {
        if !own_record(key.as_bytes()) {
            return Err(Error::invalid_request(format!(
                "{key:?} is not a name for a record of your own; use VENDOR.name"
            )));
        }
        self.records.insert(key.into(), value.into());
        Ok(())
    }
}

/// Whether a PAX record is neither the standard's nor of a tar program.
pub(crate) fn own_record(key: &[u8]) -> bool {
    let Some(dot) = key.iter().position(|&byte| byte == b'.') else {
        return false;
    };
    let (vendor, name) = (&key[..dot], &key[dot + 1..]);
    vendor.len() > 1
        && vendor
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && !matches!(vendor, b"GNU" | b"SCHILY" | b"LIBARCHIVE" | b"RHT" | b"SUN")
        && !name.is_empty()
        && !name.iter().any(|&byte| matches!(byte, 0 | b'=' | b'\n'))
}

fn time(seconds: i64, nanos: i64) -> Timestamp {
    Timestamp {
        seconds,
        nanos: u32::try_from(nanos).unwrap_or(0),
    }
}

pub(crate) fn stamp(time: filetime::FileTime) -> Timestamp {
    Timestamp {
        seconds: time.unix_seconds(),
        nanos: time.nanoseconds(),
    }
}

pub(crate) fn file_time(time: Timestamp) -> filetime::FileTime {
    filetime::FileTime::from_unix_time(time.seconds, time.nanos)
}

/// Bytes as text where they are text, as in [manifests](crate::manifest).
mod text {
    use super::{Deserialize, Deserializer};
    use base64::{Engine, engine::general_purpose::STANDARD};

    pub fn encode(bytes: &[u8]) -> String {
        crate::manifest::encode_path(&crate::platform::os_str(bytes))
    }

    pub fn decode<'de, D: Deserializer<'de>>(text: &str) -> Result<Vec<u8>, D::Error> {
        match text.strip_prefix("base64:") {
            Some(data) => STANDARD.decode(data).map_err(serde::de::Error::custom),
            None => Ok(text.as_bytes().to_vec()),
        }
    }

    pub fn read<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        decode::<D>(&String::deserialize(deserializer)?)
    }
}

mod path {
    use super::{Deserializer, Path, PathBuf, Serializer, text};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&text::encode(&crate::archive::member_bytes(
            path.as_os_str(),
        )))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        Ok(crate::platform::os_string(&text::read(deserializer)?).into())
    }
}

mod optional {
    use super::{Deserialize, Deserializer, Serializer, text};

    pub fn serialize<S: Serializer>(
        bytes: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match bytes {
            Some(bytes) => serializer.serialize_some(&text::encode(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| text::decode::<D>(&text))
            .transpose()
    }
}

mod map {
    use super::{BTreeMap, Deserialize, Deserializer, Serializer, text};

    type Map = BTreeMap<Vec<u8>, Vec<u8>>;

    pub fn serialize<S: Serializer>(map: &Map, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            map.iter()
                .map(|(key, value)| (text::encode(key), text::encode(value))),
        )
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Map, D::Error> {
        BTreeMap::<String, String>::deserialize(deserializer)?
            .into_iter()
            .map(|(key, value)| Ok((text::decode::<D>(&key)?, text::decode::<D>(&value)?)))
            .collect()
    }
}
