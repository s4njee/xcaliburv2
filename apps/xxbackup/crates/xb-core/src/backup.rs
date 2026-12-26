//! Content pipeline: scan the sources, find what changed, hash it, look it
//! up in the repository, write parts and commit a snapshot (plan §6.2).
//!
//! Worker threads read and hash files. One thread owns the part writer and
//! the snapshot, so part contents and the manifest are deterministic for a
//! given tree and index. From time to time a checkpoint (BAK-5) records what is
//! done, and `DiskIndex::sync` lets the next backup go on from there.

mod export;
mod fresh;
mod import;
mod read;
mod stream;

use crate::attributes::{Attributes, Names};
use crate::dedup::{DedupIndex, MemberKey, Span, broken_part};
use crate::files_cache::{Change, FilesCache, Stable, open_for_backup};
use crate::fs_snapshot;
use crate::job::{self, EntryOutcome, Error, ErrorKind, Estimate, Event, Phase, Reporter};
use crate::lock::utc_now;
use crate::scan::{self, Filter, Item, Kind as ScanKind, ScanOptions, Scanner, Stamp, Time};
pub use export::export;
use fresh::Fresh;
pub use import::import_tar;
use rayon::prelude::*;
use read::{BUDGET, Chunk, Content, Done, Hashed, Pool, Reader, Task, WINDOW, cost};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Cursor};
use std::ops::{ControlFlow, Range};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
pub use stream::Stream;
pub(crate) use stream::{Feeding, Piece};
use xb_format::snapshot::{
    ByteName, Chunking, Entry, EntryList, EntryType, Extent, Location, NewPart, Repository,
    Snapshot, SnapshotId, SnapshotInfo, SnapshotWriter, Store,
};
use xb_format::sort::{KeyValue, Rows, Sorted, Sorter};
use xb_format::{Kind, Metadata, PartWriter, SealedPart, Sparse};
use xc_core::cancel;

/// How often the byte counters are reported.
const TICK: Duration = Duration::from_millis(100);

/// A file or directory to back up, and where it goes in the snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub disk: PathBuf,
    /// The path in the snapshot. Empty puts the contents of a directory at
    /// the top, which is what backing up `/` does.
    pub tree: PathBuf,
    /// Where to read it instead, which is a snapshot of its file system.
    pub from: Option<PathBuf>,
}

/// Where to read the files of the sources that are in snapshots.
#[derive(Default)]
struct Places(Vec<Place>);

struct Place {
    disk: PathBuf,
    from: PathBuf,
    /// The device that the files are on otherwise.
    device: u64,
}

impl Places {
    fn new(sources: &[Source]) -> io::Result<Self> {
        let mut places = Vec::new();
        for source in sources {
            if let Some(from) = &source.from {
                places.push(Place {
                    disk: source.disk.clone(),
                    from: from.clone(),
                    device: source.disk.symlink_metadata()?.dev(),
                });
            }
        }
        // The innermost comes first.
        places.sort_by_key(|place| std::cmp::Reverse(place.disk.components().count()));
        Ok(Self(places))
    }

    fn of(&self, path: &Path) -> Option<(&Place, PathBuf)> {
        self.0.iter().find_map(|place| {
            let rest = path.strip_prefix(&place.disk).ok()?;
            Some((place, join(&place.from, rest)))
        })
    }

    fn real<'a>(&self, path: &'a Path) -> Cow<'a, Path> {
        self.of(path)
            .map_or(Cow::Borrowed(path), |(_, real)| Cow::Owned(real))
    }
}

/// Joining nothing would add a slash.
fn join(path: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        path.to_owned()
    } else {
        path.join(rest)
    }
}

/// Shows a filter the paths that files have outside of a snapshot.
#[derive(Debug)]
struct Outside {
    inner: Arc<dyn Filter>,
    disk: PathBuf,
    from: PathBuf,
}

impl Filter for Outside {
    fn names(&self, directory: &Path, names: &mut Vec<OsString>) {
        // It reads files there.
        self.inner.names(directory, names);
    }

    fn keep(&self, entry: &scan::Entry) -> bool {
        let mut entry = entry.clone();
        if let Ok(rest) = entry.path.strip_prefix(&self.from) {
            entry.path = join(&self.disk, rest);
        }
        self.inner.keep(&entry)
    }
}

impl Source {
    /// A source under its absolute path without the leading slash. Symlinks
    /// on the way are kept as they were given.
    pub fn absolute(path: &Path) -> io::Result<Self> {
        let mut disk = std::path::absolute(path)?;
        if disk.components().any(|part| part == Component::ParentDir) {
            disk = match (disk.parent(), disk.file_name()) {
                (Some(parent), Some(name)) => parent.canonicalize()?.join(name),
                _ => disk.canonicalize()?,
            };
        }
        // Without a slash at the end.
        let disk: PathBuf = disk.components().collect();
        let tree = disk.strip_prefix("/").unwrap_or(&disk).to_owned();
        Ok(Self {
            disk,
            tree,
            from: None,
        })
    }
}

#[derive(Clone, Debug)]
pub struct BackupSpec {
    pub sources: Vec<Source>,
    /// RFC 3339 UTC time, also the snapshot ID's timestamp.
    pub time: String,
    pub host: String,
    pub user: String,
    pub tags: Vec<String>,
    pub description: String,
    pub parent: Option<SnapshotId>,
    pub program: String,
    pub scan: ScanOptions,
    /// Store owners by number only.
    pub numeric_ids: bool,
    /// Read block devices like files.
    pub read_special: bool,
    /// Store every file whole and under its own name, so that each part can be
    /// unpacked with tar alone.
    pub standalone: bool,
    /// Find out what would be stored without storing it.
    pub dry_run: bool,
    pub pace: Pace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    Unreadable {
        path: PathBuf,
        error: String,
    },
    /// The file kept changing while it was read. It is not in the snapshot or the cache,
    /// or its entry describes the bytes stored, which may be newer than the scan.
    ChangedDuringRead {
        path: PathBuf,
        stored: bool,
    },
    Skipped {
        path: PathBuf,
        reason: &'static str,
    },
    /// The entry is stored without some of its attributes.
    Attribute {
        path: PathBuf,
        message: String,
    },
}

impl Warning {
    pub fn path(&self) -> &Path {
        match self {
            Self::Unreadable { path, .. }
            | Self::ChangedDuringRead { path, .. }
            | Self::Skipped { path, .. }
            | Self::Attribute { path, .. } => path,
        }
    }

