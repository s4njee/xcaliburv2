use super::manifest::{self, Header};
use super::{
    Config, Entry, FORMAT, Hashes, IndexedPart, Location, PartRef, Snapshot, SnapshotId,
    SnapshotInfo, VerificationAlias,
};
use crate::{END, Index, IndexSource, MAX_INDEX, PartReader, Record, SealedPart, invalid, padded};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use tempfile::{SpooledTempFile, spooled_tempfile};

const SPEC: &str = include_str!("../../../../docs/format.md");
const RECOVERY: &str = include_str!("../../../../docs/RECOVERY.md");

pub trait Object: Read + Seek {}
impl<T: Read + Seek> Object for T {}

/// Minimal storage contract for format publication. Implementations must expose
/// each new object atomically, report existing keys as AlreadyExists and make a
/// successful put durable before returning.
pub trait Store {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>>;
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()>;
    fn snapshot_names(&self) -> io::Result<Vec<String>>;
}

pub struct Repository<S> {
    store: S,
    config: Config,
}

impl<S: Store> Repository<S> {
    pub fn init(store: S, config: Config) -> io::Result<Self> {
        config.validate()?;
        match store.open("config.json") {
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "repository already initialized",
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let recovery = RECOVERY
            .replace("{{repo_id}}", &config.repo_id)
            .replace("{{compression}}", "off")
            .replace("{{encryption}}", "off");
        put_reusable(
            &store,
            "XXBACKUP-FORMAT.md",
            &mut SPEC.as_bytes(),
            SPEC.len() as u64,
            &blake3::hash(SPEC.as_bytes()).to_string(),
        )?;
        put_reusable(
            &store,
            "RECOVERY.md",
            &mut recovery.as_bytes(),
            recovery.len() as u64,
            &blake3::hash(recovery.as_bytes()).to_string(),
        )?;
        store.put_once("config.json", &mut json(&config)?.as_slice())?;
        Ok(Self { store, config })
    }

    pub fn open(store: S) -> io::Result<Self> {
        let config: Config = read_json(store.open("config.json")?)?;
        config.validate()?;
        Ok(Self { store, config })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn begin(&self, info: SnapshotInfo) -> io::Result<SnapshotWriter<'_, S>> {
        info.validate()?;
        if self.snapshot(&info.snapshot_id)?.is_some() {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "snapshot already committed",
            ));
        }
        Ok(SnapshotWriter {
            repo: self,
            info,
            parts: vec![],
            ids: HashSet::new(),
        })
    }

    pub fn snapshot(&self, id: &SnapshotId) -> io::Result<Option<Snapshot>> {
        let object = match self.store.open(&key(id, "snapshot.json")) {
            Ok(object) => object,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let snapshot: Snapshot = read_json(object)?;
        snapshot.validate(&self.config, id)?;
        Ok(Some(snapshot))
    }

    /// Ignore incomplete directories. Surface corruption in visible commits.
    pub fn snapshots(&self) -> io::Result<Vec<Snapshot>> {
        let mut names = self.store.snapshot_names()?;
        names.sort_unstable();
        names.dedup();
        let mut list = Vec::new();
        for name in names {
            if let Ok(id) = name.parse()
                && let Some(snapshot) = self.snapshot(&id)?
            {
                list.push(snapshot);
            }
        }
        Ok(list)
    }

    /// Read the manifest and validate its identity, statistics and checksum lists.
    pub fn manifest(&self, snapshot: &Snapshot) -> io::Result<Vec<Entry>> {
        snapshot.validate(&self.config, &snapshot.snapshot_id)?;
        let id = &snapshot.snapshot_id;
        let compressed = verified(
            self.store.open(&key(id, "manifest.jsonl.zst"))?,
            None,
            &snapshot.hashes.manifest,
        )?;
        let mut input = BufReader::new(zstd::stream::read::Decoder::new(compressed)?);
        let mut line = Vec::new();
        if !read_line(&mut input, &mut line)? {
            return Err(invalid("empty manifest"));
        }
        let header: Header = read_json(line.as_slice())?;
        if header.format != FORMAT || header.snapshot_id != *id {
            return Err(invalid("manifest header mismatch"));
        }
        let mut entries = Vec::new();
        while read_line(&mut input, &mut line)? {
            entries.push(read_json(line.as_slice())?);
        }
        if manifest::validate(&entries)? != snapshot.stats {
            return Err(invalid("manifest statistics mismatch"));
        }
        let mut files = spooled_tempfile(1 << 20);
        manifest::file_checksums(&entries, &mut files)?;
        let mut parts = spooled_tempfile(1 << 20);
        parts_list(&snapshot.parts, &mut parts)?;
        for (name, stored, mut expected) in [
            ("files.b3", &snapshot.hashes.files, files),
            ("parts.b3", &snapshot.hashes.parts, parts),
        ] {
            expected.rewind()?;
            if blake3::Hasher::new()
                .update_reader(&mut expected)?
                .finalize()
                .to_hex()
                .as_str()
                != stored
            {
                return Err(invalid("checksum list does not match manifest or parts"));
            }
            let mut object = self.store.open(&key(id, name))?;
            verify(&mut object, None, stored)?;
        }
        Ok(entries)
    }

    pub fn restore_kit(&self, snapshot: &Snapshot) -> io::Result<Box<dyn Object>> {
        snapshot.validate(&self.config, &snapshot.snapshot_id)?;
        verified(
            self.store
                .open(&key(&snapshot.snapshot_id, "restore-kit.tar"))?,
            None,
            &snapshot.hashes.restore_kit,
        )
    }
}

