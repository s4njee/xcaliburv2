//! Content pipeline for one source tree: scan, change detection, hash,
//! dedup lookup, part writing and snapshot commit (plan §6.2, BAK-2).
//!
//! Worker threads read and hash files. One thread owns the part writer and
//! the snapshot, so part contents and the manifest are deterministic for a
//! given tree and index. Uploads and checkpoints are BAK-4 and BAK-5.

use crate::dedup::{DedupIndex, MemberKey, Span};
use crate::files_cache::{Change, FilesCache, Stable, open_for_backup, read_stable};
use crate::scan::{Entry as Scanned, Item, Kind as ScanKind, ScanOptions, Scanner, Stamp, Time};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Cursor, Read};
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Condvar, Mutex};
use std::thread;
use xb_format::snapshot::{
    ByteName, Chunking, Entry, EntryType, Location, Repository, Snapshot, SnapshotId, SnapshotInfo,
    SnapshotWriter, Store,
};
use xb_format::{Kind, Metadata, PartWriter, SealedPart};

/// Files up to this size travel with their hash, so new data is not read twice.
const INLINE_MAX: u64 = 1 << 20;
/// How many files the hashers may run ahead of the writer.
const WINDOW: usize = 64;
const BUFFER: usize = 256 << 10;

#[derive(Clone, Debug)]
pub struct BackupSpec {
    pub source: PathBuf,
    /// RFC 3339 UTC time, also the snapshot ID's timestamp.
    pub time: String,
    pub host: String,
    pub user: String,
    pub tags: Vec<String>,
    pub description: String,
    pub parent: Option<SnapshotId>,
    pub program: String,
    /// Hashing threads. Zero means the available parallelism.
    pub threads: usize,
    pub one_file_system: bool,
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
}

#[derive(Debug, Default)]
pub struct Counters {
    pub files: u64,
    pub logical_bytes: u64,
    /// Parts this run wrote. Zero when everything deduplicated.
    pub new_parts: u64,
    /// Content bytes written as new members or chunks.
    pub new_bytes: u64,
    pub reused_members: u64,
    pub new_chunks: u64,
    pub reused_chunks: u64,
    pub cache_unchanged: u64,
    pub cache_metadata_only: u64,
}

#[derive(Debug)]
pub struct Report {
    pub snapshot: Snapshot,
    pub counters: Counters,
    pub warnings: Vec<Warning>,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    b3: String,
    size: u64,
    loc: Location,
}

enum Hashed {
    Whole {
        b3: String,
        id: String,
        len: u64,
        data: Option<Vec<u8>>,
    },
    Chunked {
        b3: String,
        len: u64,
        chunks: Vec<Chunk>,
    },
}

struct Chunk {
    id: String,
    offset: u64,
    len: usize,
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

/// Read and hash one file. A file at or above the chunking threshold is cut
/// with FastCDC-2020 and each chunk gets its own ID.
fn hash_file(
    path: &Path,
    chunking: &Chunking,
    id_hasher: &blake3::Hasher,
    keyed: bool,
) -> io::Result<Stable<Hashed>> {
    read_stable(path, |file| {
        let len = file.metadata()?.len();
        let mut b3 = blake3::Hasher::new();
        let mut id = id_hasher.clone();
        let mut update = |bytes: &[u8]| {
            b3.update(bytes);
            if keyed {
                id.update(bytes);
            }
        };
        if len >= chunking.threshold {
            let mut chunks = Vec::new();
            let cut = fastcdc::v2020::StreamCDC::new(
                &mut *file,
                chunking.min as usize,
                chunking.avg as usize,
                chunking.max as usize,
            );
            let mut total = 0;
            for chunk in cut {
                let chunk = chunk.map_err(io::Error::other)?;
                let mut chunk_id = id_hasher.clone();
                chunk_id.update(&chunk.data);
                update(&chunk.data);
                total += chunk.data.len() as u64;
                chunks.push(Chunk {
                    id: hex(chunk_id.finalize()),
                    offset: chunk.offset,
                    len: chunk.data.len(),
                });
            }
            let b3 = hex(b3.finalize());
            return Ok(Hashed::Chunked {
                b3,
                len: total,
                chunks,
            });
        }
        let mut data = Vec::new();
        let mut keep = true;
        let mut total = 0u64;
        let mut buffer = vec![0; BUFFER];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            update(&buffer[..n]);
            total += n as u64;
            keep = keep && total <= INLINE_MAX;
            if keep {
                data.extend_from_slice(&buffer[..n]);
            }
        }
        let b3 = hex(b3.finalize());
        let id = if keyed {
            hex(id.finalize())
        } else {
            b3.clone()
        };
        Ok(Hashed::Whole {
            b3,
            id,
            len: total,
            data: keep.then_some(data),
        })
    })
}