    /// Whether the snapshot lacks something that was asked for.
    pub fn is_failure(&self) -> bool {
        matches!(
            self,
            Self::Unreadable { .. } | Self::ChangedDuringRead { stored: false, .. }
        )
    }
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path().display();
        match self {
            Self::Unreadable { error, .. } => write!(f, "{path}: {error}"),
            Self::ChangedDuringRead { stored: true, .. } => {
                write!(f, "{path}: changed while it was read")
            }
            Self::ChangedDuringRead { stored: false, .. } => {
                write!(f, "{path}: left out because it kept changing")
            }
            Self::Skipped { reason, .. } => write!(f, "{path}: {reason}"),
            Self::Attribute { message, .. } => write!(f, "{path}: {message}"),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Counters {
    /// Files, with every name of a hard-linked file counted.
    pub files: u64,
    pub entries: u64,
    pub logical_bytes: u64,
    /// Files whose content was read, and how much that was.
    pub read_files: u64,
    pub read_bytes: u64,
    /// Parts this run wrote. Zero when everything deduplicated.
    pub new_parts: u64,
    /// Content bytes written as new members or chunks.
    pub new_bytes: u64,
    /// The size of the new parts in the repository.
    pub stored_bytes: u64,
    pub reused_members: u64,
    pub new_chunks: u64,
    pub reused_chunks: u64,
    pub cache_unchanged: u64,
    pub cache_metadata_only: u64,
}

#[derive(Debug)]
pub struct Report {
    /// `None` after a dry run.
    pub snapshot: Option<Snapshot>,
    pub counters: Counters,
    pub warnings: Vec<Warning>,
}

/// What the files cache remembers of a file.
#[derive(Serialize, Deserialize)]
struct Cached {
    b3: String,
    size: u64,
    loc: Location,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sparse: Option<Vec<Extent>>,
    #[serde(flatten)]
    attributes: Attributes,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn nanos(t: Time) -> i64 {
    t.secs
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(t.nanos))
}

fn hex(hash: blake3::Hash) -> String {
    hash.to_hex().to_string()
}

fn check_chunking(c: &Chunking) -> io::Result<()> {
    use fastcdc::v2020::*;
    let fits = |v: u64, lo: usize, hi: usize| (lo as u64..=hi as u64).contains(&v);
    if fits(c.min, MINIMUM_MIN, MINIMUM_MAX)
        && fits(c.avg, AVERAGE_MIN, AVERAGE_MAX)
        && fits(c.max, MAXIMUM_MIN, MAXIMUM_MAX)
    {
        Ok(())
    } else {
        Err(invalid("chunk sizes outside the FastCDC-2020 limits"))
    }
}

/// A scanned entry and its place in the snapshot.
struct Node {
    tree: PathBuf,
    scan: scan::Entry,
}

impl Node {
    fn write(&self, out: &mut Sorter) -> io::Result<()> {
        let path = self.scan.path.as_os_str().as_bytes();
        let mut row = u32::try_from(path.len())
            .map_err(io::Error::other)?
            .to_le_bytes()
            .to_vec();
        row.extend_from_slice(path);
        serde_json::to_writer(&mut row, &self.scan)?;
        out.push(self.tree.as_os_str().as_bytes(), &row)
    }

    fn read((tree, mut row): KeyValue) -> io::Result<Self> {
        let short = || invalid("damaged row in a temporary file");
        let len = *row.first_chunk::<4>().ok_or_else(short)?;
        let end = 4 + u32::from_le_bytes(len) as usize;
        let mut scan: scan::Entry = serde_json::from_slice(row.get(end..).ok_or_else(short)?)?;
        row.truncate(end);
        row.drain(..4);
        scan.path = OsString::from_vec(row).into();
        Ok(Self {
            tree: OsString::from_vec(tree).into(),
            scan,
        })
    }
}

/// Everything the scan found, in the order of the snapshot. It does not stay
/// in memory.
struct Nodes {
    rows: Sorted,
    count: u64,
    bytes: u64,
    /// How many names each file has here, for those with more than one.
    names: HashMap<FileId, u32>,
    /// Hashes of the paths on disk, sorted. With two paths of one hash the
    /// cache can keep a file that is gone, which harms nothing.
    seen: Vec<u64>,
}

type FileId = (u64, u64);

fn file_id(scan: &scan::Entry) -> FileId {
    (scan.stamp.device, scan.stamp.inode)
}

fn path_hash(path: &std::ffi::OsStr) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.as_bytes().hash(&mut hasher);
    hasher.finish()
}

impl Nodes {
    fn new(rows: Sorter) -> io::Result<Self> {
        let mut nodes = Self {
            rows: rows.finish()?,
            count: 0,
            bytes: 0,
            names: HashMap::new(),
            seen: Vec::new(),
        };
        let mut names = HashMap::new();
        for node in unique(nodes.rows.iter()?) {
            let node = node?;
            nodes.count += 1;
            nodes.seen.push(path_hash(node.scan.path.as_os_str()));
            if node.scan.kind == ScanKind::File {
                nodes.bytes += node.scan.stamp.size;
                if node.scan.links > 1 {
                    *names.entry(file_id(&node.scan)).or_insert(0) += 1;
                }
            }
        }
        names.retain(|_, count| *count > 1);
        nodes.names = names;
        nodes.seen.sort_unstable();
        Ok(nodes)
    }
}

/// Of two finds of a directory the first one stays.
fn unique(rows: Rows<'_>) -> impl Iterator<Item = io::Result<Node>> {
    let mut last = None;
    rows.filter_map(move |row| match row {
        Ok(row) if last.as_ref() == Some(&row.0) => None,
        Ok(row) => {
            last = Some(row.0.clone());
            Some(Node::read(row))
        }
        Err(error) => Some(Err(error)),
    })
}

enum Plan {
    Skip,
    /// Another name of a file that came before.
    Link,
    Cached(Cached),
    /// Read by the workers, attributes only or with the content.
    Read(Option<Content>),
    /// As `Read`, with the content known from the cache.
    Refresh(Cached),
}

/// An entry with what the workers do for it.
struct Planned {
    node: Node,
    plan: Plan,
    cost: u64,
}

/// An entry that may still lack the ID of its part.
struct Waiting {
    entry: Entry,
    /// What the files cache can remember: the file and its stamp.
    cache: Option<(PathBuf, Stamp)>,
    /// The number of the last part of this run that has to land first.
    needs: Option<usize>,
}

/// When a backup records its progress. Only tests use other values.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub every: Duration,
    /// Work at least this many times as long as the last checkpoint took. Each
    /// lists all entries so far, which can be many.
    pub share: u32,
    /// Risk up to one part in this many of the time spent so far. A long backup
    /// then does not leave thousands of checkpoints.
    pub risk: u32,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(5),
            share: 20,
            risk: 100,
        }
    }
}

/// Threads that encode and publish parts. More need more temporary space.
const PUBLISHERS: usize = 4;
/// Bytes of chunks that are read at the same time.
const BATCH: usize = 32 << 20;
/// Entries that may wait before the next part has to wait too.
const MAX_WAITING: usize = 50_000;

type Publish = Box<dyn FnMut(SealedPart) -> io::Result<()>>;
type Writer = PartWriter<Publish>;

struct Run<'a, S: Store> {
    repo: &'a Repository<S>,
    reader: Reader<'a>,
    /// `None` in a dry run.
    writer: Option<Writer>,
    snap: SnapshotWriter<'a, S>,
    sealed: Rc<RefCell<Vec<SealedPart>>>,
    index: &'a mut dyn DedupIndex,
    names: Option<Names>,
    /// Entries that are done, in the order of the snapshot.
    entries: EntryList,
    waiting: VecDeque<Waiting>,
    /// IDs of the parts of this run, by their number.
    landed: Vec<String>,
    cache: Option<&'a FilesCache>,
    started: Time,
    /// What the files cache gets with the next checkpoint or after the commit.
    remembered: Sorter,
    /// What it could not take so far, because another backup writes to it.
    postponed: Vec<Sorted>,
    pace: Pace,
    begun: Instant,
    /// When the next checkpoint may come.
    due: Instant,
    /// How many parts the last checkpoint lists of this run.
    recorded: usize,
    names_of: &'a HashMap<FileId, u32>,
    /// The first name of each file with several.
    primaries: HashMap<FileId, Entry>,
    /// The next number of a file with several names.
    group: u64,
    /// For a standalone snapshot.
    fresh: Option<Fresh>,
    /// The entries still have to be put in order, so there are no checkpoints.
    loose: bool,
    /// Directories above what streams gave.
    made: HashSet<PathBuf>,
    /// Takes parts to the threads that encode and publish them.
    publisher: Option<mpsc::Sender<Sealed>>,
    /// How many parts can be there at the same time.
    lanes: usize,
    /// Parts on their way, in the order of their making.
    flights: VecDeque<(mpsc::Receiver<io::Result<NewPart>>, Filling)>,
    /// The part that the writer fills.
    current: Filling,
    listed: HashSet<String>,
    counters: Counters,
    warnings: Vec<Warning>,
    /// IDs and sizes of new parts that nobody was told of yet.
    news: Vec<(String, u64)>,
    /// How much of the file at work is done.
    partial: u64,
}

