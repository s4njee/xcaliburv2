//! Files cache: skip files that have not changed without reading them.
//!
//! One SQLite database per repository, keyed by (source, path bytes). The
//! cache is rebuildable, so any open failure or schema mismatch starts over.
//! The payload is opaque to the cache. The backup stores the file's manifest
//! entry there and reuses it when the file is unchanged.

use crate::scan::{Stamp, Time};
use rusqlite::{Connection, OptionalExtension, params};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const SCHEMA_VERSION: i64 = 2;
/// Entries whose timestamps are this close to the backup start are not
/// cached: a later write in the same clock tick would be invisible.
const RACY_WINDOW_SECS: i64 = 2;

/// Which stamp fields decide that a file is unchanged (borg's `--files-cache`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    CtimeSizeInode,
    MtimeSizeInode,
    Size,
}

impl std::str::FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "ctime,size,inode" => Ok(Self::CtimeSizeInode),
            "mtime,size,inode" => Ok(Self::MtimeSizeInode),
            "size" => Ok(Self::Size),
            _ => Err(format!("unknown files cache mode {s:?}")),
        }
    }
}

/// What change detection decided for one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Not seen before.
    New,
    /// Content must be read again.
    Modified,
    /// Same content, but its ctime moved: re-read metadata only.
    MetadataOnly(Vec<u8>),
    /// Nothing to do. Reuse the payload.
    Unchanged(Vec<u8>),
}

pub struct FilesCache {
    db: Connection,
    mode: Mode,
}

fn cache_err(e: rusqlite::Error) -> io::Error {
    io::Error::other(e)
}

impl FilesCache {
    /// Open or create the cache at `path`, discarding it if it is unusable.
    pub fn open(path: &Path, mode: Mode) -> io::Result<Self> {
        match Self::try_open(path, mode) {
            Ok(cache) => Ok(cache),
            Err(_) => {
                for suffix in ["", "-wal", "-shm", "-journal"] {
                    let mut name = path.as_os_str().to_owned();
                    name.push(suffix);
                    match std::fs::remove_file(&name) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                        _ => {}
                    }
                }
                Self::try_open(path, mode).map_err(cache_err)
            }
        }
    }

    pub fn in_memory(mode: Mode) -> io::Result<Self> {
        Self::init(Connection::open_in_memory().map_err(cache_err)?, mode).map_err(cache_err)
    }

    fn try_open(path: &Path, mode: Mode) -> rusqlite::Result<Self> {
        Self::init(Connection::open(path)?, mode)
    }

    fn init(db: Connection, mode: Mode) -> rusqlite::Result<Self> {
        db.busy_timeout(std::time::Duration::from_secs(30))?;
        // The cache can be rebuilt, so a crash may lose recent writes.
        db.execute_batch("PRAGMA synchronous = OFF")?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            db.execute_batch("DROP TABLE IF EXISTS files")?;
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS files (
                source BLOB NOT NULL, path BLOB NOT NULL,
                device INTEGER NOT NULL, inode INTEGER NOT NULL, size INTEGER NOT NULL,
                mtime_s INTEGER NOT NULL, mtime_n INTEGER NOT NULL,
                ctime_s INTEGER NOT NULL, ctime_n INTEGER NOT NULL,
                payload BLOB NOT NULL,
                PRIMARY KEY (source, path)
            ) WITHOUT ROWID",
        )?;
        db.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        Ok(Self { db, mode })
    }

    /// Compare `stamp` with the cached one for this file.
    pub fn check(&self, source: &Path, path: &Path, stamp: &Stamp) -> io::Result<Change> {
        let row = self
            .db
            .prepare_cached(
                "SELECT device, inode, size, mtime_s, mtime_n, ctime_s, ctime_n, payload
                 FROM files WHERE source = ?1 AND path = ?2",
            )
            .and_then(|mut statement| {
                statement.query_row(
                    params![source.as_os_str().as_bytes(), path.as_os_str().as_bytes()],
                    |r| {
                        let old = Stamp {
                            device: r.get::<_, i64>(0)? as u64,
                            inode: r.get::<_, i64>(1)? as u64,
                            size: r.get::<_, i64>(2)? as u64,
                            mtime: Time {
                                secs: r.get(3)?,
                                nanos: r.get(4)?,
                            },
                            ctime: Time {
                                secs: r.get(5)?,
                                nanos: r.get(6)?,
                            },
                        };
                        Ok((old, r.get::<_, Vec<u8>>(7)?))
                    },
                )
            })
            .optional()
            .map_err(cache_err)?;
        let Some((old, payload)) = row else {
            return Ok(Change::New);
        };
        Ok(self.compare(&old, stamp, payload))
    }

    fn compare(&self, old: &Stamp, new: &Stamp, payload: Vec<u8>) -> Change {
        let same_file = old.device == new.device && old.inode == new.inode;
        let unchanged = match self.mode {
            Mode::CtimeSizeInode => same_file && old.size == new.size && old.ctime == new.ctime,
            Mode::MtimeSizeInode => same_file && old.size == new.size && old.mtime == new.mtime,
            Mode::Size => old.size == new.size,
        };
        if unchanged && same_file && old.ctime == new.ctime && old.mtime == new.mtime {
            Change::Unchanged(payload)
        } else if unchanged {
            // The mode trusts the content. Attributes can still differ.
            Change::MetadataOnly(payload)
        } else if self.mode == Mode::CtimeSizeInode
            && same_file
            && old.size == new.size
            && old.mtime == new.mtime
        {
            Change::MetadataOnly(payload)
        } else {
            Change::Modified
        }
    }

    /// Remember a file as backed up. `started` is when the backup began.
    /// Files touched too close to that moment are left out (see `RACY_WINDOW_SECS`).
    /// Returns whether the entry was stored.
    pub fn record(
        &self,
        source: &Path,
        path: &Path,
        stamp: &Stamp,
        started: Time,
        payload: &[u8],
    ) -> io::Result<bool> {
        let recent = |t: Time| t.secs + RACY_WINDOW_SECS > started.secs;
        if recent(stamp.mtime) || recent(stamp.ctime) {
            self.forget(source, path)?;
            return Ok(false);
        }
        self.db
            .prepare_cached("INSERT OR REPLACE INTO files VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)")
            .and_then(|mut statement| {
                statement.execute(params![
                    source.as_os_str().as_bytes(),
                    path.as_os_str().as_bytes(),
                    stamp.device as i64,
                    stamp.inode as i64,
                    stamp.size as i64,
                    stamp.mtime.secs,
                    stamp.mtime.nanos,
                    stamp.ctime.secs,
                    stamp.ctime.nanos,
                    payload
                ])
            })
            .map_err(cache_err)?;
        Ok(true)
    }

    /// Run `work` as one transaction, which is much faster for many rows.
    pub fn batch<T>(&self, work: impl FnOnce(&Self) -> io::Result<T>) -> io::Result<T> {
        self.db.execute_batch("BEGIN").map_err(cache_err)?;
        let result = work(self);
        let end = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        self.db.execute_batch(end).map_err(cache_err)?;
        result
    }

    pub fn forget(&self, source: &Path, path: &Path) -> io::Result<()> {
        self.db
            .execute(
                "DELETE FROM files WHERE source = ?1 AND path = ?2",
                params![source.as_os_str().as_bytes(), path.as_os_str().as_bytes()],
            )
            .map_err(cache_err)?;
        Ok(())
    }

    /// Drop entries under `source` that a scan no longer found, at `below` or
    /// inside it. An empty `below` means all of them.
    pub fn retain_seen(
        &self,
        source: &Path,
        below: &Path,
        seen: &mut dyn FnMut(&OsStr) -> bool,
    ) -> io::Result<usize> {
        let source = source.as_os_str().as_bytes();
        let paths: Vec<Vec<u8>> = {
            let mut statement = self
                .db
                .prepare_cached("SELECT path FROM files WHERE source = ?1")
                .map_err(cache_err)?;
            let rows = statement
                .query_map([source], |r| r.get::<_, Vec<u8>>(0))
                .map_err(cache_err)?;
            let mut paths = Vec::new();
            for row in rows {
                let path = row.map_err(cache_err)?;
                let name = OsStr::from_bytes(&path);
                if Path::new(name).starts_with(below) && !seen(name) {
                    paths.push(path);
                }
            }
            paths
        };
        for path in &paths {
            self.db
                .prepare_cached("DELETE FROM files WHERE source = ?1 AND path = ?2")
                .and_then(|mut statement| statement.execute(params![source, path]))
                .map_err(cache_err)?;
        }
        Ok(paths.len())
    }
}

