//! Free the space of what no snapshot needs (RET-2, format specification §8).
//!
//! Prune has the repository alone. It marks what is of no use in a ledger and
//! deletes it in a later run, after the grace period. Each run finds out anew
//! what is needed, so a ledger never decides alone, and a run that was
//! interrupted leaves nothing that the next one does not understand.
//!
//! Parts that hold too much unused data are packed again: prune writes the
//! rest to new parts and commits successors of the snapshots that used them.

pub(crate) mod repack;

use crate::dedup::is_unusable;
use crate::job::{self, Error, Event, Phase, Reporter, Result};
use crate::ledger::{self, Candidate, GRACE, Ledger};
use crate::lock::{self, Lease};
use crate::repository::Repository;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use xb_format::snapshot::{PartRef, Snapshot, SnapshotId, Store};

/// A backup that was interrupted this long ago is not going to be resumed.
const ABANDONED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Lock records and temporary files stay a day, for whoever wants to look.
const RECORDS: Duration = GRACE;
/// Requests at the same time.
const LANES: usize = 8;
/// How many objects go before the lock is checked again.
const BATCH: usize = 256;

/// How much unused data may stay in parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxUnused {
    /// In millionths of all data.
    Share(u32),
    Unlimited,
}

impl Default for MaxUnused {
    fn default() -> Self {
        Self::Share(100_000)
    }
}

impl std::str::FromStr for MaxUnused {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        if text == "unlimited" {
            return Ok(Self::Unlimited);
        }
        text.strip_suffix('%')
            .and_then(|percent| percent.parse::<f64>().ok())
            .filter(|percent| (0.0..100.0).contains(percent))
            .map(|percent| Self::Share((percent * 10_000.0) as u32))
            .ok_or_else(|| format!("{text:?} is neither a percentage below 100% nor unlimited"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PruneOptions {
    pub max_unused: MaxUnused,
    /// Seconds between marking and deleting.
    pub grace: u64,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            max_unused: MaxUnused::default(),
            grace: GRACE.as_secs(),
        }
    }
}

/// Bytes are those of parts and their indexes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    /// Snapshots that are not forgotten.
    pub snapshots: u64,
    pub parts: u64,
    pub bytes: u64,
    /// What went, or would go in a dry run. Old versions of snapshots that
    /// were packed again do not count.
    pub deleted_snapshots: u64,
    pub deleted_parts: u64,
    pub deleted_bytes: u64,
    /// What is of no use and still there.
    pub waiting_parts: u64,
    pub waiting_bytes: u64,
    /// When a later run can delete all of it. RFC 3339 in UTC.
    pub waiting_until: Option<String>,
    /// Parts that were packed again, and the snapshots that got new IDs.
    pub repacked_parts: u64,
    pub repacked_bytes: u64,
    pub rewritten_snapshots: u64,
    /// Objects that could not be deleted now.
    pub deferred: u64,
    /// Objects whose lock was extended, because snapshots still need them.
    #[serde(default, skip_serializing_if = "job::is_default")]
    pub extended: u64,
}

/// Delete one object. `false` if it was gone.
fn delete(repo: &Repository, candidate: &Candidate) -> io::Result<bool> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    // The name of a part is the digest of its bytes.
    let same = if let Some(id) = part_id(&candidate.path) {
        id == candidate.b3
    } else {
        match ledger::digest(repo, &candidate.path) {
            Ok(digest) => digest == candidate.b3,
            Err(error) if gone(&error) => return Ok(false),
            Err(error) => return Err(error),
        }
    };
    if !same {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "it is not what was marked",
        ));
    }
    match repo.store().delete(&candidate.path) {
        Err(error) if gone(&error) => Ok(false),
        result => result.map(|()| true),
    }
}

/// The ID if this is the data of a part.
fn part_id(path: &str) -> Option<&str> {
    let name = path.strip_prefix("parts/")?.split_once('/')?.1;
    let (id, extension) = name.split_once('.')?;
    (id.len() == 64 && extension.starts_with("tar")).then_some(id)
}

/// The snapshot whose directory this is in.
fn directory(path: &str) -> Option<&str> {
    Some(path.strip_prefix("snapshots/")?.split_once('/')?.0)
}

/// As [`SnapshotId::successor_prefix`] of the snapshot that this one replaced.
fn prefix(id: &SnapshotId) -> &str {
    let id = id.as_str();
    &id[..id.len() - 8]
}

