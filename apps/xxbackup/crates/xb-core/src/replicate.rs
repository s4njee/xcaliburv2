//! Keep a second copy of a repository (RET-5).
//!
//! The copy has the same objects under the same names, so it has the same keys
//! and passwords, and this needs neither. Objects never change, so what has a
//! name in both places is there already. A snapshot goes after the parts that
//! it lists, and its commit goes last: the copy is whole at any time, only not
//! always up to date.
//!
//! Nothing is deleted in the copy. It has its own retention.

// interim until xs LIB-5

use crate::dedup::is_unusable;
use crate::job::{self, Error, Event, Phase, Reporter, Result};
use crate::repository::KEYS;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;
use xb_format::snapshot::{Config, SPECIFICATION_KEY, SnapshotId};
use xb_store::Backend;

/// Objects that are on their way at the same time.
const LANES: usize = 8;
const CONFIG: &str = "config.json";
const RECOVERY: &str = "RECOVERY.md";
/// A list of parts has 150 bytes for each.
const MAX_LIST: u64 = 1 << 30;

/// What was copied, or would be in a dry run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    /// Snapshots that the copy did not have.
    pub snapshots: u64,
    pub objects: u64,
    pub bytes: u64,
    /// Snapshots that could not be copied, because something of them is
    /// damaged or missing.
    pub failed: u64,
}

