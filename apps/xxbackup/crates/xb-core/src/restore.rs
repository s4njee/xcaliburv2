//! Restore a snapshot or a part of it (RES-4). Every write goes through xc's
//! confined extractor, which never leaves the target, whatever a manifest or
//! a symlink in the target says.
//!
//! Folders come first and get their times last. Then several threads write
//! files, grouped by the part that has their content, and at the end come
//! links and special files. Content is checked before or while it is written,
//! and a file that fails the check does not stay.

use crate::attributes;
use crate::job::{self, EntryOutcome, Error, Event, Phase, Reporter, Result};
use crate::select::Patterns;
use crate::thaw;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, MetadataExt};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::hash_map::Entry::{Occupied, Vacant};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Seek};
use std::iter::Peekable;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use xb_format::PartReader;
use xb_format::snapshot::{
    ByteName, Entry, EntryType, Location, Object, PartRef, Repository, Snapshot, Store, Thaw,
};
use xb_format::sort::{KeyValue, Rows, Sorted, Sorter};
use xc_core::diagnostics;
use xc_core::job::Limitation;
use xc_core::restore::{Owner, Permissions, RestoreOutcome, RestorePolicy, Restorer};
use xc_core::stream::meta::{Keep, MemberKind, MemberMeta, Timestamp};

/// A worker takes files from one part until it has this much.
const RUN: u64 = 32 << 20;
/// or this many.
const MAX_ITEMS: usize = 4096;
/// Open parts that a worker keeps for chunked files.
const OPEN_PARTS: usize = 8;
/// and each thread that helps it.
const HELPER_PARTS: usize = 2;
/// Chunks of a file that are read at the same time.
const AHEAD: usize = 8;

/// What to do with files that are there already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Overwrite {
    /// They stay.
    #[default]
    Never,
    /// Replace those whose size or time differs. This also completes a
    /// restore that was interrupted.
    IfChanged,
    /// Replace those that are older than in the snapshot.
    IfNewer,
    Always,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RestoreOptions {
    /// Restore what is in this directory of the snapshot, or this one file.
    pub path: Option<job::JobPath>,
    /// Only these paths of the snapshot and what is below them, if there are any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<job::JobPath>,
    /// Restore only what matches, with the directories that lead to it.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub overwrite: Overwrite,
    /// Remove what the snapshot does not have from directories that it covers.
    pub delete: bool,
    /// Read every restored file again and compare its digest.
    pub verify: bool,
    /// Use the numbers of owners, not their names.
    pub numeric_ids: bool,
    /// Zero means the available parallelism.
    pub threads: usize,
    pub dry_run: bool,
    /// Where the repository is on this computer. `delete` leaves it alone.
    #[serde(skip)]
    pub repository: Option<PathBuf>,
    /// The files go away again, so none gets a setuid bit.
    #[serde(skip)]
    pub scratch: bool,
    /// Ask for what is in cold storage, and wait for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thaw: Option<Thaw>,
    /// How often to look whether it is there.
    #[serde(skip)]
    pub thaw_every: Option<Duration>,
    /// Let a dry run find out what has to be read from the repository, which
    /// can need more of its indexes.
    #[serde(skip)]
    pub measure: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub entries: u64,
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    /// Files that stayed as they were.
    pub kept: u64,
    /// Files that a dry run would put in the place of others.
    pub replaced: u64,
    pub deleted: u64,
    pub verified: u64,
    pub failed: u64,
    /// Until all was written, without `verify`.
    pub took: Duration,
    /// Files in the repository that have the content, and how many bytes of
    /// them are needed. With `measure` only.
    pub parts: u64,
    pub fetch: u64,
}

/// An entry to restore and where it goes.
#[derive(Serialize, Deserialize)]
pub(crate) struct Item {
    pub entry: Entry,
    pub path: ByteName,
    /// Another name of the file here, which comes before this one.
    pub link: Option<ByteName>,
}

/// Items with their number, in a temporary file.
#[derive(Default)]
pub(crate) struct List(Sorter);

impl List {
    fn push(&mut self, id: u64, item: &Item) -> Result<()> {
        Ok(self.0.push(&id.to_be_bytes(), &serde_json::to_vec(item)?)?)
    }

    pub fn finish(self) -> Result<Items> {
        Ok(Items(self.0.finish()?))
    }
}

pub(crate) struct Items(Sorted);

impl Items {
    pub fn iter(&self) -> Result<impl Iterator<Item = Result<(u64, Item)>> + Send> {
        Ok(self.0.iter()?.map(|row| {
            let (key, value) = row?;
            Ok((number(&key)?, serde_json::from_slice(&value)?))
        }))
    }
}

fn number(key: &[u8]) -> io::Result<u64> {
    key.first_chunk()
        .map(|bytes| u64::from_be_bytes(*bytes))
        .ok_or_else(|| io::Error::other("damaged row in a temporary file"))
}

/// The pattern matchers see the absolute path that was backed up.
fn absolute(path: &Path) -> PathBuf {
    Path::new("/").join(path)
}

pub(crate) struct Selected {
    path: PathBuf,
    only: HashSet<PathBuf>,
    include: Patterns,
    exclude: Patterns,
}

impl Selected {
    pub fn new(options: &RestoreOptions) -> Result<Self> {
        let patterns = |lines: &[String]| Patterns::new(lines.iter().map(|line| (&**line, false)));
        let relative = |path: &Path| {
            let clean: PathBuf = path.components().collect();
            clean
                .strip_prefix("/")
                .map_or_else(|_| path.to_owned(), Path::to_owned)
        };
        let path = options.path.as_ref().map_or(Path::new(""), |path| &path.0);
        Ok(Self {
            path: relative(path),
            only: options.only.iter().map(|path| relative(&path.0)).collect(),
            include: patterns(&options.include)?,
            exclude: patterns(&options.exclude)?,
        })
    }

    /// Whether this is the path to restore.
    pub fn is(&self, path: &Path) -> bool {
        self.path == path
    }

    fn takes(&self, path: &Path, directory: bool) -> bool {
        if !self.only.is_empty() && !path.ancestors().any(|path| self.only.contains(path)) {
            return false;
        }
        let path = absolute(path);
        (self.include.is_empty() || self.include.covers(&path, directory))
            && !self.exclude.covers(&path, directory)
    }