struct Pruner<'a> {
    repo: &'a Repository,
    options: PruneOptions,
    dry_run: bool,
    reporter: &'a mut dyn Reporter,
    lease: &'a Lease,
    report: Report,
    /// They never change, so each is read once.
    snapshots: BTreeMap<SnapshotId, Snapshot>,
    ledgers: BTreeMap<String, Ledger>,
}

pub fn prune(
    repo: &Repository,
    options: PruneOptions,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    lease: &Lease,
) -> Result<Report> {
    let mut pruner = Pruner {
        repo,
        options,
        dry_run,
        reporter,
        lease,
        report: Report {
            dry_run,
            ..Report::default()
        },
        snapshots: BTreeMap::new(),
        ledgers: BTreeMap::new(),
    };
    // Space that is free already helps when parts are packed again.
    let live = pruner.sweep()?;
    if let MaxUnused::Share(share) = options.max_unused
        && pruner.repack(live, share)?
    {
        pruner.sweep()?;
    }
    if !dry_run {
        pruner.clean()?;
        pruner.keep_locked()?;
    }
    let report = pruner.report;
    reporter.report(Event::Pruned(report.clone()))?;
    Ok(report)
}

/// What the repository holds besides parts.
struct Live {
    /// Oldest first.
    snapshots: Vec<SnapshotId>,
    /// Parts that a backup may still go on with.
    unfinished: HashMap<String, PartRef>,
}

