use super::manifest::{self, AliasRoot, Checker, Checksums, Header};
use super::restore_kit::{self, Kit, Lists};
use super::{
    Cold, Compression, Config, Encryption, Entry, EntryList, EntryType, FORMAT, Hashes, Location,
    PartRef, Snapshot, SnapshotId, SnapshotInfo, Thaw,
};
use crate::hash_all;
use crate::layers::{self, ContentKey};
use crate::signing::MAX_SIGNATURE;
use crate::sort::Sorter;
use crate::{
    END, Index, IndexSource, MAX_INDEX, PartReader, PartWriter, Record, RepositoryIdentity,
    SealedPart, SigningKey, TrustedKeys, invalid, padded,
};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, mpsc};
use std::thread;
use tempfile::{SpooledTempFile, spooled_tempfile};

/// The text of the format, which every repository contains.
pub const SPECIFICATION: &str = include_str!("../../../../docs/format.md");
pub const SPECIFICATION_KEY: &str = "XXBACKUP-FORMAT.md";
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
    /// The directories in `snapshots/`.
    fn snapshot_names(&self) -> io::Result<Vec<String>>;
    /// The names of the objects directly in `snapshots/`.
    fn checkpoint_names(&self) -> io::Result<Vec<String>>;
    /// Whether some objects may be in cold storage.
    fn may_be_cold(&self) -> bool {
        false
    }
    /// What is so if this object is.
    fn cold(&self, _key: &str) -> io::Result<Option<Cold>> {
        Ok(None)
    }
    /// Ask for an object that is in cold storage. It costs money.
    fn thaw(&self, _key: &str, _how: Thaw) -> io::Result<()> {
        Ok(())
    }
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
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        (**self).checkpoint_names()
    }
    fn may_be_cold(&self) -> bool {
        (**self).may_be_cold()
    }
    fn cold(&self, key: &str) -> io::Result<Option<Cold>> {
        (**self).cold(key)
    }
    fn thaw(&self, key: &str, how: Thaw) -> io::Result<()> {
        (**self).thaw(key, how)
    }
}

pub struct Repository<S> {
    store: S,
    config: Config,
    identity: Option<RepositoryIdentity>,
    content_key: Option<ContentKey>,
    /// Those that were replaced, the newest first. They open older objects.
    earlier: Vec<(RepositoryIdentity, ContentKey)>,
    signer: Option<SigningKey>,
}