fn read(store: &dyn Backend, key: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    store.get(key)?.take(1 << 20).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether there may be a copy of this repository here: it has the same
/// config, or it has nothing but the start of a copy.
fn fits(from: &dyn Backend, to: &dyn Backend) -> Result<bool> {
    let config = read(from, CONFIG)?;
    match read(to, CONFIG) {
        Ok(there) if there == config => Ok(true),
        Ok(_) => Err(Error::new(
            job::ErrorKind::Conflict,
            "there is another repository. Use copy to put snapshots into it",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut begun: HashSet<String> = from.list(KEYS)?.into_iter().collect();
            begun.extend([SPECIFICATION_KEY.to_owned(), RECOVERY.to_owned()]);
            let other = to.list("")?.into_iter().find(|key| !begun.contains(key));
            match other {
                None => Ok(false),
                Some(_) => Err(Error::new(
                    job::ErrorKind::Conflict,
                    "the place for the copy is not empty, and what it has is no repository",
                )),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Make the place a repository, if it is none.
pub(crate) fn begin(from: &dyn Backend, to: &dyn Backend, dry_run: bool) -> Result<()> {
    let there = fits(from, to)?;
    if let Some(lock) = Config::read(from)?.object_lock {
        to.lock_objects(lock)?;
    }
    if there || dry_run {
        return Ok(());
    }
    xb_store::check_write_once(to)?;
    for key in [SPECIFICATION_KEY, RECOVERY] {
        match read(from, key) {
            Ok(bytes) => put(to, key, &mut bytes.as_slice())?,
            // It is only for people.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    // Without its keys the copy would be of no use, so they do not wait.
    for key in from.list(KEYS)? {
        put(to, &key, &mut read(from, &key)?.as_slice())?;
    }
    put(to, CONFIG, &mut read(from, CONFIG)?.as_slice())?;
    Ok(())
}

/// Somebody else may have been first with the same object.
fn put(to: &dyn Backend, key: &str, data: &mut dyn Read) -> io::Result<()> {
    match to.put_once(key, data) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// Reads an object and fails in the place of its end if it is not what it
/// should be, so the other side never publishes it.
struct Verified<'a> {
    object: &'a mut dyn Read,
    left: u64,
    /// What the name of a part says, and what was read.
    digest: Option<(&'a str, blake3::Hasher)>,
    bytes: &'a AtomicU64,
    stop: &'a AtomicBool,
}

impl Read for Verified<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::other("the transfer was stopped"));
        }
        if output.is_empty() {
            return Ok(0);
        }
        let count = self.object.read(output)?;
        let wrong = |what: &str| Err(io::Error::new(io::ErrorKind::InvalidData, what));
        if count == 0 {
            if self.left > 0 {
                return wrong("the object ended early");
            }
            if let Some((name, hasher)) = &self.digest
                && hasher.finalize().to_hex().as_str() != *name
            {
                return wrong("the part does not have the digest in its name");
            }
            return Ok(0);
        }
        match self.left.checked_sub(count as u64) {
            Some(left) => self.left = left,
            None => return wrong("the object grew"),
        }
        if let Some((_, hasher)) = &mut self.digest {
            hasher.update(&output[..count]);
        }
        self.bytes.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }
}

/// The ID if this is the data of a part.
fn part_digest(key: &str) -> Option<&str> {
    let (id, extension) = key
        .strip_prefix("parts/")?
        .split_once('/')?
        .1
        .split_once('.')?;
    extension.starts_with("tar").then_some(id)
}

fn transfer(
    from: &dyn Backend,
    to: &dyn Backend,
    key: &str,
    bytes: &AtomicU64,
    stop: &AtomicBool,
) -> io::Result<()> {
    let mut object = from.get(key)?;
    let left = object.seek(SeekFrom::End(0))?;
    object.rewind()?;
    let digest = part_digest(key).map(|name| (name, blake3::Hasher::new()));
    let mut data = Verified {
        object: &mut object,
        left,
        digest,
        bytes,
        stop,
    };
    put(to, key, &mut data)
}

struct Copier<'a> {
    from: &'a dyn Backend,
    to: &'a dyn Backend,
    dry_run: bool,
    reporter: &'a mut dyn Reporter,
    bytes: AtomicU64,
    report: Report,
}

impl Copier<'_> {
    fn warn(&mut self, message: String) -> Result<()> {
        self.reporter.report(Event::Warning(job::Warning {
            path: None,
            message,
        }))
    }

    /// Copy objects, several at a time. Returns those that are damaged or
    /// missing with the reason. Any other error ends the work.
    fn copy(&mut self, keys: &[String]) -> Result<Vec<(String, io::Error)>> {
        if self.dry_run {
            for key in keys {
                self.reporter.cancelled()?;
                self.report.bytes += self.from.stat(key)?.size;
            }
            self.report.objects += keys.len() as u64;
            return Ok(Vec::new());
        }
        let next = Mutex::new(keys.iter());
        let stop = AtomicBool::new(false);
        let (from, to, bytes, reporter) = (self.from, self.to, &self.bytes, &mut *self.reporter);
        let mut bad = Vec::new();
        let done = thread::scope(|scope| {
            let (sender, results) = mpsc::channel();
            for _ in 0..LANES.min(keys.len()) {
                let (sender, next, stop) = (sender.clone(), &next, &stop);
                scope.spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let Some(key) = next.lock().unwrap().next() else {
                            return;
                        };
                        let result = transfer(from, to, key, bytes, stop);
                        if sender.send((key, result)).is_err() {
                            return;
                        }
                    }
                });
            }
            drop(sender);
            let mut watch = || -> Result<u64> {
                let mut done = 0;
                loop {
                    reporter.cancelled()?;
                    let input = bytes.load(Ordering::Relaxed);
                    reporter.report(Event::Bytes {
                        input,
                        output: input,
                    })?;
                    match results.recv_timeout(Duration::from_millis(100)) {
                        Ok((_, Ok(()))) => done += 1,
                        Ok((key, Err(error))) if is_unusable(&error) => {
                            bad.push((key.clone(), error));
                        }
                        Ok((key, Err(error))) => {
                            let message = format!("{key} cannot be copied: {error}");
                            return Err(io::Error::new(error.kind(), message).into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(done),
                    }
                }
            };
            let result = watch();
            stop.store(true, Ordering::Relaxed);
            result
        })?;
        self.report.objects += done;
        self.report.bytes = self.bytes.load(Ordering::Relaxed);
        Ok(bad)
    }

    /// The names of the parts in the public list of a snapshot.
    fn parts(&self, list: &str) -> io::Result<Vec<String>> {
        let mut parts = Vec::new();
        for line in BufReader::new(self.from.get(list)?.take(MAX_LIST)).lines() {
            let line = line?;
            let key = line.split_once("  ").map(|(_, key)| key.to_owned());
            // The name goes to the other storage, so it has to be a part.
            let key = key.filter(|key| {
                part_digest(key).is_some_and(|id| {
                    id.len() == 64
                        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                        && key.starts_with(&format!("parts/{}/", &id[..2]))
                })
            });
            parts.push(key.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "the list of parts is damaged")
            })?);
        }
        Ok(parts)
    }
}

