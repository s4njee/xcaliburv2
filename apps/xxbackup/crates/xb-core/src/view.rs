//! The snapshots of a repository as one tree of read-only files (RES-6), which
//! xb-fuse shows to the system. Nodes have numbers that stay the same while a
//! view is open.
//!
//! - `snapshots/ID/` has the files of a snapshot.
//! - `hosts/HOST/TIME`, `tags/TAG/TIME` and `latest` lead to these.
//! - `versions/PATH/` has a link to each version of a file that differs.
//!
//! A snapshot's manifest goes into a temporary database when somebody looks
//! into it, so that a directory opens at once however many entries there are.

use crate::browse::Catalog;
use crate::job::{Error, Result};
use crate::lock::Lease;
use crate::repository::{Caches, Repository};
use crate::restore::{self, Part, chunk_id};
use crate::snapshots::{self, Summary};
use crate::sqlite;
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use xb_format::snapshot::{Entry, EntryType, Location, Snapshot};

/// The number of the top.
pub const ROOT: u64 = 1;
/// Numbers of entries: the snapshot from 1, and the row in it.
const ROWS: u32 = 40;
/// Numbers below `versions`.
const HISTORY: u64 = 1 << 62;

/// Manifests that are kept in databases, content in memory and open parts.
const TREES: usize = 8;
const CONTENT: usize = 128 << 20;
const PARTS: usize = 16;

fn failed(error: rusqlite::Error) -> Error {
    sqlite::failed(error).into()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // What a panic interrupted can be asked for again.
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub ino: u64,
    /// A hard link is a file.
    pub kind: EntryType,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime_ns: i64,
    pub links: u32,
    /// Of a device.
    pub device: (u32, u32),
}

/// A name in a directory, and where to go on after it.
pub struct Named {
    pub name: OsString,
    pub node: Node,
    pub next: u64,
}

enum Fixed {
    Directory(BTreeMap<OsString, u64>),
    Link(PathBuf),
}

enum Past {
    /// A path in `versions`, as in a snapshot.
    Path(PathBuf),
    Link(PathBuf, i64),
}

/// Paths and links below `versions` that somebody asked for.
#[derive(Default)]
struct Pasts {
    all: Vec<Past>,
    numbers: HashMap<PathBuf, u64>,
}

/// The entries of a snapshot.
struct Tree {
    snapshot: Snapshot,
    db: Mutex<Connection>,
    chunks: Mutex<Chunks>,
    _directory: tempfile::TempDir,
}

/// Where chunks are, as far as somebody had to look.
#[derive(Default)]
struct Chunks {
    places: HashMap<[u8; 32], Place>,
    /// How many parts were searched.
    searched: usize,
}

#[derive(Clone, Copy)]
struct Place {
    part: u32,
    offset: u64,
    length: u64,
}

struct OpenPart {
    id: String,
    part: Part,
    members: HashMap<PathBuf, u64>,
}

type Slot = Arc<Mutex<Option<Arc<Tree>>>>;
type Bytes = Arc<Vec<u8>>;

/// Content that was read last. Whoever wants the same waits for it.
#[derive(Default)]
struct Kept {
    slots: HashMap<String, Arc<Mutex<Option<Bytes>>>>,
    /// The oldest is first.
    order: VecDeque<(String, usize)>,
    size: usize,
}

/// A file that somebody reads.
pub struct Opened(How);

enum How {
    Bytes(Bytes),
    /// Too large to be in memory.
    File(File),
    Chunks {
        tree: Arc<Tree>,
        ids: Vec<String>,
        places: Vec<Place>,
        /// Where each begins in the file, and the end.
        starts: Vec<u64>,
    },
}

pub struct View {
    repo: Repository,
    caches: Option<Caches>,
    lease: Option<Lease>,
    snapshots: Vec<Summary>,
    fixed: Vec<Fixed>,
    versions: u64,
    born: i64,
    owner: (u32, u32),
    trees: Mutex<VecDeque<(usize, Slot)>>,
    kept: Mutex<Kept>,
    parts: Mutex<VecDeque<OpenPart>>,
    catalog: Mutex<Option<Catalog>>,
    pasts: Mutex<Pasts>,
}

