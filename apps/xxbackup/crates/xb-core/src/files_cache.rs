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

const SCHEMA_VERSION: i64 = 1;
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
    /// Same content, but metadata (ctime) moved: re-read metadata only.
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
            .query_row(
                "SELECT device, inode, size, mtime_s, mtime_n, ctime_s, ctime_n, payload
                 FROM files WHERE source = ?1 AND path = ?2",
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
        if unchanged {
            Change::Unchanged(payload)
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
            .execute(
                "INSERT OR REPLACE INTO files VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![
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
                ],
            )
            .map_err(cache_err)?;
        Ok(true)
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

    /// Drop entries under `source` that a scan no longer found.
    pub fn retain_seen(
        &mut self,
        source: &Path,
        seen: &mut dyn FnMut(&OsStr) -> bool,
    ) -> io::Result<usize> {
        let tx = self.db.transaction().map_err(cache_err)?;
        let paths: Vec<Vec<u8>> = {
            let mut stmt = tx
                .prepare("SELECT path FROM files WHERE source = ?1")
                .map_err(cache_err)?;
            stmt.query_map([source.as_os_str().as_bytes()], |r| r.get(0))
                .map_err(cache_err)?
                .collect::<Result<_, _>>()
                .map_err(cache_err)?
        };
        let mut removed = 0;
        for path in paths.iter().filter(|p| !seen(OsStr::from_bytes(p))) {
            tx.execute(
                "DELETE FROM files WHERE source = ?1 AND path = ?2",
                params![source.as_os_str().as_bytes(), path],
            )
            .map_err(cache_err)?;
            removed += 1;
        }
        tx.commit().map_err(cache_err)?;
        Ok(removed)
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

pub(crate) fn open_for_backup(path: &Path) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOATIME is refused for files the caller does not own.
        let flags = rustix::fs::OFlags::NOATIME.bits() as i32;
        match OpenOptions::new().read(true).custom_flags(flags).open(path) {
            Err(e) if e.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error()) => {}
            other => return other,
        }
    }
    OpenOptions::new().read(true).open(path)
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
    mut read: impl FnMut(&mut File) -> io::Result<T>,
) -> io::Result<Stable<T>> {
    let mut attempt = 0;
    loop {
        let mut file = open_for_backup(path)?;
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