/// Lets hashers run at most `WINDOW` files ahead of the consumer, and stops
/// them when the consumer is done or has failed.
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

struct GateState {
    next: usize,
    consumed: usize,
    stop: bool,
}

impl Gate {
    fn claim(&self, total: usize) -> Option<usize> {
        let mut s = self.state.lock().unwrap();
        loop {
            if s.stop || s.next >= total {
                return None;
            }
            if s.next < s.consumed + WINDOW {
                s.next += 1;
                return Some(s.next - 1);
            }
            s = self.changed.wait(s).unwrap();
        }
    }

    fn consumed(&self, n: usize) {
        self.state.lock().unwrap().consumed = n;
        self.changed.notify_all();
    }

    fn stop(&self) {
        self.state.lock().unwrap().stop = true;
        self.changed.notify_all();
    }
}

type HashResult = io::Result<Stable<Hashed>>;

/// Hash results in job order.
struct Results {
    rx: mpsc::Receiver<(usize, HashResult)>,
    buffered: BTreeMap<usize, HashResult>,
}

impl Results {
    fn take(&mut self, job: usize, gate: &Gate) -> HashResult {
        while !self.buffered.contains_key(&job) {
            match self.rx.recv() {
                Ok((i, r)) => {
                    self.buffered.insert(i, r);
                }
                Err(_) => return Err(io::Error::other("hash workers stopped early")),
            }
        }
        gate.consumed(job + 1);
        self.buffered.remove(&job).unwrap()
    }
}

enum Plan {
    Skip,
    Dir,
    Symlink(PathBuf),
    Cached(Cached, bool),
    Hash(usize),
}

type Publish = Box<dyn FnMut(SealedPart) -> io::Result<()>>;
type Writer = PartWriter<Publish>;

struct Run<'a, S: Store> {
    repo: &'a Repository<S>,
    writer: Option<Writer>,
    snap: SnapshotWriter<'a, S>,
    sealed: Rc<RefCell<Vec<SealedPart>>>,
    index: &'a mut dyn DedupIndex,
    entries: Vec<Entry>,
    /// Entries whose whole-member part is the one still being filled.
    pending: Vec<usize>,
    current_whole: HashMap<MemberKey, (PathBuf, Span)>,
    current_chunks: HashMap<String, Span>,
    listed: HashSet<String>,
    counters: Counters,
    warnings: Vec<Warning>,
    /// (entry index, source path, stamp) of files the cache may remember.
    cacheable: Vec<(usize, PathBuf, Stamp)>,
}