fn key(id: &SnapshotId, object: &str) -> String {
    format!("snapshots/{}/{object}", id.as_str())
}

struct Part {
    info: PartRef,
    records: Vec<Record>,
    sidecar: Option<Vec<u8>>,
}

/// Publishes tar objects as they are added, then indexes and snapshot objects
/// at commit. Dropping the writer can leave unreachable objects for prune.
pub struct SnapshotWriter<'a, S> {
    repo: &'a Repository<S>,
    info: SnapshotInfo,
    parts: Vec<Part>,
    ids: HashSet<String>,
}

impl<S: Store> SnapshotWriter<'_, S> {
    pub fn commit_with_restore_kit(self, entries: Vec<Entry>) -> io::Result<Snapshot> {
        let id = self.info.snapshot_id.clone();
        self.commit(entries, |entries, indexes, aliases| {
            super::build_restore_kit(&id, entries, indexes, aliases)
        })
    }

    pub fn add_part(&mut self, mut part: SealedPart) -> io::Result<PartRef> {
        let info = PartRef {
            id: part.id.to_string(),
            size: part.size,
            idx_b3: blake3::hash(&part.sidecar).to_string(),
            idx_size: part.sidecar.len() as u64,
        };
        self.check_part(&info)?;
        part.tar.rewind()?;
        verify(&mut part.tar, Some(info.size), &info.id)?;
        let rows = check_index(&mut part.tar, info.size, &part.sidecar)?;
        part.tar.rewind()?;
        put_reusable(
            &self.repo.store,
            &info.tar_key()?,
            &mut part.tar,
            info.size,
            &info.id,
        )?;
        self.ids.insert(info.id.clone());
        self.parts.push(Part {
            info: info.clone(),
            records: rows,
            sidecar: Some(part.sidecar),
        });
        Ok(info)
    }

    /// Accept a referenced historical part only after checking both objects.
    pub fn reuse_part(&mut self, info: PartRef) -> io::Result<()> {
        if self.info.standalone {
            return Err(invalid(
                "standalone snapshot cannot reference historical parts",
            ));
        }
        self.check_part(&info)?;
        let mut tar = self.repo.store.open(&info.tar_key()?)?;
        verify(&mut tar, Some(info.size), &info.id)?;
        let mut idx = self.repo.store.open(&info.index_key()?)?;
        let bytes = read_bounded(&mut idx, info.idx_size)?;
        if bytes.len() as u64 != info.idx_size
            || blake3::hash(&bytes).to_hex().as_str() != info.idx_b3
        {
            return Err(invalid("historical sidecar digest or size mismatch"));
        }
        let records = check_index(&mut tar, info.size, &bytes)?;
        self.ids.insert(info.id.clone());
        self.parts.push(Part {
            info,
            records,
            sidecar: None,
        });
        Ok(())
    }

    fn check_part(&self, info: &PartRef) -> io::Result<()> {
        info.validate()?;
        if self.ids.contains(&info.id) || info.idx_size > MAX_INDEX {
            return Err(invalid("duplicate part or oversized sidecar"));
        }
        Ok(())
    }

    /// The kit builder receives sorted rows, checked indexes in extraction order,
    /// and the aliases used in files.b3. It returns the decoded kit tar to store.
    pub fn commit<R: Read>(
        self,
        mut entries: Vec<Entry>,
        kit: impl FnOnce(&[Entry], &[IndexedPart<'_>], &[VerificationAlias]) -> io::Result<R>,
    ) -> io::Result<Snapshot> {
        entries.sort_unstable_by(|a, b| {
            a.path
                .0
                .as_os_str()
                .as_encoded_bytes()
                .cmp(b.path.0.as_os_str().as_encoded_bytes())
        });
        let stats = manifest::validate(&entries)?;
        let indexes: Vec<_> = self
            .parts
            .iter()
            .map(|p| IndexedPart {
                part: &p.info,
                records: &p.records,
            })
            .collect();
        validate_references(&entries, &indexes, self.info.standalone)?;
        let mut files = spooled_tempfile(1 << 20);
        let aliases = manifest::file_checksums(&entries, &mut files)?;
        let mut restore_kit = spooled_tempfile(1 << 20);
        io::copy(&mut kit(&entries, &indexes, &aliases)?, &mut restore_kit)?;

        let mut encoder = zstd::stream::write::Encoder::new(spooled_tempfile(1 << 20), 3)?;
        json_line(
            &mut encoder,
            &Header {
                format: FORMAT,
                snapshot_id: self.info.snapshot_id.clone(),
            },
        )?;
        for entry in &entries {
            json_line(&mut encoder, entry)?;
        }
        let manifest = encoder.finish()?;
        for part in &self.parts {
            if let Some(bytes) = &part.sidecar {
                put_reusable(
                    &self.repo.store,
                    &part.info.index_key()?,
                    &mut bytes.as_slice(),
                    part.info.idx_size,
                    &part.info.idx_b3,
                )?;
            }
        }
        let parts: Vec<_> = self.parts.into_iter().map(|p| p.info).collect();
        let mut list = spooled_tempfile(1 << 20);
        parts_list(&parts, &mut list)?;

        let store = &self.repo.store;
        let SnapshotInfo {
            snapshot_id,
            time,
            host,
            user,
            paths,
            tags,
            description,
            parent,
            program,
            standalone,
        } = self.info;
        let hashes = Hashes {
            manifest: install(store, &key(&snapshot_id, "manifest.jsonl.zst"), manifest)?,
            files: install(store, &key(&snapshot_id, "files.b3"), files)?,
            parts: install(store, &key(&snapshot_id, "parts.b3"), list)?,
            restore_kit: install(store, &key(&snapshot_id, "restore-kit.tar"), restore_kit)?,
        };
        let snapshot = Snapshot {
            format: FORMAT,
            repo_id: self.repo.config.repo_id.clone(),
            snapshot_id,
            time,
            host,
            user,
            paths,
            tags,
            description,
            parent,
            program,
            standalone,
            stats,
            parts,
            hashes,
            signed: false,
        };
        store.put_once(
            &key(&snapshot.snapshot_id, "snapshot.json"),
            &mut json(&snapshot)?.as_slice(),
        )?;
        Ok(snapshot)
    }
}

fn validate_references(
    entries: &[Entry],
    indexes: &[IndexedPart<'_>],
    standalone: bool,
) -> io::Result<()> {
    let mut whole = HashMap::new();
    let mut chunks = HashMap::new();
    let mut used = HashSet::new();
    for index in indexes {
        let id = index.part.id.as_str();
        for row in index.records {
            if row.member.starts_with(".xxb/c") {
                chunks.entry(row.id.as_str()).or_insert((id, row));
            } else {
                whole.insert((id, row.member.as_path()), row);
            }
        }
    }
    for entry in entries {
        match &entry.loc {
            Location::Whole { part, member } => {
                let row = whole
                    .get(&(part.as_str(), member.0.as_path()))
                    .ok_or_else(|| invalid("missing whole member"))?;
                if row.b3 != entry.b3 || (standalone && member != &entry.path) {
                    return Err(invalid("whole member does not match entry"));
                }
                used.insert(part.as_str());
            }
            Location::Chunks { chunks: ids } => {
                if standalone {
                    return Err(invalid("standalone snapshot contains chunks"));
                }
                let mut size = 0u64;
                for cid in ids {
                    let (part, row) = chunks
                        .get(cid.as_str())
                        .ok_or_else(|| invalid("missing chunk"))?;
                    size = size
                        .checked_add(row.length)
                        .ok_or_else(|| invalid("chunk size overflow"))?;
                    used.insert(*part);
                }
                if size != entry.size {
                    return Err(invalid("chunk sizes disagree with manifest"));
                }
            }
        }
    }
    if used.len() != indexes.len() {
        return Err(invalid("snapshot lists an unused part"));
    }
    Ok(())
}

fn check_index(
    input: &mut (impl Read + Seek),
    size: u64,
    sidecar: &[u8],
) -> io::Result<Vec<Record>> {
    let reader = PartReader::open(&mut *input)?;
    let index: Index = read_json(sidecar)?;
    if reader.index_source() != IndexSource::Trailer
        || index.format != FORMAT
        || reader.records() != index.members
    {
        return Err(invalid("sidecar differs from the embedded index"));
    }
    let pos = size
        .checked_sub(END + padded(sidecar.len() as u64)?)
        .ok_or_else(|| invalid("index exceeds part size"))?;
    input.seek(SeekFrom::Start(pos))?;
    if read_bounded(&mut input.take(sidecar.len() as u64), sidecar.len() as u64)? != sidecar {
        return Err(invalid("sidecar bytes differ from the embedded index"));
    }
    Ok(index.members)
}

fn parts_list(parts: &[PartRef], mut out: impl Write) -> io::Result<()> {
    for part in parts {
        manifest::write_checksum(&mut out, &part.id, &part.tar_key()?)?;
    }
    Ok(())
}

fn json_line(mut out: impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")
}

fn json(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    json_line(&mut bytes, value)?;
    Ok(bytes)
}

fn read_json<T: DeserializeOwned>(input: impl Read) -> io::Result<T> {
    serde_json::from_reader(BufReader::new(input))
        .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
}

fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    if input.read_until(b'\n', line)? == 0 {
        return Ok(false);
    }
    if line.last() != Some(&b'\n') || line.contains(&b'\r') {
        return Err(invalid("invalid JSON Lines framing"));
    }
    Ok(true)
}

fn read_bounded(input: &mut dyn Read, expected: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    input.take(expected + 1).read_to_end(&mut data)?;
    Ok(data)
}

fn verify(input: &mut (impl Read + Seek), size: Option<u64>, hash: &str) -> io::Result<()> {
    if let Some(size) = size {
        if input.seek(SeekFrom::End(0))? != size {
            return Err(invalid("stored object length mismatch"));
        }
        input.rewind()?;
    }
    if blake3::Hasher::new()
        .update_reader(input)?
        .finalize()
        .to_hex()
        .as_str()
        != hash
    {
        return Err(invalid("stored object digest mismatch"));
    }
    Ok(())
}

fn verified(
    mut input: Box<dyn Object>,
    size: Option<u64>,
    hash: &str,
) -> io::Result<Box<dyn Object>> {
    verify(&mut input, size, hash)?;
    input.rewind()?;
    Ok(input)
}

fn put_reusable(
    store: &impl Store,
    key: &str,
    data: &mut dyn Read,
    size: u64,
    hash: &str,
) -> io::Result<()> {
    match store.put_once(key, data) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            verify(&mut store.open(key)?, Some(size), hash)
        }
        result => result,
    }
}

fn install(store: &impl Store, key: &str, mut bytes: SpooledTempFile) -> io::Result<String> {
    let size = bytes.stream_position()?;
    bytes.rewind()?;
    let digest = blake3::Hasher::new()
        .update_reader(&mut bytes)?
        .finalize()
        .to_string();
    bytes.rewind()?;
    put_reusable(store, key, &mut bytes, size, &digest)?;
    Ok(digest)
}