impl Pruner<'_> {
    fn warn(&mut self, message: String) -> Result<()> {
        self.reporter.report(Event::Warning(job::Warning {
            path: None,
            message,
        }))
    }

    fn load(&mut self) -> Result<()> {
        let names: HashSet<String> = Ledger::names(self.repo)?.into_iter().collect();
        self.ledgers.retain(|name, _| names.contains(name));
        for name in names {
            if !self.ledgers.contains_key(&name) {
                let ledger = Ledger::read(self.repo, &name)?;
                self.ledgers.insert(name, ledger);
            }
        }
        let names: HashSet<String> = self.repo.store().snapshot_names()?.into_iter().collect();
        self.snapshots.retain(|id, _| names.contains(id.as_str()));
        for name in names {
            self.reporter.cancelled()?;
            // Without all commits nobody knows what is needed.
            let unreadable = |error: io::Error| {
                Error::corrupt(format!(
                    "the snapshot {name} cannot be read, so nothing is deleted: {error}"
                ))
            };
            let id: SnapshotId = name.parse().map_err(unreadable)?;
            if !self.snapshots.contains_key(&id)
                && let Some(snapshot) = self.repo.snapshot(&id).map_err(unreadable)?
            {
                self.snapshots.insert(id, snapshot);
            }
        }
        Ok(())
    }

    /// Snapshots that were forgotten, and those that repacking replaced.
    fn retired(&self) -> HashSet<SnapshotId> {
        let mut retired: HashSet<_> = self
            .ledgers
            .values()
            .flat_map(|ledger| ledger.snapshots(self.repo))
            .filter(|id| self.snapshots.contains_key(id))
            .collect();
        let mut live: HashMap<&str, Vec<&Snapshot>> = HashMap::new();
        for (id, snapshot) in &self.snapshots {
            if !retired.contains(id) {
                live.entry(prefix(id)).or_default().push(snapshot);
            }
        }
        for old in live.values().flatten() {
            let same = live.get(old.snapshot_id.successor_prefix().as_str());
            if same.into_iter().flatten().any(|new| {
                new.snapshot_id != old.snapshot_id
                    && new.time == old.time
                    && new.host == old.host
                    && new.paths == old.paths
                    && new.stats == old.stats
            }) {
                retired.insert(old.snapshot_id.clone());
            }
        }
        retired
    }

    /// Checkpoints: the parts of those that still count, and the keys of all others.
    fn checkpoints(&mut self, now: Timestamp) -> Result<(HashMap<String, PartRef>, Vec<String>)> {
        let mut parts = HashMap::new();
        let mut obsolete = Vec::new();
        let mut done: Option<SnapshotId> = None;
        for id in self.repo.checkpoints()? {
            let key = self.repo.checkpoint_key(&id);
            if done.as_ref() == Some(&id.snapshot_id)
                || self.snapshots.contains_key(&id.snapshot_id)
            {
                obsolete.push(key);
                continue;
            }
            let written = Timestamp::try_from(self.repo.store().stat(&key)?.modified)
                .unwrap_or(Timestamp::UNIX_EPOCH);
            if now.duration_since(written).unsigned_abs() >= ABANDONED && now > written {
                obsolete.push(key);
                continue;
            }
            match self.repo.read_checkpoint(&id, |_| Ok(())) {
                Ok(checkpoint) => {
                    let named = checkpoint.parts.into_iter();
                    parts.extend(named.map(|part| (part.id.clone(), part)));
                    // Later ones have all that earlier ones have.
                    done = Some(id.snapshot_id);
                }
                // The next backup cannot use it either.
                Err(error) if is_unusable(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok((parts, obsolete))
    }

    /// Mark what is of no use, and delete what was marked long enough ago.
    fn sweep(&mut self) -> Result<Live> {
        self.reporter.report(Event::Phase(Phase::Scanning))?;
        let repo = self.repo;
        let config = repo.config();
        self.load()?;
        let now = self.lease.timestamp()?;
        let retired = self.retired();
        let (unfinished, obsolete) = self.checkpoints(now)?;
        let checkpoints: HashSet<String> = repo
            .checkpoints()?
            .iter()
            .map(|id| repo.checkpoint_key(id))
            .collect();

        // By key: the parts that are needed and what is known of all.
        let mut needed = HashSet::new();
        let mut known: HashMap<String, (String, u64)> = HashMap::new();
        let mut note = |part: &PartRef, needed: Option<&mut HashSet<String>>| -> io::Result<()> {
            let keys = [part.tar_key_for(config)?, part.index_key_for(config)?];
            if let Some(needed) = needed {
                needed.extend(keys.iter().cloned());
            }
            let [tar, index] = keys;
            known.insert(tar, (part.id.clone(), part.size));
            known.insert(index, (part.idx_b3.clone(), part.idx_size));
            Ok(())
        };
        let mut live = Vec::new();
        let mut live_parts = HashSet::new();
        for (id, snapshot) in &self.snapshots {
            let kept = !retired.contains(id);
            if kept {
                live.push(id.clone());
            }
            for part in &snapshot.parts {
                note(part, kept.then_some(&mut needed))?;
                if kept {
                    live_parts.insert(&part.id);
                }
            }
        }
        for part in unfinished.values() {
            note(part, Some(&mut needed))?;
        }
        for id in &retired {
            let snapshot = &self.snapshots[id];
            for (name, b3) in [
                ("manifest.jsonl.zst", &snapshot.hashes.manifest),
                ("files.b3", &snapshot.hashes.files),
                ("restore-kit.tar", &snapshot.hashes.restore_kit),
            ] {
                known.insert(repo.snapshot_key(id, name), (b3.clone(), 0));
            }
        }
        self.report.snapshots = live.len() as u64;
        self.report.parts = live_parts.len() as u64;
        self.report.bytes = needed
            .iter()
            .filter_map(|key| known.get(key))
            .map(|(_, size)| size)
            .sum();

        let mut objects = repo.store().list("parts/")?;
        objects.extend(repo.store().list("snapshots/")?);
        let is_live = |path: &str| {
            directory(path)
                .and_then(|name| name.parse::<SnapshotId>().ok())
                .is_some_and(|id| self.snapshots.contains_key(&id) && !retired.contains(&id))
        };
        let useless: Vec<&String> = objects
            .iter()
            .filter(|key| !needed.contains(*key) && !checkpoints.contains(*key) && !is_live(key))
            .collect();

        // Commits do not describe the parts of interrupted backups.
        let unknown: Vec<&str> = useless
            .iter()
            .map(|path| path.as_str())
            .filter(|path| path.starts_with("parts/") && !known.contains_key(*path))
            .collect();
        let sizes = parallel(&unknown, |path| repo.store().stat(path));
        let sizes: HashMap<&str, u64> = unknown
            .iter()
            .zip(sizes)
            .map(|(path, stat)| Ok((*path, stat?.size)))
            .collect::<io::Result<_>>()?;
        let size = |path: &str| {
            let known = known.get(path).map(|(_, size)| *size);
            known.or_else(|| sizes.get(path).copied()).unwrap_or(0)
        };

        // The earliest time for each object, as marked so far.
        let mut due: HashMap<&str, (&str, Timestamp)> = HashMap::new();
        for ledger in self.ledgers.values() {
            for object in &ledger.objects {
                let at = ledger.due();
                due.entry(&object.path)
                    .and_modify(|known| {
                        if at < known.1 {
                            *known = (&object.b3, at);
                        }
                    })
                    .or_insert((&object.b3, at));
            }
        }
        let grace = Duration::from_secs(self.options.grace);
        let soon = now
            .checked_add(grace)
            .map_err(|_| Error::invalid_request("the grace period is too long"))?;
        let unmarked: Vec<&str> = useless
            .iter()
            .map(|key| key.as_str())
            .filter(|key| due.get(key).is_none_or(|(_, at)| *at > soon))
            .collect();
        let digests: Vec<_> = if self.dry_run {
            unmarked.iter().map(|_| String::new()).collect()
        } else {
            let known = &known;
            parallel(&unmarked, |path| match (known.get(*path), part_id(path)) {
                (_, Some(id)) => Ok(id.to_owned()),
                (Some((b3, _)), None) => Ok(b3.clone()),
                (None, None) => ledger::digest(repo, path),
            })
            .into_iter()
            .collect::<io::Result<_>>()?
        };
        let marked: Vec<Candidate> = unmarked
            .iter()
            .zip(digests)
            .map(|(path, b3)| Candidate {
                path: (*path).to_owned(),
                b3,
            })
            .collect();
        for object in &marked {
            due.insert(&object.path, (&object.b3, soon));
        }
        let new = if self.dry_run || marked.is_empty() {
            None
        } else {
            self.lease.check()?;
            Some(Ledger::write(repo, marked.clone(), now, grace)?)
        };

        // A commit goes before all that its snapshot needs.
        let is_due = |path: &str| due.get(path).is_some_and(|(_, at)| *at <= now);
        let mut dying: HashSet<&SnapshotId> = retired
            .iter()
            .filter(|id| is_due(&repo.commit_key(id)))
            .collect();
        let candidate = |path: &str| Candidate {
            path: path.to_owned(),
            b3: due[path].0.to_owned(),
        };
        let commits: Vec<_> = dying
            .iter()
            .map(|id| candidate(&repo.commit_key(id)))
            .collect();
        let mut present: HashSet<&str> = objects.iter().map(String::as_str).collect();
        let kept_back = remove(self.repo, self.lease, self.reporter, self.dry_run, &commits)?;
        dying.retain(|id| {
            !kept_back
                .iter()
                .any(|(path, _)| *path == repo.commit_key(id))
        });

        // Those that live on under a new ID are not of interest to anyone.
        let prefixes: HashSet<&str> = self.snapshots.keys().map(prefix).collect();
        let forgotten = dying
            .iter()
            .filter(|id| !prefixes.contains(id.successor_prefix().as_str()));
        self.report.deleted_snapshots += forgotten.count() as u64;

        let mut held = HashSet::new();
        for id in retired.iter().filter(|id| !dying.contains(id)) {
            for part in &self.snapshots[id].parts {
                held.insert(part.tar_key_for(config)?);
                held.insert(part.index_key_for(config)?);
            }
        }
        let staying: HashSet<&str> = retired
            .iter()
            .filter(|id| !dying.contains(id))
            .map(SnapshotId::as_str)
            .collect();
        let stays = |path: &str| {
            held.contains(path) || directory(path).is_some_and(|name| staying.contains(name))
        };
        let deleted: HashSet<&str> = commits.iter().map(|commit| commit.path.as_str()).collect();
        let rest: Vec<_> = useless
            .iter()
            .filter(|path| is_due(path) && !stays(path))
            .filter(|path| !deleted.contains(path.as_str()))
            .map(|path| candidate(path))
            .collect();
        let mut deferred = kept_back;
        deferred.extend(remove(
            self.repo,
            self.lease,
            self.reporter,
            self.dry_run,
            &rest,
        )?);
        let failed: HashSet<&str> = deferred.iter().map(|(path, _)| path.as_str()).collect();

        for object in commits.iter().chain(&rest) {
            if failed.contains(object.path.as_str()) {
                continue;
            }
            present.remove(object.path.as_str());
        }
        for object in &rest {
            if object.path.starts_with("parts/") && !failed.contains(object.path.as_str()) {
                self.report.deleted_parts += u64::from(part_id(&object.path).is_some());
                self.report.deleted_bytes += size(&object.path);
            }
        }
        (self.report.waiting_parts, self.report.waiting_bytes) = (0, 0);
        self.report.waiting_until = None;
        let mut until = None;
        for path in useless
            .iter()
            .filter(|path| present.contains(path.as_str()))
        {
            until = until.max(due.get(path.as_str()).map(|(_, at)| *at));
            if path.starts_with("parts/") {
                self.report.waiting_parts += u64::from(part_id(path).is_some());
                self.report.waiting_bytes += size(path);
            }
        }
        self.report.waiting_until =
            until.map(|time| time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string());
        self.report.deferred = deferred.len() as u64;

        // A ledger is done when nothing that it names waits any more. While
        // it names a commit, other computers rely on it as long as there is
        // anything left of that snapshot.
        let waiting: HashSet<&str> = useless
            .iter()
            .map(|path| path.as_str())
            .filter(|path| present.contains(path))
            .collect();
        let left: HashSet<&str> = present.iter().filter_map(|path| directory(path)).collect();
        let mut finished = Vec::new();
        if !self.dry_run {
            for (name, ledger) in self
                .ledgers
                .iter()
                .map(|(name, ledger)| (name.as_str(), ledger))
                .chain(new.as_ref().map(|new| (new.id(), new)))
            {
                if ledger.objects.iter().all(|object| {
                    !waiting.contains(object.path.as_str())
                        && directory(&object.path).is_none_or(|name| !left.contains(name))
                }) {
                    finished.push(name.to_owned());
                }
            }
            for key in &obsolete {
                gone_is_fine(repo.store().delete(key))?;
            }
        }
        let dead: Vec<SnapshotId> = dying.into_iter().cloned().collect();
        // With locks this is what should happen, and to many objects.
        let expected = repo.config().object_lock.is_some();
        let messages: Vec<_> = deferred
            .iter()
            .filter(|(_, error)| !expected || error.kind() != io::ErrorKind::PermissionDenied)
            .map(|(path, error)| format!("{path} stays for now: {error}"))
            .collect();
        for message in messages {
            self.warn(message)?;
        }
        if !finished.is_empty() {
            self.lease.check()?;
            // Before the ledgers, because a directory without any object
            // would otherwise look like a snapshot to a computer that knew it.
            self.clean()?;
            for name in finished {
                gone_is_fine(repo.store().delete(&Ledger::key(repo, &name)))?;
            }
        }
        if !self.dry_run {
            for id in dead {
                self.snapshots.remove(&id);
            }
        }
        Ok(Live {
            snapshots: live,
            unfinished,
        })
    }

    /// Lock again what is still needed. New snapshots use old parts, whose
    /// time would otherwise be over first.
    fn keep_locked(&mut self) -> Result<()> {
        let repo = self.repo;
        if repo.config().object_lock.is_none() {
            return Ok(());
        }
        let ledgers = Ledger::names(repo)?;
        let mut waiting = HashSet::new();
        for name in ledgers {
            let ledger = Ledger::read(repo, &name)?;
            waiting.extend(ledger.objects.into_iter().map(|object| object.path));
        }
        let mut keys = repo.store().list("")?;
        keys.retain(|key| !waiting.contains(key));
        for batch in keys.chunks(BATCH) {
            self.reporter.cancelled()?;
            self.lease.check()?;
            for extended in parallel(batch, |key| repo.store().extend_lock(key)) {
                self.report.extended += u64::from(extended?);
            }
        }
        Ok(())
    }

    /// Remove records and files that ended leases and writers left.
    fn clean(&self) -> Result<()> {
        let before = self
            .lease
            .time()
            .checked_sub(RECORDS)
            .unwrap_or(std::time::UNIX_EPOCH);
        lock::remove_records(&**self.repo.store(), before)?;
        self.repo.store().clean(before)?;
        Ok(())
    }
}

fn gone_is_fine(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Delete these. Returns those that have to stay for now, with the reason.
fn remove(
    repo: &Repository,
    lease: &Lease,
    reporter: &mut dyn Reporter,
    dry_run: bool,
    objects: &[Candidate],
) -> Result<Vec<(String, io::Error)>> {
    let mut failed = Vec::new();
    if dry_run {
        return Ok(failed);
    }
    for batch in objects.chunks(BATCH) {
        reporter.cancelled()?;
        // Never without the lock, also after the computer slept.
        lease.check()?;
        for (object, result) in batch
            .iter()
            .zip(parallel(batch, |object| delete(repo, object)))
        {
            match result {
                Ok(_) => {}
                // Storage can protect objects for a time.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
                    ) =>
                {
                    failed.push((object.path.clone(), error));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(failed)
}

/// Results in the order of the items.
fn parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, R)> = thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..LANES.min(items.len()) {
            let (sender, next, work) = (sender.clone(), &next, &work);
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    if sender.send((i, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        receiver.into_iter().collect()
    });
    results.sort_unstable_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, result)| result).collect()
}
