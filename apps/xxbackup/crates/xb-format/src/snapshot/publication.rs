use super::manifest::{self, AliasRoot, Checker, Checksums, Header};
use super::restore_kit::{self, Kit, Lists};
use super::{
    Compression, Config, Encryption, Entry, EntryList, EntryType, FORMAT, Hashes, IndexedPart,
    Location, PartRef, Snapshot, SnapshotId, SnapshotInfo,
};
use crate::hash_all;
use crate::layers::{self, ContentKey};
use crate::sort::{Sorted, Sorter};
use crate::{
    END, Index, IndexSource, MAX_INDEX, PartReader, PartWriter, Record, RepositoryIdentity,
    SealedPart, invalid, padded,
};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::hash_map::Entry::{Occupied, Vacant};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::sync::Arc;
use tempfile::{SpooledTempFile, spooled_tempfile};

const SPEC: &str = include_str!("../../../../docs/format.md");
const RECOVERY: &str = include_str!("../../../../docs/RECOVERY.md");
const MAX_STORED_INDEX: u64 = MAX_INDEX + (MAX_INDEX >> 4);

pub trait Object: Read + Seek + Send {}
impl<T: Read + Seek + Send> Object for T {}

/// Minimal storage contract for format publication. Implementations must expose
/// each new object atomically, report existing keys as AlreadyExists and make a
/// successful put durable before returning.
pub trait Store {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>>;
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()>;
    fn snapshot_names(&self) -> io::Result<Vec<String>>;
}

impl<T: Store + ?Sized> Store for Arc<T> {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        (**self).open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        (**self).put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        (**self).snapshot_names()
    }
}

pub struct Repository<S> {
    store: S,
    config: Config,
    identity: Option<RepositoryIdentity>,
    content_key: Option<ContentKey>,
}

type StoredPart = PartReader<Box<dyn Object>>;

impl<S: Store> Repository<S> {
    pub fn init(store: S, config: Config) -> io::Result<Self> {
        Self::init_inner(store, config, None)
    }

    pub fn init_with_identity(
        store: S,
        config: Config,
        identity: RepositoryIdentity,
    ) -> io::Result<Self> {
        Self::init_inner(store, config, Some(identity))
    }

    fn init_inner(
        store: S,
        config: Config,
        identity: Option<RepositoryIdentity>,
    ) -> io::Result<Self> {
        let repo = Self::new(store, config, identity)?;
        let store = &repo.store;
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
            .replace("{{repo_id}}", &repo.config.repo_id)
            .replace(
                "{{compression}}",
                match repo.config.compression {
                    Compression::Off => "off",
                    Compression::Zstd => "zstd",
                    Compression::Auto => "auto",
                },
            )
            .replace(
                "{{encryption}}",
                if repo.identity.is_some() {
                    "age"
                } else {
                    "off"
                },
            );
        put_reusable(
            store,
            "XXBACKUP-FORMAT.md",
            &mut SPEC.as_bytes(),
            SPEC.len() as u64,
            &blake3::hash(SPEC.as_bytes()).to_string(),
        )?;
        put_reusable(
            store,
            "RECOVERY.md",
            &mut recovery.as_bytes(),
            recovery.len() as u64,
            &blake3::hash(recovery.as_bytes()).to_string(),
        )?;
        store.put_once("config.json", &mut json(&repo.config)?.as_slice())?;
        Ok(repo)
    }

    pub fn open(store: S) -> io::Result<Self> {
        let config: Config = read_json(store.open("config.json")?)?;
        Self::new(store, config, None)
    }

    pub fn open_with_identity(store: S, identity: RepositoryIdentity) -> io::Result<Self> {
        let config: Config = read_json(store.open("config.json")?)?;
        Self::new(store, config, Some(identity))
    }