    /// Where an entry goes, if it is below the path to restore.
    fn place(&self, entry: &Entry) -> Option<PathBuf> {
        let path = &entry.path.0;
        let rest = path.strip_prefix(&self.path).ok()?;
        if !rest.as_os_str().is_empty() {
            return Some(rest.to_owned());
        }
        // One file keeps its name. A directory gives only its contents.
        (entry.kind != EntryType::Dir).then(|| path.file_name().map(PathBuf::from))?
    }
}

/// What `select` found.
#[derive(Default)]
pub(crate) struct Chosen {
    pub items: List,
    count: u64,
    bytes: u64,
    /// Hashes of all paths that the snapshot has. When two paths have the same
    /// one, `delete` can only leave too much.
    known: HashSet<u64>,
    /// Whether the path to restore is a directory, so that the target itself
    /// stands for it.
    top: bool,
}

impl Chosen {
    fn push(&mut self, item: &Item) -> Result<()> {
        self.items.push(self.count, item)?;
        self.count += 1;
        if item.link.is_none() {
            self.bytes += item.entry.size;
        }
        Ok(())
    }
}

fn path_hash(path: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

/// Chooses entries as they come in the order of the manifest.
pub(crate) struct Select<'a> {
    selected: &'a Selected,
    /// Whether `Chosen::known` is needed.
    remember: bool,
    chosen: Chosen,
    /// Directories that may still be needed for something in them.
    waiting: Vec<Item>,
    groups: HashMap<u64, ByteName>,
    found: bool,
    /// How many of `Selected::only` are there.
    named: usize,
}

impl<'a> Select<'a> {
    pub fn new(selected: &'a Selected, remember: bool) -> Self {
        Self {
            selected,
            remember,
            chosen: Chosen::default(),
            waiting: Vec::new(),
            groups: HashMap::new(),
            found: selected.path.as_os_str().is_empty(),
            named: 0,
        }
    }

    pub fn add(&mut self, entry: Entry) -> Result<()> {
        let selected = self.selected;
        if entry.path.0 == selected.path {
            self.found = true;
            self.chosen.top = entry.kind == EntryType::Dir;
        }
        self.named += usize::from(selected.only.contains(&entry.path.0));
        let Some(path) = selected.place(&entry) else {
            return Ok(());
        };
        if self.remember {
            self.chosen.known.insert(path_hash(&path));
        }
        let mut item = Item {
            entry,
            path: ByteName(path),
            link: None,
        };
        let entry = &item.entry;
        let directory = entry.kind == EntryType::Dir;
        self.waiting
            .retain(|above| entry.path.0.starts_with(&above.entry.path.0));
        if !selected.takes(&entry.path.0, directory) {
            // With includes, a directory comes along when something in it does.
            if directory && !selected.exclude.covers(&absolute(&entry.path.0), true) {
                self.waiting.push(item);
            }
            return Ok(());
        }
        for above in self.waiting.drain(..) {
            self.chosen.push(&above)?;
        }
        if let Some(group) = entry.group {
            match self.groups.entry(group) {
                Occupied(first) => item.link = Some(first.get().clone()),
                Vacant(free) => {
                    free.insert(item.path.clone());
                }
            }
        }
        self.chosen.push(&item)
    }

    pub fn finish(self) -> Result<Chosen> {
        if !self.found {
            return Err(Error::no_such_member(format!(
                "the snapshot has no {}",
                absolute(&self.selected.path).display()
            )));
        }
        if self.named < self.selected.only.len() {
            return Err(Error::no_such_member(
                "the snapshot does not have all that was chosen",
            ));
        }
        Ok(self.chosen)
    }
}

pub(crate) fn member(item: &Item) -> io::Result<MemberMeta> {
    let entry = &item.entry;
    let device = || {
        entry
            .device
            .as_ref()
            .map(|device| (device.major, device.minor))
            .ok_or_else(|| io::Error::other("a device without numbers"))
    };
    let kind = match entry.kind {
        // The first name of a file that is restored has the content.
        EntryType::File | EntryType::Hardlink => MemberKind::File,
        EntryType::Dir => MemberKind::Directory,
        EntryType::Symlink => {
            let target = entry.target.as_ref();
            let target = target.ok_or_else(|| io::Error::other("a symlink without a target"))?;
            MemberKind::Symlink(target.0.clone())
        }
        EntryType::Fifo => MemberKind::Fifo,
        EntryType::Char => {
            let (major, minor) = device()?;
            MemberKind::CharacterDevice { major, minor }
        }
        EntryType::Block => {
            let (major, minor) = device()?;
            MemberKind::BlockDevice { major, minor }
        }
    };
    let mut meta = MemberMeta::new(&item.path.0, kind);
    let name = |name: &Option<xb_format::snapshot::ByteName>| {
        use std::os::unix::ffi::OsStrExt;
        let name = name.as_ref()?;
        Some(name.0.as_os_str().as_bytes().to_vec())
    };
    meta.size = entry.size;
    meta.mode = entry.mode;
    meta.uid = entry.uid.into();
    meta.gid = entry.gid.into();
    meta.user = name(&entry.uname);
    meta.group = name(&entry.gname);
    meta.modified = Some(Timestamp {
        seconds: entry.mtime_ns.div_euclid(1_000_000_000),
        nanos: entry.mtime_ns.rem_euclid(1_000_000_000) as u32,
    });
    meta.data = entry.sparse.as_ref().map(|extents| {
        extents
            .iter()
            .map(|extent| extent.offset..extent.offset.saturating_add(extent.length))
            .collect()
    });
    attributes::member_meta(entry, &mut meta)?;
    Ok(meta)
}

/// Whether what is in the target stays.
fn keeps(target: Option<&Dir>, item: &Item, overwrite: Overwrite) -> bool {
    let Some(there) = target.and_then(|dir| dir.symlink_metadata(&item.path.0).ok()) else {
        return false;
    };
    let entry = &item.entry;
    if entry.kind == EntryType::Dir && there.is_dir() {
        return false;
    }
    let there_ns = i128::from(there.mtime()) * 1_000_000_000 + i128::from(there.mtime_nsec());
    let time = i128::from(entry.mtime_ns);
    match overwrite {
        Overwrite::Never => true,
        Overwrite::Always => false,
        Overwrite::IfNewer => there_ns >= time,
        // Of a link only the target can be compared.
        Overwrite::IfChanged => match entry.kind {
            EntryType::File | EntryType::Hardlink => {
                there.is_file() && there.len() == entry.size && there_ns == time
            }
            EntryType::Symlink => target
                .and_then(|dir| dir.read_link_contents(&item.path.0).ok())
                .is_some_and(|link| entry.target.as_ref().is_some_and(|to| to.0 == link)),
            _ => false,
        },
    }
}

