//! Repository leases (RET-8, format specification §8).
//!
//! A lease is a series of write-once records in `locks/`: one when it is
//! taken, one every few minutes and one when it ends. Backups and readers
//! share the repository, and prune has it alone. Whoever wants a lease writes
//! its record first and then looks for others, so of two that start at the
//! same time at least one sees the other and gives way.
//!
//! Ages come from the times the storage gave the records, also for "now", so
//! hosts with different clocks agree. Only prune deletes records.

use crate::job::{Error, ErrorKind, Result};
use crate::parallel;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use xb_format::snapshot::random_id;
use xb_store::Backend;

const PREFIX: &str = "locks/";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Shared,
    Exclusive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Held,
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u8,
    repo_id: String,
    lock_id: String,
    lease_id: String,
    host: String,
    pid: u64,
    time: String,
    mode: Mode,
    state: State,
}

/// How often a lease is refreshed and when it counts as abandoned. The
/// values are part of the format, and only tests use others.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub refresh: Duration,
    pub stale: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(5 * 60),
            stale: Duration::from_secs(30 * 60),
        }
    }
}

/// A lease that someone holds or has abandoned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub lease_id: String,
    pub host: String,
    pub pid: u64,
    pub mode: Mode,
    /// Since its last record.
    pub age: Duration,
    pub stale: bool,
}

struct Shared {
    store: Arc<dyn Backend>,
    record: Record,
    timing: Timing,
    state: Mutex<Progress>,
    wake: Condvar,
}

struct Progress {
    /// When the storage says the last record was written.
    renewed: SystemTime,
    done: bool,
}

/// A lease that this process holds. Dropping it gives the repository back.
pub struct Lease {
    shared: Arc<Shared>,
    refresher: Option<JoinHandle<()>>,
}

pub(crate) fn utc_now() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

fn write(store: &dyn Backend, record: &Record) -> io::Result<String> {
    let mut bytes = serde_json::to_vec(record)?;
    bytes.push(b'\n');
    let key = format!("{PREFIX}{}.json", record.lock_id);
    store.put_once(&key, &mut bytes.as_slice())?;
    Ok(key)
}

/// Returns when the storage says that it was.
fn put(store: &dyn Backend, record: &Record) -> io::Result<SystemTime> {
    Ok(store.stat(&write(store, record)?)?.modified)
}

/// `None` if it is gone.
fn read(store: &dyn Backend, key: &str, repo_id: &str) -> Result<Option<Record>> {
    let damaged =
        |reason: String| Error::corrupt(format!("the lock record {key} is damaged: {reason}"));
    let object = match store.get(key) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        object => object?,
    };
    let record: Record = serde_json::from_reader(io::BufReader::new(object))
        .map_err(|error| damaged(error.to_string()))?;
    let name = key
        .strip_prefix(PREFIX)
        .and_then(|name| name.strip_suffix(".json"));
    if record.format != 1 || record.repo_id != repo_id || name != Some(&record.lock_id) {
        return Err(damaged("it belongs to something else".into()));
    }
    Ok(Some(record))
}

/// Leases without a final record. Records older than the limit at `now`
/// cannot belong to a live lease, and reading them takes `all`.
fn holders(
    store: &dyn Backend,
    repo_id: &str,
    now: SystemTime,
    timing: Timing,
    all: bool,
) -> Result<Vec<Holder>> {
    let mut leases: HashMap<String, (Record, SystemTime)> = HashMap::new();
    let mut records = store.list_stats(PREFIX)?;
    records.retain(|(_, stat)| {
        all || now.duration_since(stat.modified).unwrap_or_default() < timing.stale
    });
    let contents = parallel::map(&records, |(key, _)| read(store, key, repo_id));
    for ((_, stat), record) in records.iter().zip(contents) {
        let modified = stat.modified;
        // Prune has just collected it.
        let Some(record) = record? else { continue };
        match leases.get_mut(&record.lease_id) {
            None => {
                leases.insert(record.lease_id.clone(), (record, modified));
            }
            Some((known, latest)) => {
                if record.state == State::Released {
                    known.state = State::Released;
                }
                *latest = modified.max(*latest);
            }
        }
    }
    let mut holders: Vec<_> = leases
        .into_values()
        .filter(|(record, _)| record.state == State::Held)
        .map(|(record, modified)| {
            let age = now.duration_since(modified).unwrap_or_default();
            Holder {
                lease_id: record.lease_id,
                host: record.host,
                pid: record.pid,
                mode: record.mode,
                age,
                stale: age >= timing.stale,
            }
        })
        .collect();
    holders.sort_by(|a, b| b.age.cmp(&a.age).then(a.lease_id.cmp(&b.lease_id)));
    Ok(holders)
}

