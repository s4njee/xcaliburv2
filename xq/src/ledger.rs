//! The queue's ledger: one SQLite database kept by xdis-ledger's rules (WAL, `synchronous=FULL`,
//! migrations in `user_version`). Only the daemon writes it; every change is one statement or one
//! transaction, so a crash leaves it consistent.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

/// Never edit a released migration: append one.
const MIGRATIONS: &[&str] = &[V1];

const V1: &str = r#"
CREATE TABLE groups (
    name   TEXT PRIMARY KEY,
    slots  INTEGER NOT NULL,
    paused INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO groups (name, slots) VALUES ('default', 1);
CREATE TABLE jobs (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    grp               TEXT NOT NULL,
    label             TEXT,
    shell             INTEGER NOT NULL,
    argv              BLOB NOT NULL,
    cwd               BLOB NOT NULL,
    env               BLOB NOT NULL,
    state             TEXT NOT NULL,
    added_ms          INTEGER NOT NULL,
    start_at_ms       INTEGER,
    started_ms        INTEGER,
    finished_ms       INTEGER,
    exit_code         INTEGER,
    signal            INTEGER,
    after             TEXT NOT NULL,
    after_any         INTEGER NOT NULL,
    retry_interrupted INTEGER NOT NULL,
    on_host           TEXT,
    host              TEXT,
    pid               INTEGER,
    pid_start         INTEGER,
    attempts          INTEGER NOT NULL DEFAULT 0
) STRICT;
"#;

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for a slot, its time (`--at`) or its dependencies (`--after`).
    Queued,
    Running,
    /// Stopped with SIGSTOP (`xq pause ID`).
    Paused,
    Succeeded,
    /// Exited with a code other than 0, or a signal it was not sent by xq.
    Failed,
    /// Stopped by `xq kill`.
    Killed,
    /// A dependency did not succeed, and the job did not say `--after-any`.
    Blocked,
    /// Running when the daemon stopped (a crash, a reboot), and not set to `--retry-interrupted`.
    Interrupted,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Running => "running",
            State::Paused => "paused",
            State::Succeeded => "succeeded",
            State::Failed => "failed",
            State::Killed => "killed",
            State::Blocked => "blocked",
            State::Interrupted => "interrupted",
        }
    }

    fn parse(text: &str) -> Option<State> {
        [
            State::Queued,
            State::Running,
            State::Paused,
            State::Succeeded,
            State::Failed,
            State::Killed,
            State::Blocked,
            State::Interrupted,
        ]
        .into_iter()
        .find(|s| s.name() == text)
    }

    /// Whether it has ended: it will not run again unless restarted.
    pub fn finished(self) -> bool {
        !matches!(self, State::Queued | State::Running | State::Paused)
    }

    /// Whether it has a process.
    pub fn active(self) -> bool {
        matches!(self, State::Running | State::Paused)
    }
}

/// A job as `xq add` asks for it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NewJob {
    pub group: String,
    pub label: Option<String>,
    /// `argv` is one command line for `sh -c`.
    pub shell: bool,
    pub argv: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    pub env: Vec<(Vec<u8>, Vec<u8>)>,
    pub start_at_ms: Option<i64>,
    pub after: Vec<i64>,
    pub after_any: bool,
    pub retry_interrupted: bool,
    /// `--on`: a host's name from hosts.toml, or `any`.
    pub on: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    pub group: String,
    pub label: Option<String>,
    pub shell: bool,
    pub argv: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    /// Left out of what the daemon sends to clients.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(Vec<u8>, Vec<u8>)>,
    pub state: State,
    pub added_ms: i64,
    pub start_at_ms: Option<i64>,
    pub started_ms: Option<i64>,
    pub finished_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub after: Vec<i64>,
    pub after_any: bool,
    pub retry_interrupted: bool,
    pub on: Option<String>,
    /// Where it runs or ran: a host's name, or `None` for this machine.
    pub host: Option<String>,
    pub pid: Option<i64>,
    pub pid_start: Option<i64>,
    pub attempts: i64,
}