impl<S: Store> Run<'_, S> {
    fn writer(&mut self) -> &mut Writer {
        self.writer.as_mut().expect("writer used after finish")
    }

    /// Publish parts the writer sealed. Call right after any write that may
    /// have rolled over, before registering the new member.
    fn drain(&mut self) -> io::Result<()> {
        let parts: Vec<SealedPart> = self.sealed.borrow_mut().drain(..).collect();
        debug_assert!(parts.len() <= 1);
        for part in parts {
            let part = self.snap.add_part(part)?;
            self.listed.insert(part.id.clone());
            for &i in &self.pending {
                if let Location::Whole { part: p, .. } = &mut self.entries[i].loc {
                    p.clone_from(&part.id);
                }
            }
            self.pending.clear();
            self.index.insert_part(&part)?;
            for (key, (member, span)) in self.current_whole.drain() {
                self.index.insert_whole(key, &part.id, member, span)?;
            }
            for (id, span) in self.current_chunks.drain() {
                self.index.insert_chunk(&id, &part.id, span)?;
            }
            self.counters.new_parts += 1;
        }
        Ok(())
    }

    fn list(&mut self, part: &str) -> io::Result<()> {
        if self.listed.insert(part.to_owned()) {
            let info = self
                .index
                .part(part)?
                .ok_or_else(|| invalid("index names an unknown part"))?;
            self.snap.reuse_part(info)?;
        }
        Ok(())
    }

    fn push(&mut self, entry: Entry, pending: bool) -> usize {
        self.entries.push(entry);
        let i = self.entries.len() - 1;
        if pending {
            self.pending.push(i);
        }
        i
    }

    /// Find or write a whole member. Returns its location and the member's
    /// stored size and plain hash. The part is empty while it is being filled.
    fn whole(
        &mut self,
        key: MemberKey,
        rel: &Path,
        meta: Metadata,
        data: impl Read,
    ) -> io::Result<(Location, Option<xb_format::Record>)> {
        if let Some((member, _)) = self.current_whole.get(&key) {
            let member = ByteName(member.clone());
            self.counters.reused_members += 1;
            return Ok((
                Location::Whole {
                    part: String::new(),
                    member,
                },
                None,
            ));
        }
        if let Some(found) = self.index.whole(&key)? {
            self.list(&found.part)?;
            self.counters.reused_members += 1;
            return Ok((
                Location::Whole {
                    part: found.part,
                    member: ByteName(found.member),
                },
                None,
            ));
        }
        let record = self.writer().append(rel, meta, data)?;
        self.drain()?;
        let stored = MemberKey {
            id: record.id.clone(),
            ..key
        };
        let span = Span {
            offset: record.data_offset,
            length: record.length,
        };
        self.current_whole
            .insert(stored, (record.member.clone(), span));
        let loc = Location::Whole {
            part: String::new(),
            member: ByteName(record.member.clone()),
        };
        Ok((loc, Some(record)))
    }

    fn key(&self, kind: EntryType, bytes: &[u8]) -> (MemberKey, String) {
        let mut h = self.repo.id_hasher();
        h.update(bytes);
        let key = MemberKey {
            kind,
            device: None,
            id: hex(h.finalize()),
        };
        (key, hex(blake3::hash(bytes)))
    }

    fn directory(&mut self, e: &Scanned, rel: PathBuf) -> io::Result<()> {
        let (key, b3) = self.key(EntryType::Dir, b"");
        let meta = metadata(e, Kind::Directory);
        let (loc, _) = self.whole(key, &rel, meta.clone(), io::empty())?;
        let pending = is_pending(&loc);
        self.push(Entry::new(rel, meta, 0, b3, loc, None), pending);
        Ok(())
    }

    fn symlink(&mut self, e: &Scanned, rel: PathBuf, target: PathBuf) -> io::Result<()> {
        let (key, b3) = self.key(EntryType::Symlink, target.as_os_str().as_bytes());
        let meta = metadata(e, Kind::Symlink(target));
        let (loc, _) = self.whole(key, &rel, meta.clone(), io::empty())?;
        let pending = is_pending(&loc);
        self.push(Entry::new(rel, meta, 0, b3, loc, None), pending);
        Ok(())
    }

    fn cached(&mut self, e: &Scanned, rel: PathBuf, cached: Cached) -> io::Result<()> {
        match &cached.loc {
            Location::Whole { part, .. } => self.list(&part.clone())?,
            Location::Chunks { chunks } => {
                for id in chunks.clone() {
                    let (part, _) = self
                        .index
                        .chunk(&id)?
                        .ok_or_else(|| invalid("cached chunk vanished from the index"))?;
                    self.list(&part)?;
                }
            }
        }
        let meta = metadata(e, Kind::File);
        self.counters.logical_bytes += cached.size;
        self.push(
            Entry::new(rel, meta, cached.size, cached.b3, cached.loc, None),
            false,
        );
        Ok(())
    }

    /// Store one hashed file. `None` means it changed again and was left out.
    fn file(
        &mut self,
        e: &Scanned,
        rel: &Path,
        hashed: Stable<Hashed>,
        retry: bool,
    ) -> io::Result<()> {
        let mut changed = hashed.changed_during_read;
        let meta = metadata(e, Kind::File);
        let stamp = hashed.stamp;
        let (entry, pending) = match hashed.value {
            Hashed::Whole { b3, id, len, data } => {
                let key = MemberKey {
                    kind: EntryType::File,
                    device: None,
                    id,
                };
                let (loc, record) = match data {
                    Some(bytes) => self.whole(key, rel, meta.clone(), Cursor::new(bytes))?,
                    None => {
                        // Opened only when the content is new, which is the
                        // lookup inside `whole` deciding; open lazily.
                        let known = self.whole_known(&key)?;
                        if known {
                            self.whole(key, rel, meta.clone(), io::empty())?
                        } else {
                            let file = match open_for_backup(&e.path) {
                                Ok(file) => file,
                                Err(error) => {
                                    self.warnings.push(Warning::Unreadable {
                                        path: e.path.clone(),
                                        error: error.to_string(),
                                    });
                                    return Ok(());
                                }
                            };
                            self.whole(key, rel, meta.clone(), file)?
                        }
                    }
                };
                let (size, b3) = match record {
                    Some(r) => {
                        self.counters.new_bytes += r.length;
                        if r.b3 != b3 {
                            changed = true;
                        }
                        (r.length, r.b3)
                    }
                    None => (len, b3),
                };
                let pending = is_pending(&loc);
                (
                    Entry::new(rel.to_owned(), meta, size, b3, loc, None),
                    pending,
                )
            }
            Hashed::Chunked { b3, len, chunks } => {
                match self.chunks(&e.path, &chunks)? {
                    Ok(()) => {}
                    Err(()) if retry => {
                        let again = hash_file(
                            &e.path,
                            &self.repo.config().chunking,
                            &self.repo.id_hasher(),
                            self.keyed(),
                        )?;
                        return self.file(e, rel, again, false);
                    }
                    Err(()) => {
                        self.warnings.push(Warning::ChangedDuringRead {
                            path: e.path.clone(),
                            stored: false,
                        });
                        return Ok(());
                    }
                }
                let ids = chunks.into_iter().map(|c| c.id).collect();
                let loc = Location::Chunks { chunks: ids };
                (Entry::new(rel.to_owned(), meta, len, b3, loc, None), false)
            }
        };
        self.counters.logical_bytes += entry.size;
        let i = self.push(entry, pending);
        if changed {
            self.warnings.push(Warning::ChangedDuringRead {
                path: e.path.clone(),
                stored: true,
            });
        } else {
            self.cacheable.push((i, e.path.clone(), stamp));
        }
        Ok(())
    }

    fn whole_known(&self, key: &MemberKey) -> io::Result<bool> {
        Ok(self.current_whole.contains_key(key) || self.index.whole(key)?.is_some())
    }

    fn keyed(&self) -> bool {
        self.repo.id_hasher().finalize() != blake3::hash(b"")
    }

    /// Make sure every chunk is stored or reachable. `Err(())` means a chunk's
    /// bytes no longer match the hash taken earlier, so the file changed.
    fn chunks(&mut self, path: &Path, chunks: &[Chunk]) -> io::Result<Result<(), ()>> {
        let mut file = None;
        let mut intact = true;
        for chunk in chunks {
            if self.current_chunks.contains_key(&chunk.id) {
                self.counters.reused_chunks += 1;
                continue;
            }
            if let Some((part, _)) = self.index.chunk(&chunk.id)? {
                self.list(&part)?;
                self.counters.reused_chunks += 1;
                continue;
            }
            let file = match &file {
                Some(f) => f,
                None => match open_for_backup(path) {
                    Ok(f) => file.insert(f),
                    Err(_) => return Ok(Err(())),
                },
            };
            let mut data = vec![0; chunk.len];
            if file.read_exact_at(&mut data, chunk.offset).is_err() {
                return Ok(Err(()));
            }
            let record = self.writer().append_chunk(data.as_slice())?;
            self.drain()?;
            self.counters.new_chunks += 1;
            self.counters.new_bytes += record.length;
            let span = Span {
                offset: record.data_offset,
                length: record.length,
            };
            self.current_chunks.insert(record.id.clone(), span);
            if record.id != chunk.id {
                intact = false;
            }
        }
        Ok(if intact { Ok(()) } else { Err(()) })
    }
}

