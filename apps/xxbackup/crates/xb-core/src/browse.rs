//! Look into snapshots without a restore: list files, search all snapshots
//! and compare two (RES-2, RES-3).
//!
//! Manifests are read once and kept in a local database, which can be made
//! again. Snapshots of the same host and paths are alike, so the database
//! has a row for each version of an entry and not for each snapshot. A row
//! says from which to which snapshot of its chain the version was there.

use crate::job::{Error, JobPath, Result};
use crate::repository::{Caches, Repository};
use crate::select::Patterns;
use crate::snapshots::{GroupBy, Summary};
use crate::sqlite;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use xb_format::snapshot::{Entry, EntryType, SnapshotId};

const SCHEMA_VERSION: i64 = 1;
/// The version is still there in the newest snapshot of the chain.
const OPEN: i64 = i64::MAX;

const KINDS: [EntryType; 7] = [
    EntryType::File,
    EntryType::Dir,
    EntryType::Symlink,
    EntryType::Hardlink,
    EntryType::Fifo,
    EntryType::Char,
    EntryType::Block,
];

const COLUMNS: &str = "path, kind, size, mtime, mode, uid, gid, user, grp, b3, target, extra";

fn failed(error: rusqlite::Error) -> Error {
    sqlite::failed(error).into()
}

/// What the catalog keeps of an entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Node {
    /// From the root, as it was backed up.
    pub path: JobPath,
    #[serde(rename = "type")]
    pub kind: EntryType,
    pub size: u64,
    pub mtime_ns: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub user: Option<JobPath>,
    pub group: Option<JobPath>,
    /// Only of files.
    #[serde(serialize_with = "digest")]
    pub b3: Option<[u8; 32]>,
    pub target: Option<JobPath>,
    /// Stands for the attributes, ACLs and device numbers.
    #[serde(skip)]
    extra: Option<Vec<u8>>,
}

fn digest<S: serde::Serializer>(
    b3: &Option<[u8; 32]>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    b3.map(hex::encode).serialize(serializer)
}

fn has_content(kind: EntryType) -> bool {
    matches!(kind, EntryType::File | EntryType::Hardlink)
}

impl Node {
    fn new(entry: Entry) -> io::Result<Self> {
        let b3 = has_content(entry.kind)
            .then(|| parse_digest(&entry.b3))
            .transpose()?;
        let extra = if entry.xattrs.is_empty() && entry.acl.is_none() && entry.device.is_none() {
            None
        } else {
            let all = serde_json::to_vec(&(&entry.xattrs, &entry.acl, &entry.device))?;
            Some(blake3::hash(&all).as_bytes()[..16].to_vec())
        };
        Ok(Self {
            path: Path::new("/").join(entry.path.0).into(),
            kind: entry.kind,
            size: entry.size,
            mtime_ns: entry.mtime_ns,
            mode: entry.mode,
            uid: entry.uid,
            gid: entry.gid,
            user: entry.uname.map(|name| name.0.into()),
            group: entry.gname.map(|name| name.0.into()),
            b3,
            target: entry.target.map(|target| target.0.into()),
            extra,
        })
    }

    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        let path = |column| -> rusqlite::Result<Option<JobPath>> {
            let bytes = row.get_ref(column)?.as_blob_or_null()?;
            Ok(bytes.map(|bytes| PathBuf::from(OsStr::from_bytes(bytes)).into()))
        };
        Ok(Self {
            path: path(0)?.ok_or(rusqlite::Error::InvalidQuery)?,
            kind: *KINDS
                .get(usize::from(row.get::<_, u16>(1)?))
                .ok_or(rusqlite::Error::InvalidQuery)?,
            size: row.get::<_, i64>(2)? as u64,
            mtime_ns: row.get(3)?,
            mode: row.get(4)?,
            uid: row.get(5)?,
            gid: row.get(6)?,
            user: path(7)?,
            group: path(8)?,
            b3: row.get(9)?,
            target: path(10)?,
            extra: row.get(11)?,
        })
    }

    /// A directory that only leads to what was backed up.
    fn made(path: &[u8]) -> Self {
        Self {
            path: PathBuf::from(OsStr::from_bytes(path)).into(),
            kind: EntryType::Dir,
            size: 0,
            mtime_ns: 0,
            mode: 0o755,
            uid: 0,
            gid: 0,
            user: None,
            group: None,
            b3: None,
            target: None,
            extra: None,
        }
    }

    fn bytes(&self) -> &[u8] {
        self.path.0.as_os_str().as_bytes()
    }

    /// Whether something other than the content differs.
    fn is_changed(&self, other: &Self) -> bool {
        let plain = |node: &Self| Self {
            size: 0,
            b3: None,
            ..node.clone()
        };
        plain(self) != plain(other)
    }
}

pub fn parse_digest(text: &str) -> io::Result<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(text, &mut bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "this is not a BLAKE3 digest"))?;
    Ok(bytes)
}

type Each<'a> = dyn FnMut(Node, &[&Summary]) -> Result<ControlFlow<()>> + 'a;

pub struct Catalog {
    db: Connection,
    /// Reads what was there before while `db` writes.
    reader: Connection,
    /// Where the snapshots are: chain and position.
    known: HashMap<String, (i64, i64)>,
    _temporary: Option<tempfile::TempDir>,
}