/// A name for a directory out of a text that can have anything.
fn name_of(text: &str) -> OsString {
    match text {
        "" => "%".into(),
        "." => "%2E".into(),
        ".." => "%2E%2E".into(),
        text => text.replace('%', "%25").replace('/', "%2F").into(),
    }
}

impl View {
    /// `caches` make the versions of files come faster. The lease keeps prune
    /// away for as long as the view is there.
    pub fn new(
        repo: Repository,
        caches: Option<Caches>,
        lease: Option<Lease>,
        mut snapshots: Vec<Summary>,
    ) -> Result<Self> {
        snapshots.sort_by_key(|snapshot| (snapshot.instant(), snapshot.id.clone()));
        let mut view = Self {
            repo,
            caches,
            lease,
            fixed: Vec::new(),
            versions: 0,
            born: nanos(jiff::Timestamp::now()),
            owner: (
                rustix::process::geteuid().as_raw(),
                rustix::process::getegid().as_raw(),
            ),
            trees: Mutex::default(),
            kept: Mutex::default(),
            parts: Mutex::default(),
            catalog: Mutex::default(),
            pasts: Mutex::default(),
            snapshots,
        };
        view.lay_out();
        Ok(view)
    }

    fn lay_out(&mut self) {
        let mut top = BTreeMap::new();
        self.fixed.push(Fixed::Directory(BTreeMap::new()));
        let mut all = BTreeMap::new();
        let mut hosts: BTreeMap<OsString, Vec<usize>> = BTreeMap::new();
        let mut tags: BTreeMap<OsString, Vec<usize>> = BTreeMap::new();
        for (index, snapshot) in self.snapshots.iter().enumerate() {
            all.insert(OsString::from(&snapshot.id), root_of(index));
            hosts
                .entry(name_of(&snapshot.host))
                .or_default()
                .push(index);
            for tag in &snapshot.tags {
                tags.entry(name_of(tag)).or_default().push(index);
            }
        }
        if let Some(last) = self.snapshots.last() {
            let link = Fixed::Link(Path::new("snapshots").join(&last.id));
            top.insert("latest".into(), self.fix(link));
        }
        top.insert("snapshots".into(), self.fix(Fixed::Directory(all)));
        for (name, groups) in [("hosts", hosts), ("tags", tags)] {
            let mut directory = BTreeMap::new();
            for (group, members) in groups {
                let mut links = BTreeMap::new();
                for index in &members {
                    let snapshot = &self.snapshots[*index];
                    let mut time = snapshot.time.clone();
                    if links.contains_key(OsStr::new(&time)) {
                        time = format!("{time}-{}", snapshot.short_id());
                    }
                    let to = Path::new("../../snapshots").join(&snapshot.id);
                    links.insert(OsString::from(time), self.fix(Fixed::Link(to)));
                }
                if let Some(last) = members.last() {
                    let to = Path::new("../../snapshots").join(&self.snapshots[*last].id);
                    links.insert("latest".into(), self.fix(Fixed::Link(to)));
                }
                directory.insert(group, self.fix(Fixed::Directory(links)));
            }
            top.insert(name.into(), self.fix(Fixed::Directory(directory)));
        }
        self.versions = self.past(PathBuf::from("/"), Past::Path("/".into()));
        top.insert("versions".into(), self.versions);
        self.fixed[0] = Fixed::Directory(top);
    }

    fn fix(&mut self, fixed: Fixed) -> u64 {
        self.fixed.push(fixed);
        self.fixed.len() as u64
    }

    fn past(&self, key: PathBuf, past: Past) -> u64 {
        let mut pasts = lock(&self.pasts);
        if let Some(number) = pasts.numbers.get(&key) {
            return *number;
        }
        let number = HISTORY | pasts.all.len() as u64;
        pasts.all.push(past);
        pasts.numbers.insert(key, number);
        number
    }