fn policy(options: &RestoreOptions) -> RestorePolicy {
    let mut policy = RestorePolicy::default();
    // `keeps` has looked. Of what appeared since, `Fail` replaces nothing.
    policy.conflicts = match options.overwrite {
        Overwrite::Never => job::OnConflict::Fail,
        _ => job::OnConflict::Replace,
    };
    policy.permissions = if options.scratch {
        Permissions::Exact
    } else {
        Permissions::Special
    };
    if rustix::process::geteuid().is_root() {
        policy.owner = if options.numeric_ids {
            Owner::Numbers
        } else {
            Owner::Names
        };
        policy.keep = Keep::All;
    }
    policy
}

/// Files that one worker restores in one go.
struct Task {
    /// The part that has all of them, or `None` for one chunked file.
    part: Option<usize>,
    items: Vec<(u64, Item)>,
}

/// Files in the order of the work: the chunked ones, of which the largest come
/// first so that none is left alone at the end, and then part by part.
struct Files {
    rows: Sorter,
    parts: HashMap<String, u32>,
    count: u64,
    wanted: Vec<[u8; 32]>,
    /// Parts with whole files.
    needed: BTreeSet<u32>,
}

const CHUNKED: u8 = 0;
const WHOLE: u8 = 1;

impl Files {
    fn new(parts: &[PartRef]) -> Self {
        let parts = parts.iter().map(|part| part.id.clone());
        Self {
            rows: Sorter::new(),
            parts: parts.zip(0..).collect(),
            count: 0,
            wanted: Vec::new(),
            needed: BTreeSet::new(),
        }
    }

    fn push(&mut self, id: u64, item: &Item) -> Result<()> {
        let size = item.entry.size;
        // Kind, order and number, and for `Queue` the size.
        let (kind, order) = match &item.entry.loc {
            Location::Whole { part, .. } => {
                let part = self.parts.get(part).ok_or_else(|| {
                    Error::corrupt(format!("the snapshot does not list the part {part}"))
                })?;
                self.needed.insert(*part);
                (WHOLE, u64::from(*part))
            }
            Location::Chunks { chunks } => {
                for id in chunks {
                    self.wanted.push(chunk_id(id)?);
                }
                (CHUNKED, !size)
            }
        };
        let mut key = vec![kind];
        for value in [order, id, size] {
            key.extend_from_slice(&value.to_be_bytes());
        }
        self.count += 1;
        Ok(self.rows.push(&key, &serde_json::to_vec(item)?)?)
    }
}

/// Gives the workers their tasks.
struct Queue<'a>(Mutex<Peekable<Rows<'a>>>);

impl Queue<'_> {
    fn next(&self) -> Result<Option<Task>> {
        let split = |key: &[u8]| -> io::Result<(u8, u64, u64, u64)> {
            let damaged = || io::Error::other("damaged row in a temporary file");
            let rest = |at: usize| number(key.get(at..).unwrap_or_default());
            Ok((
                *key.first().ok_or_else(damaged)?,
                rest(1)?,
                rest(9)?,
                rest(17)?,
            ))
        };
        let mut rows = self.0.lock().unwrap();
        let Some(first) = rows.next().transpose()? else {
            return Ok(None);
        };
        let (kind, order, id, mut size) = split(&first.0)?;
        let mut taken = vec![(id, first.1)];
        while kind == WHOLE && size < RUN && taken.len() < MAX_ITEMS {
            let same = |row: &io::Result<KeyValue>| {
                row.as_ref().is_ok_and(|(key, _)| key[..9] == first.0[..9])
            };
            let Some(row) = rows.next_if(same) else { break };
            let (key, value) = row?;
            let (_, _, id, more) = split(&key)?;
            size += more;
            taken.push((id, value));
        }
        drop(rows);
        let items = taken
            .into_iter()
            .map(|(id, value)| Ok((id, serde_json::from_slice(&value)?)))
            .collect::<Result<_>>()?;
        Ok(Some(Task {
            part: (kind == WHOLE).then_some(order as usize),
            items,
        }))
    }
}

pub(crate) fn chunk_id(id: &str) -> Result<[u8; 32]> {
    blake3::Hash::from_hex(id)
        .map(|hash| *hash.as_bytes())
        .map_err(|_| Error::corrupt("a chunk has no valid ID"))
}

/// Where the snapshot's content is.
struct Content<'a, S> {
    repo: &'a Repository<S>,
    parts: &'a [PartRef],
    chunks: Vec<ChunkAt>,
}

/// Where a chunk is. The list is sorted by ID and part.
struct ChunkAt {
    id: [u8; 32],
    part: u32,
    offset: u64,
    length: u64,
}

pub(crate) type Part = PartReader<Box<dyn Object>>;

impl<S: Store> Content<'_, S> {
    fn open(&self, part: usize) -> io::Result<Part> {
        self.repo.part_reader(&self.parts[part])
    }
}

/// Threads that have nothing to do, which can read ahead for a large file.
#[derive(Default)]
struct Idle(AtomicUsize);

impl Idle {
    fn add(&self, count: usize) {
        self.0.fetch_add(count, Ordering::Relaxed);
    }

    /// Up to `most` of them, which come back with `add`.
    fn take(&self, most: usize) -> usize {
        let taken = self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |idle| {
                Some(idle - idle.min(most))
            });
        taken.unwrap_or_default().min(most)
    }
}

/// The parts that a thread has open, the last one used at the end.
type OpenParts = VecDeque<(usize, Part)>;

/// The content of a chunked file, checked chunk by chunk and as a whole.
struct Chunks<'a, S> {
    content: &'a Content<'a, S>,
    idle: &'a Idle,
    /// For each chunk that is read at the same time.
    open: &'a mut [OpenParts; AHEAD],
    left: &'a [String],
    ready: VecDeque<Vec<u8>>,
    data: io::Cursor<Vec<u8>>,
    hasher: blake3::Hasher,
    expected: &'a str,
    checked: bool,
}