fn prepare(db: Connection) -> rusqlite::Result<Connection> {
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "cache_size", -(64 << 10))?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == SCHEMA_VERSION {
        return Ok(db);
    }
    if version != 0 {
        return Err(rusqlite::Error::InvalidQuery);
    }
    db.execute_batch(&format!(
        "BEGIN;
         CREATE TABLE chains (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, next INTEGER NOT NULL);
         CREATE TABLE trees (chain INTEGER, position INTEGER, id TEXT NOT NULL UNIQUE,
             PRIMARY KEY (chain, position)) WITHOUT ROWID;
         CREATE TABLE versions (chain INTEGER, path BLOB, first INTEGER, last INTEGER NOT NULL,
             kind INTEGER NOT NULL, size INTEGER NOT NULL, mtime INTEGER NOT NULL,
             mode INTEGER NOT NULL, uid INTEGER NOT NULL, gid INTEGER NOT NULL,
             user BLOB, grp BLOB, b3 BLOB, target BLOB, extra BLOB,
             PRIMARY KEY (chain, path, first)) WITHOUT ROWID;
         PRAGMA user_version = {SCHEMA_VERSION};
         COMMIT;"
    ))?;
    Ok(db)
}

/// Rows of one tree in the order of their paths.
struct Tree<'a> {
    rows: rusqlite::Rows<'a>,
}

impl Tree<'_> {
    fn next(&mut self) -> Result<Option<Node>> {
        let row = self.rows.next().map_err(failed)?;
        row.map(Node::read).transpose().map_err(failed)
    }
}

impl Catalog {
    /// Without caches it is made for this time only.
    pub fn open(caches: Option<&Caches>) -> Result<Self> {
        let (path, temporary) = match caches {
            Some(caches) => (caches.files_catalog(), None),
            None => {
                let directory = tempfile::tempdir()?;
                (directory.path().join("files.db"), Some(directory))
            }
        };
        let db = sqlite::open(&path, prepare)?;
        let reader = sqlite::open(&path, prepare)?;
        Ok(Self {
            db,
            reader,
            known: HashMap::new(),
            _temporary: temporary,
        })
    }

