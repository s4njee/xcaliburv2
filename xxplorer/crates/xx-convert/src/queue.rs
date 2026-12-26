//! Durable waiting conversions, stored alongside windows in the session database.
//! The transaction removing a row is the handoff to execution. Running work and
//! output publication are deliberately not replayed by this queue.
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::Job;
use crate::platform::{path_from_bytes, path_to_bytes};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConversionRequest {
    pub job: Job,
    pub paths: Vec<PathBuf>,
}

impl ConversionRequest {
    fn validate(&self) -> Result<()> {
        ensure!(!self.paths.is_empty(), "Select files to convert");
        ensure!(
            !matches!(self.job, Job::Video(_)) || self.paths.len() == 1,
            "Select one video"
        );
        ensure!(self.paths.iter().all(|path| path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0)), "Conversion queue needs absolute file paths");
        self.job.name_plan_request()?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueId(i64);

pub struct WaitingConversion {
    pub id: QueueId,
    pub request: ConversionRequest,
}

#[derive(Default)]
pub struct QueueRecovery {
    pub waiting: Vec<WaitingConversion>,
    /// Unreadable rows are reported and left untouched.
    pub issues: Vec<String>,
}

pub struct ConversionQueue {
    conn: Connection,
    // A second process with the same XDG state cannot see this process's active
    // waiting rows as previous-session work.
    _owner: File,
}

const VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
struct Payload {
    version: u32,
    job: Job,
    paths: Vec<Vec<u8>>,
}

impl ConversionQueue {
    pub fn open(database: &Path) -> Result<Self> {
        let parent = database
            .parent()
            .context("Conversion session has no directory")?;
        fs::create_dir_all(parent)?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let owner = options.open(parent.join("conversion-queue.lock"))?;
        ensure!(
            owner.metadata()?.is_file(),
            "Conversion queue lock is not a regular file"
        );
        xx_ops::when_free(|| Ok(owner.try_lock()?))
            .context("The conversion queue is in use by another process")?;
        xx_core::session::prepare(database)?;
        let conn = Connection::open(database)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        conn.execute_batch(
            "PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS session_conversion_waiting (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, payload BLOB NOT NULL
             );",
        )?;
        Ok(Self {
            conn,
            _owner: owner,
        })
    }

    pub fn load(&self) -> Result<QueueRecovery> {
        let mut query = self
            .conn
            .prepare("SELECT id, payload FROM session_conversion_waiting ORDER BY id")?;
        let mut rows = query.query([])?;
        let mut recovery = QueueRecovery::default();
        while let Some(row) = rows.next()? {
            let id = QueueId(row.get(0)?);
            let read = || -> Result<ConversionRequest> {
                let payload: Payload = serde_json::from_slice(row.get_ref(1)?.as_blob()?)?;
                ensure!(
                    payload.version == VERSION,
                    "Unsupported conversion queue entry version {}",
                    payload.version
                );
                let request = ConversionRequest {
                    job: payload.job,
                    paths: payload
                        .paths
                        .into_iter()
                        .map(path_from_bytes)
                        .collect::<std::io::Result<_>>()?,
                };
                request.validate()?;
                Ok(request)
            };
            match read() {
                Ok(request) => recovery.waiting.push(WaitingConversion { id, request }),
                Err(error) => recovery.issues.push(format!(
                    "Waiting conversion {} could not be read: {error:#}",
                    id.0
                )),
            }
        }
        Ok(recovery)
    }

    pub fn enqueue(&self, request: ConversionRequest) -> Result<QueueId> {
        request.validate()?;
        let bytes = serde_json::to_vec(&Payload {
            version: VERSION,
            job: request.job,
            paths: request
                .paths
                .into_iter()
                .map(|path| path_to_bytes(&path))
                .collect::<std::io::Result<_>>()?,
        })?;
        self.conn.execute(
            "INSERT INTO session_conversion_waiting (payload) VALUES (?)",
            params![bytes],
        )?;
        Ok(QueueId(self.conn.last_insert_rowid()))
    }

    /// Atomically remove claimed or explicitly discarded requests. Never allow
    /// a worker to start on a row missing from the durable queue.
    pub fn retire(&mut self, ids: &[QueueId]) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut remove = tx.prepare("DELETE FROM session_conversion_waiting WHERE id = ?")?;
            for id in ids {
                ensure!(
                    remove.execute([id.0])? == 1,
                    "Conversion {} is no longer waiting",
                    id.0
                );
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{ImageJob, Output};
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    fn request(byte: u8) -> ConversionRequest {
        let path = |part: &[u8]| {
            PathBuf::from(OsString::from_vec(
                [b"/".as_slice(), part, &[byte]].concat(),
            ))
        };
        ConversionRequest {
            job: Job::Image(ImageJob {
                output: Output {
                    folder: Some(path(b"output-")),
                    ..Output::default()
                },
                ..ImageJob::default()
            }),
            paths: vec![path(b"source-")],
        }
    }

    #[test]
    fn the_next_start_waits_for_the_last_one_to_go() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        let queue = ConversionQueue::open(&db).unwrap();
        std::thread::scope(|threads| {
            let next = threads.spawn(|| ConversionQueue::open(&db).map(drop));
            std::thread::sleep(Duration::from_millis(100));
            assert!(!next.is_finished());
            drop(queue);
            next.join().unwrap().unwrap();
        });
    }

    #[test]
    fn only_waiting_jobs_survive_a_reopen_and_keep_their_bytes_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        let mut queue = ConversionQueue::open(&db).unwrap();
        let first = queue.enqueue(request(0xff)).unwrap();
        let second = queue.enqueue(request(0xfe)).unwrap();
        let third = queue.enqueue(request(0xfd)).unwrap();
        assert!(ConversionQueue::open(&db).is_err());
        queue.retire(&[first]).unwrap();
        drop(queue);
        let mut opened = ConversionQueue::open(&db).unwrap();
        let recovery = opened.load().unwrap();
        assert!(recovery.issues.is_empty());
        assert_eq!(
            recovery
                .waiting
                .into_iter()
                .map(|item| (item.id, item.request))
                .collect::<Vec<_>>(),
            [(second, request(0xfe)), (third, request(0xfd))]
        );
        assert!(
            opened.retire(&[second, first]).is_err(),
            "claiming twice must fail"
        );
        assert_eq!(
            opened.load().unwrap().waiting.len(),
            2,
            "failed claim must roll back the whole deletion"
        );
        opened.retire(&[second, third]).unwrap();
        let next = opened.enqueue(request(0xfc)).unwrap();
        assert_ne!(next, third, "an old reference must never name a new job");
    }

    #[test]
    fn recovery_preserves_the_window_tables_and_reports_individual_unreadable_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("state.sqlite");
        let mut session = xx_core::session::SessionStore::open(&db).unwrap();
        let windows = vec![xx_core::session::WindowState::single(dir.path().to_owned())];
        session.save(&windows).unwrap();
        let queue = ConversionQueue::open(&db).unwrap();
        queue.enqueue(request(0xff)).unwrap();
        queue
            .conn
            .execute(
                "INSERT INTO session_conversion_waiting (payload) VALUES (?)",
                [b"not JSON".as_slice()],
            )
            .unwrap();
        session.save(&windows).unwrap();
        assert_eq!(session.load().unwrap(), windows);
        let recovery = queue.load().unwrap();
        assert_eq!(recovery.waiting.len(), 1);
        assert_eq!(recovery.issues.len(), 1);
        assert_eq!(queue.load().unwrap().issues, recovery.issues);
    }
}