impl Job {
    /// The command as one line, for the queue's table.
    pub fn command_line(&self) -> String {
        if self.shell {
            return self
                .argv
                .first()
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .unwrap_or_default();
        }
        self.argv
            .iter()
            .map(|word| {
                let text = String::from_utf8_lossy(word);
                if !text.is_empty()
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b))
                {
                    text.into_owned()
                } else {
                    format!("'{}'", text.replace('\'', r"'\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub slots: u32,
    pub paused: bool,
}

pub type Result<T> = std::result::Result<T, String>;

fn sql(e: rusqlite::Error) -> String {
    format!("ledger: {e}")
}

/// Words, each followed by a NUL: how argv and the environment are stored (bytes, never text).
fn join(words: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for word in words {
        out.extend_from_slice(word);
        out.push(0);
    }
    out
}

fn split(blob: &[u8]) -> Vec<Vec<u8>> {
    let mut words: Vec<Vec<u8>> = blob.split(|&b| b == 0).map(<[u8]>::to_vec).collect();
    words.pop();
    words
}

fn env_split(blob: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    split(blob)
        .into_iter()
        .filter_map(|pair| {
            let at = pair.iter().position(|&b| b == b'=')?;
            Some((pair[..at].to_vec(), pair[at + 1..].to_vec()))
        })
        .collect()
}

fn env_join(env: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let pairs: Vec<Vec<u8>> = env
        .iter()
        .map(|(k, v)| [k.as_slice(), b"=", v.as_slice()].concat())
        .collect();
    join(&pairs)
}

fn ids_text(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

fn ids_parse(text: &str) -> Vec<i64> {
    text.split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect()
}

const COLUMNS: &str = "id, grp, label, shell, argv, cwd, env, state, added_ms, start_at_ms, started_ms, \
                       finished_ms, exit_code, signal, after, after_any, retry_interrupted, on_host, host, \
                       pid, pid_start, attempts";

fn job_from(row: &Row<'_>) -> rusqlite::Result<Job> {
    let state: String = row.get(7)?;
    Ok(Job {
        id: row.get(0)?,
        group: row.get(1)?,
        label: row.get(2)?,
        shell: row.get(3)?,
        argv: split(&row.get::<_, Vec<u8>>(4)?),
        cwd: row.get(5)?,
        env: env_split(&row.get::<_, Vec<u8>>(6)?),
        state: State::parse(&state).unwrap_or(State::Failed),
        added_ms: row.get(8)?,
        start_at_ms: row.get(9)?,
        started_ms: row.get(10)?,
        finished_ms: row.get(11)?,
        exit_code: row.get(12)?,
        signal: row.get(13)?,
        after: ids_parse(&row.get::<_, String>(14)?),
        after_any: row.get(15)?,
        retry_interrupted: row.get(16)?,
        on: row.get(17)?,
        host: row.get(18)?,
        pid: row.get(19)?,
        pid_start: row.get(20)?,
        attempts: row.get(21)?,
    })
}

pub struct Ledger {
    conn: Connection,
}

impl Ledger {
    pub fn open(path: &Path) -> Result<Ledger> {
        let conn = xdis_ledger::open_database(path, MIGRATIONS)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Ledger { conn })
    }

    pub fn add(&mut self, job: &NewJob, now_ms: i64) -> Result<i64> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql)?;
        tx.execute(
            "INSERT OR IGNORE INTO groups (name, slots) VALUES (?1, 1)",
            params![job.group],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO jobs (grp, label, shell, argv, cwd, env, state, added_ms, start_at_ms, after, after_any, \
             retry_interrupted, on_host) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                job.group,
                job.label,
                job.shell,
                join(&job.argv),
                job.cwd,
                env_join(&job.env),
                now_ms,
                job.start_at_ms,
                ids_text(&job.after),
                job.after_any,
                job.retry_interrupted,
                job.on,
            ],
        )
        .map_err(sql)?;
        let id = tx.last_insert_rowid();
        tx.commit().map_err(sql)?;
        Ok(id)
    }

    pub fn jobs(&self) -> Result<Vec<Job>> {
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {COLUMNS} FROM jobs ORDER BY id"))
            .map_err(sql)?;
        let rows = stmt.query_map([], job_from).map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn job(&self, id: i64) -> Result<Option<Job>> {
        self.conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM jobs WHERE id = ?1"),
                [id],
                job_from,
            )
            .optional()
            .map_err(sql)
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, slots, paused FROM groups ORDER BY name = 'default' DESC, name")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Group {
                    name: r.get(0)?,
                    slots: r.get::<_, i64>(1)?.max(0) as u32,
                    paused: r.get(2)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql)
    }