    fn new(store: S, config: Config, identity: Option<RepositoryIdentity>) -> io::Result<Self> {
        config.validate()?;
        if (config.encryption == Encryption::Age) != identity.is_some() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "repository encryption and supplied identity disagree",
            ));
        }
        let content_key = identity
            .as_ref()
            .map(|identity| identity.content_key(&config.repo_id))
            .transpose()?;
        Ok(Self {
            store,
            config,
            identity,
            content_key,
        })
    }

    pub fn part_writer<F: FnMut(SealedPart) -> io::Result<()>>(
        &self,
        publish: F,
    ) -> io::Result<PartWriter<F>> {
        PartWriter::with_key(
            self.config.part_target_size,
            publish,
            self.content_key.clone(),
        )
    }

    /// A fresh hasher for content IDs: keyed in encrypted repositories, plain
    /// BLAKE3 otherwise. It matches the IDs the part writer records.
    pub fn id_hasher(&self) -> blake3::Hasher {
        match &self.content_key {
            Some(key) => blake3::Hasher::new_keyed(key),
            None => blake3::Hasher::new(),
        }
    }

    fn snapshot_key(&self, id: &SnapshotId, name: &str) -> String {
        format!("{}{}", key(id, name), self.config.age_suffix())
    }

    fn decrypt(&self, object: Box<dyn Object>) -> io::Result<Box<dyn Object>> {
        match &self.identity {
            Some(identity) => identity.decrypt(object),
            None => Ok(object),
        }
    }

    /// Encode a part and publish it. Several threads can do this at once.
    /// The part belongs to a snapshot once its writer lists it.
    pub fn store_part(&self, mut part: SealedPart) -> io::Result<NewPart> {
        if part.content_key != self.content_key {
            return Err(invalid(
                "part writer must use the repository content ID policy",
            ));
        }
        if part.tar.seek(SeekFrom::End(0))? != part.size {
            return Err(invalid("stored object length mismatch"));
        }
        let rows = check_index(
            &mut part.tar,
            part.size,
            &part.sidecar,
            self.content_key.as_deref(),
        )?;
        let compression = self.config.compression;
        let mut sidecar = spooled_tempfile(1 << 20);
        if compression == Compression::Off {
            sidecar.write_all(&part.sidecar)?;
        } else {
            zstd::stream::copy_encode(part.sidecar.as_slice(), &mut sidecar, 3)?;
        }
        let sidecar = Stored::new(self.encrypt(sidecar)?)?;
        let tar = if compression == Compression::Off {
            part.tar
        } else {
            let mut stored = spooled_tempfile(1 << 20);
            part.tar.rewind()?;
            layers::encode_part(compression, &mut part.tar, &mut stored)?;
            stored
        };
        let mut stored = Stored::new(self.encrypt(tar)?)?;
        let info = PartRef {
            id: stored.hash.clone(),
            size: stored.size,
            idx_b3: sidecar.hash.clone(),
            idx_size: sidecar.size,
        };
        check_part(&info)?;
        stored.put(&self.store, &info.tar_key_for(&self.config)?)?;
        Ok(NewPart(Part {
            info,
            records: rows,
            sidecar: Some(sidecar),
        }))
    }

    fn encrypt(&self, mut input: SpooledTempFile) -> io::Result<SpooledTempFile> {
        let Some(identity) = &self.identity else {
            return Ok(input);
        };
        input.rewind()?;
        let mut stored = spooled_tempfile(1 << 20);
        identity.encrypt(input, &mut stored)?;
        Ok(stored)
    }

    fn decode_part(&self, input: Box<dyn Object>) -> io::Result<Box<dyn Object>> {
        layers::open_part(self.config.compression, self.decrypt(input)?)
    }

    /// Open the decoded tar for range access. Member reads verify their
    /// logical digest. Whole-object verification is separate.
    pub fn part_reader(&self, part: &PartRef) -> io::Result<PartReader<Box<dyn Object>>> {
        part.validate()?;
        let mut stored = self.store.open(&part.tar_key_for(&self.config)?)?;
        if stored.seek(SeekFrom::End(0))? != part.size {
            return Err(invalid("stored part length mismatch"));
        }
        stored.rewind()?;
        let decoded = self.decode_part(stored)?;
        let key = part.index_key_for(&self.config)?;
        match self.store.open(&key) {
            Ok(index) => PartReader::from_index(
                decoded,
                &self.read_sidecar(part, index)?,
                self.content_key.is_some(),
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                PartReader::open_with_key(decoded, self.content_key.as_deref())
            }
            Err(error) => Err(error),
        }
    }

    /// The part's index, from its verified sidecar without reading the tar.
    /// A lost sidecar falls back to the index embedded in the part.
    pub fn part_records(&self, part: &PartRef) -> io::Result<Vec<Record>> {
        Ok(self.part_reader(part)?.records().to_vec())
    }

    /// Read the whole stored part and compare it with its name, its sidecar
    /// and the digest of each member. `check --read-data` does this.
    pub fn verify_part(&self, part: &PartRef) -> io::Result<()> {
        let (mut reader, records) = self.verified_part(part)?;
        for record in &records {
            reader.read_at(record.header_offset, u64::MAX, io::sink())?;
        }
        Ok(())
    }

    fn verified_part(&self, part: &PartRef) -> io::Result<(StoredPart, Vec<Record>)> {
        part.validate()?;
        let stored = verified(
            self.store.open(&part.tar_key_for(&self.config)?)?,
            Some(part.size),
            &part.id,
        )?;
        let mut tar = self.decode_part(stored)?;
        let index = self.store.open(&part.index_key_for(&self.config)?)?;
        let bytes = self.read_sidecar(part, index)?;
        let size = tar.seek(SeekFrom::End(0))?;
        let records = check_index(&mut tar, size, &bytes, self.content_key.as_deref())?;
        let reader = PartReader::from_index(tar, &bytes, self.content_key.is_some())?;
        Ok((reader, records))
    }

    fn read_sidecar(&self, part: &PartRef, index: Box<dyn Object>) -> io::Result<Vec<u8>> {
        if part.idx_size > MAX_STORED_INDEX {
            return Err(invalid("oversized stored sidecar"));
        }
        let index = verified(index, Some(part.idx_size), &part.idx_b3)?;
        let mut input: Box<dyn Read> = self.decrypt(index)?;
        if self.config.compression != Compression::Off {
            let mut decoder = zstd::stream::read::Decoder::new(input)?;
            decoder.window_log_max(28)?;
            input = Box::new(decoder);
        }
        let decoded = read_bounded(&mut input, MAX_INDEX)?;
        if decoded.len() as u64 > MAX_INDEX {
            return Err(invalid("oversized decoded sidecar"));
        }
        Ok(decoded)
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
            records: None,
            records_len: 0,
            chunks: 0,
        })
    }

    pub fn snapshot(&self, id: &SnapshotId) -> io::Result<Option<Snapshot>> {
        let object = match self.store.open(&self.snapshot_key(id, "snapshot.json")) {
            Ok(object) => object,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let snapshot: Snapshot = read_json(self.decrypt(object)?)?;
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
        let mut entries = Vec::new();
        self.read_manifest(snapshot, |entry| {
            entries.push(entry);
            Ok(())
        })?;
        Ok(entries)
    }

    /// The same without all entries in memory. What `each` got is only known to
    /// be right as a whole when this returns `Ok`.
    pub fn read_manifest(
        &self,
        snapshot: &Snapshot,
        mut each: impl FnMut(Entry) -> io::Result<()>,
    ) -> io::Result<()> {
        snapshot.validate(&self.config, &snapshot.snapshot_id)?;
        let id = &snapshot.snapshot_id;
        let stored = verified(
            self.store
                .open(&self.snapshot_key(id, "manifest.jsonl.zst"))?,
            None,
            &snapshot.hashes.manifest,
        )?;
        let mut compressed = self.decrypt(stored)?;

        // files.b3 needs a name that no entry has before its first row.
        let mut root = AliasRoot::default();
        let mut line = Vec::new();
        let mut input = BufReader::new(zstd::stream::read::Decoder::new(&mut compressed)?);
        while read_line(&mut input, &mut line)? {
            root.add_line(&line)?;
        }
        drop(input);
        compressed.rewind()?;

        let mut input = BufReader::new(zstd::stream::read::Decoder::new(compressed)?);
        if !read_line(&mut input, &mut line)? {
            return Err(invalid("empty manifest"));
        }
        let header: Header = read_json(line.as_slice())?;
        if header.format != FORMAT || header.snapshot_id != *id {
            return Err(invalid("manifest header mismatch"));
        }
        let mut checker = Checker::default();
        let mut sums = Checksums::new(root.finish());
        let mut files = BufWriter::with_capacity(64 << 10, blake3::Hasher::new());
        while read_line(&mut input, &mut line)? {
            let entry: Entry = read_json(line.as_slice())?;
            checker.add(&entry)?;
            sums.add(&mut files, &entry)?;
            each(entry)?;
        }
        if checker.finish()? != snapshot.stats {
            return Err(invalid("manifest statistics mismatch"));
        }
        files.flush()?;
        let mut parts = blake3::Hasher::new();
        parts_list(&self.config, &snapshot.parts, &mut parts)?;
        for (name, stored, expected, encrypted) in [
            (
                self.snapshot_key(id, "files.b3"),
                &snapshot.hashes.files,
                files.get_ref().finalize(),
                true,
            ),
            (
                key(id, "parts.b3"),
                &snapshot.hashes.parts,
                parts.finalize(),
                false,
            ),
        ] {
            let mut object = verified(self.store.open(&name)?, None, stored)?;
            if encrypted {
                object = self.decrypt(object)?;
            }
            verify(&mut object, None, expected.to_hex().as_str())?;
        }
        Ok(())
    }

    pub fn restore_kit(&self, snapshot: &Snapshot) -> io::Result<Box<dyn Object>> {
        snapshot.validate(&self.config, &snapshot.snapshot_id)?;
        let stored = verified(
            self.store
                .open(&self.snapshot_key(&snapshot.snapshot_id, "restore-kit.tar"))?,
            None,
            &snapshot.hashes.restore_kit,
        )?;
        if self.identity.is_none() {
            return Ok(stored);
        }
        let mut kit = spooled_tempfile(1 << 20);
        io::copy(&mut self.decrypt(stored)?, &mut kit)?;
        kit.rewind()?;
        Ok(Box::new(kit))
    }

    fn install(&self, id: &SnapshotId, name: &str, bytes: SpooledTempFile) -> io::Result<String> {
        let key = self.snapshot_key(id, name);
        if self.identity.is_none() {
            return install(&self.store, &key, bytes);
        }
        let plain = Stored::new(bytes)?;
        let mut stored = Stored::new(self.encrypt(plain.bytes)?)?;
        match self.store.put_once(&key, &mut stored.bytes) {
            Ok(()) => Ok(stored.hash),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                // The existing object has its own age envelope. A retry can
                // reuse it only when the authenticated plaintext is identical.
                let mut existing = self.store.open(&key)?;
                let hash = blake3::Hasher::new()
                    .update_reader(&mut existing)?
                    .finalize();
                existing.rewind()?;
                let mut decoded = self.decrypt(existing)?;
                verify(&mut decoded, Some(plain.size), &plain.hash)?;
                Ok(hash.to_string())
            }
            Err(error) => Err(error),
        }
    }
}