impl<'a, S: Store + Sync> Chunks<'a, S> {
    fn new(
        content: &'a Content<'a, S>,
        idle: &'a Idle,
        open: &'a mut [OpenParts; AHEAD],
        chunks: &'a [String],
        expected: &'a str,
    ) -> Self {
        Self {
            content,
            idle,
            open,
            left: chunks,
            ready: VecDeque::new(),
            data: io::Cursor::default(),
            hasher: blake3::Hasher::new(),
            expected,
            checked: false,
        }
    }

    fn next(&mut self) -> io::Result<bool> {
        if self.ready.is_empty() {
            self.fetch()?;
        }
        let Some(data) = self.ready.pop_front() else {
            if !self.checked && self.hasher.finalize().to_hex().as_str() != self.expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the content does not have the digest in the manifest",
                ));
            }
            self.checked = true;
            return Ok(false);
        };
        self.hasher.update(&data);
        self.data = io::Cursor::new(data);
        Ok(true)
    }

    /// Read the next chunks, as many at once as there are threads.
    fn fetch(&mut self) -> io::Result<()> {
        let Some(most) = self.left.len().min(AHEAD).checked_sub(1) else {
            return Ok(());
        };
        let helpers = self.idle.take(most);
        let (ids, left) = self.left.split_at(1 + helpers);
        self.left = left;
        let content = self.content;
        let (own, others) = self.open.split_first_mut().expect("there are some");
        let results = thread::scope(|scope| {
            let others: Vec<_> = ids[1..]
                .iter()
                .zip(others)
                .map(|(id, open)| scope.spawn(move || content.chunk(id, open, HELPER_PARTS)))
                .collect();
            let mut results = vec![content.chunk(&ids[0], own, OPEN_PARTS)];
            results.extend(
                others
                    .into_iter()
                    .map(|other| other.join().expect("reading does not panic")),
            );
            results
        });
        self.idle.add(helpers);
        self.ready = results.into_iter().collect::<io::Result<_>>()?;
        Ok(())
    }
}

impl<S: Store> Content<'_, S> {
    fn chunk(&self, id: &str, open: &mut OpenParts, keep: usize) -> io::Result<Vec<u8>> {
        let missing = || io::Error::new(io::ErrorKind::InvalidData, "a chunk is missing");
        let id = chunk_id(id).map_err(io::Error::other)?;
        let first = self.chunks.partition_point(|at| at.id < id);
        let at = self
            .chunks
            .get(first)
            .filter(|at| at.id == id)
            .ok_or_else(missing)?;
        let part = at.part as usize;
        let mut reader = match open.iter().position(|(open, _)| *open == part) {
            Some(at) => open.remove(at).expect("it was found").1,
            None => self.open(part)?,
        };
        let mut data = Vec::new();
        let result = reader.read_at(at.offset, at.length, &mut data);
        open.push_back((part, reader));
        if open.len() > keep {
            open.pop_front();
        }
        result?;
        Ok(data)
    }
}

impl<S: Store + Sync> Read for Chunks<'_, S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.data.read(buffer)?;
            // Check the whole file together with its last bytes, because the
            // reader stops asking when it has them all.
            if n > 0 {
                let end = self.data.position() == self.data.get_ref().len() as u64;
                if end && self.left.is_empty() && self.ready.is_empty() {
                    self.next()?;
                }
                return Ok(n);
            }
            if !self.next()? {
                return Ok(0);
            }
        }
    }
}

/// The chunks that these files need.
pub(crate) fn wanted_chunks<'a>(
    items: impl IntoIterator<Item = &'a Item>,
) -> Result<Vec<[u8; 32]>> {
    let mut wanted = Vec::new();
    for item in items {
        if let (None, true, Location::Chunks { chunks }) =
            (&item.link, item.entry.is_regular(), &item.entry.loc)
        {
            for id in chunks {
                wanted.push(chunk_id(id)?);
            }
        }
    }
    Ok(wanted)
}

/// A part with the places of its members.
struct Indexed {
    number: usize,
    part: Part,
    offsets: HashMap<PathBuf, u64>,
}

/// A standalone snapshot can have files that do not fit into the memory.
pub(crate) const LARGE: u64 = 64 << 20;

struct Hashing<W> {
    out: W,
    hasher: blake3::Hasher,
}

impl<W: io::Write> io::Write for Hashing<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.out.write(data)?;
        self.hasher.update(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Give `use_it` the content of a member once it is known to be right.
pub(crate) fn whole(
    part: &mut Part,
    offset: u64,
    entry: &Entry,
    data: &mut Vec<u8>,
    use_it: impl FnOnce(&mut dyn Read) -> Result<()>,
) -> Result<()> {
    // The member's own digest is right. Is it this file's?
    let check = |hash: blake3::Hash| {
        if hash.to_hex().as_str() == entry.b3 {
            return Ok(());
        }
        Err(Error::corrupt(
            "the content does not have the digest in the manifest",
        ))
    };
    if entry.size <= LARGE {
        data.clear();
        part.read_at(offset, entry.size, &mut *data)?;
        check(blake3::hash(data))?;
        return use_it(&mut data.as_slice());
    }
    let mut out = Hashing {
        out: tempfile::tempfile()?,
        hasher: blake3::Hasher::new(),
    };
    part.read_at(offset, entry.size, &mut out)?;
    check(out.hasher.finalize())?;
    out.out.rewind()?;
    use_it(&mut out.out)
}

/// The entries that are chosen, in the order of the manifest.
pub(crate) fn gather<S: Store>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    selected: &Selected,
) -> Result<Items> {
    let mut select = Select::new(selected, false);
    let mut failed = None;
    let read = repo.read_manifest(snapshot, |entry| {
        select.add(entry).map_err(|error| {
            let message = error.to_string();
            failed = Some(error);
            io::Error::other(message)
        })
    });
    if let Some(error) = failed {
        return Err(error);
    }
    read?;
    select.finish()?.items.finish()
}

pub(crate) fn named(item: &Item, error: &Error) -> Error {
    let message = format!("{}: {}", item.path.0.display(), error.message());
    Error::new(error.kind().clone(), message)
}

/// Reads the content of files one after the other.
pub(crate) struct Fetch<'a, S> {
    content: Content<'a, S>,
    numbers: HashMap<&'a str, usize>,
    whole: VecDeque<Indexed>,
    chunked: [OpenParts; AHEAD],
    idle: Idle,
    data: Vec<u8>,
}