type StoredPart = PartReader<Box<dyn Object>>;
/// The tar of a part and the key of its content IDs.
type Decoded<'a> = (Box<dyn Object>, Option<&'a [u8; 32]>);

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
            SPECIFICATION_KEY,
            &mut SPECIFICATION.as_bytes(),
            SPECIFICATION.len() as u64,
            &blake3::hash(SPECIFICATION.as_bytes()).to_string(),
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
            earlier: Vec::new(),
            signer: None,
        })
    }

    /// The identity for all new objects, if the repository is encrypted.
    pub fn identity(&self) -> Option<&RepositoryIdentity> {
        self.identity.as_ref()
    }

    /// Also read what identities have encrypted that were replaced since. The
    /// newest comes first.
    pub fn with_earlier(mut self, identities: Vec<RepositoryIdentity>) -> io::Result<Self> {
        if self.identity.is_none() && !identities.is_empty() {
            return Err(invalid("a plain repository has no identities"));
        }
        for identity in identities {
            let key = identity.content_key(&self.config.repo_id)?;
            self.earlier.push((identity, key));
        }
        Ok(self)
    }

    /// The identities that were replaced, the newest first.
    pub fn earlier(&self) -> impl Iterator<Item = &RepositoryIdentity> {
        self.earlier.iter().map(|(identity, _)| identity)
    }

    /// Whether the object is encrypted as new ones are, and not for an
    /// identity that was replaced.
    pub fn is_current(&self, key: &str) -> io::Result<bool> {
        if self.earlier.is_empty() {
            return Ok(true);
        }
        Ok(self.decrypt_any(self.store.open(key)?)?.1 == 0)
    }

    /// Sign the snapshots that are made from now on.
    pub fn sign_with(&mut self, key: SigningKey) {
        self.signer = Some(key);
    }

    /// Do not sign from now on, and give the key back.
    pub fn stop_signing(&mut self) -> Option<SigningKey> {
        self.signer.take()
    }

    /// Whether the snapshot says that it is signed and has a signature.
    pub fn has_signature(&self, snapshot: &Snapshot) -> io::Result<bool> {
        match self
            .store
            .open(&self.snapshot_key(&snapshot.snapshot_id, "snapshot.sig"))
        {
            Ok(_) => Ok(snapshot.signed),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The name of the trusted key that signed this snapshot. An error if
    /// none did, or if what is stored is another snapshot.
    pub fn signer<'k>(&self, snapshot: &Snapshot, trusted: &'k TrustedKeys) -> io::Result<&'k str> {
        if !snapshot.signed {
            return Err(invalid("the snapshot is not signed"));
        }
        let id = &snapshot.snapshot_id;
        let object = match self.store.open(&self.snapshot_key(id, "snapshot.sig")) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(invalid("the signature is missing"));
            }
            object => object?,
        };
        let mut signature = String::new();
        self.decrypt(object)?
            .take(MAX_SIGNATURE)
            .read_to_string(&mut signature)?;
        // The bytes that are verified are the ones that are compared.
        let mut commit = spooled_tempfile(1 << 20);
        io::copy(&mut self.store.open(&self.commit_key(id))?, &mut commit)?;
        let name = trusted.verify(&signature, &mut commit)?;
        commit.rewind()?;
        let stored: Snapshot = read_json(self.decrypt(Box::new(commit))?)?;
        if stored != *snapshot {
            return Err(invalid("the snapshot changed"));
        }
        Ok(name)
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

    /// Where an object of a snapshot is that encryption applies to.
    pub fn snapshot_key(&self, id: &SnapshotId, name: &str) -> String {
        format!("{}{}", key(id, name), self.config.age_suffix())
    }

    /// Where the commit of a snapshot is.
    pub fn commit_key(&self, id: &SnapshotId) -> String {
        self.snapshot_key(id, "snapshot.json")
    }

    /// Publish a record at `key`, to which encryption adds its suffix.
    pub fn put_record(&self, key: &str, value: &impl Serialize) -> io::Result<()> {
        let mut plain = spooled_tempfile(1 << 20);
        json_line(BufWriter::new(&mut plain), value)?;
        let mut stored = self.encrypt(plain)?;
        stored.rewind()?;
        let key = format!("{key}{}", self.config.age_suffix());
        self.store.put_once(&key, &mut stored)
    }

    pub fn read_record<T: DeserializeOwned>(&self, key: &str) -> io::Result<T> {
        let key = format!("{key}{}", self.config.age_suffix());
        read_json(self.decrypt(self.store.open(&key)?)?)
    }

    pub(super) fn decrypt(&self, object: Box<dyn Object>) -> io::Result<Box<dyn Object>> {
        Ok(self.decrypt_any(object)?.0)
    }

    /// Also tells which identity it was: 0 is the one for new objects.
    fn decrypt_any(&self, object: Box<dyn Object>) -> io::Result<(Box<dyn Object>, usize)> {
        match &self.identity {
            Some(identity) => {
                layers::decrypt_with(std::iter::once(identity).chain(self.earlier()), object)
            }
            None => Ok((object, 0)),
        }
    }

    /// The key for the content IDs of an identity.
    fn content_key_of(&self, identity: usize) -> Option<&[u8; 32]> {
        match identity {
            0 => self.content_key.as_deref(),
            _ => Some(&self.earlier[identity - 1].1),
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
        let sidecar = self.encode_sidecar(&part.sidecar)?;
        let mut stored = self.seal(part.tar)?;
        let info = PartRef {
            id: stored.hash.clone(),
            size: stored.size,
            idx_b3: sidecar.hash.clone(),
            idx_size: sidecar.size,
        };
        check_part(&info)?;
        stored.upload(&self.store, &info.tar_key_for(&self.config)?)?;
        Ok(NewPart(Part {
            info,
            records: rows,
            sidecar: Some(sidecar),
        }))
    }

    /// Compress, encrypt and hash a tar in one pass. The first step has its
    /// own threads, and the others work on what it has done.
    fn seal(&self, mut tar: SpooledTempFile) -> io::Result<Stored> {
        let compression = self.config.compression;
        if compression == Compression::Off && self.identity.is_none() {
            return Stored::new(tar);
        }
        tar.rewind()?;
        let identity = self.identity.as_ref();
        let (sender, receiver) = mpsc::sync_channel(4);
        thread::scope(|scope| {
            let rest = scope.spawn(move || -> io::Result<Stored> {
                let mut input = Pieces {
                    receiver,
                    piece: io::Cursor::default(),
                };
                let mut output = HashWriter {
                    bytes: spooled_tempfile(1 << 20),
                    size: 0,
                    hasher: blake3::Hasher::new(),
                };
                let mut buffered = BufWriter::with_capacity(1 << 20, &mut output);
                match identity {
                    Some(identity) => identity.encrypt(&mut input, &mut buffered)?,
                    None => drop(io::copy(&mut input, &mut buffered)?),
                }
                buffered.flush()?;
                drop(buffered);
                output.bytes.rewind()?;
                Ok(Stored {
                    hash: output.hasher.finalize().to_string(),
                    bytes: output.bytes,
                    size: output.size,
                })
            });
            let mut output = BufWriter::with_capacity(1 << 20, PieceSender(sender));
            let encoded = layers::encode_part(compression, &mut tar, &mut output)
                .and_then(|()| output.flush());
            // The other thread ends when nothing more can come.
            drop(output.into_parts());
            let stored = rest.join().expect("sealing does not panic")?;
            // Without this a part that was cut short would look whole.
            encoded?;
            Ok(stored)
        })
    }

    fn encode_sidecar(&self, index: &[u8]) -> io::Result<Stored> {
        let mut sidecar = spooled_tempfile(1 << 20);
        if self.config.compression == Compression::Off {
            sidecar.write_all(index)?;
        } else {
            zstd::stream::copy_encode(index, &mut sidecar, 3)?;
        }
        Stored::new(self.encrypt(sidecar)?)
    }

    /// Publish the index of a part again after it was lost, from the copy in
    /// the part or from the headers of its members. `false` if this cannot
    /// give the bytes that the snapshots name. With encryption it never can,
    /// because no two envelopes are the same.
    pub fn rebuild_index(&self, part: &PartRef) -> io::Result<bool> {
        if self.identity.is_some() {
            return Ok(false);
        }
        let reader = PartReader::open_with_key(self.open_part(part)?.0, None)?;
        let mut index = serde_json::to_vec(&Index {
            format: 1,
            members: reader.records().to_vec(),
        })?;
        index.push(b'\n');
        let mut stored = self.encode_sidecar(&index)?;
        if (stored.size, &stored.hash) != (part.idx_size, &part.idx_b3) {
            return Ok(false);
        }
        stored.put(&self.store, &part.index_key_for(&self.config)?)?;
        Ok(true)
    }

    /// Publish the index of a part that no snapshot lists yet.
    pub fn publish_index(&self, part: NewPart) -> io::Result<PartRef> {
        let Part {
            info, mut sidecar, ..
        } = part.0;
        if let Some(bytes) = &mut sidecar {
            bytes.put(&self.store, &info.index_key_for(&self.config)?)?;
        }
        Ok(info)
    }

    pub(super) fn encrypt(&self, mut input: SpooledTempFile) -> io::Result<SpooledTempFile> {
        let Some(identity) = &self.identity else {
            return Ok(input);
        };
        input.rewind()?;
        let mut stored = spooled_tempfile(1 << 20);
        identity.encrypt(input, &mut stored)?;
        Ok(stored)
    }

    /// The decoded tar and the key of its content IDs, which is that of the
    /// identity that it was written with.
    fn decode_part(&self, input: Box<dyn Object>) -> io::Result<Decoded<'_>> {
        let (input, identity) = self.decrypt_any(input)?;
        let tar = layers::open_part(self.config.compression, input)?;
        Ok((tar, self.content_key_of(identity)))
    }

    /// The same, after a look at its stored size.
    fn open_part(&self, part: &PartRef) -> io::Result<Decoded<'_>> {
        part.validate()?;
        let mut stored = self.store.open(&part.tar_key_for(&self.config)?)?;
        if stored.seek(SeekFrom::End(0))? != part.size {
            return Err(invalid("stored part length mismatch"));
        }
        stored.rewind()?;
        self.decode_part(stored)
    }

    /// Open the decoded tar for range access. Member reads verify their
    /// logical digest. Whole-object verification is separate. The part has a
    /// copy of its index, which serves when the sidecar is lost or damaged:
    /// [`PartReader::index_source`] tells.
    pub fn part_reader(&self, part: &PartRef) -> io::Result<PartReader<Box<dyn Object>>> {
        let (decoded, key) = self.open_part(part)?;
        match self.sidecar(part)? {
            Some(index) => PartReader::from_index(decoded, &index, self.content_key.is_some()),
            None => PartReader::open_with_key(decoded, key),
        }
    }

    /// `None` if it is lost or damaged.
    fn sidecar(&self, part: &PartRef) -> io::Result<Option<Vec<u8>>> {
        let index = self
            .store
            .open(&part.index_key_for(&self.config)?)
            .and_then(|index| self.read_sidecar(part, index));
        match index {
            Ok(index) => Ok(Some(index)),
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::NotFound | ErrorKind::InvalidData | ErrorKind::UnexpectedEof
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// The part's index, from its verified sidecar without reading the tar.
    /// Without that it is the index embedded in the part.
    pub fn part_records(&self, part: &PartRef) -> io::Result<Vec<Record>> {
        Ok(self.part_reader(part)?.records().to_vec())
    }

    /// Read the whole stored part and compare it with its name, its index and
    /// the digest of each member. `check --read-data` does this. A part whose
    /// sidecar is lost or damaged has to be good without it.
    pub fn verify_part(&self, part: &PartRef) -> io::Result<()> {
        let (mut reader, records) = match self.sidecar(part)? {
            Some(_) => self.verified_part(part)?,
            None => {
                let stored = verified(
                    self.store.open(&part.tar_key_for(&self.config)?)?,
                    Some(part.size),
                    &part.id,
                )?;
                let (tar, key) = self.decode_part(stored)?;
                let reader = PartReader::open_with_key(tar, key)?;
                if reader.index_source() != IndexSource::Trailer {
                    return Err(invalid("the index in the part is damaged"));
                }
                let records = reader.records().to_vec();
                (reader, records)
            }
        };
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
        let (mut tar, key) = self.decode_part(stored)?;
        let index = self.store.open(&part.index_key_for(&self.config)?)?;
        let bytes = self.read_sidecar(part, index)?;
        let size = tar.seek(SeekFrom::End(0))?;
        let records = check_index(&mut tar, size, &bytes, key)?;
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
            records: RecordStore::default(),
            checkpoints: 0,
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
        self.verify_manifest(snapshot, |entry| {
            entries.push(entry);
            Ok(())
        })?;
        Ok(entries)
    }

    /// The same without all entries in memory. What `each` got is only known to
    /// be right as a whole when this returns `Ok`.
    pub fn verify_manifest(
        &self,
        snapshot: &Snapshot,
        each: impl FnMut(Entry) -> io::Result<()>,
    ) -> io::Result<()> {
        self.visit_manifest(snapshot, true, each)
    }

    /// The same without the checksum lists, which are for stock tools and can
    /// be larger than the manifest. The commit has the manifest's own digest.
    pub fn read_manifest(
        &self,
        snapshot: &Snapshot,
        each: impl FnMut(Entry) -> io::Result<()>,
    ) -> io::Result<()> {
        self.visit_manifest(snapshot, false, each)
    }

    fn visit_manifest(
        &self,
        snapshot: &Snapshot,
        lists: bool,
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
        if lists {
            let mut input = BufReader::new(zstd::stream::read::Decoder::new(&mut compressed)?);
            while read_line(&mut input, &mut line)? {
                root.add_line(&line)?;
            }
            drop(input);
            compressed.rewind()?;
        }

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
            if lists {
                sums.add(&mut files, &entry)?;
            }
            each(entry)?;
        }
        if checker.finish()? != snapshot.stats {
            return Err(invalid("manifest statistics mismatch"));
        }
        if !lists {
            return Ok(());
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
    pub(super) repo: &'a Repository<S>,
    pub(super) info: SnapshotInfo,
    pub(super) parts: Vec<Listed>,
    ids: HashSet<String>,
    records: RecordStore,
    /// How many there are of this snapshot.
    pub(super) checkpoints: u64,
}

pub(super) struct Listed {
    pub(super) info: PartRef,
    /// Where the records are in the file.
    records: Range<u64>,
    sidecar: Option<Stored>,
}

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

    /// The same for a part whose index the caller has just read.
    pub fn reference_known_part(&mut self, info: PartRef, records: Vec<Record>) -> io::Result<()> {
        if self.info.standalone {
            return Err(invalid(
                "standalone snapshot cannot reference historical parts",
            ));
        }
        self.check_part(&info)?;
        self.add(Part {
            info,
            records,
            sidecar: None,
        })
    }

    /// List a part that was written again in the place of one that the
    /// snapshot before this one had for itself. Other snapshots may list it
    /// too, but this one needs none of them, so it can be a standalone one.
    pub fn replace_part(&mut self, info: PartRef) -> io::Result<()> {
        self.check_part(&info)?;
        let records = self.repo.part_records(&info)?;
        self.add(Part {
            info,
            records,
            sidecar: None,
        })
    }

    fn add(&mut self, part: Part) -> io::Result<()> {
        let records = self.records.put(&part.records)?;
        self.ids.insert(part.info.id.clone());
        self.parts.push(Listed {
            info: part.info,
            records,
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

    /// Publish the indexes of the new parts that have none yet.
    pub(super) fn publish_indexes(&mut self) -> io::Result<()> {
        for part in &mut self.parts {
            if let Some(bytes) = &mut part.sidecar {
                bytes.put(
                    &self.repo.store,
                    &part.info.index_key_for(&self.repo.config)?,
                )?;
                part.sidecar = None;
            }
        }
        Ok(())
    }

    /// Check the entries against the parts, write the lists for stock tools and
    /// publish the snapshot. Parts that no entry needs are left out: a file
    /// that changed while it was read can leave chunks behind.
    pub fn commit(mut self, entries: EntryList) -> io::Result<Snapshot> {
        let parts = self
            .parts
            .iter()
            .map(|part| (part.info.id.as_str(), part.records.clone()))
            .collect();
        let mut references = References::new(parts, &self.records, self.info.standalone)?;

        let rows = entries.rows.finish()?;
        let mut sums = Checksums::new(entries.alias_root.finish());
        let mut checker = Checker::default();
        let mut lists = Lists::new();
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
            references.add(&entry)?;
        }
        let stats = checker.finish()?;
        let files = files.into_inner().map_err(|error| error.into_error())?;
        let manifest = manifest
            .into_inner()
            .map_err(|error| error.into_error())?
            .finish()?;

        let mut kit = Kit::new(lists)?;
        let used = references.compare(|part, records, uses| {
            let mut names = Vec::new();
            for (row, _) in records
                .iter()
                .zip(uses)
                .filter(|(_, member)| **member == Use::Selected)
            {
                restore_kit::path(&mut names, &row.member)?;
            }
            kit.members(part, &names)
        })?;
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

        self.publish_indexes()?;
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
            signed: self.repo.signer.is_some(),
        };
        let mut commit = spooled_tempfile(1 << 20);
        json_line(&mut commit, &snapshot)?;
        let mut commit = self.repo.encrypt(commit)?;
        commit.rewind()?;
        // A signature without a commit is an incomplete snapshot. The other
        // way around it would be a wrong one.
        if let Some(signer) = &self.repo.signer {
            let comment = format!(
                "xxbackup snapshot {} of repository {}",
                snapshot.snapshot_id.as_str(),
                snapshot.repo_id
            );
            let mut bytes = spooled_tempfile(1 << 20);
            bytes.write_all(signer.sign(&mut commit, &comment)?.as_bytes())?;
            commit.rewind()?;
            self.repo
                .install(&snapshot.snapshot_id, "snapshot.sig", bytes)?;
        }
        store.put_once(
            &self
                .repo
                .snapshot_key(&snapshot.snapshot_id, "snapshot.json"),
            &mut commit,
        )?;
        Ok(snapshot)
    }
}

/// The indexes of parts in a temporary file. They are too much for memory
/// together.
#[derive(Default)]
pub struct RecordStore {
    file: Option<File>,
    len: u64,
}

impl RecordStore {
    pub fn put(&mut self, records: &[Record]) -> io::Result<Range<u64>> {
        let file = match &mut self.file {
            Some(file) => file,
            none => none.insert(tempfile::tempfile()?),
        };
        let bytes = serde_json::to_vec(records)?;
        file.write_all_at(&bytes, self.len)?;
        let start = self.len;
        self.len += bytes.len() as u64;
        Ok(start..self.len)
    }

    pub fn get(&self, range: &Range<u64>) -> io::Result<Vec<Record>> {
        let file = self.file.as_ref().ok_or(ErrorKind::NotFound)?;
        let len = usize::try_from(range.end - range.start).map_err(io::Error::other)?;
        let mut bytes = vec![0; len];
        file.read_exact_at(&mut bytes, range.start)?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}

/// Where a chunk is.
struct ChunkAt {
    id: [u8; 32],
    part: u32,
    used: bool,
    length: u64,
}

/// A place in the kit is wanted for the member.
const SELECTED: u8 = 1;

/// What a snapshot does with a member of a part.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    None,
    /// Only hard links need it, and the kit makes those from their primary.
    Linked,
    Selected,
}

/// Checks that every entry finds its content in the parts of a snapshot. Only
/// one part index is in memory at a time.
pub struct References<'a> {
    parts: Vec<(&'a str, Range<u64>)>,
    records: &'a RecordStore,
    standalone: bool,
    /// By ID. Two hosts can store the same chunk at the same time, so there can
    /// be several of one ID, in the order of the parts.
    chunks: Vec<ChunkAt>,
    /// Part, member and content of each entry, to compare part by part.
    wanted: Sorter,
}

impl<'a> References<'a> {
    /// `parts` are IDs in the order of the snapshot, and their records.
    pub fn new(
        parts: Vec<(&'a str, Range<u64>)>,
        records: &'a RecordStore,
        standalone: bool,
    ) -> io::Result<Self> {
        let mut chunks = Vec::new();
        for (i, (_, range)) in parts.iter().enumerate() {
            let part = u32::try_from(i).map_err(io::Error::other)?;
            for row in records.get(range)?.iter().filter(|row| is_chunk(row)) {
                chunks.push(ChunkAt {
                    id: id_bytes(&row.id)?,
                    part,
                    used: false,
                    length: row.length,
                });
            }
        }
        chunks.sort_unstable_by_key(|at| (at.id, at.part));
        Ok(Self {
            parts,
            records,
            standalone,
            chunks,
            wanted: Sorter::new(),
        })
    }

    /// Note what one entry needs.
    pub fn add(&mut self, entry: &Entry) -> io::Result<()> {
        match &entry.loc {
            Location::Whole { part, member } => {
                // A hard link can name its primary, which is in the same place.
                if self.standalone
                    && member != &entry.path
                    && (entry.kind != EntryType::Hardlink || entry.target.as_ref() != Some(member))
                {
                    return Err(invalid("whole member does not match entry"));
                }
                // The kit makes hard links from their primary.
                let selected = u8::from(entry.kind != EntryType::Hardlink) * SELECTED;
                let mut row = vec![selected];
                row.extend_from_slice(entry.b3.as_bytes());
                row.extend_from_slice(member.0.as_os_str().as_bytes());
                self.wanted.push(part.as_bytes(), &row)
            }
            Location::Chunks { chunks: ids } => {
                if self.standalone {
                    return Err(invalid("standalone snapshot contains chunks"));
                }
                let mut size = 0u64;
                for id in ids {
                    let id = id_bytes(id)?;
                    let first = self.chunks.partition_point(|at| at.id < id);
                    let at = self
                        .chunks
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

    /// Compare with the parts of a finished snapshot, where each part has a use.
    pub fn check(mut self) -> io::Result<()> {
        // A snapshot may list a part for a second copy of a chunk.
        for i in 1..self.chunks.len() {
            if self.chunks[i].id == self.chunks[i - 1].id {
                self.chunks[i].used |= self.chunks[i - 1].used;
            }
        }
        if self.compare(|_, _, _| Ok(()))?.contains(&false) {
            return Err(invalid("the snapshot lists a part that it does not use"));
        }
        Ok(())
    }

    /// Tell `each` which members of a part are needed, in the order of its
    /// index. It does not hear of parts without any.
    pub fn uses(self, mut each: impl FnMut(&str, &[bool])) -> io::Result<()> {
        self.compare(|part, _, uses| {
            let used: Vec<_> = uses.iter().map(|member| *member != Use::None).collect();
            each(part, &used);
            Ok(())
        })
        .map(drop)
    }

    /// Give `each` the part IDs in their order with their members and what
    /// these are for. Returns which parts are needed.
    fn compare(
        self,
        mut each: impl FnMut(&str, &[Record], &[Use]) -> io::Result<()>,
    ) -> io::Result<Vec<bool>> {
        let missing = || invalid("missing whole member");
        let mut chunked = vec![false; self.parts.len()];
        for at in self.chunks.iter().filter(|at| at.used) {
            chunked[at.part as usize] = true;
        }
        let mut order: Vec<usize> = (0..self.parts.len()).collect();
        order.sort_unstable_by_key(|&i| self.parts[i].0);
        let mut used = vec![false; self.parts.len()];
        let wanted = self.wanted.finish()?;
        let mut rows = wanted.iter()?.peekable();
        for i in order {
            let (part, range) = &self.parts[i];
            let mut members: HashMap<Vec<u8>, (Vec<u8>, bool)> = HashMap::new();
            while let Some(row) = rows.next_if(|row| {
                row.as_ref()
                    .map_or(true, |(id, _)| id.as_slice() <= part.as_bytes())
            }) {
                let (id, row) = row?;
                if id != part.as_bytes() {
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
            let records = self.records.get(range)?;
            let mut uses = Vec::with_capacity(records.len());
            for row in &records {
                uses.push(if is_chunk(row) {
                    let id = id_bytes(&row.id)?;
                    let used = self
                        .chunks
                        .binary_search_by_key(&(id, i as u32), |at| (at.id, at.part))
                        .is_ok_and(|at| self.chunks[at].used);
                    if used { Use::Selected } else { Use::None }
                } else if let Some((b3, selected)) =
                    members.remove(row.member.as_os_str().as_bytes())
                {
                    if b3 != row.b3.as_bytes() {
                        return Err(invalid("whole member does not match entry"));
                    }
                    if selected { Use::Selected } else { Use::Linked }
                } else {
                    Use::None
                });
            }
            if !members.is_empty() {
                return Err(missing());
            }
            each(part, &records, &uses)?;
        }
        if rows.next().transpose()?.is_some() {
            return Err(missing());
        }
        Ok(used)
    }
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

pub(super) fn invalid_data(error: serde_json::Error) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}

pub(super) fn read_json<T: DeserializeOwned>(input: impl Read) -> io::Result<T> {
    serde_json::from_reader(BufReader::new(input)).map_err(invalid_data)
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
        // Nothing in cold storage can be read. It was complete when it went there,
        // and its name is that of the content.
        Err(error) if error.kind() == ErrorKind::AlreadyExists && store.cold(key)?.is_some() => {
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            verify(&mut store.open(key)?, Some(size), hash)
        }
        result => result,
    }
}

/// Hands what is written to another thread.
struct PieceSender(mpsc::SyncSender<Vec<u8>>);

impl Write for PieceSender {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .send(bytes.to_vec())
            .map_err(|_| io::Error::from(ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Pieces {
    receiver: mpsc::Receiver<Vec<u8>>,
    piece: io::Cursor<Vec<u8>>,
}

impl Read for Pieces {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.piece.read(buffer)?;
            if n > 0 || buffer.is_empty() {
                return Ok(n);
            }
            match self.receiver.recv() {
                Ok(piece) => self.piece = io::Cursor::new(piece),
                Err(_) => return Ok(0),
            }
        }
    }
}

struct HashWriter {
    bytes: SpooledTempFile,
    size: u64,
    hasher: blake3::Hasher,
}

impl Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.bytes.write(bytes)?;
        self.hasher.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.bytes.flush()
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

    /// The same, but it ends when the job of this thread is cancelled.
    fn upload(&mut self, store: &impl Store, key: &str) -> io::Result<()> {
        put_reusable(
            store,
            key,
            &mut Cancellable(&mut self.bytes),
            self.size,
            &self.hash,
        )
    }
}

struct Cancellable<'a>(&'a mut SpooledTempFile);

impl Read for Cancellable<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        xc_core::cancel::check()?;
        self.0.read(buffer)
    }
}

fn install(store: &impl Store, key: &str, bytes: SpooledTempFile) -> io::Result<String> {
    let mut stored = Stored::new(bytes)?;
    stored.put(store, key)?;
    Ok(stored.hash)
}