fn key(id: &SnapshotId, object: &str) -> String {
    format!("snapshots/{}/{object}", id.as_str())
}

/// A published part that no snapshot lists yet.
pub struct NewPart(Part);

struct Part {
    info: PartRef,
    records: Vec<Record>,
    sidecar: Option<Stored>,
}

/// Publishes tar objects as they are added, then indexes and snapshot objects
/// at commit. Dropping the writer can leave unreachable objects for prune.
pub struct SnapshotWriter<'a, S> {
    repo: &'a Repository<S>,
    info: SnapshotInfo,
    parts: Vec<Listed>,
    ids: HashSet<String>,
    /// The indexes of the parts. They are too much for memory together.
    records: Option<BufWriter<File>>,
    records_len: u64,
    chunks: usize,
}

struct Listed {
    info: PartRef,
    /// Where the records are in the file.
    records: Range<u64>,
    sidecar: Option<Stored>,
}

/// Where a chunk is, for all snapshots that need it.
struct ChunkAt {
    id: [u8; 32],
    part: u32,
    used: bool,
    length: u64,
}

/// What an entry needs of a part, in a sorted row.
const SELECTED: u8 = 1;

impl<S: Store> SnapshotWriter<'_, S> {
    pub fn commit_with_restore_kit(self, entries: Vec<Entry>) -> io::Result<Snapshot> {
        let mut list = EntryList::new();
        for entry in &entries {
            list.push(entry)?;
        }
        self.commit(list)
    }

    pub fn add_part(&mut self, part: SealedPart) -> io::Result<PartRef> {
        let stored = self.repo.store_part(part)?;
        self.list_part(stored)
    }

    /// List a part that [`Repository::store_part`] has published.
    pub fn list_part(&mut self, part: NewPart) -> io::Result<PartRef> {
        let info = part.0.info.clone();
        self.check_part(&info)?;
        self.add(part.0)?;
        Ok(info)
    }

    /// List a historical part that a committed snapshot already lists. This
    /// checks that the object has its recorded size and that its index is
    /// intact. Reading every byte again would make each backup cost as much
    /// as the repository is large; `check --read-data` does that.
    pub fn reference_part(&mut self, info: PartRef) -> io::Result<()> {
        if self.info.standalone {
            return Err(invalid(
                "standalone snapshot cannot reference historical parts",
            ));
        }
        self.check_part(&info)?;
        let records = self.repo.part_records(&info)?;
        self.add(Part {
            info,
            records,
            sidecar: None,
        })
    }

    fn add(&mut self, part: Part) -> io::Result<()> {
        let out = match &mut self.records {
            Some(out) => out,
            none => none.insert(BufWriter::with_capacity(256 << 10, tempfile::tempfile()?)),
        };
        let start = self.records_len;
        let bytes = serde_json::to_vec(&part.records)?;
        out.write_all(&bytes)?;
        self.records_len += bytes.len() as u64;
        self.chunks += part.records.iter().filter(|row| is_chunk(row)).count();
        self.ids.insert(part.info.id.clone());
        self.parts.push(Listed {
            info: part.info,
            records: start..self.records_len,
            sidecar: part.sidecar,
        });
        Ok(())
    }

    /// Accept a referenced historical part only after reading both objects.
    pub fn reuse_part(&mut self, info: PartRef) -> io::Result<()> {
        self.repo.verified_part(&info)?;
        self.reference_part(info)
    }

    fn check_part(&self, info: &PartRef) -> io::Result<()> {
        check_part(info)?;
        if self.ids.contains(&info.id) {
            return Err(invalid("duplicate part"));
        }
        Ok(())
    }

    /// Check the entries against the parts, write the lists for stock tools and
    /// publish the snapshot. Parts that no entry needs are left out: a file
    /// that changed while it was read can leave chunks behind.
    pub fn commit(mut self, entries: EntryList) -> io::Result<Snapshot> {
        let records = match self.records.take() {
            Some(out) => out.into_inner().map_err(|error| error.into_error())?,
            None => tempfile::tempfile()?,
        };
        let records = |part: &Listed| -> io::Result<Vec<Record>> {
            let len = part.records.end - part.records.start;
            let mut bytes = vec![0; usize::try_from(len).map_err(io::Error::other)?];
            records.read_exact_at(&mut bytes, part.records.start)?;
            Ok(serde_json::from_slice(&bytes)?)
        };
        let mut chunks = self.chunks(&records)?;

        let rows = entries.rows.finish()?;
        let mut sums = Checksums::new(entries.alias_root.finish());
        let mut checker = Checker::default();
        let mut lists = Lists::new();
        // Part, member and content of each entry, to compare part by part.
        let mut wanted = Sorter::new();
        let mut files = BufWriter::with_capacity(64 << 10, spooled_tempfile(1 << 20));
        let encoder = zstd::stream::write::Encoder::new(spooled_tempfile(1 << 20), 3)?;
        let mut manifest = BufWriter::with_capacity(64 << 10, encoder);
        json_line(
            &mut manifest,
            &Header {
                format: FORMAT,
                snapshot_id: self.info.snapshot_id.clone(),
            },
        )?;
        for row in rows.iter()? {
            let (_, line) = row?;
            let entry: Entry = serde_json::from_slice(&line)?;
            checker.add(&entry)?;
            sums.add(&mut files, &entry)?;
            manifest.write_all(&line)?;
            manifest.write_all(b"\n")?;
            lists.add(&entry)?;
            self.want(&entry, &mut wanted, &mut chunks)?;
        }
        let stats = checker.finish()?;
        let files = files.into_inner().map_err(|error| error.into_error())?;
        let manifest = manifest
            .into_inner()
            .map_err(|error| error.into_error())?
            .finish()?;

        let mut kit = Kit::new(lists)?;
        let used = self.members(&wanted.finish()?, &chunks, &records, &mut kit)?;
        drop(chunks);
        let mut used = used.into_iter();
        self.parts
            .retain(|_| used.next().expect("there is one for each part"));
        let suffix = self.repo.config.part_extension("");
        let extension = format!("tar{suffix}");
        let mut names = Vec::new();
        for part in &self.parts {
            writeln!(names, "{}", part.info.key(&extension)?)?;
        }
        let restore_kit = kit.finish(&self.info.snapshot_id, &names, &sums.aliases, &suffix)?;

        for part in &mut self.parts {
            if let Some(bytes) = &mut part.sidecar {
                bytes.put(
                    &self.repo.store,
                    &part.info.index_key_for(&self.repo.config)?,
                )?;
            }
        }
        let parts: Vec<_> = self.parts.into_iter().map(|p| p.info).collect();
        let mut list = spooled_tempfile(1 << 20);
        parts_list(&self.repo.config, &parts, &mut list)?;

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
            manifest: self
                .repo
                .install(&snapshot_id, "manifest.jsonl.zst", manifest)?,
            files: self.repo.install(&snapshot_id, "files.b3", files)?,
            parts: install(store, &key(&snapshot_id, "parts.b3"), list)?,
            restore_kit: self
                .repo
                .install(&snapshot_id, "restore-kit.tar", restore_kit)?,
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
        let mut commit = spooled_tempfile(1 << 20);
        json_line(&mut commit, &snapshot)?;
        let mut commit = self.repo.encrypt(commit)?;
        commit.rewind()?;
        store.put_once(
            &self
                .repo
                .snapshot_key(&snapshot.snapshot_id, "snapshot.json"),
            &mut commit,
        )?;
        Ok(snapshot)
    }

    /// All chunks by ID. Two hosts can store the same chunk at the same time,
    /// so there can be several of one ID, in the order of the parts.
    fn chunks(
        &self,
        records: &impl Fn(&Listed) -> io::Result<Vec<Record>>,
    ) -> io::Result<Vec<ChunkAt>> {
        let mut chunks = Vec::with_capacity(self.chunks);
        if self.chunks == 0 {
            return Ok(chunks);
        }
        for (i, part) in self.parts.iter().enumerate() {
            let number = u32::try_from(i).map_err(io::Error::other)?;
            for row in records(part)?.iter().filter(|row| is_chunk(row)) {
                chunks.push(ChunkAt {
                    id: id_bytes(&row.id)?,
                    part: number,
                    used: false,
                    length: row.length,
                });
            }
        }
        chunks.sort_unstable_by_key(|at| (at.id, at.part));
        Ok(chunks)
    }

    /// Note what one entry needs.
    fn want(&self, entry: &Entry, wanted: &mut Sorter, chunks: &mut [ChunkAt]) -> io::Result<()> {
        let standalone = self.info.standalone;
        match &entry.loc {
            Location::Whole { part, member } => {
                if standalone && member != &entry.path {
                    return Err(invalid("whole member does not match entry"));
                }
                // The kit makes hard links from their primary.
                let selected = if entry.kind == EntryType::Hardlink {
                    0
                } else {
                    SELECTED
                };
                let mut row = vec![selected];
                row.extend_from_slice(entry.b3.as_bytes());
                row.extend_from_slice(member.0.as_os_str().as_bytes());
                wanted.push(part.as_bytes(), &row)
            }
            Location::Chunks { chunks: ids } => {
                if standalone {
                    return Err(invalid("standalone snapshot contains chunks"));
                }
                let mut size = 0u64;
                for id in ids {
                    let id = id_bytes(id)?;
                    let first = chunks.partition_point(|at| at.id < id);
                    let at = chunks
                        .get_mut(first)
                        .filter(|at| at.id == id)
                        .ok_or_else(|| invalid("missing chunk"))?;
                    at.used = true;
                    size = size
                        .checked_add(at.length)
                        .ok_or_else(|| invalid("chunk size overflow"))?;
                }
                if size != entry.size {
                    return Err(invalid("chunk sizes disagree with manifest"));
                }
                Ok(())
            }
        }
    }

    /// Compare what the entries need with the index of each part, and list it
    /// in the kit. Returns which parts are needed.
    fn members(
        &self,
        wanted: &Sorted,
        chunks: &[ChunkAt],
        records: &impl Fn(&Listed) -> io::Result<Vec<Record>>,
        kit: &mut Kit,
    ) -> io::Result<Vec<bool>> {
        let missing = || invalid("missing whole member");
        let mut chunked = vec![false; self.parts.len()];
        for at in chunks.iter().filter(|at| at.used) {
            chunked[at.part as usize] = true;
        }
        let mut order: Vec<usize> = (0..self.parts.len()).collect();
        order.sort_unstable_by(|&a, &b| self.parts[a].info.id.cmp(&self.parts[b].info.id));
        let mut used = vec![false; self.parts.len()];
        let mut rows = wanted.iter()?.peekable();
        for i in order {
            let part = &self.parts[i];
            let mut members: HashMap<Vec<u8>, (Vec<u8>, bool)> = HashMap::new();
            while let Some(row) = rows.next_if(|row| {
                row.as_ref()
                    .map_or(true, |(id, _)| id.as_slice() <= part.info.id.as_bytes())
            }) {
                let (id, row) = row?;
                if id != part.info.id.as_bytes() {
                    return Err(missing());
                }
                let (b3, member) = row[1..].split_at(64);
                let selected = row[0] == SELECTED;
                match members.get_mut(member) {
                    Some((known, _)) if known != b3 => {
                        return Err(invalid("whole member does not match entry"));
                    }
                    Some((_, any)) => *any |= selected,
                    None => {
                        members.insert(member.to_vec(), (b3.to_vec(), selected));
                    }
                }
            }
            if members.is_empty() && !chunked[i] {
                continue;
            }
            used[i] = true;
            let mut names = Vec::new();
            for row in records(part)? {
                let selected = if is_chunk(&row) {
                    let id = id_bytes(&row.id)?;
                    chunks
                        .binary_search_by_key(&(id, i as u32), |at| (at.id, at.part))
                        .is_ok_and(|at| chunks[at].used)
                } else if let Some((b3, selected)) =
                    members.remove(row.member.as_os_str().as_bytes())
                {
                    if b3 != row.b3.as_bytes() {
                        return Err(invalid("whole member does not match entry"));
                    }
                    selected
                } else {
                    false
                };
                if selected {
                    restore_kit::path(&mut names, &row.member)?;
                }
            }
            if !members.is_empty() {
                return Err(missing());
            }
            kit.members(&part.info.id, &names)?;
        }
        if rows.next().transpose()?.is_some() {
            return Err(missing());
        }
        Ok(used)
    }
}