impl<'a, S: Store + Sync> Fetch<'a, S> {
    pub fn new(
        repo: &'a Repository<S>,
        snapshot: &'a Snapshot,
        wanted: Vec<[u8; 32]>,
    ) -> Result<Self> {
        let parts = &snapshot.parts;
        Ok(Self {
            content: Content {
                repo,
                parts,
                chunks: chunk_places(repo, snapshot, wanted)?,
            },
            numbers: parts.iter().map(|part| &*part.id).zip(0..).collect(),
            whole: VecDeque::new(),
            chunked: Default::default(),
            idle: Idle(AtomicUsize::new(AHEAD - 1)),
            data: Vec::new(),
        })
    }

    /// Give `use_it` the content of a file. A small file is checked before
    /// that, and a chunked one chunk by chunk.
    pub fn read(
        &mut self,
        item: &Item,
        use_it: impl FnOnce(&mut dyn Read) -> Result<()>,
    ) -> Result<()> {
        let entry = &item.entry;
        match &entry.loc {
            Location::Whole { part, member } => {
                let number = *self.numbers.get(&**part).ok_or_else(|| {
                    Error::corrupt(format!("the snapshot does not list the part {part}"))
                })?;
                let open = self.whole.iter().position(|open| open.number == number);
                let mut open = match open {
                    Some(at) => self.whole.remove(at).expect("it was found"),
                    None => {
                        let part = self.content.open(number)?;
                        let records = part.records().iter();
                        let offsets = records
                            .map(|record| (record.member.clone(), record.header_offset))
                            .collect();
                        Indexed {
                            number,
                            part,
                            offsets,
                        }
                    }
                };
                let offset = *open
                    .offsets
                    .get(&member.0)
                    .ok_or_else(|| Error::corrupt("the part does not have the file's content"))?;
                let result = whole(&mut open.part, offset, entry, &mut self.data, use_it);
                self.whole.push_back(open);
                if self.whole.len() > OPEN_PARTS {
                    self.whole.pop_front();
                }
                result
            }
            Location::Chunks { chunks } => use_it(&mut Chunks::new(
                &self.content,
                &self.idle,
                &mut self.chunked,
                chunks,
                &entry.b3,
            )),
        }
    }
}

/// What a worker says about a file.
enum Word {
    Started(u64, Arc<Item>),
    Done(u64, Arc<Item>, Result<()>, Vec<String>),
}

struct Shared<'a, S> {
    queue: Queue<'a>,
    idle: Idle,
    stop: AtomicBool,
    content: Content<'a, S>,
    target: &'a Path,
    policy: RestorePolicy,
}

pub(crate) fn scoped<T>(work: impl FnOnce() -> T) -> (T, Vec<String>) {
    let notes = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&notes);
    let result = diagnostics::scope(
        move |warning| sink.borrow_mut().push(attributes::describe(warning)),
        work,
    );
    (result, notes.take())
}

fn work<S: Store + Sync>(
    shared: &Shared<'_, S>,
    words: &mpsc::SyncSender<Word>,
) -> Result<Vec<Limitation>> {
    let mut restorer = Restorer::new(shared.target, shared.policy)?;
    let mut open = Default::default();
    let mut data = Vec::new();
    // The part of the last task, which the next one often needs too.
    let mut last: Option<(usize, Part)> = None;
    while !shared.stop.load(Ordering::Relaxed) {
        let Some(task) = shared.queue.next()? else {
            break;
        };
        let mut reader = None;
        let mut offsets = HashMap::new();
        if let Some(part) = task.part {
            let opened = match last.take() {
                Some((number, reader)) if number == part => Ok(reader),
                _ => shared.content.open(part),
            };
            match opened {
                Ok(opened) => {
                    let wanted: HashSet<&Path> = task
                        .items
                        .iter()
                        .filter_map(|(_, item)| match &item.entry.loc {
                            Location::Whole { member, .. } => Some(member.0.as_path()),
                            Location::Chunks { .. } => None,
                        })
                        .collect();
                    offsets = opened
                        .records()
                        .iter()
                        .filter(|record| wanted.contains(record.member.as_path()))
                        .map(|record| (record.member.clone(), record.header_offset))
                        .collect();
                    reader = Some(Ok(opened));
                }
                Err(error) => reader = Some(Err(error.to_string())),
            }
        }
        for (i, item) in task.items {
            if shared.stop.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }
            let item = Arc::new(item);
            if words.send(Word::Started(i, Arc::clone(&item))).is_err() {
                return Ok(Vec::new());
            }
            let (result, notes) = scoped(|| -> Result<()> {
                let meta = member(&item)?;
                match (&item.entry.loc, &mut reader) {
                    (Location::Whole { member, .. }, Some(Ok(reader))) => {
                        let offset = *offsets.get(&member.0).ok_or_else(|| {
                            Error::corrupt("the part does not have the file's content")
                        })?;
                        whole(reader, offset, &item.entry, &mut data, |data| {
                            restorer.restore(&meta, &item.path.0, data)?;
                            Ok(())
                        })?;
                    }
                    (Location::Whole { .. }, Some(Err(error))) => {
                        return Err(Error::corrupt(error.clone()));
                    }
                    (Location::Chunks { chunks }, _) => {
                        let mut chunks = Chunks::new(
                            &shared.content,
                            &shared.idle,
                            &mut open,
                            chunks,
                            &item.entry.b3,
                        );
                        restorer.restore(&meta, &item.path.0, &mut chunks)?;
                    }
                    (Location::Whole { .. }, None) => {
                        return Err(Error::corrupt("the file has no part"));
                    }
                }
                Ok(())
            });
            if words.send(Word::Done(i, item, result, notes)).is_err() {
                return Ok(Vec::new());
            }
        }
        if let (Some(part), Some(Ok(reader))) = (task.part, reader) {
            last = Some((part, reader));
        }
    }
    restorer.finish()
}

/// Finds the chunks that `wanted` names.
fn chunk_places<S: Store>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    mut wanted: Vec<[u8; 32]>,
) -> Result<Vec<ChunkAt>> {
    let mut places = Vec::new();
    if wanted.is_empty() {
        return Ok(places);
    }
    wanted.sort_unstable();
    wanted.dedup();
    let mut found = HashSet::new();
    for (part, number) in snapshot.parts.iter().zip(0..) {
        if found.len() == wanted.len() {
            break;
        }
        for record in repo.part_records(part)? {
            if !record.member.starts_with(".xxb/c") {
                continue;
            }
            let id = chunk_id(&record.id)?;
            if wanted.binary_search(&id).is_ok() && found.insert(id) {
                places.push(ChunkAt {
                    id,
                    part: number,
                    offset: record.header_offset,
                    length: record.length,
                });
            }
        }
    }
    places.sort_unstable_by_key(|at| (at.id, at.part));
    Ok(places)
}

