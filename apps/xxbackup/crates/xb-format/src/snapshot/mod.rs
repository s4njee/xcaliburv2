//! Version 1 snapshot publication and reading for plain repositories.
//! The manifest is Zstandard-compressed independently of the part settings.

mod checkpoint;
mod cold;
mod manifest;
mod publication;
mod restore_kit;

pub use checkpoint::{Checkpoint, CheckpointId};
pub use cold::{Archive, Cold, Speed, Thaw};
pub use manifest::{
    Acl, ByteName, Device, Entries, Entry, EntryList, EntryType, Extent, Location, Stats,
    VerificationAlias, Xattr,
};
pub use publication::{
    NewPart, Object, RecordStore, References, Repository, SPECIFICATION, SPECIFICATION_KEY,
    SnapshotWriter, Store,
};

use crate::invalid;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashSet;
use std::io;
use std::str::FromStr;

pub const FORMAT: u8 = 1;

/// A fresh 128-bit identifier for a key, lease or prune record.
pub fn random_id() -> io::Result<String> {
    random_hex::<16>()
}

pub(crate) fn random_hex<const N: usize>() -> io::Result<String> {
    let mut data = [0u8; N];
    getrandom::fill(&mut data).map_err(|err| io::Error::other(err.to_string()))?;
    let mut hex = String::with_capacity(N * 2);
    for byte in data {
        use std::fmt::Write as _;
        write!(hex, "{byte:02x}").unwrap();
    }
    Ok(hex)
}

fn check_hex(text: &str, width: usize) -> io::Result<()> {
    if text.len() == width
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(invalid("invalid lowercase hex identifier"))
    }
}

fn timestamp(text: &str) -> io::Result<jiff::Timestamp> {
    let time = text
        .parse::<jiff::Timestamp>()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string() != text {
        return Err(invalid("expected an exact UTC timestamp in whole seconds"));
    }
    Ok(time)
}

fn required_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SnapshotId(String);

impl SnapshotId {
    pub fn new(time: &str) -> io::Result<Self> {
        Ok(Self(format!(
            "{}-{}",
            timestamp(time)?.strftime("%Y%m%dT%H%M%SZ"),
            random_hex::<8>()?
        )))
    }

    /// An ID for a snapshot that takes the place of this one: with the same
    /// content and time, but other parts.
    pub fn successor(&self) -> io::Result<Self> {
        Ok(Self(format!(
            "{}{}",
            self.successor_prefix(),
            random_hex::<4>()?
        )))
    }