/// A value read from a file, with the stamp it was read under.
#[derive(Debug)]
pub struct Stable<T> {
    pub value: T,
    pub stamp: Stamp,
    /// The file still changed during the second read. Record a warning and
    /// keep the entry out of the files cache.
    pub changed_during_read: bool,
}

/// Open a file or device that the scan found. The scan's `path` could have
/// become something else since, so this neither follows a symlink nor waits
/// for a fifo's writer.
pub(crate) fn open_for_backup(path: &Path, special: bool) -> io::Result<File> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let safe = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let open = |flags: OFlags| {
        OpenOptions::new()
            .read(true)
            .custom_flags(flags.bits() as i32)
            .open(path)
    };
    #[cfg(target_os = "linux")]
    // O_NOATIME is refused for files the caller does not own.
    let file = match open(safe | OFlags::NOATIME) {
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error()) => open(safe)?,
        other => other?,
    };
    #[cfg(not(target_os = "linux"))]
    let file = open(safe)?;
    let kind = file.metadata()?.file_type();
    if kind.is_file() || (special && kind.is_block_device()) {
        Ok(file)
    } else {
        Err(io::Error::other("the file was replaced by something else"))
    }
}

fn fstamp(file: &File) -> io::Result<Stamp> {
    rustix::fs::fstat(file)
        .map(|st| Stamp::from_stat(&st))
        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
}

/// Read a file with `read`, comparing its stamp before and after. If it
/// changed, read again once. A file that is still changing is returned with
/// `changed_during_read` set, never silently.
pub fn read_stable<T>(
    path: &Path,
    read: impl FnMut(&mut File) -> io::Result<T>,
) -> io::Result<Stable<T>> {
    read_stable_special(path, false, read)
}

pub(crate) fn read_stable_special<T>(
    path: &Path,
    special: bool,
    mut read: impl FnMut(&mut File) -> io::Result<T>,
) -> io::Result<Stable<T>> {
    let mut attempt = 0;
    loop {
        let mut file = open_for_backup(path, special)?;
        let before = fstamp(&file)?;
        let value = read(&mut file)?;
        let after = fstamp(&file)?;
        let changed =
            before.size != after.size || before.mtime != after.mtime || before.ctime != after.ctime;
        attempt += 1;
        if !changed || attempt == 2 {
            return Ok(Stable {
                value,
                stamp: before,
                changed_during_read: changed,
            });
        }
    }
}