    fn made(&self, ino: u64, kind: EntryType, size: u64, mtime_ns: i64) -> Node {
        let directory = kind == EntryType::Dir;
        Node {
            ino,
            kind,
            mode: if directory { 0o555 } else { 0o777 },
            uid: self.owner.0,
            gid: self.owner.1,
            size,
            mtime_ns,
            links: if directory { 2 } else { 1 },
            device: (0, 0),
        }
    }

    fn fixed_node(&self, ino: u64) -> Option<Node> {
        let index = usize::try_from(ino.checked_sub(1)?).ok()?;
        Some(match self.fixed.get(index)? {
            Fixed::Directory(_) => self.made(ino, EntryType::Dir, 0, self.born),
            Fixed::Link(to) => {
                let len = to.as_os_str().len() as u64;
                self.made(ino, EntryType::Symlink, len, self.born)
            }
        })
    }

    fn past_node(&self, ino: u64) -> Option<Node> {
        let pasts = lock(&self.pasts);
        let index = usize::try_from(ino ^ HISTORY).ok()?;
        Some(match pasts.all.get(index)? {
            Past::Path(_) => self.made(ino, EntryType::Dir, 0, self.born),
            Past::Link(to, mtime) => {
                self.made(ino, EntryType::Symlink, to.as_os_str().len() as u64, *mtime)
            }
        })
    }

    /// `None` if there is no such node.
    pub fn node(&self, ino: u64) -> Result<Option<Node>> {
        if ino >= HISTORY {
            return Ok(self.past_node(ino));
        }
        let Some((index, row)) = self.entry_of(ino) else {
            return Ok(self.fixed_node(ino));
        };
        if row == 0 {
            return Ok(Some(self.snapshot_node(index)));
        }
        let tree = self.tree(index)?;
        let db = lock(&tree.db);
        let mut find = db
            .prepare_cached(&format!("SELECT {COLUMNS} FROM entries WHERE row = ?1"))
            .map_err(failed)?;
        find.query_row([row], |row| node(row, index))
            .optional()
            .map_err(failed)
    }

    fn entry_of(&self, ino: u64) -> Option<(usize, u64)> {
        let index = usize::try_from(ino >> ROWS).ok()?.checked_sub(1)?;
        (index < self.snapshots.len()).then_some((index, ino & ((1 << ROWS) - 1)))
    }

    fn snapshot_node(&self, index: usize) -> Node {
        let time = nanos(self.snapshots[index].instant());
        let mut node = self.made(root_of(index), EntryType::Dir, 0, time);
        node.mode = 0o755;
        node
    }

    /// Any of the numbers that a directory has.
    fn child(&self, ino: u64) -> Result<Option<Node>> {
        self.node(ino)
    }