    /// What the IDs of all successors start with.
    pub fn successor_prefix(&self) -> String {
        let time = self.0.split_once('-').map_or("", |(time, _)| time);
        let mark = blake3::derive_key("xxbackup v1 successor", self.0.as_bytes());
        format!("{time}-{}", hex::encode(&mark[..4]))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for SnapshotId {
    type Err = io::Error;
    fn from_str(text: &str) -> io::Result<Self> {
        let (time, suffix) = text
            .split_once('-')
            .ok_or_else(|| invalid("invalid snapshot ID"))?;
        check_hex(suffix, 16)?;
        if time.len() != 16 || !time.is_ascii() {
            return Err(invalid("invalid snapshot ID timestamp"));
        }
        let expanded = format!(
            "{}-{}-{}T{}:{}:{}Z",
            &time[..4],
            &time[4..6],
            &time[6..8],
            &time[9..11],
            &time[11..13],
            &time[13..15]
        );
        if timestamp(&expanded)?.strftime("%Y%m%dT%H%M%SZ").to_string() != time {
            return Err(invalid("invalid snapshot ID timestamp"));
        }
        Ok(Self(text.into()))
    }
}

impl TryFrom<String> for SnapshotId {
    type Error = io::Error;
    fn try_from(text: String) -> io::Result<Self> {
        text.parse()
    }
}

impl From<SnapshotId> for String {
    fn from(id: SnapshotId) -> Self {
        id.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Compression {
    Off,
    Zstd,
    Auto,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Encryption {
    Off,
    Age,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum IdHash {
    Blake3,
    Blake3Keyed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ChunkAlgorithm {
    #[serde(rename = "fastcdc-2020")]
    Fastcdc2020,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chunking {
    #[serde(rename = "algo")]
    algorithm: ChunkAlgorithm,
    pub min: u64,
    pub avg: u64,
    pub max: u64,
    pub threshold: u64,
}

impl Default for Chunking {
    fn default() -> Self {
        Self {
            algorithm: ChunkAlgorithm::Fastcdc2020,
            min: 512 << 10,
            avg: 2 << 20,
            max: 8 << 20,
            threshold: 8 << 20,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LockMode {
    /// Someone with a special permission can end it.
    Governance,
    /// Nobody can end it.
    Compliance,
}

/// How long storage has to refuse the deletion of an object.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectLock {
    pub mode: LockMode,
    pub days: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    format: u8,
    pub repo_id: String,
    pub created: String,
    pub compression: Compression,
    pub encryption: Encryption,
    pub chunking: Chunking,
    pub part_target_size: u64,
    id_hash: IdHash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_lock: Option<ObjectLock>,
}

impl Config {
    pub fn plain(created: &str) -> io::Result<Self> {
        timestamp(created)?;
        Ok(Self {
            format: FORMAT,
            repo_id: random_hex::<16>()?,
            created: created.into(),
            compression: Compression::Off,
            encryption: Encryption::Off,
            chunking: Chunking::default(),
            part_target_size: 128 << 20,
            id_hash: IdHash::Blake3,
            object_lock: None,
        })
    }

    pub fn encrypted(created: &str, compression: Compression) -> io::Result<Self> {
        let mut config = Self::plain(created)?;
        config.compression = compression;
        config.encryption = Encryption::Age;
        config.id_hash = IdHash::Blake3Keyed;
        Ok(config)
    }

    /// Read the config of a repository, which says how to open the rest.
    pub fn read(store: &(impl Store + ?Sized)) -> io::Result<Self> {
        let config: Self = publication::read_json(store.open("config.json")?)?;
        config.validate()?;
        Ok(config)
    }

    fn part_extension(&self, extension: &str) -> String {
        let compression = if self.compression == Compression::Off {
            ""
        } else {
            ".zst"
        };
        format!("{extension}{compression}{}", self.age_suffix())
    }

    /// What the names of encrypted objects end with.
    pub fn age_suffix(&self) -> &'static str {
        if self.encryption == Encryption::Age {
            ".age"
        } else {
            ""
        }
    }

    fn validate(&self) -> io::Result<()> {
        let c = &self.chunking;
        if self.format != FORMAT
            || !(16 << 20..=4 << 30).contains(&self.part_target_size)
            || c.min == 0
            || c.min > c.avg
            || c.avg > c.max
            || c.max > c.threshold
            || self.object_lock.is_some_and(|lock| lock.days == 0)
            || (self.encryption == Encryption::Age) != (self.id_hash == IdHash::Blake3Keyed)
        {
            return Err(invalid("invalid or unsupported repository config"));
        }
        check_hex(&self.repo_id, 32)?;
        timestamp(&self.created)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartRef {
    pub id: String,
    pub size: u64,
    pub idx_b3: String,
    pub idx_size: u64,
}

impl PartRef {
    fn validate(&self) -> io::Result<()> {
        check_hex(&self.id, 64)?;
        check_hex(&self.idx_b3, 64)?;
        if self.size == 0 || self.idx_size == 0 {
            return Err(invalid("empty part or index"));
        }
        Ok(())
    }

    pub fn tar_key(&self) -> io::Result<String> {
        self.key("tar")
    }

    pub fn index_key(&self) -> io::Result<String> {
        self.key("idx")
    }

    pub fn tar_key_for(&self, config: &Config) -> io::Result<String> {
        self.key(&config.part_extension("tar"))
    }

    pub fn index_key_for(&self, config: &Config) -> io::Result<String> {
        self.key(&config.part_extension("idx"))
    }

    fn key(&self, extension: &str) -> io::Result<String> {
        check_hex(&self.id, 64)?;
        Ok(format!("parts/{}/{}.{extension}", &self.id[..2], self.id))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hashes {
    pub manifest: String,
    pub files: String,
    pub parts: String,
    pub restore_kit: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotInfo {
    pub snapshot_id: SnapshotId,
    pub time: String,
    pub host: String,
    pub user: String,
    pub paths: Vec<ByteName>,
    pub tags: Vec<String>,
    pub description: String,
    pub parent: Option<SnapshotId>,
    pub program: String,
    pub standalone: bool,
}

impl SnapshotInfo {
    fn validate(&self) -> io::Result<()> {
        let instant = timestamp(&self.time)?
            .strftime("%Y%m%dT%H%M%SZ")
            .to_string();
        if !self.snapshot_id.as_str().starts_with(&instant)
            || self.host.is_empty()
            || self.user.is_empty()
            || self.program.is_empty()
            || self.paths.is_empty()
            || self.parent.as_ref() == Some(&self.snapshot_id)
        {
            return Err(invalid("invalid snapshot metadata"));
        }
        let mut seen = HashSet::new();
        for path in &self.paths {
            path.validate()?;
            if !seen.insert(path) {
                return Err(invalid("duplicate source name"));
            }
        }
        let mut tags = HashSet::new();
        if self
            .tags
            .iter()
            .any(|tag| tag.is_empty() || !tags.insert(tag))
        {
            return Err(invalid("empty or duplicate tag"));
        }
        Ok(())
    }
}

// Keep a flat wire type to reject unknown fields and require nullable keys.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    format: u8,
    pub repo_id: String,
    pub snapshot_id: SnapshotId,
    pub time: String,
    pub host: String,
    pub user: String,
    pub paths: Vec<ByteName>,
    pub tags: Vec<String>,
    pub description: String,
    #[serde(deserialize_with = "required_option")]
    pub parent: Option<SnapshotId>,
    pub program: String,
    pub standalone: bool,
    pub stats: Stats,
    pub parts: Vec<PartRef>,
    pub hashes: Hashes,
    pub signed: bool,
}

impl Snapshot {
    pub fn info(&self) -> SnapshotInfo {
        SnapshotInfo {
            snapshot_id: self.snapshot_id.clone(),
            time: self.time.clone(),
            host: self.host.clone(),
            user: self.user.clone(),
            paths: self.paths.clone(),
            tags: self.tags.clone(),
            description: self.description.clone(),
            parent: self.parent.clone(),
            program: self.program.clone(),
            standalone: self.standalone,
        }
    }

    fn validate(&self, config: &Config, id: &SnapshotId) -> io::Result<()> {
        if self.format != FORMAT || self.repo_id != config.repo_id || &self.snapshot_id != id {
            return Err(invalid("snapshot repository, version or ID mismatch"));
        }
        self.info().validate()?;
        let mut seen = HashSet::new();
        for part in &self.parts {
            part.validate()?;
            if !seen.insert(&part.id) {
                return Err(invalid("duplicate snapshot part"));
            }
        }
        let h = &self.hashes;
        for hash in [&h.manifest, &h.parts, &h.files, &h.restore_kit] {
            check_hex(hash, 64)?;
        }
        Ok(())
    }
}