/// Check that every entry finds its content in the indexes of the parts that
/// the snapshot lists, and that every part is needed.
pub fn validate_references(
    entries: &[Entry],
    indexes: &[IndexedPart<'_>],
    standalone: bool,
) -> io::Result<()> {
    let mut whole = HashMap::new();
    let mut chunks = HashMap::new();
    // Two hosts can store the same chunk at the same time.
    let mut copies: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut used = HashSet::new();
    for index in indexes {
        let id = index.part.id.as_str();
        for row in index.records {
            if row.member.starts_with(".xxb/c") {
                match chunks.entry(row.id.as_str()) {
                    Vacant(first) => {
                        first.insert((id, row));
                    }
                    Occupied(_) => copies.entry(row.id.as_str()).or_default().push(id),
                }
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
                    used.extend(copies.get(cid.as_str()).into_iter().flatten());
                }
                if size != entry.size {
                    return Err(invalid("chunk sizes disagree with manifest"));
                }
            }
        }
    }
    if used.len() != indexes.len() {
        return Err(invalid("the snapshot lists a part that it does not use"));
    }
    Ok(())
}

fn check_index(
    input: &mut (impl Read + Seek),
    size: u64,
    sidecar: &[u8],
    key: Option<&[u8; 32]>,
) -> io::Result<Vec<Record>> {
    if sidecar.len() as u64 > MAX_INDEX {
        return Err(invalid("oversized decoded sidecar"));
    }
    let reader = PartReader::open_with_key(&mut *input, key)?;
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

fn parts_list(config: &Config, parts: &[PartRef], mut out: impl Write) -> io::Result<()> {
    for part in parts {
        manifest::write_checksum(&mut out, &part.id, &part.tar_key_for(config)?)?;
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

pub(super) fn read_json<T: DeserializeOwned>(input: impl Read) -> io::Result<T> {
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

fn is_chunk(row: &Record) -> bool {
    row.member.starts_with(".xxb/c")
}

fn id_bytes(id: &str) -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(id, &mut bytes).map_err(|_| invalid("invalid chunk identifier"))?;
    Ok(bytes)
}

fn check_part(info: &PartRef) -> io::Result<()> {
    info.validate()?;
    if info.idx_size > MAX_STORED_INDEX {
        return Err(invalid("oversized sidecar"));
    }
    Ok(())
}

fn verify(input: &mut (impl Read + Seek), size: Option<u64>, hash: &str) -> io::Result<()> {
    if let Some(size) = size {
        if input.seek(SeekFrom::End(0))? != size {
            return Err(invalid("stored object length mismatch"));
        }
        input.rewind()?;
    }
    if hash_all(input)?.to_hex().as_str() != hash {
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

struct Stored {
    bytes: SpooledTempFile,
    size: u64,
    hash: String,
}

impl Stored {
    fn new(mut bytes: SpooledTempFile) -> io::Result<Self> {
        let size = bytes.seek(SeekFrom::End(0))?;
        bytes.rewind()?;
        let hash = hash_all(&mut bytes)?.to_string();
        bytes.rewind()?;
        Ok(Self { bytes, size, hash })
    }

    fn put(&mut self, store: &impl Store, key: &str) -> io::Result<()> {
        put_reusable(store, key, &mut self.bytes, self.size, &self.hash)
    }
}

fn install(store: &impl Store, key: &str, bytes: SpooledTempFile) -> io::Result<String> {
    let mut stored = Stored::new(bytes)?;
    stored.put(store, key)?;
    Ok(stored.hash)
}