    /// Read the manifests of those of `wanted` that are not known yet, and
    /// drop what belongs to none of `all`. `progress` gets the number of
    /// manifests that are read and that are to be read.
    pub fn sync(
        &mut self,
        repo: &Repository,
        all: &[Summary],
        wanted: &[Summary],
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<()> {
        self.load()?;
        self.forget(all)?;
        let new: Vec<_> = wanted
            .iter()
            .filter(|snapshot| !self.known.contains_key(&snapshot.id))
            .collect();
        for (done, snapshot) in new.iter().enumerate() {
            progress(done, new.len());
            self.add(repo, snapshot)?;
        }
        if !new.is_empty() {
            progress(new.len(), new.len());
        }
        Ok(())
    }

    fn load(&mut self) -> Result<()> {
        self.known = self
            .db
            .prepare("SELECT id, chain, position FROM trees")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
                    .collect()
            })
            .map_err(failed)?;
        Ok(())
    }

    fn forget(&mut self, all: &[Summary]) -> Result<()> {
        let there: HashSet<&str> = all.iter().map(|snapshot| snapshot.id.as_str()).collect();
        let gone: Vec<String> = self
            .known
            .keys()
            .filter(|id| !there.contains(id.as_str()))
            .cloned()
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        let transaction = self.db.transaction().map_err(failed)?;
        let mut chains = HashSet::new();
        for id in gone {
            let place = self.known.remove(&id).expect("it is one of them");
            // Prune gives snapshots that it packs again a new ID. The tree
            // is the same.
            let new = id.parse::<SnapshotId>().ok().and_then(|old| {
                let prefix = old.successor_prefix();
                all.iter()
                    .find(|new| new.id.starts_with(&prefix) && !self.known.contains_key(&new.id))
            });
            if let Some(new) = new {
                transaction
                    .execute("UPDATE trees SET id = ?1 WHERE id = ?2", [&new.id, &id])
                    .map_err(failed)?;
                self.known.insert(new.id.clone(), place);
            } else {
                transaction
                    .execute("DELETE FROM trees WHERE id = ?1", [&id])
                    .map_err(failed)?;
                chains.insert(place.0);
            }
        }
        for chain in chains {
            transaction
                .execute(
                    "DELETE FROM versions WHERE chain = ?1 AND NOT EXISTS (
                         SELECT 1 FROM trees WHERE trees.chain = ?1
                         AND trees.position BETWEEN versions.first AND versions.last)",
                    [chain],
                )
                .map_err(failed)?;
        }
        transaction.commit().map_err(failed)
    }

    /// Add a tree at the end of its chain.
    fn add(&mut self, repo: &Repository, summary: &Summary) -> Result<()> {
        let id: SnapshotId = summary.id.parse()?;
        let snapshot = repo
            .snapshot(&id)?
            .ok_or_else(|| Error::no_such_member("the snapshot is gone"))?;
        self.insert(summary, |each| {
            repo.read_manifest(&snapshot, |entry| each(Node::new(entry)?))
                .map(drop)
        })
    }

    fn insert(
        &mut self,
        summary: &Summary,
        nodes: impl FnOnce(&mut dyn FnMut(Node) -> io::Result<()>) -> io::Result<()>,
    ) -> Result<()> {
        let name = serde_json::to_string(&GroupBy::default().key(summary))?;
        // At once, so nobody else changes the chain after it was looked at.
        let transaction = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(failed)?;
        let known: Option<(i64, i64)> = transaction
            .query_row(
                "SELECT chain, position FROM trees WHERE id = ?1",
                [&summary.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(failed)?;
        if let Some(place) = known {
            self.known.insert(summary.id.clone(), place);
            return Ok(());
        }
        let (chain, position): (i64, i64) = transaction
            .query_row(
                "INSERT INTO chains (name, next) VALUES (?1, 1)
                 ON CONFLICT (name) DO UPDATE SET next = next + 1 RETURNING id, next",
                [&name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(failed)?;
        {
            let mut insert = transaction
                .prepare(&format!(
                    "INSERT INTO versions (chain, first, last, {COLUMNS})
                     VALUES (?1, ?2, {OPEN}, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
                ))
                .map_err(failed)?;
            let mut close = transaction
                .prepare(
                    "UPDATE versions SET last = ?4 WHERE chain = ?1 AND path = ?2 AND first = ?3",
                )
                .map_err(failed)?;
            let mut before = self
                .reader
                .prepare_cached(&format!(
                    "SELECT {COLUMNS}, first FROM versions
                     WHERE chain = ?1 AND last = {OPEN} ORDER BY path"
                ))
                .map_err(failed)?;
            let mut rows = before.query([chain]).map_err(failed)?;
            let mut read = || -> rusqlite::Result<Option<(Node, i64)>> {
                rows.next()?
                    .map(|row| Ok((Node::read(row)?, row.get(12)?)))
                    .transpose()
            };
            let mut old = read().map_err(failed)?;
            let mut last: Option<JobPath> = None;
            nodes(&mut |node| {
                let error = sqlite::failed;
                // The comparison with the tree before relies on the order.
                if last
                    .as_ref()
                    .is_some_and(|last| last.0.as_os_str() >= node.path.0.as_os_str())
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "its entries are not sorted",
                    ));
                }
                last = Some(node.path.clone());
                let mut same = false;
                while let Some((known, first)) = &old {
                    let order = known.bytes().cmp(node.bytes());
                    if order == Ordering::Greater {
                        break;
                    }
                    same = order == Ordering::Equal && *known == node;
                    if !same {
                        close
                            .execute(params![chain, known.bytes(), first, position - 1])
                            .map_err(error)?;
                    }
                    old = read().map_err(error)?;
                    if order == Ordering::Equal {
                        break;
                    }
                }
                if !same {
                    let bytes = |path: &Option<JobPath>| {
                        let path = path.as_ref();
                        path.map(|path| path.0.as_os_str().as_bytes().to_vec())
                    };
                    let kind = KINDS
                        .iter()
                        .position(|kind| *kind == node.kind)
                        .map(|at| at as i64);
                    insert
                        .execute(params![
                            chain,
                            position,
                            node.bytes(),
                            kind,
                            node.size as i64,
                            node.mtime_ns,
                            node.mode,
                            node.uid,
                            node.gid,
                            bytes(&node.user),
                            bytes(&node.group),
                            node.b3,
                            bytes(&node.target),
                            node.extra,
                        ])
                        .map_err(error)?;
                }
                Ok(())
            })
            .map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => Error::corrupt(
                    format!("the list of files of {} is damaged: {error}", summary.id),
                ),
                _ => error.into(),
            })?;
            while let Some((known, first)) = &old {
                close
                    .execute(params![chain, known.bytes(), first, position - 1])
                    .map_err(failed)?;
                old = read().map_err(failed)?;
            }
        }
        transaction
            .execute(
                "INSERT INTO trees VALUES (?1, ?2, ?3)",
                params![chain, position, summary.id],
            )
            .map_err(failed)?;
        transaction.commit().map_err(failed)?;
        self.known.insert(summary.id.clone(), (chain, position));
        Ok(())
    }

    fn place(&self, id: &str) -> Result<(i64, i64)> {
        self.known
            .get(id)
            .copied()
            .ok_or_else(|| Error::no_such_member(format!("the snapshot {id} was not read")))
    }

    /// Call `each` with `path` and all below it, or everything for `/`.
    fn walk(
        &self,
        id: &str,
        path: &Path,
        run: &mut dyn FnMut(&mut Tree<'_>) -> Result<()>,
    ) -> Result<()> {
        let (chain, position) = self.place(id)?;
        let mut statement = self
            .db
            .prepare(&format!(
                "SELECT {COLUMNS} FROM versions
                 WHERE chain = ?1 AND path >= ?3 AND path < ?4 AND first <= ?2 AND last >= ?2
                 AND (path = ?3 OR substr(path, 1, length(?5)) = ?5) ORDER BY path"
            ))
            .map_err(failed)?;
        let start = path.as_os_str().as_bytes();
        let mut below = start.to_vec();
        if below != b"/" {
            below.push(b'/');
        }
        // The byte after the slash. Names such as `a-b` come between `a`
        // and what is in it.
        let mut end = below.clone();
        *end.last_mut().expect("it has a slash") += 1;
        let rows = statement
            .query(params![chain, position, start, end, below])
            .map_err(failed)?;
        run(&mut Tree { rows })
    }

    /// List `path` in a snapshot: what is in a directory, with `deep` all
    /// below it, or one entry of another type.
    pub fn list(
        &self,
        id: &str,
        path: &Path,
        deep: bool,
        each: &mut dyn FnMut(Node) -> Result<()>,
    ) -> Result<()> {
        let path = clean_path(path);
        let mut found = path == Path::new("/");
        self.walk(id, &path, &mut |tree| {
            while let Some(node) = tree.next()? {
                found = true;
                let wanted = if node.path.0 == path {
                    node.kind != EntryType::Dir
                } else {
                    deep || node.path.0.parent() == Some(&*path)
                };
                if wanted {
                    each(node)?;
                }
            }
            Ok(())
        })?;
        if found {
            Ok(())
        } else {
            Err(Error::no_such_member(format!(
                "the snapshot has no {}",
                path.display()
            )))
        }
    }

    /// Find versions of entries in these snapshots, which `sync` has read.
    pub fn find(
        &self,
        snapshots: &[Summary],
        query: &Query,
        each: &mut dyn FnMut(Found) -> Result<()>,
    ) -> Result<()> {
        self.scan(snapshots, query, &mut |node, inside| {
            each(Found {
                host: inside[0].host.clone(),
                snapshots: inside.iter().map(|snapshot| snapshot.id.clone()).collect(),
                node,
            })?;
            Ok(ControlFlow::Continue(()))
        })
    }

    /// As `find`, with all versions of an entry together. Ends after `limit`
    /// entries, and says whether there are more.
    pub fn search(
        &self,
        snapshots: &[Summary],
        query: &Query,
        limit: usize,
    ) -> Result<(Vec<Hit>, bool)> {
        let mut hits: Vec<Hit> = Vec::new();
        let mut contents = HashSet::new();
        let mut more = false;
        self.scan(snapshots, query, &mut |node, inside| {
            let newest = inside[inside.len() - 1];
            // One file after the other, on one computer after the other.
            let same = hits.last_mut().filter(|hit| {
                hit.node.path == node.path
                    && (&hit.newest.host, &hit.newest.paths) == (&newest.host, &newest.paths)
            });
            let target = node.target.as_ref().map(|target| target.0.clone());
            // Two names of a file have the same content.
            let kind = (!has_content(node.kind)).then_some(node.kind);
            let content = (kind, node.b3, target);
            if let Some(hit) = same {
                contents.insert(content);
                hit.versions = contents.len();
                hit.snapshots += inside.len();
                if hit.newest.instant() <= newest.instant() {
                    (hit.newest, hit.node) = (newest.clone(), node);
                }
                return Ok(ControlFlow::Continue(()));
            }
            if hits.len() == limit {
                more = true;
                return Ok(ControlFlow::Break(()));
            }
            contents = HashSet::from([content]);
            hits.push(Hit {
                node,
                versions: 1,
                snapshots: inside.len(),
                newest: newest.clone(),
            });
            Ok(ControlFlow::Continue(()))
        })?;
        Ok((hits, more))
    }

    /// Call `each` with every version that fits and the snapshots that have it,
    /// the oldest first. There is at least one.
    fn scan(&self, snapshots: &[Summary], query: &Query, each: &mut Each<'_>) -> Result<()> {
        let mut chains: BTreeMap<i64, BTreeMap<i64, usize>> = BTreeMap::new();
        for (index, snapshot) in snapshots.iter().enumerate() {
            let (chain, position) = self.place(&snapshot.id)?;
            chains.entry(chain).or_default().insert(position, index);
        }
        let mut statement = self
            .db
            .prepare(&format!(
                "SELECT {COLUMNS}, first, last FROM versions WHERE chain = ?1 ORDER BY path, first"
            ))
            .map_err(failed)?;
        for (chain, members) in chains {
            let mut rows = statement.query([chain]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                if !query.may_match(row).map_err(failed)? {
                    continue;
                }
                let (first, last): (i64, i64) =
                    (|| Ok((row.get(12)?, row.get(13)?)))().map_err(failed)?;
                let mut inside: Vec<_> = members.range(first..=last).map(|(_, at)| *at).collect();
                if inside.is_empty() {
                    continue;
                }
                // As in the list, which has the oldest first.
                inside.sort_unstable();
                let inside: Vec<_> = inside.into_iter().map(|at| &snapshots[at]).collect();
                let node = Node::read(row).map_err(failed)?;
                if each(node, &inside)?.is_break() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// The versions of a file or link that differ in content, in the order of
    /// the snapshots, which are sorted and which `sync` has read.
    pub fn versions(&self, snapshots: &[Summary], path: &Path) -> Result<Vec<Version>> {
        let mut found = Vec::new();
        let mut find = self
            .db
            .prepare_cached(
                "SELECT kind, b3, target, extra, first, last, mtime FROM versions
                 WHERE chain = ?1 AND path = ?2 ORDER BY first",
            )
            .map_err(failed)?;
        for (chain, members) in self.chains(snapshots)? {
            let mut rows = find
                .query(params![chain, path.as_os_str().as_bytes()])
                .map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                let (kind, inside, mtime_ns) = (|| {
                    let inside = members.range(row.get::<_, i64>(4)?..=row.get(5)?);
                    let kind: usize = row.get(0)?;
                    Ok((kind, inside.map(|(_, index)| *index).min(), row.get(6)?))
                })()
                .map_err(failed)?;
                let Some(snapshot) = inside else { continue };
                // Two names of a file have the same content.
                let content: Content = match KINDS.get(kind) {
                    None | Some(EntryType::Dir) => continue,
                    Some(EntryType::File | EntryType::Hardlink) => {
                        (0, row.get(1).map_err(failed)?, None, None)
                    }
                    Some(_) => (
                        kind,
                        None,
                        row.get(2).map_err(failed)?,
                        row.get(3).map_err(failed)?,
                    ),
                };
                found.push((snapshot, content, mtime_ns));
            }
        }
        found.sort();
        let mut seen = HashSet::new();
        found.retain(|(_, content, _)| seen.insert(content.clone()));
        let version = |(snapshot, _, mtime_ns)| Version { snapshot, mtime_ns };
        Ok(found.into_iter().map(version).collect())
    }

    /// The names that a directory has in any of these snapshots.
    pub fn names(&self, snapshots: &[Summary], path: &Path) -> Result<BTreeSet<OsString>> {
        let mut names = BTreeSet::new();
        let (below, end) = inside(path);
        let mut find = self
            .db
            .prepare_cached(
                "SELECT path, first, last FROM versions
                 WHERE chain = ?1 AND path >= ?2 AND path < ?3 ORDER BY path, first",
            )
            .map_err(failed)?;
        for (chain, members) in self.chains(snapshots)? {
            let mut from = below.clone();
            'search: loop {
                let mut rows = find.query(params![chain, from, end]).map_err(failed)?;
                while let Some(row) = rows.next().map_err(failed)? {
                    let (path, first, last): (Vec<u8>, i64, i64) =
                        (|| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))().map_err(failed)?;
                    let rest = &path[below.len()..];
                    if let Some(slash) = rest.iter().position(|&byte| byte == b'/') {
                        // Go on after all that is in this directory.
                        from = path[..below.len() + slash].to_vec();
                        from.push(b'/' + 1);
                        continue 'search;
                    }
                    if !rest.is_empty() && members.range(first..=last).next().is_some() {
                        names.insert(OsStr::from_bytes(rest).to_owned());
                    }
                }
                break;
            }
        }
        Ok(names)
    }

    /// Up to `limit` entries that a directory has in a snapshot, in the order of
    /// their names, from the one after `after` on. What the backup did not
    /// include but what leads to it is there too.
    pub fn folder(
        &self,
        id: &str,
        path: &Path,
        after: Option<&OsStr>,
        limit: usize,
    ) -> Result<Vec<Node>> {
        let (chain, position) = self.place(id)?;
        let (below, end) = inside(&clean_path(path));
        let mut statement = self
            .db
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM versions
                 WHERE chain = ?1 AND path >= ?3 AND path < ?4 AND first <= ?2 AND last >= ?2
                 ORDER BY path"
            ))
            .map_err(failed)?;
        // The names from `after` on. Names that start with it come too, so the
        // order here is that of whole paths, in which `a-b` is before `a/c`.
        let mut from = below.clone();
        if let Some(after) = after {
            from.extend_from_slice(after.as_bytes());
            from.push(0);
        }
        let mut found: Vec<Node> = Vec::new();
        'search: loop {
            let mut rows = statement
                .query(params![chain, position, from, end])
                .map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                let bytes = row.get_ref(0).and_then(|it| Ok(it.as_blob()?));
                let bytes = bytes.map_err(failed)?;
                let rest = &bytes[below.len()..];
                if rest.is_empty() {
                    continue;
                }
                let Some(slash) = rest.iter().position(|&byte| byte == b'/') else {
                    if found.len() == limit {
                        return Ok(found);
                    }
                    found.push(Node::read(row).map_err(failed)?);
                    continue;
                };
                let folder = &bytes[..below.len() + slash];
                // Go on after all that is in this directory.
                let mut next = folder.to_vec();
                next.push(b'/' + 1);
                let name = &rest[..slash];
                let known = after.is_some_and(|after| name <= after.as_bytes())
                    || found.iter().rev().any(|node| node.bytes() == folder);
                if !known {
                    if found.len() == limit {
                        return Ok(found);
                    }
                    found.push(Node::made(folder));
                }
                from = next;
                continue 'search;
            }
            return Ok(found);
        }
    }

    /// One entry of a snapshot.
    pub fn entry(&self, id: &str, path: &Path) -> Result<Option<Node>> {
        let (chain, position) = self.place(id)?;
        self.db
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM versions
                 WHERE chain = ?1 AND path = ?3 AND first <= ?2 AND last >= ?2"
            ))
            .and_then(|mut statement| {
                let path = clean_path(path);
                statement
                    .query_row(
                        params![chain, position, path.as_os_str().as_bytes()],
                        Node::read,
                    )
                    .optional()
            })
            .map_err(failed)
    }

    /// The names in a directory below which two snapshots differ, or which only
    /// one of them has.
    pub fn changed(&self, old: &str, new: &str, path: &Path) -> Result<BTreeSet<OsString>> {
        let path = clean_path(path);
        let (below, end) = inside(&path);
        let mut names = BTreeSet::new();
        let (old_place, new_place) = (self.place(old)?, self.place(new)?);
        if old_place.0 != new_place.0 {
            self.diff(old, new, &path, &mut |difference| {
                let path = difference.path().as_os_str().as_bytes();
                if let Some(rest) = path.strip_prefix(&*below) {
                    let name = rest.split(|&byte| byte == b'/').next().unwrap_or(rest);
                    names.insert(OsStr::from_bytes(name).to_owned());
                }
                Ok(())
            })?;
            return Ok(names);
        }
        let (a, b) = (old_place.1.min(new_place.1), old_place.1.max(new_place.1));
        // Versions that one of the two has and the other has not.
        let mut statement = self
            .db
            .prepare_cached(
                "SELECT path FROM versions WHERE chain = ?1 AND path >= ?4 AND path < ?5
                 AND ((first <= ?2 AND last >= ?2) <> (first <= ?3 AND last >= ?3))
                 ORDER BY path",
            )
            .map_err(failed)?;
        let mut from = below.clone();
        loop {
            let next: Option<Vec<u8>> = statement
                .query_row(params![old_place.0, a, b, from, end], |row| row.get(0))
                .optional()
                .map_err(failed)?;
            let Some(path) = next else {
                return Ok(names);
            };
            let rest = &path[below.len()..];
            let Some(slash) = rest.iter().position(|&byte| byte == b'/') else {
                if !rest.is_empty() {
                    names.insert(OsStr::from_bytes(rest).to_owned());
                }
                from = path;
                from.push(0);
                continue;
            };
            names.insert(OsStr::from_bytes(&rest[..slash]).to_owned());
            from = path[..below.len() + slash].to_vec();
            from.push(b'/' + 1);
        }
    }

    /// All that these snapshots have at `path`: an entry, and the places in the
    /// list of those that have it like this.
    pub fn history(&self, snapshots: &[Summary], path: &Path) -> Result<Vec<(Node, Vec<usize>)>> {
        let path = clean_path(path);
        let mut found = Vec::new();
        let mut statement = self
            .db
            .prepare_cached(&format!(
                "SELECT {COLUMNS}, first, last FROM versions
                 WHERE chain = ?1 AND path = ?2 ORDER BY first"
            ))
            .map_err(failed)?;
        for (chain, members) in self.chains(snapshots)? {
            let mut rows = statement
                .query(params![chain, path.as_os_str().as_bytes()])
                .map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                let (first, last): (i64, i64) =
                    (|| Ok((row.get(12)?, row.get(13)?)))().map_err(failed)?;
                let places: Vec<_> = members.range(first..=last).map(|(_, at)| *at).collect();
                if !places.is_empty() {
                    found.push((Node::read(row).map_err(failed)?, places));
                }
            }
        }
        Ok(found)
    }

    /// Whether `sync` has read this snapshot.
    pub fn knows(&self, id: &str) -> bool {
        self.known.contains_key(id)
    }

    /// Positions in chains, with the places of the snapshots in the list.
    fn chains(&self, snapshots: &[Summary]) -> Result<BTreeMap<i64, BTreeMap<i64, usize>>> {
        let mut chains: BTreeMap<i64, BTreeMap<i64, usize>> = BTreeMap::new();
        for (index, snapshot) in snapshots.iter().enumerate() {
            let (chain, position) = self.place(&snapshot.id)?;
            chains.entry(chain).or_default().insert(position, index);
        }
        Ok(chains)
    }

    /// Tell what `path` has in `new` that it does not have in `old`, and the
    /// other way round. The order is that of the paths.
    pub fn diff(
        &self,
        old: &str,
        new: &str,
        path: &Path,
        each: &mut dyn FnMut(Difference) -> Result<()>,
    ) -> Result<()> {
        let path = clean_path(path);
        let mut found = path == Path::new("/");
        self.walk(old, &path, &mut |old| {
            self.walk(new, &path, &mut |new| {
                let (mut a, mut b) = (old.next()?, new.next()?);
                found |= a.is_some() || b.is_some();
                loop {
                    let order = match (&a, &b) {
                        (None, None) => return Ok(()),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        (Some(a), Some(b)) => a.bytes().cmp(b.bytes()),
                    };
                    let from = order.is_le().then(|| a.take()).flatten();
                    let to = order.is_ge().then(|| b.take()).flatten();
                    if order.is_le() {
                        a = old.next()?;
                    }
                    if order.is_ge() {
                        b = new.next()?;
                    }
                    if let Some(difference) = Difference::new(from, to) {
                        each(difference)?;
                    }
                }
            })
        })?;
        if found {
            Ok(())
        } else {
            Err(Error::no_such_member(format!(
                "neither snapshot has {}",
                path.display()
            )))
        }
    }
}