/// A sealed part and where to say what became of it.
type Sealed = (SealedPart, mpsc::Sender<io::Result<NewPart>>);

/// What is known of a part before it has its ID.
#[derive(Default)]
struct Filling {
    number: usize,
    whole: HashMap<MemberKey, (PathBuf, Span)>,
    chunks: HashMap<String, Span>,
}

impl Filling {
    /// Stands for the ID in locations. No ID starts like this.
    fn name(&self) -> String {
        format!("#{}", self.number)
    }
}

impl<S: Store> Run<'_, S> {
    /// Publish parts the writer sealed. Call right after any write that may
    /// have rolled over, before registering the new member.
    fn drain(&mut self) -> io::Result<()> {
        let parts: Vec<SealedPart> = self.sealed.borrow_mut().drain(..).collect();
        debug_assert!(parts.len() <= 1);
        for part in parts {
            self.land_ready()?;
            // Each has temporary files as large as itself.
            // Small files make parts with very many entries, which wait in
            // memory for the ID of their part.
            while self.flights.len() >= self.lanes
                || (self.waiting.len() > MAX_WAITING && !self.flights.is_empty())
            {
                self.land()?;
            }
            let (sender, stored) = mpsc::channel();
            let publisher = self.publisher.as_ref().expect("it lasts while parts come");
            publisher
                .send((part, sender))
                .map_err(|_| io::Error::other("no thread publishes parts"))?;
            let next = Filling {
                number: self.current.number + 1,
                ..Filling::default()
            };
            let filled = std::mem::replace(&mut self.current, next);
            self.flights.push_back((stored, filled));
        }
        Ok(())
    }

    /// List the parts that are there by now, without waiting for others.
    fn land_ready(&mut self) -> io::Result<()> {
        while let Some((stored, _)) = self.flights.front()
            && let Ok(stored) = stored.try_recv()
        {
            let (_, filled) = self.flights.pop_front().expect("it is there");
            self.landed(stored?, filled)?;
        }
        Ok(())
    }

    /// Wait for the oldest part on its way, and list it.
    fn land(&mut self) -> io::Result<()> {
        let Some((stored, filled)) = self.flights.pop_front() else {
            return Ok(());
        };
        let stored = stored
            .recv()
            .map_err(|_| io::Error::other("a part was not published"))??;
        self.landed(stored, filled)
    }

    fn landed(&mut self, stored: NewPart, filled: Filling) -> io::Result<()> {
        let part = self.snap.list_part(stored)?;
        self.listed.insert(part.id.clone());
        debug_assert_eq!(self.landed.len(), filled.number);
        self.landed.push(part.id.clone());
        self.settle()?;
        self.index.insert_part(&part)?;
        for (key, (member, span)) in filled.whole {
            self.index.insert_whole(key, &part.id, member, span)?;
        }
        for (id, span) in filled.chunks {
            self.index.insert_chunk(&id, &part.id, span)?;
        }
        self.counters.new_parts += 1;
        self.counters.stored_bytes += part.size + part.idx_size;
        self.news.push((part.id, part.size + part.idx_size));
        // The commit comes right after the last part.
        let last = self.writer.is_none() && self.flights.is_empty();
        if !last && Instant::now() >= self.due {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// Tell how far the backup is.
    fn progress(&mut self, reporter: &mut dyn Reporter) -> job::Result<()> {
        for (part, bytes) in self.news.drain(..) {
            reporter.report(Event::PartUploaded { part, bytes })?;
        }
        let Counters {
            logical_bytes,
            new_bytes: output,
            reused_chunks: chunks_reused,
            ..
        } = self.counters;
        let input = logical_bytes + self.partial;
        reporter.report(Event::Bytes { input, output })?;
        reporter.report(Event::Dedup {
            chunks_reused,
            bytes_saved: input.saturating_sub(output),
        })
    }

    /// Record what is done, for the case that the backup does not finish.
    fn checkpoint(&mut self) -> io::Result<()> {
        // Nothing may go on from the parts of a standalone snapshot.
        if self.recorded == self.landed.len() || self.fresh.is_some() || self.loose {
            return Ok(());
        }
        let begun = Instant::now();
        self.snap.checkpoint(&utc_now(), &mut self.entries)?;
        self.recorded = self.landed.len();
        if let Some(cache) = self.cache {
            // The next backup uses these rows only if it finds their parts.
            let rows = std::mem::take(&mut self.remembered).finish()?;
            if record(cache, &rows, self.started).is_err() {
                self.postponed.push(rows);
            }
        }
        let now = Instant::now();
        let Pace { every, share, risk } = self.pace;
        let risked = (now - self.begun).checked_div(risk).unwrap_or_default();
        self.due = now + every.max(risked).max((now - begun) * share);
        Ok(())
    }

    /// Seal the last part and wait for all.
    fn finish(&mut self, reporter: &mut dyn Reporter) -> job::Result<()> {
        self.directories()?;
        if let Some(writer) = self.writer.take() {
            writer.finish()?;
            self.drain()?;
        }
        while !self.flights.is_empty() {
            self.progress(reporter)?;
            self.land()?;
        }
        debug_assert!(self.waiting.is_empty());
        Ok(())
    }

    /// Parts of this run without an ID, the newest first.
    fn unnamed(&self) -> impl Iterator<Item = &Filling> {
        std::iter::once(&self.current).chain(self.flights.iter().rev().map(|(_, filled)| filled))
    }

    fn list(&mut self, part: &str) -> io::Result<()> {
        if self.writer.is_some() && self.listed.insert(part.to_owned()) {
            let info = self
                .index
                .part(part)?
                .ok_or_else(|| invalid("index names an unknown part"))?;
            let listed = self.snap.reference_part(info);
            listed.map_err(|error| broken_part(part, error))?;
        }
        Ok(())
    }

    fn push(
        &mut self,
        scan: &scan::Entry,
        mut entry: Entry,
        stamp: Option<Stamp>,
    ) -> io::Result<()> {
        let id = file_id(scan);
        if scan.kind == ScanKind::File && scan.links > 1 && self.names_of.contains_key(&id) {
            // Any number that no other group has.
            entry.group = Some(self.group);
            self.group += 1;
            self.primaries.insert(id, entry.clone());
        }
        let cache = stamp.map(|stamp| (scan.path.clone(), stamp));
        self.wait(entry, cache)
    }

    fn wait(&mut self, entry: Entry, cache: Option<(PathBuf, Stamp)>) -> io::Result<()> {
        // A dry run has no parts to wait for and writes nothing.
        if self.writer.is_none() {
            return Ok(());
        }
        let needs = match &entry.loc {
            Location::Whole { part, .. } => part
                .strip_prefix('#')
                .map(|number| number.parse().expect("this file made the name")),
            Location::Chunks { chunks } => self
                .unnamed()
                .find(|filled| chunks.iter().any(|id| filled.chunks.contains_key(id)))
                .map(|filled| filled.number),
        };
        self.waiting.push_back(Waiting {
            entry,
            cache,
            needs,
        });
        self.settle()
    }

    /// Put away the entries up to the first whose part is not there yet.
    fn settle(&mut self) -> io::Result<()> {
        while let Some(Waiting { entry, needs, .. }) = self.waiting.front_mut() {
            if let Some(number) = *needs {
                let Some(id) = self.landed.get(number) else {
                    return Ok(());
                };
                if let Location::Whole { part, .. } = &mut entry.loc {
                    part.clone_from(id);
                }
            }
            let Waiting { entry, cache, .. } = self.waiting.pop_front().expect("it is there");
            self.entries.push(&entry)?;
            if let Some((path, stamp)) = cache {
                let mut row = serde_json::to_vec(&stamp)?;
                row.push(b'\n');
                let cached = Cached {
                    attributes: Attributes::of(&entry),
                    b3: entry.b3,
                    size: entry.size,
                    loc: entry.loc,
                    sparse: entry.sparse,
                };
                serde_json::to_writer(&mut row, &cached)?;
                self.remembered.push(path.as_os_str().as_bytes(), &row)?;
            }
        }
        Ok(())
    }

    /// Find or write a whole member. The part in its location is empty while
    /// it is still being filled.
    fn whole(
        &mut self,
        key: MemberKey,
        b3: &str,
        tree: &Path,
        meta: Metadata,
        data: &[u8],
        links: &[PathBuf],
    ) -> io::Result<Location> {
        if self.fresh.is_some() && self.writer.is_some() {
            let device = key.device;
            return Ok(self
                .append_fresh(tree, key.kind, device, meta, data, links)?
                .0);
        }
        let fresh = self.fresh.is_some();
        let unnamed = self.unnamed().filter(|_| !fresh).find_map(|filled| {
            let (member, _) = filled.whole.get(&key)?;
            Some(Location::Whole {
                part: filled.name(),
                member: ByteName(member.clone()),
            })
        });
        if let Some(found) = unnamed {
            self.counters.reused_members += 1;
            return Ok(found);
        }
        if !fresh && let Some(found) = self.index.whole(&key)? {
            self.list(&found.part)?;
            self.counters.reused_members += 1;
            return Ok(Location::Whole {
                part: found.part,
                member: ByteName(found.member),
            });
        }
        self.counters.new_bytes += data.len() as u64;
        let Some(writer) = &mut self.writer else {
            let span = Span {
                offset: 0,
                length: data.len() as u64,
            };
            self.current.whole.insert(key, (tree.to_owned(), span));
            return Ok(Location::Whole {
                part: self.current.name(),
                member: ByteName(tree.to_owned()),
            });
        };
        let mut name = tree.to_owned();
        // A tar can have a file twice, and a part cannot.
        for n in 2.. {
            if !self.loose || !writer.contains(&name) {
                break;
            }
            name = tree.to_owned();
            name.as_mut_os_string().push(format!("~{n}"));
        }
        let record = writer.append_known(&name, meta, data, &key.id, b3)?;
        self.drain()?;
        let span = Span {
            offset: record.data_offset,
            length: record.length,
        };
        self.current
            .whole
            .insert(key, (record.member.clone(), span));
        Ok(Location::Whole {
            part: self.current.name(),
            member: ByteName(record.member),
        })
    }

    /// The metadata from the scan and what the workers added to it.
    fn metadata(&mut self, scan: &scan::Entry, kind: Kind, attributes: Metadata) -> Metadata {
        let mut meta = Metadata {
            kind,
            mode: scan.mode,
            uid: scan.uid,
            gid: scan.gid,
            mtime_ns: nanos(scan.stamp.mtime),
            ..attributes
        };
        if let Some(names) = &mut self.names {
            names.fill(&mut meta);
        }
        if meta.kind != Kind::Directory {
            meta.acl_default = None;
        }
        meta
    }

    /// An entry without content.
    fn special(&mut self, node: &Node, kind: Kind, attributes: Metadata) -> io::Result<()> {
        let meta = self.metadata(&node.scan, kind, attributes);
        if let Some(entry) = self.contentless(&node.tree, meta)? {
            self.push(&node.scan, entry, None)?;
        }
        Ok(())
    }

    /// Store an entry without content. A standalone snapshot gets its
    /// directories at the end, so there is no entry yet.
    fn contentless(&mut self, tree: &Path, meta: Metadata) -> io::Result<Option<Entry>> {
        let (kind, device, bytes): (_, _, &[u8]) = match &meta.kind {
            Kind::Directory => (EntryType::Dir, None, b""),
            Kind::Symlink(target) => (EntryType::Symlink, None, target.as_os_str().as_bytes()),
            Kind::Fifo => (EntryType::Fifo, None, b""),
            Kind::Char { major, minor } => (EntryType::Char, Some((*major, *minor)), b""),
            Kind::Block { major, minor } => (EntryType::Block, Some((*major, *minor)), b""),
            Kind::File | Kind::Hardlink(_) => return Err(invalid("a file has content")),
        };
        let key = MemberKey {
            kind,
            device,
            id: hex(self.repo.id_hasher().update(bytes).finalize()),
        };
        let b3 = hex(blake3::hash(bytes));
        if kind == EntryType::Dir && self.writer.is_some() && self.fresh.is_some() {
            self.postpone(tree, meta, b3)?;
            return Ok(None);
        }
        let loc = self.whole(key, &b3, tree, meta.clone(), b"", &[])?;
        Ok(Some(Entry::new(tree.to_owned(), meta, 0, b3, loc, None)))
    }

    /// A file whose content the repository already has, as the cache says.
    fn cached(&mut self, node: &Node, cached: Cached, fresh: Option<Metadata>) -> io::Result<()> {
        match &cached.loc {
            Location::Whole { part, .. } => self.list(part)?,
            Location::Chunks { chunks } => {
                for id in chunks {
                    let (part, _) = self
                        .index
                        .chunk(id)?
                        .ok_or_else(|| invalid("cached chunk vanished from the index"))?;
                    self.list(&part)?;
                }
            }
        }
        let refreshed = fresh.is_some();
        let meta = self.metadata(&node.scan, Kind::File, fresh.unwrap_or_default());
        let size = cached.size;
        let mut entry = Entry::new(node.tree.clone(), meta, size, cached.b3, cached.loc, None);
        entry.sparse = cached.sparse;
        if !refreshed {
            cached.attributes.put(&mut entry);
        }
        self.counters.logical_bytes += size;
        if refreshed {
            self.counters.cache_metadata_only += 1;
        } else {
            self.counters.cache_unchanged += 1;
        }
        self.push(&node.scan, entry, refreshed.then_some(node.scan.stamp))
    }

    /// Store one file. False means it kept changing and was left out.
    fn file(
        &mut self,
        node: &Node,
        content: Content,
        hashed: Stable<Hashed>,
        attributes: Metadata,
        retry: bool,
        reporter: &mut dyn Reporter,
    ) -> io::Result<bool> {
        let mut changed = hashed.changed_during_read;
        let stamp = hashed.stamp;
        let mut len = hashed.value.len();
        let links = self.links(&node.scan);
        let mut meta = self.metadata(&node.scan, Kind::File, attributes);
        if !content.special {
            // The time that goes with these bytes.
            meta.mtime_ns = nanos(stamp.mtime);
        }
        let logical_size = len;
        let sparse = |extents: Option<Vec<Range<u64>>>| {
            extents.map(|extents| Sparse {
                logical_size,
                extents,
            })
        };
        let (b3, loc) = match hashed.value {
            Hashed::Whole {
                b3,
                id,
                data,
                extents,
            } => {
                let key = MemberKey {
                    kind: EntryType::File,
                    device: None,
                    id,
                };
                meta.sparse = sparse(extents);
                let loc = self.whole(key, &b3, &node.tree, meta.clone(), &data, &links)?;
                (b3, loc)
            }
            Hashed::Chunked { b3, extents, .. }
                if self.fresh.is_some() && self.writer.is_some() =>
            {
                meta.sparse = sparse(extents);
                let Some(stored) = self.large(node, content, &mut meta, &b3, len, &links)? else {
                    return Ok(false);
                };
                changed |= stored.b3 != b3;
                len = stored.length;
                (stored.b3, stored.loc)
            }
            Hashed::Chunked {
                b3,
                chunks,
                extents,
                ..
            } => {
                let found = self.chunks(&node.scan.path, content, &chunks, reporter);
                self.partial = 0;
                if !found? {
                    if retry && let Ok(again) = self.reader.content(&node.scan.path, content) {
                        return self.file(node, content, again, meta, false, reporter);
                    }
                    self.warnings.push(Warning::ChangedDuringRead {
                        path: node.scan.path.clone(),
                        stored: false,
                    });
                    return Ok(false);
                }
                meta.sparse = sparse(extents);
                let chunks = chunks.into_iter().map(|chunk| chunk.id).collect();
                (b3, Location::Chunks { chunks })
            }
        };
        self.counters.logical_bytes += len;
        self.counters.read_files += 1;
        self.counters.read_bytes += len;
        let entry = Entry::new(node.tree.clone(), meta, len, b3, loc, None);
        let stamp = (!changed && !content.special).then_some(stamp);
        self.push(&node.scan, entry, stamp)?;
        if changed {
            self.warnings.push(Warning::ChangedDuringRead {
                path: node.scan.path.clone(),
                stored: true,
            });
        }
        Ok(true)
    }

    /// Another name of a file. False means its first name was left out.
    fn link(&mut self, node: &Node) -> io::Result<bool> {
        let Some(first) = self.primaries.get(&file_id(&node.scan)) else {
            return Ok(false);
        };
        let mut entry = first.clone();
        entry.kind = EntryType::Hardlink;
        entry.target = Some(first.path.clone());
        entry.path = ByteName(node.tree.clone());
        self.wait(entry, None)?;
        Ok(true)
    }

    /// Make sure every chunk is stored or reachable. False means a chunk's
    /// bytes no longer match the hash taken earlier, so the file changed.
    fn chunks(
        &mut self,
        path: &Path,
        content: Content,
        chunks: &[Chunk],
        reporter: &mut dyn Reporter,
    ) -> io::Result<bool> {
        let mut file = None;
        let mut batch: Vec<&Chunk> = Vec::new();
        let mut size = 0;
        for chunk in chunks {
            if batch.iter().any(|other| other.id == chunk.id) {
                self.counters.reused_chunks += 1;
                continue;
            }
            if self.has_chunk(&chunk.id, chunk.len)? {
                continue;
            }
            if file.is_none() {
                match open_for_backup(path, content.special) {
                    Ok(opened) => file = Some(opened),
                    Err(_) => return Ok(false),
                }
            }
            size += chunk.len;
            batch.push(chunk);
            if size >= BATCH {
                if !self.store_chunks(file.as_ref().expect("it is open"), &batch)? {
                    return Ok(false);
                }
                batch.clear();
                size = 0;
                self.partial = chunk.offset + chunk.len as u64;
                self.progress(reporter).map_err(io::Error::other)?;
            }
        }
        match &file {
            Some(file) => self.store_chunks(file, &batch),
            None => Ok(true),
        }
    }

    /// Whether nothing is left to do for a chunk: this run or the repository
    /// has it, or it is a dry run. Otherwise it is counted as new.
    fn has_chunk(&mut self, id: &str, len: usize) -> io::Result<bool> {
        if self.unnamed().any(|filled| filled.chunks.contains_key(id)) {
            self.counters.reused_chunks += 1;
            return Ok(true);
        }
        if let Some((part, _)) = self.index.chunk(id)? {
            self.list(&part)?;
            self.counters.reused_chunks += 1;
            return Ok(true);
        }
        self.counters.new_chunks += 1;
        self.counters.new_bytes += len as u64;
        if self.writer.is_some() {
            return Ok(false);
        }
        let span = Span {
            offset: 0,
            length: len as u64,
        };
        self.current.chunks.insert(id.to_owned(), span);
        Ok(true)
    }

    fn append_chunk(
        &mut self,
        data: &[u8],
        id: &blake3::Hash,
        b3: &blake3::Hash,
    ) -> io::Result<()> {
        let writer = self.writer.as_mut().expect("a dry run stores nothing");
        let record = writer.append_known_chunk(data, id, b3)?;
        self.drain()?;
        let span = Span {
            offset: record.data_offset,
            length: record.length,
        };
        self.current.chunks.insert(record.id, span);
        Ok(())
    }

    /// Read chunks again on several threads, and write those that still have
    /// their ID.
    fn store_chunks(&mut self, file: &File, chunks: &[&Chunk]) -> io::Result<bool> {
        let hasher = self.repo.id_hasher();
        let keyed = self.reader.keyed;
        let read = |chunk: &&Chunk| {
            let mut data = vec![0; chunk.len];
            file.read_exact_at(&mut data, chunk.offset).ok()?;
            let id = hasher.clone().update(&data).finalize();
            let b3 = if keyed { blake3::hash(&data) } else { id };
            (hex(id) == chunk.id).then_some((data, id, b3))
        };
        let batch: Vec<_> = chunks.par_iter().map(read).collect();
        for chunk in batch {
            let Some((data, id, b3)) = chunk else {
                return Ok(false);
            };
            self.append_chunk(&data, &id, &b3)?;
        }
        Ok(true)
    }

    fn failures_since(&self, start: usize) -> usize {
        self.warnings[start..]
            .iter()
            .filter(|warning| warning.is_failure())
            .count()
    }

    fn notes(&mut self, node: &Node, notes: Vec<String>) {
        self.warnings
            .extend(notes.into_iter().map(|message| Warning::Attribute {
                path: node.scan.path.clone(),
                message,
            }));
    }
}

pub(crate) fn now() -> Time {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Time {
        secs: d.as_secs() as i64,
        nanos: d.subsec_nanos(),
    }
}

/// Everything below the sources, sorted by place in the snapshot, with the
/// directories that lead to them.
fn scan_sources(
    spec: &BackupSpec,
    scanner: &dyn Scanner,
    warnings: &mut Vec<Warning>,
    reporter: &mut dyn Reporter,
) -> job::Result<Nodes> {
    let mut sources = spec.sources.clone();
    sources.sort_by(|a, b| a.tree.cmp(&b.tree));
    sources.dedup();
    // A source inside another is scanned with it, unless it can be on a file
    // system that the other one does not enter.
    let mut kept: Vec<Source> = Vec::new();
    for source in sources {
        if spec.scan.one_file_system
            || !kept.iter().any(|outer| {
                source.tree.strip_prefix(&outer.tree).is_ok_and(|rest| {
                    outer.disk.join(rest) == source.disk
                        && outer.from.as_ref().map(|from| from.join(rest)) == source.from
                })
            })
        {
            kept.push(source);
        }
    }
    let mut nodes = Sorter::new();
    let mut found = false;
    let (mut files, mut bytes) = (0, 0);
    let mut last = Instant::now();
    let places = Places::new(&kept)?;
    for source in &kept {
        let mut stopped = Ok(());
        let root = source.from.as_ref().unwrap_or(&source.disk);
        let outside = |path: &Path| {
            let rest = path
                .strip_prefix(root)
                .expect("scan stays under the source");
            join(&source.disk, rest)
        };
        let device = places.of(&source.disk).map(|(place, _)| place.device);
        let empty_inode = match &source.from {
            Some(from) => fs_snapshot::empty_inode(from)?,
            None => None,
        };
        let options = match &source.from {
            Some(from) => frozen_options(&spec.scan, source, from, device)?,
            None => spec.scan.clone(),
        };
        let result = scanner.scan(root, &options, &mut |item| {
            match item {
                Item::Entry(mut scan) => {
                    let rest = scan
                        .path
                        .strip_prefix(root)
                        .expect("scan stays under the source");
                    let tree = join(&source.tree, rest);
                    if let Some(device) = device.filter(|_| source.from.is_some()) {
                        // A subvolume inside is only an empty directory here.
                        let empty = scan.kind == ScanKind::Directory
                            && empty_inode == Some(scan.stamp.inode);
                        let other = kept
                            .iter()
                            .any(|other| other.tree == tree && other != source);
                        if other {
                            return ControlFlow::Continue(());
                        }
                        let own = rest
                            .file_name()
                            .is_some_and(|name| name.as_bytes().starts_with(OWN));
                        if empty && own {
                            return ControlFlow::Continue(());
                        }
                        scan.path = join(&source.disk, rest);
                        scan.stamp.device = device;
                        if empty && !spec.scan.one_file_system {
                            warnings.push(Warning::Skipped {
                                path: scan.path.clone(),
                                reason: fs_snapshot::NOT_INSIDE,
                            });
                        }
                    }
                    if scan.kind == ScanKind::File {
                        files += 1;
                        bytes += scan.stamp.size;
                    }
                    if !tree.as_os_str().is_empty()
                        && let Err(error) = (Node { tree, scan }).write(&mut nodes)
                    {
                        stopped = Err(error.into());
                        return ControlFlow::Break(());
                    }
                }
                Item::Error { path, error } => warnings.push(Warning::Unreadable {
                    path: outside(&path),
                    error: error.to_string(),
                }),
            }
            if last.elapsed() >= TICK {
                last = Instant::now();
                stopped = reporter.report(Event::Scan { files, bytes });
                if stopped.is_err() {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        });
        stopped?;
        match result {
            Ok(()) => found = true,
            Err(error) => warnings.push(Warning::Unreadable {
                path: source.disk.clone(),
                error: error.to_string(),
            }),
        }
        // A symlink on the way to the source is a directory in the snapshot.
        let above = source.tree.ancestors().zip(source.disk.ancestors()).skip(1);
        for (tree, disk) in above.take_while(|(tree, _)| !tree.as_os_str().is_empty()) {
            let real = disk.canonicalize()?;
            let node = Node {
                tree: tree.to_owned(),
                scan: scan::followed(&real)?,
            };
            node.write(&mut nodes)?;
        }
    }
    reporter.report(Event::Scan { files, bytes })?;
    if !found {
        let reason = warnings.first().map(ToString::to_string);
        return Err(Error::invalid_request(format!(
            "there is nothing to back up{}",
            reason
                .map(|reason| format!(": {reason}"))
                .unwrap_or_default()
        )));
    }
    Ok(Nodes::new(nodes)?)
}

const OWN: &[u8] = fs_snapshot::NAME.as_bytes();

/// How to scan a source in a snapshot of its file system.
fn frozen_options(
    options: &ScanOptions,
    source: &Source,
    from: &Path,
    device: Option<u64>,
) -> io::Result<ScanOptions> {
    let mut options = options.clone();
    options.filter = options.filter.map(|inner| {
        Arc::new(Outside {
            inner,
            disk: source.disk.clone(),
            from: from.to_owned(),
        }) as _
    });
    // The same directory has another device in there.
    let inside = from.symlink_metadata()?.dev();
    let also: Vec<_> = options
        .skip
        .iter()
        .filter(|(on, _)| Some(*on) == device)
        .map(|(_, inode)| (inside, *inode))
        .collect();
    options.skip.extend(also);
    Ok(options)
}

/// Back up the sources into a new snapshot.
///
/// `index` must already hold what may be reused (see `dedup::load_snapshot`);
/// it also learns everything this run writes. With a files `cache`,
/// unchanged files are not read at all. `check` runs right before the
/// snapshot is committed and can still prevent that.
pub fn backup<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    scanner: &dyn Scanner,
    cache: Option<&FilesCache>,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let started = now();
    let mut warnings = Vec::new();
    reporter.report(Event::Phase(Phase::Scanning))?;
    let nodes = scan_sources(spec, scanner, &mut warnings, reporter)?;
    let work = Work {
        started,
        warnings,
        nodes,
        feed: None,
        also: Vec::new(),
    };
    carry_out(repo, spec, work, cache, index, reporter, check)
}

/// Back up the sources, and then what applications give. `trees` says where in
/// the snapshot that is.
#[expect(clippy::too_many_arguments)]
pub(crate) fn backup_with<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    scanner: &dyn Scanner,
    cache: Option<&FilesCache>,
    trees: Vec<PathBuf>,
    pieces: Vec<Piece>,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let mut work = Work::fed(Box::new(|run, reporter| run.pieces(pieces, reporter)))?;
    work.also = trees;
    if !spec.sources.is_empty() {
        reporter.report(Event::Phase(Phase::Scanning))?;
        work.nodes = scan_sources(spec, scanner, &mut work.warnings, reporter)?;
    }
    carry_out(repo, spec, work, cache, index, reporter, check)
}

/// Back up what a stream gives as one file. Of the sources in `spec` only
/// the names are used, which go into the snapshot.
pub fn backup_stream<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    stream: Stream,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let work = Work::fed(Box::new(|run, reporter| run.stream(stream, reporter)))?;
    carry_out(repo, spec, work, None, index, reporter, check)
}

