//! V1 pax parts and storage layers. See apps/xxbackup/docs/format.md §§2–4.

mod layers;
mod pax;
mod reader;
mod recovery;
mod signing;
pub mod snapshot;
pub mod sort;
mod writer;

pub use age::secrecy::{ExposeSecret, SecretString};
pub use layers::RepositoryIdentity;
pub use reader::{IndexSource, PartReader};
pub use signing::{SigningKey, TrustedKeys};
pub use writer::{PartWriter, SealedPart};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const TRAILER: &str = ".xxb/part.json";
const BLOCK: u64 = 512;
const END: u64 = 2 * BLOCK;
const MAX_INDEX: u64 = 256 << 20;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn padded(n: u64) -> io::Result<u64> {
    n.checked_next_multiple_of(BLOCK)
        .ok_or_else(|| invalid("part size overflow"))
}

fn validate_path(path: &Path) -> io::Result<()> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.contains(&0)
        || bytes
            .split(|&c| c == b'/')
            .any(|c| matches!(c, b"" | b"." | b".."))
    {
        return Err(invalid("invalid relative member path"));
    }
    Ok(())
}

/// Map a source path to its unambiguous v1 archive name.
pub fn stored_path(path: &Path) -> io::Result<PathBuf> {
    validate_path(path)?;
    Ok(if path.starts_with(".xxb") {
        Path::new(".xxb/u").join(path)
    } else {
        path.to_owned()
    })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Kind {
    #[default]
    File,
    Directory,
    Symlink(PathBuf),
    /// Source-relative on input, effective archive path when read.
    Hardlink(PathBuf),
    Fifo,
    Char {
        major: u32,
        minor: u32,
    },
    Block {
        major: u32,
        minor: u32,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sparse {
    pub logical_size: u64,
    /// Nonempty, ordered, non-overlapping byte ranges containing the file data.
    pub extents: Vec<Range<u64>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Metadata {
    pub kind: Kind,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub uname: Option<OsString>,
    pub gname: Option<OsString>,
    pub mtime_ns: i64,
    pub xattrs: BTreeMap<OsString, Vec<u8>>,
    pub acl_access: Option<String>,
    pub acl_default: Option<String>,
    pub sparse: Option<Sparse>,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            kind: Kind::File,
            mode: 0o644,
            uid: 0,
            gid: 0,
            uname: None,
            gname: None,
            mtime_ns: 0,
            xattrs: BTreeMap::new(),
            acl_access: None,
            acl_default: None,
            sparse: None,
        }
    }
}

/// Offsets are absolute in the decoded tar. Length excludes padding and
/// includes the physical extent map for a sparse file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    #[serde(with = "path_bytes")]
    pub member: PathBuf,
    pub header_offset: u64,
    pub data_offset: u64,
    pub length: u64,
    pub b3: String,
    pub id: String,
}

impl Record {
    fn end(&self) -> io::Result<u64> {
        self.data_offset
            .checked_add(padded(self.length)?)
            .ok_or_else(|| invalid("member end overflow"))
    }

    fn validate(&self, start: u64, keyed: bool) -> io::Result<()> {
        validate_path(&self.member)?;
        if !self.header_offset.is_multiple_of(BLOCK)
            || self
                .header_offset
                .checked_sub(start)
                .is_none_or(|n| n < 2 * BLOCK)
            || self.header_offset.checked_add(BLOCK) != Some(self.data_offset)
            || (!keyed && self.id != self.b3)
            || [&self.b3, &self.id].iter().any(|digest| {
                digest.len() != 64
                    || !digest
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(invalid("invalid v1 member offsets or digest"));
        }
        if self.member.starts_with(".xxb")
            && !self.member.starts_with(".xxb/u/.xxb")
            && self.member != Path::new(".xxb/c").join(&self.id)
        {
            return Err(invalid("reserved path or wrong chunk id"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: u8,
    members: Vec<Record>,
}

mod path_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Name {
        Text(String),
        Binary { b64: String },
    }

    pub fn serialize<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> {
        match path.to_str() {
            Some(name) => s.serialize_str(name),
            None => Name::Binary {
                b64: STANDARD.encode(path.as_os_str().as_bytes()),
            }
            .serialize(s),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        match Name::deserialize(d)? {
            Name::Text(s) => Ok(s.into()),
            Name::Binary { b64 } => {
                let bytes = STANDARD.decode(b64).map_err(D::Error::custom)?;
                if str::from_utf8(&bytes).is_ok() {
                    return Err(D::Error::custom("UTF-8 paths must use the string form"));
                }
                Ok(OsString::from_vec(bytes).into())
            }
        }
    }
}

/// Hash what is left of `input` on several threads.
fn hash_all(input: &mut impl std::io::Read) -> std::io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; 4 << 20];
    loop {
        let mut len = 0;
        while len < buffer.len() {
            match input.read(&mut buffer[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        if len == 0 {
            return Ok(hasher.finalize());
        }
        hasher.update_rayon(&buffer[..len]);
    }
}