/// Kind, digest, target and the rest.
type Content = (usize, Option<[u8; 32]>, Option<Vec<u8>>, Option<Vec<u8>>);

/// A version of a file.
pub struct Version {
    /// The first snapshot that has it, as its place in the list.
    pub snapshot: usize,
    pub mtime_ns: i64,
}

/// The first path in a directory, and the first after all in it.
fn inside(path: &Path) -> (Vec<u8>, Vec<u8>) {
    let mut below = path.as_os_str().as_bytes().to_vec();
    if below != b"/" {
        below.push(b'/');
    }
    let mut end = below.clone();
    *end.last_mut().expect("it has a slash") += 1;
    (below, end)
}

/// An absolute path without `.` and double slashes.
fn clean_path(path: &Path) -> PathBuf {
    Path::new("/").join(path).components().collect()
}

/// What to search for. All that is given has to be true.
#[derive(Debug, Default)]
pub struct Query {
    /// As for a backup, but a match does not take what is below it.
    pub patterns: Patterns,
    pub b3: Option<[u8; 32]>,
    /// A file is also what has several names.
    pub kind: Option<EntryType>,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    /// Changed at this time or later, in seconds since 1970.
    pub newer: Option<i64>,
    pub older: Option<i64>,
}

impl Query {
    /// What somebody types to find a file: the digest of its content, a pattern
    /// with `*` or `?`, or a part of the path that reaches into the name.
    /// Upper and lower case are the same.
    pub fn words(text: &str) -> Result<Self> {
        if let Ok(b3) = parse_digest(text) {
            return Ok(Self {
                b3: Some(b3),
                ..Self::default()
            });
        }
        let pattern = if text.contains(['*', '?']) {
            text.to_owned()
        } else {
            format!("re:{}[^/]*$", regex::escape(text))
        };
        Ok(Self {
            patterns: Patterns::new([(pattern.as_str(), true)])?,
            ..Self::default()
        })
    }