    pub fn lookup(&self, parent: u64, name: &OsStr) -> Result<Option<Node>> {
        if parent >= HISTORY {
            let found = self.history(parent)?;
            return Ok(found
                .into_iter()
                .find(|(known, _)| known == name)
                .and_then(|(_, ino)| self.past_node(ino)));
        }
        let Some((index, row)) = self.entry_of(parent) else {
            let index = usize::try_from(parent.saturating_sub(1)).ok();
            return match index.and_then(|index| self.fixed.get(index)) {
                Some(Fixed::Directory(names)) => match names.get(name) {
                    Some(ino) => self.child(*ino),
                    None => Ok(None),
                },
                _ => Ok(None),
            };
        };
        let tree = self.tree(index)?;
        let db = lock(&tree.db);
        let mut find = db
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM entries WHERE parent = ?1 AND name = ?2"
            ))
            .map_err(failed)?;
        find.query_row(params![row, name.as_bytes()], |row| node(row, index))
            .optional()
            .map_err(failed)
    }

    /// Names in a directory after the place `after`, which is zero at first.
    /// `each` says whether to go on.
    pub fn list(&self, ino: u64, after: u64, each: &mut dyn FnMut(Named) -> bool) -> Result<()> {
        let skip = usize::try_from(after).unwrap_or(usize::MAX);
        if ino >= HISTORY {
            let names = self.history(ino)?;
            for (at, (name, ino)) in names.into_iter().enumerate().skip(skip) {
                if let Some(node) = self.past_node(ino)
                    && !each(named(name, node, at as u64 + 1))
                {
                    break;
                }
            }
            return Ok(());
        }
        let Some((index, row)) = self.entry_of(ino) else {
            let index = usize::try_from(ino.saturating_sub(1)).ok();
            if let Some(Fixed::Directory(names)) = index.and_then(|index| self.fixed.get(index)) {
                for (at, (name, ino)) in names.iter().enumerate().skip(skip) {
                    if let Some(node) = self.child(*ino)?
                        && !each(named(name.clone(), node, at as u64 + 1))
                    {
                        break;
                    }
                }
            }
            return Ok(());
        };
        let tree = self.tree(index)?;
        let db = lock(&tree.db);
        let mut find = db
            .prepare_cached(&format!(
                "SELECT {COLUMNS}, name, row FROM entries
                 WHERE parent = ?1 AND row > ?2 ORDER BY row"
            ))
            .map_err(failed)?;
        let mut rows = find.query(params![row, after]).map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            let one = (|| {
                let name = OsString::from_vec(row.get(10)?);
                Ok(named(name, node(row, index)?, row.get(11)?))
            })();
            if !each(one.map_err(failed)?) {
                break;
            }
        }
        Ok(())
    }

    /// Where a symbolic link leads.
    pub fn link(&self, ino: u64) -> Result<PathBuf> {
        let nothing = || Error::invalid_request("this is no symbolic link");
        if ino >= HISTORY {
            let pasts = lock(&self.pasts);
            return match pasts.all.get((ino ^ HISTORY) as usize) {
                Some(Past::Link(to, _)) => Ok(to.clone()),
                _ => Err(nothing()),
            };
        }
        if self.entry_of(ino).is_none() {
            return match self.fixed.get((ino.saturating_sub(1)) as usize) {
                Some(Fixed::Link(to)) => Ok(to.clone()),
                _ => Err(nothing()),
            };
        }
        let (_, entry) = self.entry(ino)?;
        if entry.kind != EntryType::Symlink {
            return Err(nothing());
        }
        entry.target.map(|target| target.0).ok_or_else(nothing)
    }

    /// The extended attributes of an entry, without ACLs.
    pub fn attributes(&self, ino: u64) -> Result<BTreeMap<OsString, Vec<u8>>> {
        if ino >= HISTORY || self.entry_of(ino).is_none_or(|(_, row)| row == 0) {
            return Ok(BTreeMap::new());
        }
        // `ls -l` asks this of every file.
        let extended =
            self.with_row(ino, "SELECT extended FROM entries WHERE row = ?1", |row| {
                row.get(0)
            })?;
        if extended != Some(true) {
            return Ok(BTreeMap::new());
        }
        Ok(self.entry(ino)?.1.metadata()?.xattrs)
    }

    fn with_row<T>(
        &self,
        ino: u64,
        find: &str,
        read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        let Some((index, row)) = self.entry_of(ino) else {
            return Ok(None);
        };
        let tree = self.tree(index)?;
        let db = lock(&tree.db);
        let mut find = db.prepare_cached(find).map_err(failed)?;
        find.query_row([row], read).optional().map_err(failed)
    }

    fn entry(&self, ino: u64) -> Result<(Arc<Tree>, Entry)> {
        let missing = || Error::no_such_member("there is no such entry");
        let (index, row) = self.entry_of(ino).ok_or_else(missing)?;
        let tree = self.tree(index)?;
        let text: Option<Vec<u8>> = lock(&tree.db)
            .prepare_cached("SELECT entry FROM entries WHERE row = ?1")
            .and_then(|mut find| find.query_row([row], |row| row.get(0)).optional())
            .map_err(failed)?;
        let entry = serde_json::from_slice(&text.ok_or_else(missing)?).map_err(io::Error::from)?;
        Ok((tree, entry))
    }

    fn tree(&self, index: usize) -> Result<Arc<Tree>> {
        let slot = {
            let mut trees = lock(&self.trees);
            let known = trees.iter().position(|(number, _)| *number == index);
            let one = match known {
                Some(at) => trees.remove(at).expect("it was found"),
                None => (index, Slot::default()),
            };
            let slot = Arc::clone(&one.1);
            trees.push_back(one);
            if trees.len() > TREES {
                trees.pop_front();
            }
            slot
        };
        // Only those who want the same one wait.
        let mut slot = lock(&slot);
        if let Some(tree) = &*slot {
            return Ok(Arc::clone(tree));
        }
        let tree = Arc::new(self.load(index)?);
        *slot = Some(Arc::clone(&tree));
        Ok(tree)
    }

    fn load(&self, index: usize) -> Result<Tree> {
        let id = self.snapshots[index].id.parse()?;
        let snapshot = self
            .repo
            .snapshot(&id)?
            .ok_or_else(|| Error::no_such_member("the snapshot is gone"))?;
        let directory = tempfile::tempdir()?;
        let mut db = Connection::open(directory.path().join("tree.db")).map_err(failed)?;
        fill(&mut db, &self.repo, &snapshot)?;
        Ok(Tree {
            snapshot,
            db: Mutex::new(db),
            chunks: Mutex::default(),
            _directory: directory,
        })
    }

    /// What is in a directory of `versions`.
    fn history(&self, ino: u64) -> Result<Vec<(OsString, u64)>> {
        let path = match lock(&self.pasts).all.get((ino ^ HISTORY) as usize) {
            Some(Past::Path(path)) => path.clone(),
            _ => return Ok(Vec::new()),
        };
        let mut catalog = lock(&self.catalog);
        if catalog.is_none() {
            let mut new = Catalog::open(self.caches.as_ref())?;
            // Of the others the catalog has what it had.
            let all = snapshots::list(&self.repo, self.caches.as_ref())?;
            new.sync(&self.repo, &all, &self.snapshots, &mut |_, _| {})?;
            *catalog = Some(new);
        }
        let catalog = catalog.as_ref().expect("it was made");
        let mut found: BTreeMap<OsString, u64> = BTreeMap::new();
        let depth = path.components().count();
        for version in catalog.versions(&self.snapshots, &path)? {
            let snapshot = &self.snapshots[version.snapshot];
            let mut name = OsString::from(&snapshot.time);
            let mut ending = OsString::new();
            if let Some(extension) = path.extension() {
                ending.push(".");
                ending.push(extension);
            }
            name.push(&ending);
            if found.contains_key(&name) {
                name = format!("{}-{}", snapshot.time, snapshot.short_id()).into();
                name.push(&ending);
            }
            let mut to: PathBuf = std::iter::repeat_n("..", depth).collect();
            to.push("snapshots");
            to.push(&snapshot.id);
            to.push(path.strip_prefix("/").unwrap_or(&path));
            // No path in a snapshot has a double name like this.
            let key = Path::new("link").join(&name).join(&to);
            let number = self.past(key, Past::Link(to, version.mtime_ns));
            found.insert(name, number);
        }
        for name in catalog.names(&self.snapshots, &path)? {
            let inside = path.join(&name);
            let number = self.past(inside.clone(), Past::Path(inside));
            found.insert(name, number);
        }
        Ok(found.into_iter().collect())
    }

    /// Open a file. An error can also mean that the lock is lost, and that
    /// prune may take away what is read.
    pub fn open(&self, ino: u64) -> Result<Opened> {
        if let Some(lease) = &self.lease {
            lease.check()?;
        }
        let (tree, entry) = self.entry(ino)?;
        if !entry.is_regular() {
            return Err(Error::invalid_request("this is no file"));
        }
        let how = match &entry.loc {
            _ if entry.size == 0 => How::Bytes(Bytes::default()),
            Location::Whole { part, member } => self.whole(&tree, part, &member.0, &entry)?,
            Location::Chunks { chunks } => {
                let places = self.places(&tree, chunks)?;
                let mut starts = vec![0];
                let mut end = 0;
                for place in &places {
                    end += place.length;
                    starts.push(end);
                }
                if end != entry.size {
                    return Err(Error::corrupt("the chunks do not have the file's size"));
                }
                How::Chunks {
                    ids: chunks.clone(),
                    places,
                    starts,
                    tree,
                }
            }
        };
        Ok(Opened(how))
    }

    /// Up to `len` bytes, and fewer only at the end of the file.
    pub fn read(&self, opened: &Opened, offset: u64, len: usize) -> Result<Vec<u8>> {
        let cut = |bytes: &[u8], offset: u64| {
            let start = usize::try_from(offset).map_or(bytes.len(), |at| at.min(bytes.len()));
            let end = start.saturating_add(len).min(bytes.len());
            bytes[start..end].to_vec()
        };
        match &opened.0 {
            How::Bytes(bytes) => Ok(cut(bytes, offset)),
            How::File(file) => {
                let mut data = vec![0; len];
                let mut done = 0;
                while done < len {
                    match file.read_at(&mut data[done..], offset + done as u64)? {
                        0 => break,
                        n => done += n,
                    }
                }
                data.truncate(done);
                Ok(data)
            }
            How::Chunks {
                tree,
                ids,
                places,
                starts,
            } => {
                let mut data = Vec::with_capacity(len);
                let mut at = starts.partition_point(|start| *start <= offset) - 1;
                while data.len() < len && at < ids.len() {
                    let place = places[at];
                    let chunk = self.content(&ids[at], || {
                        let part = &tree.snapshot.parts[place.part as usize];
                        self.with_part(tree, &part.id, |open| {
                            let mut data = Vec::new();
                            open.part.read_at(place.offset, place.length, &mut data)?;
                            Ok(data)
                        })
                    })?;
                    let from = offset + data.len() as u64 - starts[at];
                    let more = &chunk[usize::try_from(from)
                        .unwrap_or(chunk.len())
                        .min(chunk.len())..];
                    data.extend_from_slice(&more[..more.len().min(len - data.len())]);
                    at += 1;
                }
                Ok(data)
            }
        }
    }

    fn whole(&self, tree: &Arc<Tree>, part: &str, member: &Path, entry: &Entry) -> Result<How> {
        let offset = |open: &OpenPart| {
            let offset = open.members.get(member).copied();
            offset.ok_or_else(|| Error::corrupt("the part does not have the file's content"))
        };
        if entry.size > restore::LARGE {
            let mut file = tempfile::tempfile()?;
            self.with_part(tree, part, |open| {
                let at = offset(open)?;
                restore::whole(&mut open.part, at, entry, &mut Vec::new(), |data| {
                    io::copy(data, &mut file)?;
                    Ok(())
                })
            })?;
            return Ok(How::File(file));
        }
        // Parts name their members by content, except those of standalone
        // snapshots, so the digest has to be in the key, too.
        let bytes = self.content(&format!("{part}/{}", entry.b3), || {
            self.with_part(tree, part, |open| {
                let at = offset(open)?;
                let mut data = Vec::new();
                restore::whole(&mut open.part, at, entry, &mut data, |_| Ok(()))?;
                Ok(data)
            })
        })?;
        Ok(How::Bytes(bytes))
    }

    fn with_part<T>(
        &self,
        tree: &Tree,
        id: &str,
        work: impl FnOnce(&mut OpenPart) -> Result<T>,
    ) -> Result<T> {
        let known = {
            let mut parts = lock(&self.parts);
            let at = parts.iter().position(|open| open.id == id);
            at.and_then(|at| parts.remove(at))
        };
        let mut open = match known {
            Some(open) => open,
            None => {
                let part = tree.snapshot.parts.iter().find(|part| part.id == id);
                let part = part.ok_or_else(|| {
                    Error::corrupt(format!("the snapshot does not list the part {id}"))
                })?;
                let part = self.repo.part_reader(part)?;
                let records = part.records().iter();
                OpenPart {
                    id: id.to_owned(),
                    members: records
                        .filter(|record| !record.member.starts_with(CHUNKS))
                        .map(|record| (record.member.clone(), record.header_offset))
                        .collect(),
                    part,
                }
            }
        };
        // After an error it is opened again.
        let result = work(&mut open)?;
        let mut parts = lock(&self.parts);
        parts.push_back(open);
        if parts.len() > PARTS {
            parts.pop_front();
        }
        Ok(result)
    }

    /// Get content from memory, or read it.
    fn content(&self, key: &str, read: impl FnOnce() -> Result<Vec<u8>>) -> Result<Bytes> {
        let slot = {
            let mut kept = lock(&self.kept);
            Arc::clone(kept.slots.entry(key.to_owned()).or_default())
        };
        let mut own = lock(&slot);
        if let Some(bytes) = &*own {
            return Ok(Arc::clone(bytes));
        }
        let read = read();
        let mut kept = lock(&self.kept);
        let bytes = match read {
            Ok(bytes) => Arc::new(bytes),
            Err(error) => {
                kept.slots.remove(key);
                return Err(error);
            }
        };
        *own = Some(Arc::clone(&bytes));
        // It may have left meanwhile.
        kept.slots.insert(key.to_owned(), Arc::clone(&slot));
        kept.order.push_back((key.to_owned(), bytes.len()));
        kept.size += bytes.len();
        while kept.size > CONTENT && kept.order.len() > 1 {
            let (old, size) = kept.order.pop_front().expect("there are some");
            kept.slots.remove(&old);
            kept.size -= size;
        }
        Ok(bytes)
    }

    fn places(&self, tree: &Tree, chunks: &[String]) -> Result<Vec<Place>> {
        let mut known = lock(&tree.chunks);
        let mut found = Vec::with_capacity(chunks.len());
        for id in chunks {
            let id = chunk_id(id)?;
            loop {
                if let Some(place) = known.places.get(&id) {
                    found.push(*place);
                    break;
                }
                let number = known.searched;
                let part = tree
                    .snapshot
                    .parts
                    .get(number)
                    .ok_or_else(|| Error::corrupt("a chunk is missing"))?;
                for record in self.repo.part_records(part)? {
                    if record.member.starts_with(CHUNKS) {
                        let place = Place {
                            part: number as u32,
                            offset: record.header_offset,
                            length: record.length,
                        };
                        known.places.entry(chunk_id(&record.id)?).or_insert(place);
                    }
                }
                known.searched += 1;
            }
        }
        Ok(found)
    }

    /// How much there is, for `df`.
    pub fn bytes(&self) -> u64 {
        self.snapshots.iter().map(|snapshot| snapshot.bytes).sum()
    }
}

