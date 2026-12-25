//! On-disk dedup index (BAK-3): SQLite with bounded page cache.
//!
//! Chunk IDs are stored as 32 raw bytes and parts as small integers, so a
//! chunk costs about 50 bytes on disk and none in memory beyond the page
//! cache. The database is a rebuildable cache of the repository's part
//! indexes. Where two parts hold the same content, the one with the smaller
//! part ID wins, so a rebuild in any order gives the same rows.

use super::{
    DedupIndex, Found, Leftover, MemberKey, MemoryIndex, Span, broken_part, ingest, leftovers,
    load_leftover, load_snapshot, member_kinds,
};
use crate::sqlite::{self, failed as db_err, is_busy};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use xb_format::snapshot::{EntryType, PartRef, Repository, Snapshot, Store};

const SCHEMA_VERSION: i64 = 1;
/// Page cache budget. The rest of the index lives on disk.
const CACHE_KIB: i64 = 64 << 10;
/// How long to wait for another process that writes to the database. A
/// backup does so until it ends, so waiting longer is seldom of use.
const PATIENCE: Duration = Duration::from_secs(2);

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn raw_id(hex_id: &str) -> io::Result<[u8; 32]> {
    let mut out = [0; 32];
    hex::decode_to_slice(hex_id, &mut out).map_err(|_| bad("content ID is not 64 hex digits"))?;
    Ok(out)
}