    /// Looks at the columns that decide, the cheap ones first.
    fn may_match(&self, row: &Row<'_>) -> rusqlite::Result<bool> {
        let kind = KINDS.get(usize::from(row.get::<_, u16>(1)?));
        let is_file = kind.is_some_and(|kind| has_content(*kind));
        if let Some(wanted) = self.kind
            && !(kind == Some(&wanted) || wanted == EntryType::File && is_file)
        {
            return Ok(false);
        }
        if self.min_size.is_some() || self.max_size.is_some() {
            let size = row.get::<_, i64>(2)? as u64;
            if !is_file
                || self.min_size.is_some_and(|min| size < min)
                || self.max_size.is_some_and(|max| size > max)
            {
                return Ok(false);
            }
        }
        if self.newer.is_some() || self.older.is_some() {
            let time = row.get::<_, i64>(3)?.div_euclid(1_000_000_000);
            if self.newer.is_some_and(|newer| time < newer)
                || self.older.is_some_and(|older| time > older)
            {
                return Ok(false);
            }
        }
        if let Some(b3) = &self.b3
            && row.get_ref(9)?.as_blob_or_null()? != Some(b3)
        {
            return Ok(false);
        }
        if self.patterns.is_empty() {
            return Ok(true);
        }
        let path = Path::new(OsStr::from_bytes(row.get_ref(0)?.as_blob()?));
        let directory = kind == Some(&EntryType::Dir);
        Ok(self.patterns.matched(path, directory) == Some(true))
    }
}