/// Members of parts that are chunks.
const CHUNKS: &str = ".xxb/c";

fn nanos(time: jiff::Timestamp) -> i64 {
    i64::try_from(time.as_nanosecond()).unwrap_or_default()
}

fn root_of(index: usize) -> u64 {
    (index as u64 + 1) << ROWS
}

fn named(name: OsString, node: Node, next: u64) -> Named {
    Named { name, node, next }
}

const COLUMNS: &str = "same, kind, mode, uid, gid, size, mtime, links, major, minor";
const KINDS: [EntryType; 7] = [
    EntryType::File,
    EntryType::Dir,
    EntryType::Symlink,
    EntryType::File,
    EntryType::Fifo,
    EntryType::Char,
    EntryType::Block,
];

fn kind_number(kind: EntryType) -> usize {
    match kind {
        EntryType::File | EntryType::Hardlink => 0,
        kind => KINDS.iter().position(|it| *it == kind).unwrap_or_default(),
    }
}

fn node(row: &Row<'_>, index: usize) -> rusqlite::Result<Node> {
    let same: u64 = row.get(0)?;
    Ok(Node {
        ino: root_of(index) | same,
        kind: KINDS[row.get::<_, usize>(1)?.min(KINDS.len() - 1)],
        mode: row.get(2)?,
        uid: row.get(3)?,
        gid: row.get(4)?,
        size: row.get(5)?,
        mtime_ns: row.get(6)?,
        links: row.get(7)?,
        device: (row.get(8)?, row.get(9)?),
    })
}