/// Gives a run what does not come from a scan.
type Feed<'a, S> = dyn FnOnce(&mut Run<'_, S>, &mut dyn Reporter) -> job::Result<()> + 'a;

/// What there is to back up: files or what a feed gives.
struct Work<'a, S: Store> {
    started: Time,
    warnings: Vec<Warning>,
    nodes: Nodes,
    /// Comes after the files.
    feed: Option<Box<Feed<'a, S>>>,
    /// Places in the snapshot that what the feed gives has.
    also: Vec<PathBuf>,
}

impl<'a, S: Store> Work<'a, S> {
    fn fed(feed: Box<Feed<'a, S>>) -> io::Result<Self> {
        Ok(Self {
            started: now(),
            warnings: Vec::new(),
            nodes: Nodes::new(Sorter::new())?,
            feed: Some(feed),
            also: Vec::new(),
        })
    }
}

fn carry_out<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    work: Work<'_, S>,
    cache: Option<&FilesCache>,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let Work {
        started,
        warnings,
        nodes,
        feed,
        also,
    } = work;
    let chunking = repo.config().chunking.clone();
    check_chunking(&chunking)?;

    let mut paths: Vec<_> = spec
        .sources
        .iter()
        .map(|source| ByteName(source.disk.clone()))
        .chain(also.iter().map(|tree| ByteName(Path::new("/").join(tree))))
        .collect();
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths.dedup();
    let snap = repo.begin(SnapshotInfo {
        snapshot_id: SnapshotId::new(&spec.time)?,
        time: spec.time.clone(),
        host: spec.host.clone(),
        user: spec.user.clone(),
        paths,
        tags: spec.tags.clone(),
        description: spec.description.clone(),
        parent: spec.parent.clone(),
        program: spec.program.clone(),
        standalone: spec.standalone,
    })?;

    let sealed = Rc::new(RefCell::new(Vec::new()));
    let queue = Rc::clone(&sealed);
    let publish: Publish = Box::new(move |part| {
        queue.borrow_mut().push(part);
        Ok(())
    });
    let hasher = repo.id_hasher();
    let keyed = hasher.finalize() != blake3::hash(b"");
    let places = Places::new(&spec.sources)?;
    let reader = || Reader {
        places: &places,
        chunking: &chunking,
        hasher: hasher.clone(),
        keyed,
    };
    let mut run = Run {
        repo,
        reader: reader(),
        writer: if spec.dry_run {
            None
        } else {
            let writer = repo.part_writer(publish)?;
            Some(if spec.standalone {
                writer.with_large_members()
            } else {
                writer
            })
        },
        snap,
        sealed,
        index,
        names: (!spec.numeric_ids).then(Names::default),
        entries: EntryList::new(),
        waiting: VecDeque::new(),
        landed: Vec::new(),
        cache,
        started,
        remembered: Sorter::new(),
        postponed: Vec::new(),
        pace: spec.pace,
        begun: Instant::now(),
        due: Instant::now() + spec.pace.every,
        recorded: 0,
        names_of: &nodes.names,
        primaries: HashMap::new(),
        group: 0,
        fresh: spec.standalone.then(|| Fresh::new(&nodes)).transpose()?,
        loose: false,
        made: HashSet::new(),
        publisher: None,
        lanes: 0,
        flights: VecDeque::new(),
        current: Filling::default(),
        listed: HashSet::new(),
        counters: Counters::default(),
        warnings,
        news: Vec::new(),
        partial: 0,
    };

    reporter.report(Event::Phase(Phase::Compressing))?;
    let known = feed.is_none();
    reporter.report(Event::Totals {
        entries: known.then_some(nodes.count),
        bytes: known.then_some(nodes.bytes),
    })?;
    let threads = match spec.scan.threads {
        0 => thread::available_parallelism().map_or(4, |n| n.get()),
        n => n,
    };
    let mut planner = Planner {
        nodes: unique(nodes.rows.iter()?),
        held: None,
        cache,
        read_special: spec.read_special,
        threshold: chunking.threshold,
        firsts: HashSet::new(),
        known: HashMap::new(),
        ahead: VecDeque::new(),
        waiting: 0,
        started: 0,
    };
    thread::scope(|scope| {
        let mut pool = Pool::new(scope, threads, reader);
        let (publisher, parts) = mpsc::channel::<Sealed>();
        let parts = Arc::new(Mutex::new(parts));
        run.publisher = Some(publisher);
        run.lanes = threads.clamp(1, PUBLISHERS);
        // An upload can take long, and has to end when the job does.
        let token = cancel::current().unwrap_or_default();
        for _ in 0..run.lanes {
            let (parts, token) = (Arc::clone(&parts), token.clone());
            scope.spawn(move || {
                cancel::scope(&token, || {
                    loop {
                        // The lock ends with this statement.
                        let next = parts.lock().unwrap().recv();
                        let Ok((part, sender)) = next else { break };
                        let _ = sender.send(repo.store_part(part));
                    }
                });
            });
        }
        let mut stored = store(&mut run, nodes.count, &mut planner, &mut pool, reporter);
        if let Some(feed) = feed {
            stored = stored.and_then(|()| feed(&mut run, reporter));
        }
        let outcome = stored
            .and_then(|()| run.finish(reporter))
            .and_then(|()| run.arrange(reporter))
            .and_then(|()| reporter.cancelled());
        // Whatever error came first because of it.
        let outcome = outcome.map_err(|error| reporter.cancelled().err().unwrap_or(error));
        if outcome
            .as_ref()
            .is_err_and(|error| *error.kind() == ErrorKind::Cancelled)
        {
            // Someone waits for the end, so parts on their way are given up.
            // Without a checkpoint the next backup only has more to do.
            let _ = run.land_ready();
            let _ = run.checkpoint();
        }
        // Without these the threads end.
        drop(pool);
        run.publisher = None;
        outcome
    })?;
    // The one before can be older than what was stored last.
    run.progress(reporter)?;
    reporter.report(Event::Phase(Phase::FinalizingArchive))?;
    let Run {
        snap,
        index,
        entries,
        remembered,
        postponed,
        counters,
        warnings,
        ..
    } = run;
    if spec.dry_run {
        reporter.report(Event::Estimated(Estimate {
            files: counters.files,
            bytes: counters.logical_bytes,
            read_files: counters.read_files,
            read_bytes: counters.read_bytes,
            new_bytes: counters.new_bytes,
        }))?;
        return Ok(Report {
            snapshot: None,
            counters,
            warnings,
        });
    }

    check()?;
    reporter.cancelled()?;
    let snapshot = snap.commit(entries)?;
    // Only now may the index keep what this run added: the snapshot lists it.
    // The backup is done, and a cache that cannot be written does not undo it.
    // The next backup reads what is missing from the repository.
    let _ = index.committed(&snapshot).and_then(|()| index.commit());
    if let Some(cache) = cache {
        let _ = remember(cache, spec, &nodes.seen, remembered, postponed, started);
    }
    reporter.report(Event::SnapshotCommitted {
        snapshot: snapshot.snapshot_id.as_str().to_owned(),
    })?;
    Ok(Report {
        snapshot: Some(snapshot),
        counters,
        warnings,
    })
}