/// One version of an entry, and the snapshots that have it, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub host: String,
    pub snapshots: Vec<String>,
    #[serde(flatten)]
    pub node: Node,
}

/// An entry with all of its versions that fit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// As in the newest snapshot that has it.
    pub node: Node,
    /// How many differ in content.
    pub versions: usize,
    pub snapshots: usize,
    pub newest: Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Removed,
    /// The content, or the target of a link.
    Content,
    /// Only the time, the owner, the mode or an attribute.
    Metadata,
    /// It is something else now, such as a directory in place of a file.
    Type,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Difference {
    pub change: Change,
    pub old: Option<Node>,
    pub new: Option<Node>,
}

impl Difference {
    pub fn new(old: Option<Node>, new: Option<Node>) -> Option<Self> {
        let change = match (&old, &new) {
            (None, None) => return None,
            (None, _) => Change::Added,
            (_, None) => Change::Removed,
            // Which name of a file comes first is of no interest.
            (Some(a), Some(b))
                if a.kind != b.kind && !(has_content(a.kind) && has_content(b.kind)) =>
            {
                Change::Type
            }
            (Some(a), Some(b)) if a.b3 != b.b3 || a.target != b.target => Change::Content,
            (Some(a), Some(b)) => {
                let same_kind = Node {
                    kind: a.kind,
                    ..b.clone()
                };
                if !a.is_changed(&same_kind) {
                    return None;
                }
                Change::Metadata
            }
        };
        Some(Self { change, old, new })
    }