/// Put a manifest into a new database. Its rows have the order of the
/// manifest, so they are the same each time.
fn fill(db: &mut Connection, repo: &Repository, snapshot: &Snapshot) -> Result<()> {
    db.execute_batch(
        "PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA cache_size = -16384;
         CREATE TABLE entries (row INTEGER PRIMARY KEY, parent INTEGER NOT NULL,
             name BLOB NOT NULL, same INTEGER NOT NULL, kind INTEGER NOT NULL,
             mode INTEGER NOT NULL, uid INTEGER NOT NULL, gid INTEGER NOT NULL,
             size INTEGER NOT NULL, mtime INTEGER NOT NULL, links INTEGER NOT NULL,
             major INTEGER NOT NULL, minor INTEGER NOT NULL, extended INTEGER NOT NULL, entry BLOB);",
    )
    .map_err(failed)?;
    let transaction = db.transaction().map_err(failed)?;
    let mut directories: HashMap<PathBuf, u64> = HashMap::from([(PathBuf::new(), 0)]);
    let mut links = Vec::new();
    {
        let mut insert = transaction
            .prepare(
                "INSERT INTO entries VALUES (?1, ?2, ?3, ?1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )
            .map_err(failed)?;
        let mut row = 0_u64;
        repo.read_manifest(snapshot, |entry| {
            let path = &entry.path.0;
            let above = path.parent().unwrap_or(Path::new(""));
            let name = path.file_name().unwrap_or_default();
            let parent = directories.get(above).copied().ok_or_else(|| {
                let message = format!("{} is in no directory", path.display());
                io::Error::new(io::ErrorKind::InvalidData, message)
            })?;
            row += 1;
            let directory = entry.kind == EntryType::Dir;
            if directory {
                directories.insert(path.clone(), row);
            }
            if entry.kind == EntryType::Hardlink
                && let Some(target) = &entry.target
            {
                links.push((row, target.0.clone()));
            }
            let size = match (&entry.kind, &entry.target) {
                (EntryType::Symlink, Some(target)) => target.0.as_os_str().len() as u64,
                _ => entry.size,
            };
            let device = entry.device.as_ref();
            insert
                .execute(params![
                    row,
                    parent,
                    name.as_bytes(),
                    kind_number(entry.kind),
                    entry.mode,
                    entry.uid,
                    entry.gid,
                    size,
                    entry.mtime_ns,
                    if directory { 2 } else { 1 },
                    device.map_or(0, |device| device.major),
                    device.map_or(0, |device| device.minor),
                    !entry.xattrs.is_empty(),
                    serde_json::to_vec(&entry)?,
                ])
                .map_err(sqlite::failed)?;
            Ok(())
        })?;
    }
    transaction
        .execute_batch(
            "CREATE UNIQUE INDEX names ON entries (parent, name);
             CREATE INDEX listing ON entries (parent, row);",
        )
        .map_err(failed)?;
    // The names of one file have one number.
    for (row, target) in links {
        let mut first = Some(0_u64);
        for part in target.components() {
            let Component::Normal(name) = part else {
                continue;
            };
            let Some(parent) = first else { break };
            first = transaction
                .prepare_cached("SELECT row FROM entries WHERE parent = ?1 AND name = ?2")
                .and_then(|mut find| {
                    find.query_row(params![parent, name.as_bytes()], |row| row.get(0))
                        .optional()
                })
                .map_err(failed)?;
        }
        let Some(first) = first.filter(|first| *first != 0) else {
            continue;
        };
        transaction
            .execute("UPDATE entries SET same = ?2 WHERE row = ?1", [row, first])
            .map_err(failed)?;
    }
    transaction
        .execute_batch(
            "UPDATE entries SET links = n FROM
                 (SELECT same AS file, count(*) AS n FROM entries GROUP BY same HAVING n > 1)
             WHERE same = file;",
        )
        .map_err(failed)?;
    transaction.commit().map_err(failed)?;
    Ok(())
}