struct Progress<'r> {
    reporter: &'r mut dyn Reporter,
    counters: Counters,
}

impl Progress<'_> {
    fn started(&mut self, i: u64, item: &Item) -> Result<()> {
        self.reporter.report(Event::EntryStarted {
            id: i,
            path: item.path.0.clone().into(),
            size: item.entry.is_regular().then_some(item.entry.size),
        })
    }

    fn warn(&mut self, path: &Path, message: impl std::fmt::Display) -> Result<()> {
        self.reporter.report(Event::Warning(job::Warning {
            path: Some(path.into()),
            message: format!("{}: {message}", path.display()),
        }))
    }

    fn finished(&mut self, i: u64, item: &Item, result: Result<()>) -> Result<bool> {
        let done = result.is_ok();
        match result {
            Ok(()) => {
                self.counters.entries += 1;
                self.counters.folders += u64::from(item.entry.kind == EntryType::Dir);
                if item.entry.is_regular() {
                    self.counters.files += 1;
                    if item.link.is_none() {
                        self.counters.bytes += item.entry.size;
                    }
                }
            }
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                self.counters.failed += 1;
                // The path is in the message already.
                self.warn(&item.path.0, error.message())?;
            }
        }
        self.outcome(
            i,
            if done {
                EntryOutcome::Done
            } else {
                EntryOutcome::Failed
            },
        )?;
        Ok(done)
    }

    fn outcome(&mut self, i: u64, outcome: EntryOutcome) -> Result<()> {
        let counters = &self.counters;
        self.reporter.report(Event::EntryFinished {
            id: i,
            outcome,
            entries_done: counters.entries + counters.kept + counters.failed,
        })
    }
}

/// Restore `snapshot` below `target`, which is made if it is not there.
/// Entries that fail are counted and reported, and the others go on.
pub fn restore<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    target: &Path,
    options: &RestoreOptions,
    reporter: &mut dyn Reporter,
) -> Result<Counters> {
    reporter.report(Event::Phase(Phase::Scanning))?;
    let read = |each: &mut dyn FnMut(Entry) -> io::Result<()>| repo.read_manifest(snapshot, each);
    restore_from(repo, snapshot, read, target, options, reporter)
}

/// `restore` with the entries as they are, for tests with hostile ones.
#[doc(hidden)]
pub fn restore_entries<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    entries: &[Entry],
    target: &Path,
    options: &RestoreOptions,
    reporter: &mut dyn Reporter,
) -> Result<Counters> {
    let read = |each: &mut dyn FnMut(Entry) -> io::Result<()>| {
        entries.iter().try_for_each(|entry| each(entry.clone()))
    };
    restore_from(repo, snapshot, read, target, options, reporter)
}

