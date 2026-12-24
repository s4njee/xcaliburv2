//! Copies of the ledger, receipts of what it published, and the way back (backlog.md G23.1).
//!
//! A copy is made once a day and before a migration, while the ledger is in use. Every published
//! file also gets a line in `receipts.jsonl` beside the copies, so that a restored copy learns of
//! the files that were published after it was made.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use xdis_core::Spec;

use crate::{Error, Result, Store, bytes, now_ms, schema};

/// Copies kept in each folder.
pub const KEEP: usize = 7;
const RECEIPTS: &str = "receipts.jsonl";
/// A restored ledger numbers new jobs this far after every number it knows of: scratch folders
/// have the job's number, and jobs that it does not know of may have left some.
const GAP: i64 = 1000;

/// Where the copies of one ledger are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backups {
    ledger: PathBuf,
    named: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copy {
    pub path: PathBuf,
    pub at_ms: i64,
    pub size: u64,
}

/// What a published file was made from, and what it must be.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub job: i64,
    pub title: String,
    pub queue: String,
    pub identity: String,
    pub video_key: String,
    pub spec: Spec,
    pub size: u64,
    pub xxh3: String,
    pub published_ms: i64,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |error| Error::Conflict(format!("{}: {error}", path.display()))
}

fn sync_folder(path: &Path) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(io_error(dir))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn read_only(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

fn version(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn last_job(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COALESCE(MAX(id), 0) FROM jobs", [], |r| r.get(0))?)
}

impl Backups {
    /// `named` is the folder of the settings file, such as one on another disk.
    pub fn new(ledger: &Path, named: Option<PathBuf>) -> Self {
        Self {
            ledger: ledger.to_path_buf(),
            named,
        }
    }

    pub(crate) fn ledger(&self) -> &Path {
        &self.ledger
    }

    fn beside(&self) -> PathBuf {
        self.ledger
            .parent()
            .unwrap_or(Path::new("."))
            .join("backups")
    }

    /// The folder for a new copy. A named folder that is not there is not made: its disk may not
    /// be mounted. The copy then goes beside the ledger, and the second value says so.
    fn folder(&self) -> Result<(PathBuf, Option<String>)> {
        let mut problem = None;
        if let Some(named) = &self.named {
            if named.is_dir() {
                return Ok((named.clone(), None));
            }
            problem = Some(format!(
                "the backup folder {} is not there, so the copy is beside the ledger",
                named.display()
            ));
        }
        let beside = self.beside();
        fs::create_dir_all(&beside).map_err(io_error(&beside))?;
        Ok((beside, problem))
    }

    /// What is wrong with the named folder now.
    pub fn problem(&self) -> Option<String> {
        self.folder().ok().and_then(|(_, problem)| problem)
    }

    fn stem(&self) -> String {
        self.ledger
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    fn copies_in(&self, folder: &Path) -> Vec<Copy> {
        let start = format!("{}-", self.stem());
        let mut copies: Vec<Copy> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let at = name.strip_prefix(&start)?.strip_suffix(".db")?;
                let meta = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some(Copy {
                    path: entry.path(),
                    at_ms: at.parse().ok()?,
                    size: meta.len(),
                })
            })
            .collect();
        copies.sort_by_key(|copy| std::cmp::Reverse(copy.at_ms));
        copies
    }

    fn folders(&self) -> Vec<PathBuf> {
        let mut folders: Vec<_> = self.named.iter().cloned().collect();
        if !folders.contains(&self.beside()) {
            folders.push(self.beside());
        }
        folders
    }

    /// Every copy, the newest first.
    pub fn copies(&self) -> Vec<Copy> {
        let mut copies: Vec<_> = self
            .folders()
            .iter()
            .flat_map(|folder| self.copies_in(folder))
            .collect();
        copies.sort_by_key(|copy| std::cmp::Reverse(copy.at_ms));
        copies
    }

    /// Whether the folder in use has no copy from the last day.
    pub fn due(&self) -> Result<bool> {
        let (folder, _) = self.folder()?;
        let day = now_ms() - 24 * 60 * 60 * 1000;
        Ok(self
            .copies_in(&folder)
            .first()
            .is_none_or(|copy| copy.at_ms < day))
    }

    /// Copies the ledger as it is now, also while others write to it, and removes the oldest
    /// copies. The second value is a problem that did not prevent the copy.
    pub fn take(&self) -> Result<(PathBuf, Option<String>)> {
        let (folder, problem) = self.folder()?;
        let to = folder.join(format!("{}-{}.db", self.stem(), now_ms()));
        let part = with_suffix(&to, &format!(".part-{}", std::process::id()));
        let made = (|| {
            let text = part
                .to_str()
                .ok_or_else(|| Error::Conflict(format!("{} is not UTF-8", part.display())))?;
            read_only(&self.ledger)?.execute("VACUUM INTO ?1", [text])?;
            File::open(&part)
                .and_then(|file| file.sync_all())
                .and_then(|()| fs::rename(&part, &to))
                .map_err(io_error(&to))
        })();
        if let Err(error) = made {
            let _ = fs::remove_file(&part);
            return Err(error);
        }
        sync_folder(&to)?;
        for old in self.copies_in(&folder).iter().skip(KEEP) {
            fs::remove_file(&old.path).map_err(io_error(&old.path))?;
        }
        Ok((to, problem))
    }

    /// A copy before this build changes the ledger's tables. Without it nothing is changed.
    pub(crate) fn before_migration(&self) -> Result<()> {
        if !fs::metadata(&self.ledger).is_ok_and(|meta| meta.len() > 0) {
            return Ok(());
        }
        let found = version(&read_only(&self.ledger)?)?;
        if found > 0 && found < schema::MIGRATIONS.len() as i64 {
            self.take().map_err(|error| {
                Error::Conflict(format!(
                    "the ledger must be copied before this build changes it, and that failed: {error}"
                ))
            })?;
        }
        Ok(())
    }

    /// Adds a receipt to every folder that is there.
    pub(crate) fn record(&self, receipt: &Receipt) -> io::Result<()> {
        let mut line = serde_json::to_vec(receipt)?;
        line.push(b'\n');
        fs::create_dir_all(self.beside())?;
        for folder in self.folders().iter().filter(|folder| folder.is_dir()) {
            let mut file = OpenOptions::new()
                .append(true)
                .create(true)
                .open(folder.join(RECEIPTS))?;
            file.write_all(&line)?;
            file.sync_all()?;
        }
        Ok(())
    }

    /// Adds the receipts that came with a ledger of another machine.
    pub fn add_receipts(&self, from: &Path) -> Result<()> {
        let text = match fs::read(from) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            text => text.map_err(io_error(from))?,
        };
        for line in text.split(|byte| *byte == b'\n') {
            if let Ok(receipt) = serde_json::from_slice::<Receipt>(line) {
                self.record(&receipt).map_err(io_error(from))?;
            }
        }
        Ok(())
    }

    /// Where the receipts beside the ledger are.
    pub fn receipts_file(&self) -> PathBuf {
        self.beside().join(RECEIPTS)
    }

    /// The newest receipt of each output. A line that a crash cut short is left out.
    pub fn receipts(&self) -> Vec<Receipt> {
        let mut newest: BTreeMap<PathBuf, Receipt> = BTreeMap::new();
        for folder in self.folders() {
            let text = fs::read(folder.join(RECEIPTS)).unwrap_or_default();
            for line in text.split(|byte| *byte == b'\n') {
                let Ok(receipt) = serde_json::from_slice::<Receipt>(line) else {
                    continue;
                };
                let known = newest.get(&receipt.spec.output);
                if known.is_none_or(|known| known.published_ms < receipt.published_ms) {
                    newest.insert(receipt.spec.output.clone(), receipt);
                }
            }
        }
        let mut receipts: Vec<_> = newest.into_values().collect();
        receipts.sort_by_key(|receipt| receipt.published_ms);
        receipts
    }

    /// Puts `copy` in the ledger's place. The ledger that was there is kept under the name that
    /// this returns. The caller holds the coordinator's lock.
    pub fn restore(&self, copy: &Path) -> Result<Option<PathBuf>> {
        let source = read_only(copy)?;
        let found = version(&source)?;
        if found < 1 || found > schema::MIGRATIONS.len() as i64 {
            return Err(Error::Conflict(format!(
                "{} is not a ledger that this build can read (version {found})",
                copy.display()
            )));
        }
        let health: String = source.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
        if health != "ok" {
            return Err(Error::Conflict(format!("{}: {health}", copy.display())));
        }
        let mut last = last_job(&source)?;
        drop(source);
        // Everything goes into the file itself, so that a crash below leaves a whole ledger.
        if let Ok(old) =
            Connection::open_with_flags(&self.ledger, OpenFlags::SQLITE_OPEN_READ_WRITE)
        {
            last = last.max(last_job(&old).unwrap_or(0));
            let _ = old.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        }
        for receipt in self.receipts() {
            last = last.max(receipt.job);
        }

        let part = with_suffix(&self.ledger, ".restoring");
        for stale in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(with_suffix(&part, stale));
        }
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        fs::copy(copy, &part).map_err(io_error(&part))?;
        let conn = xdis_ledger::open_database(&part, schema::MIGRATIONS)?;
        conn.execute(
            "INSERT INTO job_numbers (one, last) VALUES (1, ?1)
             ON CONFLICT (one) DO UPDATE SET last = excluded.last",
            [last + GAP],
        )?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        drop(conn);
        File::open(&part)
            .and_then(|file| file.sync_all())
            .map_err(io_error(&part))?;

        let aside = with_suffix(&self.ledger, &format!(".replaced-{}", now_ms()));
        let kept = match fs::hard_link(&self.ledger, &aside) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(io_error(&aside)(error)),
        };
        for suffix in ["-wal", "-shm"] {
            let from = with_suffix(&self.ledger, suffix);
            match fs::rename(&from, with_suffix(&aside, suffix)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(io_error(&from)(error));
                }
                _ => {}
            }
        }
        fs::rename(&part, &self.ledger).map_err(io_error(&self.ledger))?;
        sync_folder(&self.ledger)?;
        Ok(kept.then_some(aside))
    }
}