    pub fn set_slots(&mut self, group: &str, slots: u32) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO groups (name, slots) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET slots = ?2",
                params![group, slots],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Pauses or resumes `group`, or every group.
    pub fn set_paused(&mut self, group: Option<&str>, paused: bool) -> Result<usize> {
        match group {
            Some(g) => self.conn.execute(
                "UPDATE groups SET paused = ?2 WHERE name = ?1",
                params![g, paused],
            ),
            None => self
                .conn
                .execute("UPDATE groups SET paused = ?1", params![paused]),
        }
        .map_err(sql)
    }

    pub fn started(
        &mut self,
        id: i64,
        host: Option<&str>,
        pid: Option<i64>,
        pid_start: Option<i64>,
        now_ms: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'running', host = ?2, pid = ?3, pid_start = ?4, started_ms = ?5, \
                 finished_ms = NULL, exit_code = NULL, signal = NULL, attempts = attempts + 1 WHERE id = ?1",
                params![id, host, pid, pid_start, now_ms],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn set_pid(&mut self, id: i64, pid: i64) -> Result<()> {
        self.conn
            .execute("UPDATE jobs SET pid = ?2 WHERE id = ?1", params![id, pid])
            .map(drop)
            .map_err(sql)
    }

    pub fn set_state(&mut self, id: i64, state: State) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2 WHERE id = ?1",
                params![id, state.name()],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn finished(
        &mut self,
        id: i64,
        state: State,
        exit_code: Option<i32>,
        signal: Option<i32>,
        now_ms: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = ?2, exit_code = ?3, signal = ?4, finished_ms = ?5 WHERE id = ?1",
                params![id, state.name(), exit_code, signal, now_ms],
            )
            .map(drop)
            .map_err(sql)
    }

    /// Back in the queue, as if just added (its log and attempts stay).
    pub fn requeue(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute(
                "UPDATE jobs SET state = 'queued', started_ms = NULL, finished_ms = NULL, exit_code = NULL, \
                 signal = NULL, pid = NULL, pid_start = NULL, host = NULL WHERE id = ?1",
                [id],
            )
            .map(drop)
            .map_err(sql)
    }

    pub fn remove(&mut self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM jobs WHERE id = ?1", [id])
            .map(drop)
            .map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(argv: &[&[u8]]) -> NewJob {
        NewJob {
            group: "default".into(),
            argv: argv.iter().map(|a| a.to_vec()).collect(),
            cwd: b"/tmp".to_vec(),
            env: vec![
                (b"A".to_vec(), b"1=2".to_vec()),
                (b"\xff".to_vec(), b"".to_vec()),
            ],
            after: vec![3, 4],
            ..NewJob::default()
        }
    }

    #[test]
    fn jobs_keep_bytes_and_move_through_their_states() {
        let dir = tempfile::tempdir().unwrap();
        let mut ledger = Ledger::open(&dir.path().join("xq.db")).unwrap();
        let id = ledger.add(&job(&[b"echo", b"a\xffb", b""]), 1000).unwrap();
        let mut new = job(&[b"true"]);
        new.group = "encode".into();
        let second = ledger.add(&new, 1001).unwrap();
        assert!(second > id);
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(got.argv, [b"echo".to_vec(), b"a\xffb".to_vec(), Vec::new()]);
        assert_eq!(got.env, job(&[]).env);
        assert_eq!(
            (got.state, got.after.as_slice(), got.added_ms),
            (State::Queued, &[3, 4][..], 1000)
        );
        assert_eq!(got.command_line(), "echo 'a\u{fffd}b' ''");

        ledger.started(id, None, Some(42), Some(7), 2000).unwrap();
        ledger
            .finished(id, State::Failed, Some(3), None, 3000)
            .unwrap();
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(
            (got.state, got.exit_code, got.attempts, got.finished_ms),
            (State::Failed, Some(3), 1, Some(3000))
        );
        ledger.requeue(id).unwrap();
        let got = ledger.job(id).unwrap().unwrap();
        assert_eq!(
            (got.state, got.exit_code, got.attempts),
            (State::Queued, None, 1)
        );

        let groups = ledger.groups().unwrap();
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["default", "encode"]
        );
        ledger.set_slots("encode", 4).unwrap();
        ledger.set_paused(None, true).unwrap();
        assert!(ledger.groups().unwrap().iter().all(|g| g.paused));
        assert_eq!(ledger.groups().unwrap()[1].slots, 4);

        ledger.remove(id).unwrap();
        assert!(ledger.job(id).unwrap().is_none());
        // Ids are never reused.
        assert!(ledger.add(&job(&[b"x"]), 4000).unwrap() > second);
    }
}