/// Decides what to do with each entry, a bounded way ahead of the writer.
struct Planner<'a, I> {
    nodes: I,
    /// An entry that had no room yet.
    held: Option<(Planned, Option<Task>)>,
    cache: Option<&'a FilesCache>,
    read_special: bool,
    threshold: u64,
    /// Files with several names that came by.
    firsts: HashSet<FileId>,
    known: HashMap<String, bool>,
    ahead: VecDeque<Planned>,
    /// Bytes of content that are or will be in memory.
    waiting: u64,
    started: u64,
}

impl<I: Iterator<Item = io::Result<Node>>> Planner<'_, I> {
    fn next(&mut self, index: &dyn DedupIndex, pool: &Pool) -> io::Result<Option<Planned>> {
        // Many at once, so that one read transaction covers many lookups.
        if self.ahead.len() <= WINDOW / 2 && self.waiting <= BUDGET / 2 {
            let reading = self.cache.map(FilesCache::reading).transpose()?;
            while self.ahead.len() < WINDOW {
                let next = match self.held.take() {
                    Some(held) => Some(held),
                    None => match self.nodes.next().transpose()? {
                        Some(node) => Some(self.plan(node, index)?),
                        None => None,
                    },
                };
                let Some((planned, task)) = next else { break };
                if self.waiting > 0 && self.waiting + planned.cost > BUDGET {
                    self.held = Some((planned, task));
                    break;
                }
                if let Some(task) = task {
                    pool.start(self.started, task)?;
                }
                self.started += 1;
                self.waiting += planned.cost;
                self.ahead.push_back(planned);
            }
            drop(reading);
        }
        let next = self.ahead.pop_front();
        if let Some(planned) = &next {
            self.waiting -= planned.cost;
        }
        Ok(next)
    }

    fn plan(&mut self, node: Node, index: &dyn DedupIndex) -> io::Result<(Planned, Option<Task>)> {
        let plan = self.decide(&node.scan, index)?;
        let task = match &plan {
            Plan::Skip | Plan::Link | Plan::Cached(_) => None,
            Plan::Read(content) => Some(*content),
            Plan::Refresh(_) => Some(None),
        }
        .map(|content| Task {
            path: node.scan.path.clone(),
            content,
        });
        let cost = task.as_ref().map_or(0, |task| cost(task, self.threshold));
        Ok((Planned { node, plan, cost }, task))
    }

    fn decide(&mut self, scan: &scan::Entry, index: &dyn DedupIndex) -> io::Result<Plan> {
        match scan.kind {
            ScanKind::File => {
                if scan.links > 1 && !self.firsts.insert(file_id(scan)) {
                    return Ok(Plan::Link);
                }
                let hit = match self.cache {
                    Some(cache) => cache.check(Path::new("/"), &scan.path, &scan.stamp)?,
                    None => Change::New,
                };
                let (payload, fresh) = match hit {
                    Change::Unchanged(payload) => (Some(payload), false),
                    Change::MetadataOnly(payload) => (Some(payload), true),
                    Change::New | Change::Modified => (None, false),
                };
                if let Some(cached) =
                    payload.and_then(|payload| serde_json::from_slice::<Cached>(&payload).ok())
                    && reusable(index, &cached, &mut self.known)?
                {
                    return Ok(if fresh {
                        Plan::Refresh(cached)
                    } else {
                        Plan::Cached(cached)
                    });
                }
                Ok(Plan::Read(Some(Content {
                    size: scan.stamp.size,
                    holes: scan.allocated < scan.stamp.size,
                    special: false,
                })))
            }
            ScanKind::Block { .. } if self.read_special => Ok(Plan::Read(Some(Content {
                size: u64::MAX,
                holes: false,
                special: true,
            }))),
            ScanKind::Socket => Ok(Plan::Skip),
            _ => Ok(Plan::Read(None)),
        }
    }
}

