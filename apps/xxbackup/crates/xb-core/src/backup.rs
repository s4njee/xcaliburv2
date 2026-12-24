//! Content pipeline: scan the sources, find what changed, hash it, look it
//! up in the repository, write parts and commit a snapshot (plan §6.2).
//!
//! Worker threads read and hash files. One thread owns the part writer and
//! the snapshot, so part contents and the manifest are deterministic for a
//! given tree and index. Uploads and checkpoints are BAK-4 and BAK-5.

mod read;

use crate::attributes::{Attributes, Names};
use crate::dedup::{DedupIndex, MemberKey, Span};
use crate::files_cache::{Change, FilesCache, Stable, open_for_backup};
use crate::job::{self, EntryOutcome, Error, Event, Phase, Reporter};
use crate::scan::{self, Item, Kind as ScanKind, ScanOptions, Scanner, Stamp, Time};
use read::{Chunk, Content, Done, Gate, Hashed, Reader, Results, Task};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, Cursor};
use std::ops::{ControlFlow, Range};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use xb_format::snapshot::{
    ByteName, Chunking, Entry, EntryType, Extent, Location, NewPart, Repository, Snapshot,
    SnapshotId, SnapshotInfo, SnapshotWriter, Store,
};
use xb_format::{Kind, Metadata, PartWriter, SealedPart, Sparse};

/// How often the byte counters are reported.
const TICK: Duration = Duration::from_millis(100);

/// A file or directory to back up, and where it goes in the snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub disk: PathBuf,
    /// The path in the snapshot. Empty puts the contents of a directory at
    /// the top, which is what backing up `/` does.
    pub tree: PathBuf,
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
        Ok(Self { disk, tree })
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
    /// Find out what would be stored without storing it.
    pub dry_run: bool,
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

enum Plan {
    Skip,
    /// Another name of the file at this index.
    Link(usize),
    Cached(Cached),
    /// Read by the workers, attributes only or with the content.
    Read(usize),
    /// As `Read`, with the content known from the cache.
    Refresh(usize, Cached),
}

/// Threads that encode and publish parts. More need more temporary space.
const PUBLISHERS: usize = 4;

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
    entries: Vec<Entry>,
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
    /// (entry index, stamp) of files the cache may remember.
    cacheable: Vec<(usize, Stamp)>,
}

/// A sealed part and where to say what became of it.
type Sealed = (SealedPart, mpsc::Sender<io::Result<NewPart>>);

/// What is known of a part before it has its ID.
#[derive(Default)]
struct Filling {
    number: usize,
    /// Entries whose content is in it.
    pending: Vec<usize>,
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
            // Each has temporary files as large as itself.
            while self.flights.len() >= self.lanes {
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

    /// Wait for the oldest part on its way, and list it.
    fn land(&mut self) -> io::Result<()> {
        let Some((stored, filled)) = self.flights.pop_front() else {
            return Ok(());
        };
        let stored = stored
            .recv()
            .map_err(|_| io::Error::other("a part was not published"))??;
        let part = self.snap.list_part(stored)?;
        self.listed.insert(part.id.clone());
        for i in filled.pending {
            if let Location::Whole { part: name, .. } = &mut self.entries[i].loc {
                name.clone_from(&part.id);
            }
        }
        self.index.insert_part(&part)?;
        for (key, (member, span)) in filled.whole {
            self.index.insert_whole(key, &part.id, member, span)?;
        }
        for (id, span) in filled.chunks {
            self.index.insert_chunk(&id, &part.id, span)?;
        }
        self.counters.new_parts += 1;
        self.counters.stored_bytes += part.size + part.idx_size;
        Ok(())
    }

    /// Seal the last part and wait for all.
    fn finish(&mut self) -> io::Result<()> {
        if let Some(writer) = self.writer.take() {
            writer.finish()?;
            self.drain()?;
        }
        while !self.flights.is_empty() {
            self.land()?;
        }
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
            self.snap.reference_part(info)?;
        }
        Ok(())
    }

    fn push(&mut self, entry: Entry) -> usize {
        let i = self.entries.len();
        if let Location::Whole { part, .. } = &entry.loc
            && let Some(number) = part.strip_prefix('#')
        {
            let number = number.parse::<usize>().expect("this file made the name");
            // A link can name a part that has its ID by now, but then so has
            // the entry that it was copied from.
            let back = self.current.number - number;
            let filled = match self.flights.len().checked_sub(back) {
                Some(at) if back > 0 => &mut self.flights[at].1,
                _ => &mut self.current,
            };
            filled.pending.push(i);
        }
        self.entries.push(entry);
        i
    }