/// The manifest is read to its end, and so checked, before the first write.
pub(crate) fn restore_from<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    read: impl FnOnce(&mut dyn FnMut(Entry) -> io::Result<()>) -> io::Result<()>,
    target: &Path,
    options: &RestoreOptions,
    reporter: &mut dyn Reporter,
) -> Result<Counters> {
    let started = Instant::now();
    let selected = Selected::new(options)?;
    let mut select = Select::new(&selected, options.delete);
    let mut failed = None;
    let done = read(&mut |entry| {
        select.add(entry).map_err(|error| {
            let message = error.to_string();
            failed = Some(error);
            io::Error::other(message)
        })
    });
    if let Some(error) = failed {
        return Err(error);
    }
    done?;
    let Chosen {
        items,
        count,
        bytes,
        known,
        top,
    } = select.finish()?;
    let items = items.finish()?;
    let mut there = Dir::open_ambient_dir(target, ambient_authority()).ok();
    reporter.report(Event::Totals {
        entries: Some(count),
        bytes: Some(bytes),
    })?;
    let mut progress = Progress {
        reporter,
        counters: Counters::default(),
    };

    // Decide before the first write changes anything.
    let mut directories = List::default();
    let mut files = Files::new(&snapshot.parts);
    let mut others = List::default();
    for row in items.iter()? {
        let (i, item) = row?;
        progress.reporter.cancelled()?;
        if keeps(there.as_ref(), &item, options.overwrite) {
            progress.counters.kept += 1;
            progress.outcome(i, EntryOutcome::Skipped)?;
        } else if item.entry.kind == EntryType::Dir {
            directories.push(i, &item)?;
        } else if (!options.dry_run || options.measure)
            && item.entry.is_regular()
            && item.link.is_none()
        {
            files.push(i, &item)?;
            if options.dry_run {
                others.push(i, &item)?;
            }
        } else {
            others.push(i, &item)?;
        }
    }
    let (directories, others) = (directories.finish()?, others.finish()?);

    if options.dry_run {
        for row in directories.iter()?.chain(others.iter()?) {
            let (i, item) = row?;
            progress.started(i, &item)?;
            // A folder that is there already stays.
            let folder = item.entry.kind == EntryType::Dir;
            let replaced = there
                .as_ref()
                .and_then(|dir| dir.symlink_metadata(&item.path.0).ok())
                .is_some_and(|there| !(folder && there.is_dir()));
            if replaced {
                progress.counters.replaced += 1;
                progress.warn(&item.path.0, "would be replaced")?;
            }
            progress.finished(i, &item, Ok(()))?;
        }
        if let (true, Some(dir)) = (options.delete, &there) {
            Delete {
                dir,
                target,
                known: &known,
                selected: &selected,
                options,
            }
            .run(snapshot, top, &items, &mut progress)?;
        }
        if options.measure {
            // Parts with whole files are read as they are, and of the others the chunks.
            let mut parts = files.needed;
            let size = |part: &u32| snapshot.parts[*part as usize].size;
            progress.counters.fetch = parts.iter().map(size).sum();
            for at in chunk_places(repo, snapshot, files.wanted)? {
                parts.insert(at.part);
                progress.counters.fetch += at.length;
            }
            progress.counters.parts = parts.len() as u64;
        }
        return Ok(progress.counters);
    }

    // Before anything is written, since it can take days.
    let chunks = chunk_places(repo, snapshot, std::mem::take(&mut files.wanted))?;
    files.needed.extend(chunks.iter().map(|at| at.part));
    let needed: Vec<_> = files
        .needed
        .iter()
        .map(|part| &snapshot.parts[*part as usize])
        .collect();
    thaw::ready(
        repo,
        &needed,
        options.thaw,
        options.thaw_every,
        progress.reporter,
    )?;

    progress.reporter.report(Event::Phase(Phase::Extracting))?;
    let policy = policy(options);
    let mut main = Restorer::new(target, policy)?;
    let links = Dir::open_ambient_dir(target, ambient_authority())?;
    let mut simple = |row: Result<(u64, Item)>, progress: &mut Progress<'_>| -> Result<()> {
        progress.reporter.cancelled()?;
        let (i, item) = &row?;
        let i = *i;
        progress.started(i, item)?;
        let (result, notes) = scoped(|| match &item.link {
            Some(first) => main.link(&item.path.0, &first.0).map(drop),
            None => single(&mut main, &links, item),
        });
        for note in notes {
            progress.warn(&item.path.0, note)?;
        }
        progress.finished(i, item, result)?;
        Ok(())
    };
    for row in directories.iter()? {
        simple(row, &mut progress)?;
    }

    let mut limits = Vec::new();
    if files.count > 0 {
        let rows = files.rows.finish()?;
        let shared = Shared {
            queue: Queue(Mutex::new(rows.iter()?.peekable())),
            idle: Idle::default(),
            stop: AtomicBool::new(false),
            content: Content {
                repo,
                parts: &snapshot.parts,
                chunks,
            },
            target,
            policy,
        };
        let threads = match options.threads {
            0 => thread::available_parallelism().map_or(4, |n| n.get()),
            n => n,
        };
        limits = thread::scope(|scope| {
            // Bounded, because each word holds an entry.
            let (sender, words) = mpsc::sync_channel(1024);
            let count = files.count.min(threads as u64);
            shared.idle.add(threads - count as usize);
            let workers: Vec<_> = (0..count)
                .map(|_| {
                    let (shared, sender) = (&shared, sender.clone());
                    scope.spawn(move || {
                        let limits = work(shared, &sender);
                        shared.idle.add(1);
                        limits
                    })
                })
                .collect();
            drop(sender);
            let reported = (|| -> Result<()> {
                for word in &words {
                    progress.reporter.cancelled()?;
                    let (i, item, result, notes) = match word {
                        Word::Started(i, item) => {
                            progress.started(i, &item)?;
                            continue;
                        }
                        Word::Done(i, item, result, notes) => (i, item, result, notes),
                    };
                    for note in notes {
                        progress.warn(&item.path.0, note)?;
                    }
                    progress.finished(i, &item, result)?;
                    let bytes = progress.counters.bytes;
                    progress.reporter.report(Event::Bytes {
                        input: bytes,
                        output: bytes,
                    })?;
                }
                Ok(())
            })();
            if reported.is_err() {
                shared.stop.store(true, Ordering::Relaxed);
            }
            // Nobody may wait for room in it now.
            drop(words);
            let mut limits = Vec::new();
            for worker in workers {
                limits.extend(worker.join().expect("a worker does not panic")?);
            }
            reported.map(|()| limits)
        })?;
    }
    for row in others.iter()? {
        simple(row, &mut progress)?;
    }
    progress
        .reporter
        .report(Event::Phase(Phase::FinishingExtraction))?;
    if options.delete {
        there = there.or_else(|| Dir::open_ambient_dir(target, ambient_authority()).ok());
        if let Some(dir) = &there {
            Delete {
                dir,
                target,
                known: &known,
                selected: &selected,
                options,
            }
            .run(snapshot, top, &items, &mut progress)?;
        }
    }
    // After the last change in a folder.
    limits.extend(main.finish()?);
    for (attribute, count) in left_out(&limits) {
        progress.reporter.report(Event::Warning(job::Warning {
            path: None,
            message: format!("{count} entries did not get their {attribute}"),
        }))?;
    }
    progress.counters.took = started.elapsed();
    if options.verify {
        let dir = Dir::open_ambient_dir(target, ambient_authority())?;
        verify(&dir, &items, &mut progress)?;
    }
    Ok(progress.counters)
}

/// Restore something that is no file with content.
fn single(main: &mut Restorer<'_>, dir: &Dir, item: &Item) -> xc_core::Result<()> {
    let mut meta = member(item)?;
    let real = match &mut meta.kind {
        MemberKind::Symlink(target)
            if xc_core::entry::check_symlink(&item.path.0, target).is_err() =>
        {
            Some(std::mem::replace(target, "unfinished-restore".into()))
        }
        _ => None,
    };
    let done = main.restore(&meta, &item.path.0, &mut io::empty())?;
    if let (Some(real), RestoreOutcome::Restored { path, .. }) = (real, done) {
        lead_out(dir, &path, &real)?;
    }
    Ok(())
}

/// Give a symlink that was restored its real target, which is an absolute path or leads out of
/// the folder. The link does no harm, because nothing is written through one, and without it a
/// computer that is restored would lack much of `/etc`.
// interim until xc's Restorer (LIB-12) has a policy for such links, which it refuses
fn lead_out(dir: &Dir, path: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{AtFlags, Gid, Timespec, Timestamps, Uid, chownat, utimensat};
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // Only names are left for the calls below, so that they cannot leave the folder.
    let opened;
    let folder = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            opened = dir.open_dir(parent)?;
            &opened
        }
        _ => dir,
    };
    let there = folder.symlink_metadata(name)?;
    let new = (0..u32::MAX)
        .map(|n| format!(".xxbackup-link-{}-{n}", std::process::id()))
        .find_map(|new| match folder.symlink_contents(target, &new) {
            Ok(()) => Some(Ok(new)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => None,
            Err(error) => Some(Err(error)),
        })
        .ok_or(io::ErrorKind::AlreadyExists)??;
    let finish = || -> io::Result<()> {
        let made = folder.symlink_metadata(&new)?;
        let flag = AtFlags::SYMLINK_NOFOLLOW;
        if (made.uid(), made.gid()) != (there.uid(), there.gid()) {
            let (uid, gid) = (Uid::from_raw(there.uid()), Gid::from_raw(there.gid()));
            chownat(folder, &*new, Some(uid), Some(gid), flag)?;
        }
        let time = |tv_sec, tv_nsec| Timespec {
            tv_sec,
            tv_nsec: tv_nsec as _,
        };
        let times = Timestamps {
            last_access: time(there.atime(), there.atime_nsec()),
            last_modification: time(there.mtime(), there.mtime_nsec()),
        };
        utimensat(folder, &*new, &times, flag)?;
        folder.rename(&new, folder, name)
    };
    finish().inspect_err(|_| {
        let _ = folder.remove_file(&new);
    })
}