fn is_pending(loc: &Location) -> bool {
    matches!(loc, Location::Whole { part, .. } if part.is_empty())
}

fn metadata(e: &Scanned, kind: Kind) -> Metadata {
    Metadata {
        kind,
        mode: e.mode,
        uid: e.uid,
        gid: e.gid,
        mtime_ns: nanos(e.stamp.mtime),
        ..Metadata::default()
    }
}

fn now() -> Time {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Time {
        secs: d.as_secs() as i64,
        nanos: d.subsec_nanos(),
    }
}

/// Back up one source directory into a new snapshot.
///
/// `index` must already hold what may be reused (see `dedup::load_snapshot`);
/// it also learns everything this run writes. With a files `cache`,
/// unchanged files are not read at all.
pub fn backup<S: Store>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    scanner: &dyn Scanner,
    cache: Option<&mut FilesCache>,
    index: &mut dyn DedupIndex,
) -> io::Result<Report> {
    let started = now();
    let chunking = repo.config().chunking.clone();
    check_chunking(&chunking)?;
    let mut warnings = Vec::new();

    let mut scanned = Vec::new();
    let options = ScanOptions {
        threads: spec.threads,
        one_file_system: spec.one_file_system,
    };
    scanner.scan(&spec.source, &options, &mut |item| {
        match item {
            Item::Entry(e) if e.path != spec.source => scanned.push(e),
            Item::Entry(_) => {}
            Item::Error { path, error } => warnings.push(Warning::Unreadable {
                path,
                error: error.to_string(),
            }),
        }
        ControlFlow::Continue(())
    })?;
    scanned.sort_unstable_by(|a, b| a.path.as_os_str().cmp(b.path.as_os_str()));

    let snapshot_id = SnapshotId::new(&spec.time)?;
    let snap = repo.begin(SnapshotInfo {
        snapshot_id,
        time: spec.time.clone(),
        host: spec.host.clone(),
        user: spec.user.clone(),
        paths: vec![ByteName(spec.source.clone())],
        tags: spec.tags.clone(),
        description: spec.description.clone(),
        parent: spec.parent.clone(),
        program: spec.program.clone(),
        standalone: false,
    })?;
    let sealed = Rc::new(RefCell::new(Vec::new()));
    let queue = Rc::clone(&sealed);
    let publish: Publish = Box::new(move |part| {
        queue.borrow_mut().push(part);
        Ok(())
    });
    let mut run = Run {
        repo,
        writer: Some(repo.part_writer(publish)?),
        snap,
        sealed,
        index,
        entries: Vec::new(),
        pending: Vec::new(),
        current_whole: HashMap::new(),
        current_chunks: HashMap::new(),
        listed: HashSet::new(),
        counters: Counters::default(),
        warnings: Vec::new(),
        cacheable: Vec::new(),
    };

    // Decide per entry what to do before any worker starts.
    let mut plans = Vec::with_capacity(scanned.len());
    let mut jobs: Vec<PathBuf> = Vec::new();
    for e in &scanned {
        let rel = e
            .path
            .strip_prefix(&spec.source)
            .expect("scan stays under the source");
        let plan = match e.kind {
            ScanKind::Directory => Plan::Dir,
            ScanKind::Symlink => match std::fs::read_link(&e.path) {
                Ok(target) => Plan::Symlink(target),
                Err(error) => {
                    warnings.push(Warning::Unreadable {
                        path: e.path.clone(),
                        error: error.to_string(),
                    });
                    Plan::Skip
                }
            },
            ScanKind::File => {
                let hit = match cache.as_deref() {
                    Some(c) => c.check(&spec.source, rel, &e.stamp)?,
                    None => Change::New,
                };
                let (payload, metadata_only) = match hit {
                    Change::Unchanged(p) => (Some(p), false),
                    Change::MetadataOnly(p) => (Some(p), true),
                    Change::New | Change::Modified => (None, false),
                };
                let cached = match payload.and_then(|p| serde_json::from_slice::<Cached>(&p).ok()) {
                    Some(c) if reusable(&*run.index, &c)? => Some(c),
                    _ => None,
                };
                match cached {
                    Some(c) => Plan::Cached(c, metadata_only),
                    None => {
                        jobs.push(e.path.clone());
                        Plan::Hash(jobs.len() - 1)
                    }
                }
            }
            ScanKind::Other => {
                warnings.push(Warning::Skipped {
                    path: e.path.clone(),
                    reason: "special files are not stored yet (BAK-7)",
                });
                Plan::Skip
            }
        };
        plans.push(plan);
    }

    let threads = match spec.threads {
        0 => thread::available_parallelism().map_or(4, |n| n.get()),
        n => n,
    };
    let gate = Gate {
        state: Mutex::new(GateState {
            next: 0,
            consumed: 0,
            stop: false,
        }),
        changed: Condvar::new(),
    };
    let keyed = run.keyed();
    let id_hasher = repo.id_hasher();
    let (tx, rx) = mpsc::channel();
    let outcome = thread::scope(|scope| {
        for _ in 0..threads.min(jobs.len()) {
            let tx = tx.clone();
            let (gate, jobs, chunking, id_hasher) = (&gate, &jobs, &chunking, &id_hasher);
            scope.spawn(move || {
                while let Some(i) = gate.claim(jobs.len()) {
                    let result = hash_file(&jobs[i], chunking, id_hasher, keyed);
                    if tx.send((i, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut results = Results {
            rx,
            buffered: BTreeMap::new(),
        };
        let outcome = (|| -> io::Result<()> {
            for (e, plan) in scanned.iter().zip(plans) {
                let rel = e.path.strip_prefix(&spec.source).unwrap().to_owned();
                match plan {
                    Plan::Skip => {}
                    Plan::Dir => run.directory(e, rel)?,
                    Plan::Symlink(target) => run.symlink(e, rel, target)?,
                    Plan::Cached(cached, metadata_only) => {
                        if metadata_only {
                            run.counters.cache_metadata_only += 1;
                        } else {
                            run.counters.cache_unchanged += 1;
                        }
                        run.counters.files += 1;
                        run.cached(e, rel, cached)?;
                    }
                    Plan::Hash(job) => match results.take(job, &gate) {
                        Ok(hashed) => {
                            run.counters.files += 1;
                            run.file(e, &rel, hashed, true)?;
                        }
                        Err(error) => run.warnings.push(Warning::Unreadable {
                            path: e.path.clone(),
                            error: error.to_string(),
                        }),
                    },
                }
            }
            Ok(())
        })();
        gate.stop();
        outcome
    });
    outcome?;

    run.writer.take().expect("writer").finish()?;
    run.drain()?;

    let Run {
        snap,
        index,
        entries,
        counters,
        warnings: run_warnings,
        cacheable,
        ..
    } = run;
    warnings.extend(run_warnings);
    let payloads: Vec<(PathBuf, Stamp, Vec<u8>)> = cacheable
        .into_iter()
        .map(|(i, path, stamp)| {
            let e = &entries[i];
            let cached = Cached {
                b3: e.b3.clone(),
                size: e.size,
                loc: e.loc.clone(),
            };
            let rel = e.path.0.clone();
            drop(path);
            Ok((rel, stamp, serde_json::to_vec(&cached)?))
        })
        .collect::<io::Result<_>>()?;
    let snapshot = snap.commit_with_restore_kit(entries)?;
    // Only now may the index keep what this run added: the snapshot lists it.
    index.commit()?;
    if let Some(cache) = cache {
        for (rel, stamp, payload) in payloads {
            cache.record(&spec.source, &rel, &stamp, started, &payload)?;
        }
    }
    Ok(Report {
        snapshot,
        counters,
        warnings,
    })
}

/// A cached location is usable only if the index still knows its parts.
fn reusable(index: &dyn DedupIndex, cached: &Cached) -> io::Result<bool> {
    match &cached.loc {
        Location::Whole { part, .. } => Ok(index.part(part)?.is_some()),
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