/// The writer's side: take the entries in order and store each one.
fn store<S: Store, I: Iterator<Item = io::Result<Node>>>(
    run: &mut Run<'_, S>,
    total: u64,
    planner: &mut Planner<'_, I>,
    pool: &mut Pool,
    reporter: &mut dyn Reporter,
) -> job::Result<()> {
    let mut last = Instant::now();
    let mut reported = 0;
    for warning in &run.warnings {
        // What the scan could not read, or did not find in a snapshot.
        if !matches!(warning, Warning::Attribute { .. }) {
            reporter.incomplete();
        }
        reporter.report(event(warning))?;
        reported += 1;
    }
    let mut id = 0;
    while let Some(Planned { node, plan, .. }) = planner.next(&*run.index, pool)? {
        let node = &node;
        reporter.cancelled()?;
        let mut stored = true;
        // Files that the cache knows go by too fast to name each one.
        let quiet = matches!(plan, Plan::Cached(_) | Plan::Skip);
        if !quiet {
            reporter.report(Event::EntryStarted {
                id,
                path: node.scan.path.clone().into(),
                size: (node.scan.kind == ScanKind::File).then_some(node.scan.stamp.size),
            })?;
        }
        let skipped = matches!(plan, Plan::Skip);
        let mut fresh = || match pool.take(id) {
            Ok(Done {
                content,
                attributes,
                notes,
            }) => Ok(Some((content, attributes, notes))),
            Err(error) => {
                // Then this is why, and not something about the file.
                cancel::check()?;
                run.warnings.push(Warning::Unreadable {
                    path: node.scan.path.clone(),
                    error: error.to_string(),
                });
                Ok::<_, Error>(None)
            }
        };
        match plan {
            Plan::Skip => {
                stored = false;
                run.warnings.push(Warning::Skipped {
                    path: node.scan.path.clone(),
                    reason: "a socket has nothing to back up",
                });
            }
            Plan::Link => {
                stored = run.link(node)?;
                if !stored {
                    run.warnings.push(Warning::Unreadable {
                        path: node.scan.path.clone(),
                        error: "its other name could not be read".into(),
                    });
                }
            }
            Plan::Cached(cached) => run.cached(node, cached, None)?,
            Plan::Refresh(cached) => match fresh()? {
                Some((_, attributes, notes)) => {
                    run.notes(node, notes);
                    run.cached(node, cached, Some(attributes))?;
                }
                None => stored = false,
            },
            Plan::Read(content) => {
                stored = false;
                if let Some((hashed, attributes, notes)) = fresh()? {
                    run.notes(node, notes);
                    let kind = match node.scan.kind {
                        ScanKind::Directory => Some(Kind::Directory),
                        ScanKind::Fifo => Some(Kind::Fifo),
                        ScanKind::Char { major, minor } => Some(Kind::Char { major, minor }),
                        ScanKind::Block { major, minor } => Some(Kind::Block { major, minor }),
                        ScanKind::Symlink => {
                            match std::fs::read_link(run.reader.places.real(&node.scan.path)) {
                                Ok(target) => Some(Kind::Symlink(target)),
                                Err(error) => {
                                    run.warnings.push(Warning::Unreadable {
                                        path: node.scan.path.clone(),
                                        error: error.to_string(),
                                    });
                                    None
                                }
                            }
                        }
                        ScanKind::File | ScanKind::Socket => None,
                    };
                    match (hashed, content, kind) {
                        (Some(hashed), Some(content), _) => {
                            stored = run.file(node, content, hashed, attributes, true, reporter)?;
                        }
                        (_, _, Some(kind)) => {
                            run.special(node, kind, attributes)?;
                            stored = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        if stored {
            run.counters.entries += 1;
            run.counters.files += u64::from(node.scan.kind == ScanKind::File);
        }
        let failed = run.failures_since(reported) > 0;
        while let Some(warning) = run.warnings.get(reported) {
            reporter.report(event(warning))?;
            reported += 1;
        }
        let tick = last.elapsed() >= TICK || id + 1 == total;
        if !quiet || failed || tick {
            reporter.report(Event::EntryFinished {
                id,
                outcome: if failed {
                    EntryOutcome::Failed
                } else if skipped {
                    EntryOutcome::Skipped
                } else {
                    EntryOutcome::Done
                },
                entries_done: id + 1,
            })?;
        }
        if tick {
            last = Instant::now();
            run.progress(reporter)?;
        }
        id += 1;
    }
    Ok(())
}

fn event(warning: &Warning) -> Event {
    Event::Warning(job::Warning {
        path: Some(warning.path().into()),
        message: warning.to_string(),
    })
}

fn remember(
    cache: &FilesCache,
    spec: &BackupSpec,
    seen: &[u64],
    remembered: Sorter,
    mut postponed: Vec<Sorted>,
    started: Time,
) -> io::Result<()> {
    let root = Path::new("/");
    postponed.push(remembered.finish()?);
    cache.batch(|cache| {
        for source in &spec.sources {
            cache.retain_seen(root, &source.disk, &mut |path| {
                seen.binary_search(&path_hash(path)).is_ok()
            })?;
        }
        Ok(())
    })?;
    for rows in &postponed {
        record(cache, rows, started)?;
    }
    Ok(())
}

/// Put finished files into the files cache.
fn record(cache: &FilesCache, rows: &Sorted, started: Time) -> io::Result<()> {
    cache.batch(|cache| {
        for row in rows.iter()? {
            let (path, row) = row?;
            let end = row
                .iter()
                .position(|&byte| byte == b'\n')
                .ok_or_else(|| invalid("damaged row in a temporary file"))?;
            let stamp: Stamp = serde_json::from_slice(&row[..end])?;
            let path = OsString::from_vec(path);
            let root = Path::new("/");
            cache.record(root, Path::new(&path), &stamp, started, &row[end + 1..])?;
        }
        Ok(())
    })
}

/// A cached location is usable only if the index still knows its parts.
fn reusable(
    index: &dyn DedupIndex,
    cached: &Cached,
    known: &mut HashMap<String, bool>,
) -> io::Result<bool> {
    match &cached.loc {
        Location::Whole { part, .. } => {
            if let Some(&known) = known.get(part) {
                return Ok(known);
            }
            let found = index.part(part)?.is_some();
            known.insert(part.clone(), found);
            Ok(found)
        }
        Location::Chunks { chunks } => {
            for id in chunks {
                if index.chunk(id)?.is_none() {
                    return Ok(false);
                }
            }
            Ok(true)
        }
    }
}
