//! Who has which of this machine's cores, memory and GPUs (tools/xq/plan.md QH-5).
//!
//! One small SQLite table per machine and user. A lease has the pid of the process that holds it
//! and an end that its holder moves on: one whose process is gone, or that was not renewed, counts
//! no more. Tools go by what the others hold; nothing here pins or stops anything.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, bail};
use rusqlite::{Connection, TransactionBehavior, params};

/// How long a lease counts without being renewed.
const LASTS: Duration = Duration::from_secs(30);

/// How often [`Leases::hold`] has to be called, at least.
pub const RENEW: Duration = Duration::from_secs(10);

/// A job that has one of these cores leases starts with this variable: what it runs does not
/// lease cores again.
pub const COVERED: &str = "XCAL_LEASE";

const VERSION: i64 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lease {
    /// What holds it, for people: `xq job 12`.
    pub holder: String,
    pub cores: u32,
    /// The logical CPUs, when it is pinned.
    pub cpus: Vec<usize>,
    pub mem: u64,
    pub gpus: Vec<u32>,
    pub priority: i64,
    /// The holder goes on with fewer cores when others need them.
    pub elastic: bool,
}

pub struct Leases {
    conn: Connection,
    pid: u32,
    held: Vec<Lease>,
    renewed: Option<Instant>,
}

impl Leases {
    /// `$XCAL_LEASES`, else `$XDG_RUNTIME_DIR/xcalibur/leases.db`, else `leases.db` in the
    /// suite's state folder.
    pub fn path() -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        if let Some(path) = var("XCAL_LEASES") {
            return Some(path.into());
        }
        if let Some(run) = var("XDG_RUNTIME_DIR") {
            let dir = PathBuf::from(run).join(x_config::SUITE);
            return Some(dir.join("leases.db"));
        }
        let state = x_config::Dirs::new()?.state("xq");
        Some(state.parent()?.join("leases.db"))
    }

    pub fn open(path: &Path) -> anyhow::Result<Leases> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(dir)
                .with_context(|| format!("make {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        // A scheduler must not wait long for this.
        conn.busy_timeout(Duration::from_millis(500))?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        // Nothing here has to outlast a crash of the machine.
        conn.execute_batch("PRAGMA synchronous = OFF;")?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > VERSION {
            bail!("{} is from a newer version", path.display());
        }
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS leases (
                pid INTEGER NOT NULL, holder TEXT NOT NULL, cores INTEGER NOT NULL,
                cpus TEXT NOT NULL, mem INTEGER NOT NULL, gpus TEXT NOT NULL,
                priority INTEGER NOT NULL, elastic INTEGER NOT NULL, expires_ms INTEGER NOT NULL
             ) STRICT;
             PRAGMA user_version = {VERSION};"
        ))?;
        Ok(Leases {
            conn,
            pid: std::process::id(),
            held: Vec::new(),
            renewed: None,
        })
    }

    /// This process holds exactly `leases` from now on. Writes only what changed or is due.
    pub fn hold(&mut self, leases: &[Lease]) -> anyhow::Result<()> {
        let due = self.renewed.is_none_or(|at| at.elapsed() >= RENEW / 2);
        if self.held == leases && (leases.is_empty() || !due) {
            return Ok(());
        }
        let ends = now_ms() + LASTS.as_millis() as i64;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM leases WHERE pid = ?1", [self.pid])?;
        for lease in leases {
            tx.execute(
                "INSERT INTO leases VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    self.pid,
                    lease.holder,
                    lease.cores,
                    numbers(&lease.cpus),
                    i64::try_from(lease.mem).unwrap_or(i64::MAX),
                    numbers(&lease.gpus),
                    lease.priority,
                    lease.elastic,
                    ends
                ],
            )?;
        }
        tx.commit()?;
        self.held = leases.to_vec();
        self.renewed = Some(Instant::now());
        Ok(())
    }

    /// What other processes hold now.
    pub fn others(&self) -> anyhow::Result<Vec<Lease>> {
        let now = now_ms();
        let mut dead = Vec::new();
        let mut found = Vec::new();
        let mut query = self.conn.prepare_cached(
            "SELECT pid, holder, cores, cpus, mem, gpus, priority, elastic, expires_ms
             FROM leases WHERE pid <> ?1 ORDER BY rowid",
        )?;
        let mut rows = query.query([self.pid])?;
        while let Some(row) = rows.next()? {
            let pid: u32 = row.get(0)?;
            let ends: i64 = row.get(8)?;
            if ends <= now || !runs(pid) {
                dead.push((pid, ends));
                continue;
            }
            let cpus: String = row.get(3)?;
            let gpus: String = row.get(5)?;
            found.push(Lease {
                holder: row.get(1)?,
                cores: row.get(2)?,
                cpus: parse(&cpus),
                mem: row.get::<_, i64>(4)?.max(0) as u64,
                gpus: parse(&gpus),
                priority: row.get(6)?,
                elastic: row.get(7)?,
            });
        }
        drop(rows);
        for (pid, ends) in dead {
            // Not one that its holder has renewed meanwhile.
            self.conn.execute(
                "DELETE FROM leases WHERE pid = ?1 AND expires_ms = ?2",
                params![pid, ends],
            )?;
        }
        Ok(found)
    }
}

impl Drop for Leases {
    fn drop(&mut self) {
        let _ = self.hold(&[]);
    }
}

fn numbers<T: ToString>(list: &[T]) -> String {
    let words: Vec<String> = list.iter().map(T::to_string).collect();
    words.join(",")
}

fn parse<T: std::str::FromStr>(text: &str) -> Vec<T> {
    text.split(',').filter_map(|n| n.parse().ok()).collect()
}

#[cfg(unix)]
fn runs(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // One of another user cannot be signalled, and runs.
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None) != Err(nix::errno::Errno::ESRCH)
}

#[cfg(windows)]
use crate::windows::process_runs as runs;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lease(cores: u32) -> Lease {
        Lease {
            holder: "a test".into(),
            cores,
            cpus: vec![2, 3],
            mem: 1 << 30,
            gpus: vec![0],
            priority: -5,
            elastic: true,
        }
    }

    #[test]
    fn others_see_what_is_held_until_it_ends_or_its_process_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xcalibur/leases.db");
        let mut mine = Leases::open(&path).unwrap();
        // Another SQLite connection, with the pid of a live fixture process.
        #[cfg(unix)]
        let mut live = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let mut live = std::process::Command::new("ping.exe")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut other = Leases::open(&path).unwrap();
        other.pid = live.id();
        other.hold(&[lease(4), lease(1)]).unwrap();
        mine.hold(&[lease(2)]).unwrap();
        assert_eq!(mine.others().unwrap(), [lease(4), lease(1)]);
        assert_eq!(other.others().unwrap(), [lease(2)]);
        other.hold(&[lease(3)]).unwrap();
        assert_eq!(mine.others().unwrap(), [lease(3)]);

        let set = |sql: &str, pid: u32| mine.conn.execute(sql, [pid]).unwrap();
        set("UPDATE leases SET expires_ms = 1 WHERE pid = ?1", other.pid);
        assert_eq!(mine.others().unwrap(), []);
        assert_eq!(
            set("DELETE FROM leases WHERE pid = ?1", other.pid),
            0,
            "cleared away"
        );

        live.kill().unwrap();
        live.wait().unwrap();
        other.renewed = None;
        other.hold(&[lease(3)]).unwrap();
        assert_eq!(mine.others().unwrap(), []);

        drop(mine);
        assert_eq!(other.others().unwrap(), [], "a holder that ends gives back");
    }
}