impl Lease {
    /// Take the repository, trying again for as long as `retry` says while
    /// others hold it. `cancelled` runs between the attempts.
    pub fn acquire(
        store: Arc<dyn Backend>,
        repo_id: &str,
        host: &str,
        mode: Mode,
        retry: Duration,
        cancelled: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Self> {
        Self::acquire_with(
            store,
            repo_id,
            host,
            mode,
            retry,
            Timing::default(),
            cancelled,
        )
    }

    #[doc(hidden)]
    pub fn acquire_with(
        store: Arc<dyn Backend>,
        repo_id: &str,
        host: &str,
        mode: Mode,
        retry: Duration,
        timing: Timing,
        cancelled: &mut dyn FnMut() -> Result<()>,
    ) -> Result<Self> {
        let deadline = Instant::now() + retry;
        let mut attempt = 0u32;
        loop {
            cancelled()?;
            let record = Record {
                format: 1,
                repo_id: repo_id.to_owned(),
                lock_id: random_id()?,
                lease_id: random_id()?,
                host: host.to_owned(),
                pid: std::process::id().into(),
                time: utc_now(),
                mode,
                state: State::Held,
            };
            let renewed = put(&*store, &record)?;
            // From here on the drop releases the lease.
            let mut lease = Self {
                shared: Arc::new(Shared {
                    store: Arc::clone(&store),
                    record,
                    timing,
                    state: Mutex::new(Progress {
                        renewed,
                        done: false,
                    }),
                    wake: Condvar::new(),
                }),
                refresher: None,
            };
            let mine = &lease.shared.record.lease_id;
            let conflict = holders(&*store, repo_id, renewed, timing, false)?
                .into_iter()
                .find(|other| {
                    other.lease_id != *mine
                        && !other.stale
                        && (mode == Mode::Exclusive || other.mode == Mode::Exclusive)
                });
            let Some(other) = conflict else {
                lease.refresher = Some(refresher(Arc::clone(&lease.shared))?);
                return Ok(lease);
            };
            drop(lease);
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!(
                        "the repository is in use by process {} on {}",
                        other.pid, other.host
                    ),
                ));
            }
            // Two that gave way to each other should not meet again.
            let jitter = u64::from_str_radix(&random_id()?[..4], 16).unwrap_or(0);
            let base = 200u64 << attempt.min(5);
            let pause = Duration::from_millis(base / 2 + jitter % base);
            attempt += 1;
            // Stay responsive to cancellation.
            let until = Instant::now() + pause.min(left);
            while Instant::now() < until {
                cancelled()?;
                thread::sleep(
                    until
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(100)),
                );
            }
        }
    }

    /// Renew the lease and make sure that it never ran out, for example while
    /// the computer slept. Call it before what the lease protects is final.
    pub fn check(&self) -> Result<()> {
        self.shared.renew()
    }

    /// The time in the storage when the lease was last renewed.
    pub fn time(&self) -> SystemTime {
        self.shared.state.lock().unwrap().renewed
    }

    /// The same in whole seconds, as records have it.
    pub fn timestamp(&self) -> Result<jiff::Timestamp> {
        jiff::Timestamp::try_from(self.time())
            .and_then(|time| jiff::Timestamp::from_second(time.as_second()))
            .map_err(|error| Error::corrupt(format!("the storage has a strange time: {error}")))
    }
}

/// Remove records of leases that ended before the given time. Only prune
/// may do this.
pub(crate) fn remove_records(store: &dyn Backend, before: SystemTime) -> io::Result<()> {
    for (key, stat) in store.list_stats(PREFIX)? {
        if stat.modified < before {
            match store.delete(&key) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
    }
    Ok(())
}

impl Shared {
    fn renew(&self) -> Result<()> {
        let mut progress = self.state.lock().unwrap();
        let renewed = put(
            &*self.store,
            &Record {
                lock_id: random_id()?,
                time: utc_now(),
                ..self.record.clone()
            },
        )?;
        let gap = renewed.duration_since(progress.renewed).unwrap_or_default();
        if gap >= self.timing.stale {
            // Someone may have taken the repository in the meantime. Leave
            // the old time, so that every later check fails as well.
            return Err(Error::new(
                ErrorKind::Conflict,
                "the repository lock ran out before the work was done",
            ));
        }
        progress.renewed = renewed;
        Ok(())
    }
}

fn refresher(shared: Arc<Shared>) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("xxbackup-lock".into())
        .spawn(move || {
            let mut wait = shared.timing.refresh;
            loop {
                let guard = shared.state.lock().unwrap();
                let (guard, _) = shared
                    .wake
                    .wait_timeout_while(guard, wait, |progress| !progress.done)
                    .unwrap();
                if guard.done {
                    return;
                }
                drop(guard);
                // After a failure try sooner. `check` reports it if it lasts.
                wait = match shared.renew() {
                    Ok(()) => shared.timing.refresh,
                    Err(_) => shared.timing.refresh / 10,
                };
            }
        })
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().done = true;
        self.shared.wake.notify_all();
        if let Some(thread) = self.refresher.take() {
            let _ = thread.join();
        }
        // If this fails, the lease runs out by itself.
        if let Ok(lock_id) = random_id() {
            let _ = write(
                &*self.shared.store,
                &Record {
                    lock_id,
                    time: utc_now(),
                    state: State::Released,
                    ..self.shared.record.clone()
                },
            );
        }
    }
}

/// End leases that nobody holds any more: those that ran out and those of
/// processes that are gone from this host. With `all` end every lease, which
/// is only safe when nothing else uses the repository. Returns what ended.
pub fn unlock(store: &dyn Backend, repo_id: &str, host: &str, all: bool) -> Result<Vec<Holder>> {
    // A record of our own tells what time it is in the storage.
    let own = Record {
        format: 1,
        repo_id: repo_id.to_owned(),
        lock_id: random_id()?,
        lease_id: random_id()?,
        host: host.to_owned(),
        pid: std::process::id().into(),
        time: utc_now(),
        mode: Mode::Shared,
        state: State::Released,
    };
    let time = put(store, &own)?;
    let mut ended = Vec::new();
    for holder in holders(store, repo_id, time, Timing::default(), true)? {
        if !(all || holder.stale || (holder.host == host && !is_running(holder.pid))) {
            continue;
        }
        put(
            store,
            &Record {
                lock_id: random_id()?,
                lease_id: holder.lease_id.clone(),
                host: holder.host.clone(),
                pid: holder.pid,
                mode: holder.mode,
                ..own.clone()
            },
        )?;
        ended.push(holder);
    }
    Ok(ended)
}

fn is_running(pid: u64) -> bool {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    // Refused means that it runs as someone else.
    rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH)
}