/// Bring a copy up to date. Both places are locked by the caller, for prune
/// must not work in either. `check` fails when a lock ran out.
pub(crate) fn replicate(
    from: &dyn Backend,
    to: &dyn Backend,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    check: &dyn Fn() -> Result<()>,
) -> Result<Report> {
    let mut copier = Copier {
        from,
        to,
        dry_run,
        reporter,
        bytes: AtomicU64::new(0),
        report: Report {
            dry_run,
            ..Report::default()
        },
    };
    copier.reporter.report(Event::Phase(Phase::Reading))?;
    let list = |store: &dyn Backend, prefix: &str| -> io::Result<HashSet<String>> {
        Ok(store.list(prefix)?.into_iter().collect())
    };

    let (keys, known_keys) = (list(from, KEYS)?, list(to, KEYS)?);
    let mut new: Vec<String> = keys.difference(&known_keys).cloned().collect();
    new.sort_unstable();
    if let Some((key, error)) = copier.copy(&new)?.into_iter().next() {
        return Err(Error::corrupt(format!("{key} cannot be copied: {error}")));
    }
    let extra = known_keys.difference(&keys).count();
    if extra > 0 {
        copier.warn(format!(
            "the copy has {extra} keys that the repository has not. If they were removed for a \
             reason, remove them from the copy too: xxbackup key remove"
        ))?;
    }

    // One list is less work than a question for each object.
    let mut there = list(to, "parts/")?;
    let mut indexes: HashMap<String, String> = HashMap::new();
    for key in from.list("parts/")? {
        if let Some((stem, extension)) = key.split_once('.')
            && extension.starts_with("idx")
        {
            indexes.insert(stem.to_owned(), key.clone());
        }
    }
    let mut snapshots: HashMap<String, Vec<String>> = HashMap::new();
    for key in from.list("snapshots/")? {
        // Checkpoints lie beside the directories. They are of no use elsewhere.
        if let Some((name, _)) = key["snapshots/".len()..].split_once('/') {
            snapshots.entry(name.to_owned()).or_default().push(key);
        }
    }
    let known = list(to, "snapshots/")?;
    let is_commit = |key: &str| key.contains("/snapshot.json");
    let mut names: Vec<String> = snapshots
        .iter()
        .filter(|(name, keys)| {
            // A backup that is not finished has no commit.
            let commit = keys.iter().find(|key| is_commit(key));
            name.parse::<SnapshotId>().is_ok() && commit.is_some_and(|key| !known.contains(key))
        })
        .map(|(name, _)| name.clone())
        .collect();
    // An ID starts with the time.
    names.sort_unstable();

    copier.reporter.report(Event::Totals {
        entries: Some(names.len() as u64),
        bytes: None,
    })?;
    for (number, name) in names.iter().enumerate() {
        copier.reporter.cancelled()?;
        let id = number as u64 + 1;
        copier.reporter.report(Event::EntryStarted {
            id,
            path: name.clone().into(),
            size: None,
        })?;
        let (commit, objects): (Vec<String>, Vec<String>) = snapshots[name]
            .iter()
            .cloned()
            .partition(|key| is_commit(key));
        let bad = match copier.parts(&format!("snapshots/{name}/parts.b3")) {
            Ok(parts) => {
                let mut wanted = Vec::new();
                for part in parts {
                    // A lost index is no reason to leave the part.
                    let index = part.split_once('.').and_then(|(stem, _)| indexes.get(stem));
                    wanted.extend(index.cloned());
                    wanted.push(part);
                }
                wanted.retain(|key| !there.contains(key));
                let mut bad = copier.copy(&wanted)?;
                there.extend(wanted);
                for (key, _) in &bad {
                    there.remove(key);
                }
                if bad.is_empty() {
                    let objects: Vec<_> = objects
                        .into_iter()
                        .filter(|key| !known.contains(key))
                        .collect();
                    bad = copier.copy(&objects)?;
                }
                if bad.is_empty() {
                    // From here on others count on what was copied.
                    check()?;
                    bad = copier.copy(&commit)?;
                }
                bad
            }
            Err(error) if is_unusable(&error) => {
                vec![(format!("snapshots/{name}/parts.b3"), error)]
            }
            Err(error) => return Err(error.into()),
        };
        for (key, error) in &bad {
            copier.warn(format!("snapshot {name} is not copied: {key}: {error}"))?;
        }
        if bad.is_empty() {
            copier.report.snapshots += 1;
        } else {
            copier.report.failed += 1;
            copier.reporter.incomplete();
        }
        copier.reporter.report(Event::EntryFinished {
            id,
            outcome: if bad.is_empty() {
                job::EntryOutcome::Done
            } else {
                job::EntryOutcome::Failed
            },
            entries_done: id,
        })?;
    }
    let report = copier.report;
    reporter.report(Event::Replicated(report.clone()))?;
    Ok(report)
}