    /// Find or write a whole member. The part in its location is empty while
    /// it is still being filled.
    fn whole(
        &mut self,
        key: MemberKey,
        tree: &Path,
        meta: Metadata,
        data: &[u8],
    ) -> io::Result<Location> {
        let unnamed = self.unnamed().find_map(|filled| {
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
        if let Some(found) = self.index.whole(&key)? {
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
        let record = writer.append(tree, meta, Cursor::new(data))?;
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
        let loc = self.whole(key, &node.tree, meta.clone(), b"")?;
        self.push(Entry::new(node.tree.clone(), meta, 0, b3, loc, None));
        Ok(())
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
        let i = self.push(entry);
        if refreshed {
            self.counters.cache_metadata_only += 1;
            self.cacheable.push((i, node.scan.stamp));
        } else {
            self.counters.cache_unchanged += 1;
        }
        Ok(())
    }

    /// Store one file. False means it kept changing and was left out.
    fn file(
        &mut self,
        node: &Node,
        content: Content,
        hashed: Stable<Hashed>,
        attributes: Metadata,
        retry: bool,
    ) -> io::Result<bool> {
        let changed = hashed.changed_during_read;
        let stamp = hashed.stamp;
        let len = hashed.value.len();
        let mut meta = self.metadata(&node.scan, Kind::File, attributes);
        if !content.special {
            // The time that goes with these bytes.
            meta.mtime_ns = nanos(stamp.mtime);
        }
        let sparse = |extents: Option<Vec<Range<u64>>>| {
            extents.map(|extents| Sparse {
                logical_size: len,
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
                (b3, self.whole(key, &node.tree, meta.clone(), &data)?)
            }
            Hashed::Chunked {
                b3,
                chunks,
                extents,
                ..
            } => {
                if !self.chunks(&node.scan.path, content, &chunks)? {
                    if retry && let Ok(again) = self.reader.content(&node.scan.path, content) {
                        return self.file(node, content, again, meta, false);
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
        let i = self.push(Entry::new(node.tree.clone(), meta, len, b3, loc, None));
        if changed {
            self.warnings.push(Warning::ChangedDuringRead {
                path: node.scan.path.clone(),
                stored: true,
            });
        } else if !content.special {
            self.cacheable.push((i, stamp));
        }
        Ok(true)
    }

    /// Another name of the file that `primary` is the entry of.
    fn link(&mut self, tree: PathBuf, primary: usize) {
        let first = &mut self.entries[primary];
        // Any number that no other group has.
        first.group = Some(primary as u64);
        let mut alias = first.clone();
        alias.kind = EntryType::Hardlink;
        alias.target = Some(first.path.clone());
        alias.path = ByteName(tree);
        self.push(alias);
    }

    /// Make sure every chunk is stored or reachable. False means a chunk's
    /// bytes no longer match the hash taken earlier, so the file changed.
    fn chunks(&mut self, path: &Path, content: Content, chunks: &[Chunk]) -> io::Result<bool> {
        let mut file = None;
        for chunk in chunks {
            if self
                .unnamed()
                .any(|filled| filled.chunks.contains_key(&chunk.id))
            {
                self.counters.reused_chunks += 1;
                continue;
            }
            if let Some((part, _)) = self.index.chunk(&chunk.id)? {
                self.list(&part)?;
                self.counters.reused_chunks += 1;
                continue;
            }
            self.counters.new_chunks += 1;
            self.counters.new_bytes += chunk.len as u64;
            if self.writer.is_none() {
                let span = Span {
                    offset: 0,
                    length: chunk.len as u64,
                };
                self.current.chunks.insert(chunk.id.clone(), span);
                continue;
            }
            let file = match &file {
                Some(file) => file,
                None => match open_for_backup(path, content.special) {
                    Ok(opened) => file.insert(opened),
                    Err(_) => return Ok(false),
                },
            };
            let mut data = vec![0; chunk.len];
            if file.read_exact_at(&mut data, chunk.offset).is_err() {
                return Ok(false);
            }
            let id = self.repo.id_hasher().update_rayon(&data).finalize();
            if hex(id) != chunk.id {
                return Ok(false);
            }
            let writer = self.writer.as_mut().expect("checked above");
            let record = writer.append_known_chunk(&data, &id)?;
            self.drain()?;
            let span = Span {
                offset: record.data_offset,
                length: record.length,
            };
            self.current.chunks.insert(record.id, span);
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
) -> job::Result<Vec<Node>> {
    let mut sources = spec.sources.clone();
    sources.sort_by(|a, b| a.tree.cmp(&b.tree));
    sources.dedup();
    // A source inside another is scanned with it, unless it can be on a file
    // system that the other one does not enter.
    let mut kept: Vec<Source> = Vec::new();
    for source in sources {
        if spec.scan.one_file_system
            || !kept.iter().any(|outer| {
                source
                    .tree
                    .strip_prefix(&outer.tree)
                    .is_ok_and(|rest| outer.disk.join(rest) == source.disk)
            })
        {
            kept.push(source);
        }
    }
    let mut nodes: Vec<Node> = Vec::new();
    let mut found = false;
    let (mut files, mut bytes) = (0, 0);
    let mut last = Instant::now();
    for source in &kept {
        let mut stopped = Ok(());
        let result = scanner.scan(&source.disk, &spec.scan, &mut |item| {
            match item {
                Item::Entry(scan) => {
                    let rest = scan
                        .path
                        .strip_prefix(&source.disk)
                        .expect("scan stays under the source");
                    // Joining nothing would add a slash.
                    let tree = if rest.as_os_str().is_empty() {
                        source.tree.clone()
                    } else {
                        source.tree.join(rest)
                    };
                    if scan.kind == ScanKind::File {
                        files += 1;
                        bytes += scan.stamp.size;
                    }
                    if !tree.as_os_str().is_empty() {
                        nodes.push(Node { tree, scan });
                    }
                }
                Item::Error { path, error } => warnings.push(Warning::Unreadable {
                    path,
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
            nodes.push(Node {
                tree: tree.to_owned(),
                scan: scan::followed(&real)?,
            });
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
    // Stable, so of two finds of a directory the source itself comes first.
    nodes.sort_by(|a, b| a.tree.as_os_str().cmp(b.tree.as_os_str()));
    nodes.dedup_by(|later, first| later.tree == first.tree);
    Ok(nodes)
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
    let chunking = repo.config().chunking.clone();
    check_chunking(&chunking)?;
    let mut warnings = Vec::new();

    reporter.report(Event::Phase(Phase::Scanning))?;
    let nodes = scan_sources(spec, scanner, &mut warnings, reporter)?;

    let mut paths: Vec<_> = spec
        .sources
        .iter()
        .map(|source| ByteName(source.disk.clone()))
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
        standalone: false,
    })?;

    // Decide per entry what to do before any worker starts.
    let mut plans = Vec::with_capacity(nodes.len());
    let mut tasks: Vec<Task> = Vec::new();
    let mut linked: HashMap<(u64, u64), usize> = HashMap::new();
    let mut known = HashMap::new();
    let reading = cache.map(FilesCache::reading).transpose()?;
    for (i, node) in nodes.iter().enumerate() {
        let scan = &node.scan;
        let mut content = None;
        match scan.kind {
            ScanKind::File => {
                if scan.links > 1 {
                    let id = (scan.stamp.device, scan.stamp.inode);
                    let first = *linked.entry(id).or_insert(i);
                    if first != i {
                        plans.push(Plan::Link(first));
                        continue;
                    }
                }
                content = Some(Content {
                    size: scan.stamp.size,
                    holes: scan.allocated < scan.stamp.size,
                    special: false,
                });
                let hit = match cache {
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
                    && reusable(&*index, &cached, &mut known)?
                {
                    if !fresh {
                        plans.push(Plan::Cached(cached));
                        continue;
                    }
                    tasks.push(Task {
                        path: scan.path.clone(),
                        content: None,
                    });
                    plans.push(Plan::Refresh(tasks.len() - 1, cached));
                    continue;
                }
            }
            ScanKind::Block { .. } if spec.read_special => {
                content = Some(Content {
                    size: u64::MAX,
                    holes: false,
                    special: true,
                });
            }
            ScanKind::Socket => {
                warnings.push(Warning::Skipped {
                    path: scan.path.clone(),
                    reason: "a socket has nothing to back up",
                });
                plans.push(Plan::Skip);
                continue;
            }
            _ => {}
        }
        tasks.push(Task {
            path: scan.path.clone(),
            content,
        });
        plans.push(Plan::Read(tasks.len() - 1));
    }
    drop(reading);

    let sealed = Rc::new(RefCell::new(Vec::new()));
    let queue = Rc::clone(&sealed);
    let publish: Publish = Box::new(move |part| {
        queue.borrow_mut().push(part);
        Ok(())
    });
    let hasher = repo.id_hasher();
    let keyed = hasher.finalize() != blake3::hash(b"");
    let reader = || Reader {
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
            Some(repo.part_writer(publish)?)
        },
        snap,
        sealed,
        index,
        names: (!spec.numeric_ids).then(Names::default),
        entries: Vec::with_capacity(nodes.len()),
        publisher: None,
        lanes: 0,
        flights: VecDeque::new(),
        current: Filling::default(),
        listed: HashSet::new(),
        counters: Counters::default(),
        warnings,
        cacheable: Vec::new(),
    };

    reporter.report(Event::Phase(Phase::Compressing))?;
    reporter.report(Event::Totals {
        entries: Some(nodes.len() as u64),
        bytes: Some(
            nodes
                .iter()
                .filter(|node| node.scan.kind == ScanKind::File)
                .map(|node| node.scan.stamp.size)
                .sum(),
        ),
    })?;
    let threads = match spec.scan.threads {
        0 => thread::available_parallelism().map_or(4, |n| n.get()),
        n => n,
    };
    let gate = Gate::new();
    let threshold = chunking.threshold;
    let (sender, done) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..threads.min(tasks.len()) {
            let sender = sender.clone();
            let (gate, tasks, reader) = (&gate, &tasks, reader());
            scope.spawn(move || {
                while let Some(i) = gate.claim(tasks, threshold) {
                    if sender.send((i, reader.read(&tasks[i]))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut results = Results {
            done,
            early: BTreeMap::new(),
            gate: &gate,
            tasks: &tasks,
            threshold,
        };
        let (publisher, parts) = mpsc::channel::<Sealed>();
        let parts = Arc::new(Mutex::new(parts));
        run.publisher = Some(publisher);
        run.lanes = threads.clamp(1, PUBLISHERS);
        for _ in 0..run.lanes {
            let parts = Arc::clone(&parts);
            scope.spawn(move || {
                loop {
                    // The lock ends with this statement.
                    let next = parts.lock().unwrap().recv();
                    let Ok((part, sender)) = next else { break };
                    let _ = sender.send(repo.store_part(part));
                }
            });
        }
        let outcome =
            store(&mut run, &nodes, plans, &mut results, reporter).and_then(|()| Ok(run.finish()?));
        // Without these the threads end.
        gate.stop();
        run.publisher = None;
        outcome
    })?;
    reporter.report(Event::Phase(Phase::FinalizingArchive))?;
    let Run {
        mut snap,
        index,
        entries,
        counters,
        warnings,
        cacheable,
        ..
    } = run;
    if spec.dry_run {
        return Ok(Report {
            snapshot: None,
            counters,
            warnings,
        });
    }

    let payloads = cacheable
        .into_iter()
        .map(|(i, stamp)| {
            let entry = &entries[i];
            let cached = Cached {
                b3: entry.b3.clone(),
                size: entry.size,
                loc: entry.loc.clone(),
                sparse: entry.sparse.clone(),
                attributes: Attributes::of(entry),
            };
            Ok((entry.path.0.clone(), stamp, serde_json::to_vec(&cached)?))
        })
        .collect::<job::Result<Vec<_>>>()?;
    drop_unused_parts(&mut snap, &entries, index)?;
    check()?;
    reporter.cancelled()?;
    let snapshot = snap.commit_with_restore_kit(entries)?;
    // Only now may the index keep what this run added: the snapshot lists it.
    // The backup is done, and a cache that cannot be written does not undo it.
    // The next backup reads what is missing from the repository.
    let _ = index.committed(&snapshot).and_then(|()| index.commit());
    if let Some(cache) = cache {
        let _ = remember(cache, spec, &nodes, payloads, started);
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

/// The writer's side: take the entries in order and store each one.
fn store<S: Store>(
    run: &mut Run<'_, S>,
    nodes: &[Node],
    plans: Vec<Plan>,
    results: &mut Results<'_>,
    reporter: &mut dyn Reporter,
) -> job::Result<()> {
    // Where the entry of a node is, for its other names.
    let mut placed: HashMap<usize, usize> = HashMap::new();
    let mut last = Instant::now();
    let mut reported = 0;
    for warning in &run.warnings {
        reporter.report(event(warning))?;
        reported += 1;
    }
    let total = nodes.len();
    for (i, (node, plan)) in nodes.iter().zip(plans).enumerate() {
        reporter.cancelled()?;
        let id = i as u64;
        let before = run.entries.len();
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
        let mut fresh = |task| match results.take(task) {
            Ok(Done {
                content,
                attributes,
                notes,
            }) => Ok(Some((content, attributes, notes))),
            Err(error) => {
                run.warnings.push(Warning::Unreadable {
                    path: node.scan.path.clone(),
                    error: error.to_string(),
                });
                Ok::<_, Error>(None)
            }
        };
        match plan {
            Plan::Skip => {}
            Plan::Link(first) => match placed.get(&first) {
                Some(&primary) => run.link(node.tree.clone(), primary),
                None => run.warnings.push(Warning::Unreadable {
                    path: node.scan.path.clone(),
                    error: "its other name could not be read".into(),
                }),
            },
            Plan::Cached(cached) => run.cached(node, cached, None)?,
            Plan::Refresh(task, cached) => {
                if let Some((_, attributes, notes)) = fresh(task)? {
                    run.notes(node, notes);
                    run.cached(node, cached, Some(attributes))?;
                }
            }
            Plan::Read(task) => {
                if let Some((content, attributes, notes)) = fresh(task)? {
                    run.notes(node, notes);
                    let kind = match node.scan.kind {
                        ScanKind::Directory => Some(Kind::Directory),
                        ScanKind::Fifo => Some(Kind::Fifo),
                        ScanKind::Char { major, minor } => Some(Kind::Char { major, minor }),
                        ScanKind::Block { major, minor } => Some(Kind::Block { major, minor }),
                        ScanKind::Symlink => match std::fs::read_link(&node.scan.path) {
                            Ok(target) => Some(Kind::Symlink(target)),
                            Err(error) => {
                                run.warnings.push(Warning::Unreadable {
                                    path: node.scan.path.clone(),
                                    error: error.to_string(),
                                });
                                None
                            }
                        },
                        ScanKind::File | ScanKind::Socket => None,
                    };
                    match (content, results.tasks[task].content, kind) {
                        (Some(hashed), Some(content), _) => {
                            run.file(node, content, hashed, attributes, true)?;
                        }
                        (_, _, Some(kind)) => run.special(node, kind, attributes)?,
                        _ => {}
                    }
                }
            }
        }
        if run.entries.len() > before {
            if node.scan.links > 1 {
                placed.insert(i, before);
            }
            run.counters.entries += 1;
            run.counters.files += u64::from(node.scan.kind == ScanKind::File);
        }
        let failed = run.failures_since(reported) > 0;
        while let Some(warning) = run.warnings.get(reported) {
            reporter.report(event(warning))?;
            reported += 1;
        }
        let tick = last.elapsed() >= TICK || i + 1 == total;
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
            reporter.report(Event::Bytes {
                input: run.counters.logical_bytes,
                output: run.counters.new_bytes,
            })?;
        }
    }
    Ok(())
}

fn event(warning: &Warning) -> Event {
    Event::Warning(job::Warning {
        path: Some(warning.path().into()),
        message: warning.to_string(),
    })
}

/// A file that changed under the reader can leave chunks that nothing uses,
/// and a snapshot lists only the parts it needs.
fn drop_unused_parts<S: Store>(
    snap: &mut SnapshotWriter<'_, S>,
    entries: &[Entry],
    index: &dyn DedupIndex,
) -> io::Result<()> {
    let mut parts = HashSet::new();
    let mut seen = HashSet::new();
    for entry in entries {
        match &entry.loc {
            Location::Whole { part, .. } => {
                if !parts.contains(part) {
                    parts.insert(part.clone());
                }
            }
            Location::Chunks { chunks } => {
                for id in chunks {
                    if seen.insert(id.as_str())
                        && let Some((part, _)) = index.chunk(id)?
                    {
                        parts.insert(part);
                    }
                }
            }
        }
    }
    snap.retain_parts(|part| parts.contains(&part.id));
    Ok(())
}

fn remember(
    cache: &FilesCache,
    spec: &BackupSpec,
    nodes: &[Node],
    payloads: Vec<(PathBuf, Stamp, Vec<u8>)>,
    started: Time,
) -> io::Result<()> {
    let root = Path::new("/");
    let disk: HashMap<&Path, &Path> = nodes
        .iter()
        .map(|node| (node.tree.as_path(), node.scan.path.as_path()))
        .collect();
    let seen: HashSet<&std::ffi::OsStr> = nodes
        .iter()
        .map(|node| node.scan.path.as_os_str())
        .collect();
    cache.batch(|cache| {
        for source in &spec.sources {
            cache.retain_seen(root, &source.disk, &mut |path| seen.contains(path))?;
        }
        for (tree, stamp, payload) in &payloads {
            cache.record(root, disk[tree.as_path()], stamp, started, payload)?;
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