/// `2026-12-23 19:32Z`.
pub fn when(copy: &Copy) -> String {
    xdis_ledger::format_utc_ms(copy.at_ms)
}

/// How long ago a copy was made.
pub fn age(copy: &Copy) -> Duration {
    let at = SystemTime::UNIX_EPOCH + Duration::from_millis(copy.at_ms.max(0) as u64);
    at.elapsed().unwrap_or_default()
}

impl Store {
    /// The receipt that [`Store::finish_publish`] writes.
    pub(crate) fn receipt_of(
        conn: &Connection,
        job: i64,
        size: u64,
        xxh3: &str,
        published_ms: i64,
    ) -> Result<Receipt> {
        let (title, queue, identity, video_key, spec): (_, _, _, _, String) = conn.query_row(
            "SELECT t.name, t.queue, j.identity, j.video_key, j.spec
             FROM jobs j JOIN titles t ON t.id = j.title WHERE j.id = ?1",
            [job],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        Ok(Receipt {
            job,
            title,
            queue,
            identity,
            video_key,
            spec: serde_json::from_str(&spec).map_err(|e| Error::Corrupt(e.to_string()))?,
            size,
            xxh3: xxh3.to_owned(),
            published_ms,
        })
    }

    /// Whether the ledger has this file as published.
    pub fn knows(&self, receipt: &Receipt) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE identity = ?1 AND state = 'published'
                            AND published_size = ?2 AND published_xxh3 = ?3)",
            params![receipt.identity, receipt.size as i64, receipt.xxh3],
            |r| r.get(0),
        )?)
    }

    /// Takes over a file that was published after this ledger was copied. The caller has checked
    /// that the file is what the receipt says. Returns the job's number.
    pub fn adopt(&mut self, receipt: &Receipt) -> Result<i64> {
        self.ensure_queue(&receipt.queue, &xdis_core::QueuePolicy::default())?;
        let tx = self.write()?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT id FROM jobs WHERE identity = ?1 AND state != 'withdrawn'",
                [&receipt.identity],
                |r| r.get(0),
            )
            .optional()?;
        // The file is this receipt's, so one that had the name before was replaced (G22.2).
        tx.execute(
            "UPDATE jobs SET state = 'withdrawn', error = 'replaced later'
             WHERE output = ?1 AND state = 'published' AND id IS NOT ?2",
            params![bytes(&receipt.spec.output), known],
        )?;
        tx.execute("UPDATE jobs SET replaces = NULL WHERE id = ?1", [known])?;
        let job = match known {
            Some(job) => job,
            None => {
                tx.execute(
                    "INSERT INTO titles (name, queue, recipe, added_ms)
                     SELECT ?1, ?2, NULL, ?3
                     WHERE NOT EXISTS (SELECT 1 FROM titles WHERE name = ?1 AND queue = ?2)",
                    params![receipt.title, receipt.queue, now_ms()],
                )?;
                let title = tx.query_row(
                    "SELECT MAX(id) FROM titles WHERE name = ?1 AND queue = ?2",
                    params![receipt.title, receipt.queue],
                    |r| r.get(0),
                )?;
                Self::insert_job(
                    &tx,
                    title,
                    &receipt.spec,
                    &receipt.identity,
                    &receipt.video_key,
                    None,
                )?
                .id()
            }
        };
        let spec =
            serde_json::to_string(&receipt.spec).map_err(|e| Error::Corrupt(e.to_string()))?;
        tx.execute(
            "UPDATE jobs SET state = 'published', spec = ?2, output = ?3, published_size = ?4,
                published_xxh3 = ?5, ended_ms = ?6, error = NULL WHERE id = ?1",
            params![
                job,
                spec,
                bytes(&receipt.spec.output),
                receipt.size as i64,
                receipt.xxh3,
                receipt.published_ms
            ],
        )?;
        tx.execute("DELETE FROM intents WHERE job = ?1", [job])?;
        tx.execute(
            "INSERT INTO scratch_releases (job, host) SELECT ?1, name FROM hosts WHERE true
             ON CONFLICT DO NOTHING",
            [job],
        )?;
        let body = serde_json::json!({
            "state": "published",
            "path": xdis_core::path_serde::PathBytes(&receipt.spec.output),
        });
        Self::write_events(&tx, now_ms(), [("job", Some(job), &body)])?;
        tx.commit()?;
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger(dir: &Path) -> (PathBuf, Backups) {
        let path = dir.join("fleet.db");
        (path.clone(), Backups::new(&path, None))
    }

    #[test]
    fn seven_copies_are_kept_and_other_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        let (path, backups) = ledger(dir.path());
        let mut store = Store::open(&path).unwrap();
        assert!(backups.due().unwrap());
        let folder = dir.path().join("backups");
        fs::write(folder.join("fleet-notes.db"), "mine").unwrap();
        for old in 1..=9 {
            fs::write(folder.join(format!("fleet-{old}.db")), "").unwrap();
        }
        assert!(backups.due().unwrap());
        store.event("log", None, &serde_json::json!({})).unwrap();
        let (copy, problem) = backups.take().unwrap();
        assert_eq!(problem, None);
        assert!(!backups.due().unwrap());
        let copies = backups.copies();
        assert_eq!((copies.len(), &copies[0].path), (KEEP, &copy));
        assert!(folder.join("fleet-notes.db").is_file());
        assert_eq!(
            Store::open_read_only(&copy)
                .unwrap()
                .event_bounds()
                .unwrap(),
            store.event_bounds().unwrap()
        );
    }

    #[test]
    fn a_named_folder_that_is_not_mounted_is_not_made() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = ledger(dir.path());
        let named = dir.path().join("disk");
        let backups = Backups::new(&path, Some(named.clone()));
        drop(Store::open(&path).unwrap());
        let (copy, problem) = backups.take().unwrap();
        assert!(copy.starts_with(dir.path().join("backups")));
        assert!(problem.unwrap().contains("is not there"));
        assert!(!named.exists());
        fs::create_dir(&named).unwrap();
        assert!(backups.due().unwrap());
        assert!(backups.take().unwrap().0.starts_with(&named));
        assert_eq!(backups.copies().len(), 2);
    }

    #[test]
    fn a_migration_starts_with_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (path, backups) = ledger(dir.path());
        let older = schema::MIGRATIONS.len() - 1;
        drop(xdis_ledger::open_database(&path, &schema::MIGRATIONS[..older]).unwrap());
        drop(Store::open(&path).unwrap());
        let copies = backups.copies();
        assert_eq!(copies.len(), 1);
        let copy = read_only(&copies[0].path).unwrap();
        assert_eq!(version(&copy).unwrap(), older as i64);
        drop(Store::open(&path).unwrap());
        assert_eq!(backups.copies().len(), 1);
    }

    #[test]
    fn only_a_whole_ledger_is_restored() {
        let dir = tempfile::tempdir().unwrap();
        let (path, backups) = ledger(dir.path());
        drop(Store::open(&path).unwrap());
        let before = fs::read(&path).unwrap();
        let bad = dir.path().join("bad.db");
        fs::write(&bad, "no database").unwrap();
        assert!(backups.restore(&bad).is_err());
        drop(Connection::open(bad.with_extension("empty")).unwrap());
        assert!(backups.restore(&bad.with_extension("empty")).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