    pub fn path(&self) -> &Path {
        let node = self.new.as_ref().or(self.old.as_ref());
        &node.expect("one of them is there").path.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// `files` files in directories of 100. Each day some of them change.
    fn tree(files: u32, day: u32, each: &mut dyn FnMut(Node) -> io::Result<()>) -> io::Result<()> {
        for n in 0..files {
            let changed = (0..=day).rev().find(|day| (n + day * 7919) % 2000 == 0);
            let kind = if n % 50 == 0 { "odt" } else { "jpg" };
            let version = u64::from(changed.unwrap_or(0));
            each(Node {
                path: PathBuf::from(format!(
                    "/home/someone/documents/{:05}/a file {n:08}.{kind}",
                    n / 100
                ))
                .into(),
                kind: EntryType::File,
                size: 1000 + version,
                mtime_ns: 1_700_000_000_000_000_000 + version as i64,
                mode: 0o644,
                uid: 1000,
                gid: 1000,
                user: Some("someone".into()),
                group: Some("someone".into()),
                b3: Some(*blake3::hash(&(u64::from(n) << 32 | version).to_le_bytes()).as_bytes()),
                target: None,
                extra: None,
            })?;
        }
        Ok(())
    }

    fn summary(day: i64) -> Summary {
        let time = jiff::Timestamp::from_second(1_700_000_000 + day * 86400).unwrap();
        Summary {
            id: format!("day-{day}"),
            time: time.to_string(),
            host: "test".into(),
            user: "someone".into(),
            paths: vec!["/home".into()],
            tags: Vec::new(),
            description: String::new(),
            parent: None,
            program: "test".into(),
            standalone: false,
            entries: 1_000_000,
            files: 1_000_000,
            bytes: 1,
        }
    }

    fn file(path: &str, content: &str) -> Node {
        Node {
            kind: EntryType::File,
            b3: Some(*blake3::hash(content.as_bytes()).as_bytes()),
            size: content.len() as u64,
            ..Node::made(path.as_bytes())
        }
    }

    /// What the snapshot browser of the app asks (GUI-5).
    #[test]
    fn a_folder_its_changes_and_the_history_of_a_file() {
        let mut catalog = Catalog::open(None).unwrap();
        let days = [
            vec![
                file("/home/a-b", "1"),
                Node::made(b"/home/a"),
                file("/home/a/deep/x", "1"),
                file("/home/a/y", "1"),
                file("/home/gone/z", "1"),
                file("/home/same/z", "1"),
            ],
            vec![
                file("/home/a-b", "2"),
                Node::made(b"/home/a"),
                file("/home/a/deep/x", "2"),
                file("/home/a/y", "1"),
                file("/home/new", "1"),
                file("/home/same/z", "1"),
            ],
        ];
        let snapshots = [summary(0), summary(1)];
        for (snapshot, nodes) in snapshots.iter().zip(days) {
            let mut nodes = nodes;
            nodes.sort_by(|a, b| a.bytes().cmp(b.bytes()));
            let insert = |each: &mut dyn FnMut(Node) -> io::Result<()>| {
                nodes.iter().cloned().try_for_each(each)
            };
            catalog.insert(snapshot, insert).unwrap();
        }
        let folder = |id: &str, path: &str, after: Option<&str>, limit| {
            let after = after.map(OsStr::new);
            let found = catalog.folder(id, Path::new(path), after, limit).unwrap();
            let names = found
                .iter()
                .map(|node| node.path.0.to_str().unwrap().to_owned());
            names.collect::<Vec<_>>()
        };
        assert_eq!(folder("day-0", "/", None, 9), ["/home"]);
        let all = ["/home/a", "/home/a-b", "/home/gone", "/home/same"];
        assert_eq!(folder("day-0", "/home", None, 9), all);
        assert_eq!(folder("day-0", "/home/", None, 2), all[..2]);
        // One page after the other gives the same.
        for (at, after) in ["a", "a-b", "gone", "same"].into_iter().enumerate() {
            assert_eq!(folder("day-0", "/home", Some(after), 9), all[at + 1..]);
        }
        let changed = |old, new, path| {
            let names = catalog.changed(old, new, Path::new(path)).unwrap();
            let names = names.into_iter().map(|name| name.into_string().unwrap());
            names.collect::<Vec<_>>()
        };
        for (old, new) in [("day-0", "day-1"), ("day-1", "day-0")] {
            assert_eq!(changed(old, new, "/home"), ["a", "a-b", "gone", "new"]);
            assert_eq!(changed(old, new, "/home/a"), ["deep"]);
            assert_eq!(changed(old, new, "/home/same"), [""; 0]);
        }
        let history = catalog.history(&snapshots, Path::new("/home/a-b")).unwrap();
        let places: Vec<_> = history.iter().map(|(_, places)| places.clone()).collect();
        assert_eq!(places, [[0], [1]]);
        let history = catalog.history(&snapshots, Path::new("/home/a/y")).unwrap();
        assert_eq!(history[0].1, [0, 1]);
    }

    /// `cargo test --release -p xb-core --lib a_million -- --ignored --nocapture`
    #[test]
    #[ignore = "slow; times the snapshot browser with a million files"]
    fn a_million_files_are_browsed_in_200_ms() {
        let mut catalog = Catalog::open(None).unwrap();
        for day in 0..2 {
            let nodes =
                |each: &mut dyn FnMut(Node) -> io::Result<()>| tree(1_000_000, day as u32, each);
            catalog.insert(&summary(day), nodes).unwrap();
        }
        for path in [
            "/",
            "/home/someone/documents",
            "/home/someone/documents/00042",
        ] {
            let started = Instant::now();
            let found = catalog
                .folder("day-1", Path::new(path), None, 1000)
                .unwrap();
            let listed = started.elapsed();
            let names = catalog.changed("day-0", "day-1", Path::new(path)).unwrap();
            let changed = started.elapsed() - listed;
            println!(
                "{path}: {} entries in {listed:?}, {} changed in {changed:?}",
                found.len(),
                names.len()
            );
            assert!(listed.as_millis() < 200);
        }
    }

    /// `cargo test --release -p xb-core --lib a_year -- --ignored --nocapture`
    #[test]
    #[ignore = "slow; times a search in 365 snapshots of a million files"]
    fn a_year_of_snapshots_is_searched_in_two_seconds() {
        let mut catalog = Catalog::open(None).unwrap();
        let started = Instant::now();
        let snapshots: Vec<_> = (0..365).map(summary).collect();
        for (day, snapshot) in (0..).zip(&snapshots) {
            catalog
                .insert(snapshot, |each| tree(1_000_000, day, each))
                .unwrap();
        }
        println!("read in {:?}", started.elapsed());
        let query = Query {
            patterns: Patterns::new([("*.odt", false)]).unwrap(),
            ..Query::default()
        };
        for limit in [60_000, 2000] {
            let started = Instant::now();
            let mut count = 0;
            catalog
                .find(&snapshots, &query, &mut |_| {
                    count += 1;
                    Ok(())
                })
                .unwrap();
            let took = started.elapsed().as_millis();
            println!("{count} versions in {took} ms");
            assert!(took < limit);
        }
        // What somebody types in the app, the last of which finds nothing.
        for text in ["*.odt", "report", "e", &"0".repeat(64)] {
            let query = Query::words(text).unwrap();
            let started = Instant::now();
            let (hits, more) = catalog.search(&snapshots, &query, 200).unwrap();
            println!(
                "{text}: {} hits, {more}, {:?}",
                hits.len(),
                started.elapsed()
            );
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
        }
    }
}