fn kind_code(kind: EntryType) -> i64 {
    match kind {
        EntryType::File => 0,
        EntryType::Dir => 1,
        EntryType::Symlink => 2,
        EntryType::Hardlink => 3,
        EntryType::Fifo => 4,
        EntryType::Char => 5,
        EntryType::Block => 6,
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub snapshots_added: usize,
    pub snapshots_removed: usize,
    /// Of backups that did not finish.
    pub checkpoints_added: usize,
    pub parts_added: usize,
    pub parts_removed: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub parts: u64,
    pub members: u64,
    pub chunks: u64,
}

pub struct DiskIndex {
    db: Connection,
    in_tx: bool,
    /// The part most recently looked up, which is what a drain inserts into.
    last_part: Option<(String, i64)>,
    private: Option<Private>,
}

/// While another backup of this computer writes to the database, this one
/// keeps what it adds in memory. The next one reads it from the repository.
#[derive(Default)]
struct Private {
    added: MemoryIndex,
    /// Parts in the database that no snapshot lists any more.
    gone: HashSet<String>,
}

impl DiskIndex {
    /// Open or create the index at `path`. An unreadable or old database is
    /// deleted and started again, since everything in it can be rebuilt.
    pub fn open(path: &Path) -> io::Result<Self> {
        sqlite::open(path, |db| Self::init(db, true))
    }

    pub fn in_memory() -> io::Result<Self> {
        let db = Connection::open_in_memory().map_err(db_err)?;
        Self::init(db, false).map_err(db_err)
    }

    fn init(db: Connection, file: bool) -> rusqlite::Result<Self> {
        if file {
            db.pragma_update(None, "journal_mode", "WAL")?;
        }
        db.pragma_update(None, "cache_size", -CACHE_KIB)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION && version != 0 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS parts (
                    num INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE,
                    size INTEGER NOT NULL, idx_b3 TEXT NOT NULL, idx_size INTEGER NOT NULL,
                    loaded INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE IF NOT EXISTS chunks (
                    id BLOB PRIMARY KEY, part INTEGER NOT NULL,
                    off INTEGER NOT NULL, len INTEGER NOT NULL) WITHOUT ROWID;
                CREATE INDEX IF NOT EXISTS chunks_part ON chunks(part);
                CREATE TABLE IF NOT EXISTS members (
                    kind INTEGER NOT NULL, dmaj INTEGER NOT NULL, dmin INTEGER NOT NULL,
                    id BLOB NOT NULL, part INTEGER NOT NULL, member BLOB NOT NULL,
                    off INTEGER NOT NULL, len INTEGER NOT NULL,
                    PRIMARY KEY (kind, dmaj, dmin, id)) WITHOUT ROWID;
                CREATE INDEX IF NOT EXISTS members_part ON members(part);
                CREATE TABLE IF NOT EXISTS snapshots (id TEXT PRIMARY KEY) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS checkpoint_parts (
                    checkpoint TEXT NOT NULL, part TEXT NOT NULL,
                    PRIMARY KEY (checkpoint, part)) WITHOUT ROWID;",
        )?;
        if version != SCHEMA_VERSION {
            db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self {
            db,
            in_tx: false,
            last_part: None,
            private: None,
        })
    }

    /// Start to write. Returns the index in memory if that is where to.
    fn begin(&mut self) -> io::Result<Option<&mut MemoryIndex>> {
        if !self.in_tx && self.private.is_none() {
            self.db.busy_timeout(PATIENCE).map_err(db_err)?;
            match self.db.execute_batch("BEGIN IMMEDIATE") {
                Ok(()) => self.in_tx = true,
                Err(error) if is_busy(&error) => self.private = Some(Private::default()),
                Err(error) => return Err(db_err(error)),
            }
        }
        Ok(self.private.as_mut().map(|private| &mut private.added))
    }

    /// `sync` without writing to the database.
    fn sync_private<S: Store>(
        &mut self,
        repo: &Repository<S>,
        snapshots: &[Snapshot],
        known: &HashSet<String>,
        unfinished: &[Leftover],
        live_parts: &HashSet<&str>,
    ) -> io::Result<SyncReport> {
        let mut private = Private {
            added: MemoryIndex::default(),
            gone: self
                .ids("SELECT id FROM parts")?
                .into_iter()
                .filter(|id| !live_parts.contains(id.as_str()))
                .collect(),
        };
        let mut report = SyncReport {
            parts_removed: private.gone.len(),
            ..SyncReport::default()
        };
        for snapshot in snapshots {
            if !known.contains(snapshot.snapshot_id.as_str()) {
                load_snapshot(&mut private.added, repo, snapshot)?;
                report.snapshots_added += 1;
            }
        }
        for leftover in unfinished {
            load_leftover(&mut private.added, repo, leftover)?;
            report.checkpoints_added += 1;
        }
        self.private = Some(private);
        Ok(report)
    }

    fn ids(&self, sql: &str) -> io::Result<HashSet<String>> {
        self.db
            .prepare(sql)
            .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
            .map_err(db_err)
    }

    /// Whether what the database says about this part still counts.
    fn stands(&self, part: &str) -> bool {
        self.private
            .as_ref()
            .is_none_or(|private| !private.gone.contains(part))
    }

    fn part_num(&mut self, id: &str) -> io::Result<i64> {
        if let Some((last, num)) = &self.last_part
            && last == id
        {
            return Ok(*num);
        }
        let num: i64 = self
            .db
            .prepare_cached("SELECT num FROM parts WHERE id = ?1")
            .and_then(|mut s| s.query_row([id], |r| r.get(0)))
            .optional()
            .map_err(db_err)?
            .ok_or_else(|| bad("member inserted before its part"))?;
        self.last_part = Some((id.to_owned(), num));
        Ok(num)
    }

    pub fn counts(&self) -> io::Result<Counts> {
        let count = |table: &str| -> io::Result<u64> {
            self.db
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                    r.get::<_, i64>(0)
                })
                .map_err(db_err)
                .map(|n| n as u64)
        };
        Ok(Counts {
            parts: count("parts")?,
            members: count("members")?,
            chunks: count("chunks")?,
        })
    }

    /// A digest of every row, independent of insertion order. Two indexes
    /// with the same fingerprint answer every lookup the same way.
    pub fn fingerprint(&self) -> io::Result<String> {
        let mut hash = blake3::Hasher::new();
        let mut rows = |sql: &str, columns: usize| -> rusqlite::Result<()> {
            let mut stmt = self.db.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                for i in 0..columns {
                    match row.get_ref(i)? {
                        rusqlite::types::ValueRef::Integer(n) => hash.update(&n.to_le_bytes()),
                        rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => {
                            hash.update(&(t.len() as u64).to_le_bytes());
                            hash.update(t)
                        }
                        _ => hash.update(b"-"),
                    };
                }
            }
            hash.update(b"|");
            Ok(())
        };
        let mut run = || -> rusqlite::Result<()> {
            rows(
                "SELECT id, size, idx_b3, idx_size FROM parts ORDER BY id",
                4,
            )?;
            rows(
                "SELECT c.id, p.id, c.off, c.len FROM chunks c JOIN parts p ON p.num = c.part
                 ORDER BY c.id",
                4,
            )?;
            rows(
                "SELECT m.kind, m.dmaj, m.dmin, m.id, p.id, m.member, m.off, m.len
                 FROM members m JOIN parts p ON p.num = m.part
                 ORDER BY m.kind, m.dmaj, m.dmin, m.id",
                8,
            )
        };
        run().map_err(db_err)?;
        Ok(hash.finalize().to_hex().to_string())
    }

    /// Bring the index in line with the repository's committed snapshots:
    /// drop parts no snapshot lists, ingest the ones it has not seen. The
    /// checkpoints of backups that did not finish count like snapshots. Cheap
    /// when nothing changed. Safe to run on a deleted or stale cache, and
    /// after another host has added snapshots.
    pub fn sync<S: Store>(&mut self, repo: &Repository<S>) -> io::Result<SyncReport> {
        self.sync_where(repo, |_| true)
    }

    /// The same with only some of the snapshots. A new snapshot that used the
    /// parts of a forgotten one would keep them.
    pub fn sync_where<S: Store>(
        &mut self,
        repo: &Repository<S>,
        wanted: impl Fn(&str) -> bool,
    ) -> io::Result<SyncReport> {
        let mut snapshots = repo.snapshots()?;
        snapshots.sort_by(|a, b| a.snapshot_id.cmp(&b.snapshot_id));
        let committed: HashSet<String> = snapshots
            .iter()
            .map(|s| s.snapshot_id.as_str().to_owned())
            .collect();
        snapshots.retain(|s| wanted(s.snapshot_id.as_str()));
        let live_snapshots: HashSet<String> = snapshots
            .iter()
            .map(|s| s.snapshot_id.as_str().to_owned())
            .collect();
        let known = self.ids("SELECT id FROM snapshots")?;
        let gone = known.difference(&live_snapshots).count();
        let seen = if gone == 0 {
            self.ids("SELECT DISTINCT checkpoint FROM checkpoint_parts")?
        } else {
            // All members are read again, as said below.
            HashSet::new()
        };
        let (kept, unfinished) = leftovers(repo, &committed, &seen)?;
        let mut kept_parts = Vec::new();
        for id in &kept {
            let parts: Vec<String> = self
                .db
                .prepare_cached("SELECT part FROM checkpoint_parts WHERE checkpoint = ?1")
                .and_then(|mut s| s.query_map([id], |r| r.get(0))?.collect())
                .map_err(db_err)?;
            kept_parts.extend(parts);
        }
        let live_parts: HashSet<&str> = snapshots
            .iter()
            .flat_map(|s| &s.parts)
            .chain(unfinished.iter().flat_map(|leftover| &leftover.parts))
            .map(|part| part.id.as_str())
            .chain(kept_parts.iter().map(String::as_str))
            .collect();
        let mut report = SyncReport::default();

        self.private = None;
        if self.begin()?.is_some() {
            return self.sync_private(repo, &snapshots, &known, &unfinished, &live_parts);
        }
        let result = (|| -> io::Result<()> {
            for id in self.ids("SELECT DISTINCT checkpoint FROM checkpoint_parts")? {
                if !kept.contains(&id) {
                    self.db
                        .execute("DELETE FROM checkpoint_parts WHERE checkpoint = ?1", [id])
                        .map_err(db_err)?;
                }
            }
            report.snapshots_removed = gone;
            if gone > 0 {
                // Member types come from manifests, so start those over.
                self.db
                    .execute_batch("DELETE FROM members; DELETE FROM snapshots;")
                    .map_err(db_err)?;
            }
            let stale: Vec<(i64, String)> = self
                .db
                .prepare("SELECT num, id FROM parts")
                .and_then(|mut s| {
                    s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .map_err(db_err)?
                .into_iter()
                .filter(|(_, id)| !live_parts.contains(id.as_str()))
                .collect();
            for (num, _) in &stale {
                for table in ["chunks", "members"] {
                    self.db
                        .execute(&format!("DELETE FROM {table} WHERE part = ?1"), [num])
                        .map_err(db_err)?;
                }
                self.db
                    .execute("DELETE FROM parts WHERE num = ?1", [num])
                    .map_err(db_err)?;
            }
            report.parts_removed = stale.len();
            self.last_part = None;

            let synced = self.ids("SELECT id FROM snapshots")?;
            for snapshot in &snapshots {
                if synced.contains(snapshot.snapshot_id.as_str()) {
                    continue;
                }
                let kinds = member_kinds(repo, snapshot)?;
                let with_members: HashSet<&str> =
                    kinds.keys().map(|(part, _)| part.as_str()).collect();
                for part in &snapshot.parts {
                    let inserted = self
                        .db
                        .execute(
                            "INSERT OR IGNORE INTO parts(id, size, idx_b3, idx_size)
                             VALUES (?1, ?2, ?3, ?4)",
                            params![part.id, part.size as i64, part.idx_b3, part.idx_size as i64],
                        )
                        .map_err(db_err)?;
                    report.parts_added += inserted;
                    let loaded: bool = self
                        .db
                        .query_row("SELECT loaded FROM parts WHERE id = ?1", [&part.id], |r| {
                            r.get(0)
                        })
                        .map_err(db_err)?;
                    let members = with_members.contains(part.id.as_str());
                    if loaded && !members {
                        continue;
                    }
                    let reader = repo
                        .part_reader(part)
                        .map_err(|error| broken_part(&part.id, error))?;
                    ingest(&mut *self, part, reader.records(), &kinds, !loaded)?;
                    self.db
                        .execute("UPDATE parts SET loaded = 1 WHERE id = ?1", [&part.id])
                        .map_err(db_err)?;
                }
                self.db
                    .execute(
                        "INSERT INTO snapshots(id) VALUES (?1)",
                        [snapshot.snapshot_id.as_str()],
                    )
                    .map_err(db_err)?;
                report.snapshots_added += 1;
            }
            for leftover in &unfinished {
                load_leftover(&mut *self, repo, leftover)?;
                for part in &leftover.parts {
                    self.db
                        .prepare_cached(
                            "INSERT INTO checkpoint_parts(checkpoint, part) VALUES (?1, ?2)",
                        )
                        .and_then(|mut s| s.execute([&leftover.id, &part.id]))
                        .map_err(db_err)?;
                }
                report.checkpoints_added += 1;
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.commit()?,
            Err(e) => {
                self.rollback();
                return Err(e);
            }
        }
        Ok(report)
    }

    fn rollback(&mut self) {
        if self.in_tx {
            let _ = self.db.execute_batch("ROLLBACK");
            self.in_tx = false;
        }
        self.last_part = None;
    }
}

impl Drop for DiskIndex {
    /// Uncommitted inserts belong to a backup that did not finish.
    fn drop(&mut self) {
        self.rollback();
    }
}

impl DedupIndex for DiskIndex {
    fn part(&self, id: &str) -> io::Result<Option<PartRef>> {
        let found = self
            .db
            .prepare_cached("SELECT id, size, idx_b3, idx_size FROM parts WHERE id = ?1")
            .and_then(|mut s| {
                s.query_row([id], |r| {
                    Ok(PartRef {
                        id: r.get(0)?,
                        size: r.get::<_, i64>(1)? as u64,
                        idx_b3: r.get(2)?,
                        idx_size: r.get::<_, i64>(3)? as u64,
                    })
                })
                .optional()
            })
            .map_err(db_err)?;
        match found {
            Some(found) if self.stands(&found.id) => Ok(Some(found)),
            _ => self
                .private
                .as_ref()
                .map_or(Ok(None), |private| private.added.part(id)),
        }
    }

    fn whole(&self, key: &MemberKey) -> io::Result<Option<Found>> {
        let (dmaj, dmin) = key
            .device
            .map_or((-1, -1), |(a, b)| (i64::from(a), i64::from(b)));
        let found = self
            .db
            .prepare_cached(
                "SELECT p.id, m.member, m.off, m.len FROM members m
                 JOIN parts p ON p.num = m.part
                 WHERE m.kind = ?1 AND m.dmaj = ?2 AND m.dmin = ?3 AND m.id = ?4",
            )
            .and_then(|mut s| {
                s.query_row(
                    params![kind_code(key.kind), dmaj, dmin, &raw_id_lossy(&key.id)[..]],
                    |r| {
                        let member: Vec<u8> = r.get(1)?;
                        Ok(Found {
                            part: r.get(0)?,
                            member: PathBuf::from(OsStr::from_bytes(&member)),
                            span: Span {
                                offset: r.get::<_, i64>(2)? as u64,
                                length: r.get::<_, i64>(3)? as u64,
                            },
                        })
                    },
                )
                .optional()
            })
            .map_err(db_err)?;
        match found {
            Some(found) if self.stands(&found.part) => Ok(Some(found)),
            _ => self
                .private
                .as_ref()
                .map_or(Ok(None), |private| private.added.whole(key)),
        }
    }

    fn chunk(&self, id: &str) -> io::Result<Option<(String, Span)>> {
        let found = self
            .db
            .prepare_cached(
                "SELECT p.id, c.off, c.len FROM chunks c JOIN parts p ON p.num = c.part
                 WHERE c.id = ?1",
            )
            .and_then(|mut s| {
                s.query_row([&raw_id_lossy(id)[..]], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        Span {
                            offset: r.get::<_, i64>(1)? as u64,
                            length: r.get::<_, i64>(2)? as u64,
                        },
                    ))
                })
                .optional()
            })
            .map_err(db_err)?;
        match found {
            Some(found) if self.stands(&found.0) => Ok(Some(found)),
            _ => self
                .private
                .as_ref()
                .map_or(Ok(None), |private| private.added.chunk(id)),
        }
    }

    fn insert_part(&mut self, part: &PartRef) -> io::Result<()> {
        if let Some(memory) = self.begin()? {
            return memory.insert_part(part);
        }
        self.db
            .prepare_cached(
                "INSERT INTO parts(id, size, idx_b3, idx_size, loaded) VALUES (?1, ?2, ?3, ?4, 1)
                 ON CONFLICT(id) DO UPDATE SET loaded = 1",
            )
            .and_then(|mut s| {
                s.execute(params![
                    part.id,
                    part.size as i64,
                    part.idx_b3,
                    part.idx_size as i64
                ])
            })
            .map_err(db_err)?;
        Ok(())
    }

    fn insert_whole(
        &mut self,
        key: MemberKey,
        part: &str,
        member: PathBuf,
        span: Span,
    ) -> io::Result<()> {
        if let Some(memory) = self.begin()? {
            return memory.insert_whole(key, part, member, span);
        }
        let num = self.part_num(part)?;
        let (dmaj, dmin) = key
            .device
            .map_or((-1, -1), |(a, b)| (i64::from(a), i64::from(b)));
        let id = raw_id(&key.id)?;
        self.db
            .prepare_cached(
                "INSERT INTO members(kind, dmaj, dmin, id, part, member, off, len)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(kind, dmaj, dmin, id) DO UPDATE SET
                    part = excluded.part, member = excluded.member,
                    off = excluded.off, len = excluded.len
                 WHERE (excluded.part <> members.part
                        AND (SELECT id FROM parts WHERE num = excluded.part)
                          < (SELECT id FROM parts WHERE num = members.part))
                    OR (excluded.part = members.part AND excluded.member < members.member)",
            )
            .and_then(|mut s| {
                s.execute(params![
                    kind_code(key.kind),
                    dmaj,
                    dmin,
                    &id[..],
                    num,
                    member.as_os_str().as_bytes(),
                    span.offset as i64,
                    span.length as i64
                ])
            })
            .map_err(db_err)?;
        Ok(())
    }

    fn insert_chunk(&mut self, id: &str, part: &str, span: Span) -> io::Result<()> {
        if let Some(memory) = self.begin()? {
            return memory.insert_chunk(id, part, span);
        }
        let num = self.part_num(part)?;
        let id = raw_id(id)?;
        self.db
            .prepare_cached(
                "INSERT INTO chunks(id, part, off, len) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                    part = excluded.part, off = excluded.off, len = excluded.len
                 WHERE (SELECT id FROM parts WHERE num = excluded.part)
                     < (SELECT id FROM parts WHERE num = chunks.part)",
            )
            .and_then(|mut s| {
                s.execute(params![
                    &id[..],
                    num,
                    span.offset as i64,
                    span.length as i64
                ])
            })
            .map_err(db_err)?;
        Ok(())
    }

    fn committed(&mut self, snapshot: &Snapshot) -> io::Result<()> {
        if self.begin()?.is_some() {
            return Ok(());
        }
        self.db
            .execute(
                "INSERT OR IGNORE INTO snapshots(id) VALUES (?1)",
                [snapshot.snapshot_id.as_str()],
            )
            .map_err(db_err)?;
        self.db
            .execute("UPDATE parts SET loaded = 1", [])
            .map_err(db_err)?;
        Ok(())
    }

    fn commit(&mut self) -> io::Result<()> {
        if self.in_tx {
            self.db.execute_batch("COMMIT").map_err(db_err)?;
            self.in_tx = false;
        }
        Ok(())
    }
}

/// A lookup with a malformed ID simply finds nothing.
fn raw_id_lossy(id: &str) -> [u8; 32] {
    raw_id(id).unwrap_or([0xFF; 32])
}
