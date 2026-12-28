//! The download list on disk, in the session database next to the windows.
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};

use super::DownloadId;
use crate::when_free;

/// How a download stands between runs. Whatever was running counts as `Unfinished`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Saved {
    Unfinished,
    Done,
    Failed,
    /// Taken off the list, but its partial file may still be there.
    Removed,
}

impl Saved {
    fn from_i64(value: i64) -> Self {
        match value {
            1 => Self::Done,
            2 => Self::Failed,
            3 => Self::Removed,
            _ => Self::Unfinished,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Record {
    pub id: DownloadId,
    pub url: String,
    pub folder: PathBuf,
    pub name: OsString,
    /// The user chose the name, so the server's is not used.
    pub named: bool,
    /// The name was checked and is this download's own; its partial file is stored under it.
    pub placed: bool,
    pub streams: usize,
    /// What the file is checked against: `ALGORITHM:HEX`, or [`BESIDE`].
    pub checksum: Option<String>,
    pub total: Option<u64>,
    pub saved: Saved,
    pub message: String,
    /// When it finished, in seconds since 1970.
    pub finished: Option<i64>,
}

/// A record's checksum is in a file next to the link's.
pub(super) const BESIDE: &str = "beside";

pub(super) struct Store {
    conn: Connection,
    // Two processes must not run the same downloads.
    _owner: File,
}

/// Takes the list for this process until the file is closed.
#[cfg(unix)]
fn own(lock: &Path) -> Result<File> {
    use rustix::fs::{FlockOperation, OFlags, flock};
    use std::os::unix::fs::OpenOptionsExt;
    let owner = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(lock)?;
    ensure!(
        owner.metadata()?.is_file(),
        "The download list's lock is not a regular file"
    );
    when_free(|| Ok(flock(&owner, FlockOperation::NonBlockingLockExclusive)?))
        .context("The download list is in use by another process")?;
    Ok(owner)
}

/// Nobody else can open the file while it is open here.
#[cfg(windows)]
fn own(lock: &Path) -> Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut options = File::options();
    options.create(true).truncate(false).read(true).write(true);
    let owner = when_free(|| options.share_mode(0).open(lock))
        .context("The download list is in use by another process")?;
    ensure!(
        owner.metadata()?.is_file(),
        "The download list's lock is not a regular file"
    );
    Ok(owner)
}

/// A name or path as the list keeps it: its bytes, or on Windows its code units.
#[cfg(unix)]
fn to_saved(name: &OsStr) -> &[u8] {
    std::os::unix::ffi::OsStrExt::as_bytes(name)
}

#[cfg(unix)]
fn from_saved(bytes: Vec<u8>) -> OsString {
    std::os::unix::ffi::OsStringExt::from_vec(bytes)
}

#[cfg(windows)]
fn to_saved(name: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    name.encode_wide().flat_map(u16::to_le_bytes).collect()
}

#[cfg(windows)]
fn from_saved(bytes: Vec<u8>) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    let units: Vec<_> = (bytes.as_chunks().0.iter())
        .map(|unit| u16::from_le_bytes(*unit))
        .collect();
    OsString::from_wide(&units)
}

impl Store {
    pub fn open(database: &Path) -> Result<Self> {
        let parent = database
            .parent()
            .context("The download list has no folder")?;
        fs::create_dir_all(parent)?;
        let owner = own(&parent.join("download-queue.lock"))?;
        xx_core::session::prepare(database)?;
        let conn = Connection::open(database)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        conn.execute_batch(
            "PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS session_download (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, position INTEGER NOT NULL,
                 url TEXT NOT NULL, folder BLOB NOT NULL, name BLOB NOT NULL,
                 named INTEGER NOT NULL, placed INTEGER NOT NULL, streams INTEGER NOT NULL,
                 total INTEGER, saved INTEGER NOT NULL, message TEXT NOT NULL
             );",
        )?;
        // Added after the first lists were written.
        for (column, kind) in [("finished", "INTEGER"), ("checksum", "TEXT")] {
            let there = conn
                .prepare("SELECT 1 FROM pragma_table_info('session_download') WHERE name = ?")?
                .exists([column])?;
            if !there {
                conn.execute_batch(&format!(
                    "ALTER TABLE session_download ADD COLUMN {column} {kind}"
                ))?;
            }
        }
        Ok(Self {
            conn,
            _owner: owner,
        })
    }

    pub fn load(&self) -> rusqlite::Result<Vec<Record>> {
        let mut query = self.conn.prepare(
            "SELECT id, url, folder, name, named, placed, streams, total, saved, message,
                    finished, checksum
             FROM session_download ORDER BY position, id",
        )?;
        let rows = query.query_map([], |row| {
            Ok(Record {
                id: DownloadId(row.get(0)?),
                url: row.get(1)?,
                folder: from_saved(row.get(2)?).into(),
                name: from_saved(row.get(3)?),
                named: row.get(4)?,
                placed: row.get(5)?,
                streams: row.get::<_, i64>(6)?.clamp(1, 16) as usize,
                total: row
                    .get::<_, Option<i64>>(7)?
                    .and_then(|n| u64::try_from(n).ok()),
                saved: Saved::from_i64(row.get(8)?),
                message: row.get(9)?,
                finished: row.get(10)?,
                checksum: row.get(11)?,
            })
        })?;
        rows.collect()
    }

    /// Adds the downloads at the end, all or none. Gives each its id.
    pub fn add(&mut self, records: &mut [Record]) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        for record in records {
            tx.execute(
                "INSERT INTO session_download
                     (position, url, folder, name, named, placed, streams, total, saved, message,
                      checksum)
                 VALUES ((SELECT coalesce(max(position), 0) + 1 FROM session_download),
                         ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    record.url,
                    to_saved(record.folder.as_os_str()),
                    to_saved(&record.name),
                    record.named,
                    record.placed,
                    record.streams as i64,
                    record.total.map(|n| n as i64),
                    record.saved as i64,
                    record.message,
                    record.checksum,
                ],
            )?;
            record.id = DownloadId(tx.last_insert_rowid());
        }
        tx.commit()
    }

    /// Writes what can change after a download is added.
    pub fn update(&self, record: &Record) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE session_download SET name = ?, placed = ?, total = ?, saved = ?, message = ?,
                 finished = ?
             WHERE id = ?",
            params![
                to_saved(&record.name),
                record.placed,
                record.total.map(|n| n as i64),
                record.saved as i64,
                record.message,
                record.finished,
                record.id.0,
            ],
        )?;
        Ok(())
    }

    pub fn reorder(&mut self, ids: impl Iterator<Item = DownloadId>) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        for (position, id) in ids.enumerate() {
            tx.execute(
                "UPDATE session_download SET position = ? WHERE id = ?",
                params![position as i64, id.0],
            )?;
        }
        tx.commit()
    }

    pub fn delete(&self, id: DownloadId) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM session_download WHERE id = ?", [id.0])?;
        Ok(())
    }
}