fn left_out(limits: &[Limitation]) -> Vec<(String, u64)> {
    let mut counts: Vec<(String, u64)> = Vec::new();
    for limit in limits {
        let Limitation::NotRestored {
            attribute, entries, ..
        } = limit
        else {
            continue;
        };
        // `ExtendedAttributes` as words.
        let mut name = String::new();
        for letter in format!("{attribute:?}").chars() {
            if letter.is_uppercase() && !name.is_empty() {
                name.push(' ');
            }
            name.extend(letter.to_lowercase());
        }
        match counts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += entries,
            None => counts.push((name, *entries)),
        }
    }
    counts
}

/// Read what is in the target and compare it with the manifest.
fn verify(dir: &Dir, items: &Items, progress: &mut Progress<'_>) -> Result<()> {
    progress.reporter.report(Event::Phase(Phase::Verifying))?;
    let queue = Mutex::new(items.iter()?);
    let threads = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    thread::scope(|scope| {
        let (sender, results) = mpsc::sync_channel(1024);
        for _ in 0..threads {
            let (sender, queue) = (sender.clone(), &queue);
            scope.spawn(move || {
                loop {
                    // The lock ends with this statement.
                    let next = queue.lock().unwrap().next();
                    let item = match next {
                        None => break,
                        Some(Ok((_, item))) => item,
                        Some(Err(error)) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    };
                    if !item.entry.is_regular() {
                        continue;
                    }
                    let digest = (|| {
                        let there = dir.symlink_metadata(&item.path.0)?;
                        if !there.is_file() {
                            return Err(io::Error::other("it is not a regular file"));
                        }
                        let mut hasher = blake3::Hasher::new();
                        hasher.update_reader(dir.open(&item.path.0)?)?;
                        Ok(hasher.finalize().to_hex().to_string())
                    })();
                    if sender.send(Ok((item, digest))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let result = (|| {
            for result in &results {
                let (item, digest) = result?;
                progress.reporter.cancelled()?;
                let reason = match digest {
                    Ok(digest) if digest == item.entry.b3 => {
                        progress.counters.verified += 1;
                        continue;
                    }
                    Ok(_) => "the file differs from the snapshot".to_owned(),
                    Err(error) => format!("the file could not be verified: {error}"),
                };
                progress.counters.failed += 1;
                progress.warn(&item.path.0, reason)?;
                progress.outcome(0, EntryOutcome::Failed)?;
            }
            Ok(())
        })();
        // Without a receiver the workers stop.
        drop(results);
        result
    })
}

/// Remove what the snapshot does not have. Only directories that the backup
/// covered in full are cleaned: not those above its sources, and not those
/// where something else is mounted.
struct Delete<'a> {
    dir: &'a Dir,
    target: &'a Path,
    known: &'a HashSet<u64>,
    selected: &'a Selected,
    options: &'a RestoreOptions,
}

impl Delete<'_> {
    fn run(
        &self,
        snapshot: &Snapshot,
        top: bool,
        items: &Items,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        let sources: Vec<PathBuf> = snapshot
            .paths
            .iter()
            .map(|path| path.0.strip_prefix("/").unwrap_or(&path.0).to_owned())
            .collect();
        let covered = |path: &Path| sources.iter().any(|source| path.starts_with(source));
        let device = self.dir.dir_metadata()?.dev();
        let target = self.target.canonicalize()?;
        if top && covered(&self.selected.path) {
            let path = &self.selected.path;
            self.clean(path, Path::new(""), device, &target, progress)?;
        }
        for row in items.iter()? {
            let (_, item) = row?;
            progress.reporter.cancelled()?;
            let entry = &item.entry;
            if entry.kind != EntryType::Dir || !covered(&entry.path.0) {
                continue;
            }
            let Ok(there) = self.dir.symlink_metadata(&item.path.0) else {
                continue;
            };
            if there.is_dir() && there.dev() == device {
                self.clean(&entry.path.0, &item.path.0, device, &target, progress)?;
            }
        }
        Ok(())
    }

    /// Clean `below` in the target, which is `original` in the snapshot.
    fn clean(
        &self,
        original: &Path,
        below: &Path,
        device: u64,
        target: &Path,
        progress: &mut Progress<'_>,
    ) -> Result<()> {
        let opened = if below.as_os_str().is_empty() {
            self.dir.try_clone()?
        } else {
            self.dir.open_dir(below)?
        };
        let names: Vec<_> = opened
            .entries()?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<_>>()?;
        for name in names {
            let path = below.join(&name);
            if self.known.contains(&path_hash(&path)) {
                continue;
            }
            let Ok(extra) = self.dir.symlink_metadata(&path) else {
                continue;
            };
            let original = original.join(&name);
            if !self.selected.takes(&original, extra.is_dir()) || extra.dev() != device {
                continue;
            }
            // Neither the repository, what is in it, nor what it is in.
            let real = target.join(&path);
            let repository = self.options.repository.as_ref();
            if repository.is_some_and(|repo| repo.starts_with(&real) || real.starts_with(repo)) {
                progress.warn(&path, "stays, because the repository is there")?;
                continue;
            }
            let removed = if self.options.dry_run {
                Ok(())
            } else if extra.is_dir() {
                self.dir.remove_dir_all(&path)
            } else {
                self.dir.remove_file(&path)
            };
            match removed {
                Ok(()) => {
                    progress.counters.deleted += 1;
                    let message = if self.options.dry_run {
                        "would be removed, because the snapshot does not have it"
                    } else {
                        "removed, because the snapshot does not have it"
                    };
                    progress.warn(&path, message)?;
                }
                Err(error) => {
                    progress.counters.failed += 1;
                    progress.warn(&path, format!("could not be removed: {error}"))?;
                    progress.outcome(0, EntryOutcome::Failed)?;
                }
            }
        }
        Ok(())
    }
}
