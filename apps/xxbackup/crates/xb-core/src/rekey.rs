//! Encrypt again what an earlier key of the repository has encrypted (SEC-7).
//!
//! Each snapshot that needs it gets a successor, as from prune, whose parts
//! are written again member for member. The old objects are of no use then and
//! go with the next runs of prune.

use crate::job::{self, Error, Event, Phase, Reporter, Result};
use crate::ledger;
use crate::lock::Lease;
use crate::repair::{cannot_sign, replaces};
use crate::repository::Repository;
use crate::snapshots;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{self, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tempfile::spooled_tempfile;
use xb_format::snapshot::{EntryList, Location, PartRef, Snapshot, SnapshotId};
use xb_format::{Kind, Record, SigningKey, TrustedKeys};

/// Parts that are written again at the same time. Each needs room in the
/// folder for temporary files.
const LANES: usize = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    /// Snapshots that got a successor.
    pub snapshots: u64,
    pub parts: u64,
    pub bytes: u64,
    /// Snapshots that an earlier key still opens, because they are signed.
    pub skipped: u64,
}

type Id = [u8; 32];

/// What was written again.
#[derive(Default)]
struct Done {
    parts: HashMap<String, PartRef>,
    /// The new IDs of chunks. They depend on the content and the key alone,
    /// so they are the same in all parts.
    chunks: HashMap<Id, Id>,
}

fn chunk(record: &Record) -> Option<&str> {
    record
        .member
        .starts_with(".xxb/c")
        .then_some(record.id.as_str())
}

fn digest(id: &str) -> io::Result<Id> {
    let hash = blake3::Hash::from_hex(id).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a chunk has a bad ID: {error}"),
        )
    })?;
    Ok(*hash.as_bytes())
}

impl Done {
    /// Remember that `new` has the members of `old` in the same order.
    fn note(
        &mut self,
        old: &PartRef,
        before: &[Record],
        new: PartRef,
        after: &[Record],
    ) -> io::Result<()> {
        for (old, new) in before.iter().zip(after) {
            if let (Some(old), Some(new)) = (chunk(old), chunk(new)) {
                self.chunks.insert(digest(old)?, digest(new)?);
            }
        }
        self.parts.insert(old.id.clone(), new);
        Ok(())
    }
}

/// Whether two parts have the same members in the same order.
fn same(old: &[Record], new: &[Record]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(old, new)| {
            (&old.b3, old.length) == (&new.b3, new.length)
                && chunk(old).is_some() == chunk(new).is_some()
                && (chunk(old).is_some() || old.member == new.member)
        })
}

/// The name that [`xb_format::stored_path`] was given.
fn given(member: &Path) -> PathBuf {
    member.strip_prefix(".xxb/u").unwrap_or(member).to_owned()
}

/// Write a part again for the current key.
fn again(repo: &Repository, part: &PartRef) -> io::Result<(Vec<Record>, PartRef, Vec<Record>)> {
    let invalid = |message: &str| {
        let message = format!("the part {} {message}", part.id);
        io::Error::new(io::ErrorKind::InvalidData, message)
    };
    let mut reader = repo.part_reader(part)?;
    let records = reader.records().to_vec();
    let made = RefCell::new(Vec::new());
    let mut writer = repo
        .part_writer(|sealed| {
            let info = repo.publish_index(repo.store_part(sealed)?)?;
            made.borrow_mut().push(info);
            Ok(())
        })?
        .with_large_members();
    let mut rest = records.iter().peekable();
    while let Some(record) = rest.next() {
        let mut data = spooled_tempfile(16 << 20);
        let mut meta = reader.read_at(record.header_offset, u64::MAX, &mut data)?;
        data.seek(SeekFrom::Start(0))?;
        if chunk(record).is_some() {
            writer.append_chunk(data)?;
            continue;
        }
        if let Kind::Hardlink(target) = &mut meta.kind {
            *target = given(target);
        }
        // Links right after their file belong to it: a file can fill a part.
        let mut links = Vec::new();
        while meta.kind == Kind::File
            && let Some(next) = rest.peek()
            && (next.length, &next.b3) == (0, &record.b3)
        {
            let next = reader.read_at(next.header_offset, 0, io::sink())?;
            match next.kind {
                Kind::Hardlink(target) if target == record.member => {
                    links.extend(rest.next().map(|link| given(&link.member)));
                }
                _ => break,
            }
        }
        writer.append_linked(given(&record.member), meta, data, &links)?;
    }
    writer.finish()?;
    let mut made = made.into_inner();
    let (Some(new), true) = (made.pop(), made.is_empty()) else {
        return Err(invalid("does not fit into one part any more"));
    };
    let rows = repo.part_records(&new)?;
    if !same(&records, &rows) {
        return Err(invalid("changed when it was written again"));
    }
    Ok((records, new, rows))
}

struct Rekeyer<'a> {
    repo: &'a mut Repository,
    reporter: &'a mut dyn Reporter,
    lease: &'a Lease,
    dry_run: bool,
    done: Done,
    /// Whether the current key encrypted a part.
    current: HashMap<String, bool>,
    written: u64,
    report: Report,
}

impl Rekeyer<'_> {
    /// The parts of a snapshot that an earlier key has encrypted.
    fn old_parts(&mut self, snapshot: &Snapshot) -> Result<Vec<PartRef>> {
        let config = self.repo.config();
        let unknown: Vec<&PartRef> = snapshot
            .parts
            .iter()
            .filter(|part| !self.current.contains_key(&part.id))
            .collect();
        let found = crate::parallel::map(&unknown, |part| {
            self.repo.is_current(&part.tar_key_for(config)?)
        });
        for (part, current) in unknown.into_iter().zip(found) {
            self.current.insert(part.id.clone(), current?);
        }
        let old = snapshot.parts.iter().filter(|it| !self.current[&it.id]);
        Ok(old.cloned().collect())
    }

    /// A run before this one may have been interrupted after some snapshots.
    /// Their parts are there for the others.
    fn resume(&mut self, all: &[Snapshot]) -> Result<()> {
        for new in all {
            for old in all.iter().filter(|old| replaces(new, old)) {
                let before = self.old_parts(old)?;
                if before.is_empty() {
                    continue;
                }
                let old_now = self.old_parts(new)?;
                let mut after = Vec::new();
                for part in new.parts.iter().filter(|part| !old_now.contains(part)) {
                    after.push((part.clone(), self.repo.part_records(part)?));
                }
                for part in before {
                    self.reporter.cancelled()?;
                    let rows = self.repo.part_records(&part)?;
                    if let Some((new, new_rows)) = after.iter().find(|(_, it)| same(&rows, it)) {
                        self.done.note(&part, &rows, new.clone(), new_rows)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Write parts again that are not yet.
    fn write(&mut self, parts: &[PartRef]) -> Result<()> {
        let mut parts: Vec<&PartRef> = parts
            .iter()
            .filter(|part| !self.done.parts.contains_key(&part.id))
            .collect();
        self.report.parts += parts.len() as u64;
        let sizes = parts.iter().map(|part| part.size + part.idx_size);
        self.report.bytes += sizes.sum::<u64>();
        if self.dry_run {
            for part in parts {
                self.done.parts.insert(part.id.clone(), part.clone());
            }
            return Ok(());
        }
        while !parts.is_empty() {
            self.reporter.cancelled()?;
            self.lease.check()?;
            let batch: Vec<&PartRef> = parts.drain(..parts.len().min(LANES)).collect();
            let repo = &*self.repo;
            let made = crate::parallel::map(&batch, |part| again(repo, part));
            for (old, made) in batch.into_iter().zip(made) {
                let (before, new, after) = made.map_err(|error| {
                    let message = format!("the part {} cannot be encrypted again: {error}", old.id);
                    io::Error::new(error.kind(), message)
                })?;
                self.current.insert(new.id.clone(), true);
                self.done.note(old, &before, new, &after)?;
                self.written += old.size + old.idx_size;
            }
            self.reporter.report(Event::Bytes {
                input: self.written,
                output: 0,
            })?;
        }
        Ok(())
    }

    fn commit(
        &mut self,
        snapshot: &Snapshot,
        renamed: &HashMap<SnapshotId, SnapshotId>,
    ) -> Result<SnapshotId> {
        let mut info = snapshot.info();
        info.snapshot_id = snapshot.snapshot_id.successor()?;
        if let Some(new) = info.parent.as_ref().and_then(|parent| renamed.get(parent)) {
            info.parent = Some(new.clone());
        }
        let mut writer = self.repo.begin(info)?;
        let mut listed = HashSet::new();
        for part in &snapshot.parts {
            let part = self.done.parts.get(&part.id).unwrap_or(part);
            if listed.insert(&part.id) {
                writer.replace_part(part.clone())?;
            }
        }
        let mut entries = EntryList::new();
        self.repo.read_manifest(snapshot, |mut entry| {
            match &mut entry.loc {
                Location::Whole { part, .. } => {
                    if let Some(new) = self.done.parts.get(part) {
                        part.clone_from(&new.id);
                    }
                }
                Location::Chunks { chunks } => {
                    for id in chunks {
                        if let Some(new) = self.done.chunks.get(&digest(id)?) {
                            *id = blake3::Hash::from_bytes(*new).to_string();
                        }
                    }
                }
            }
            entries.push(&entry)
        })?;
        self.lease.check()?;
        let new = writer.commit(entries)?;
        if new.stats != snapshot.stats {
            return Err(Error::corrupt(
                "a snapshot changed when it was written again",
            ));
        }
        Ok(new.snapshot_id)
    }
}

impl Rekeyer<'_> {
    /// A backup that was interrupted goes on with the parts that it has.
    fn unfinished(&mut self) -> Result<()> {
        for id in self.repo.checkpoints()? {
            let key = self.repo.checkpoint_key(&id);
            if self.repo.snapshot(&id.snapshot_id)?.is_none() && !self.repo.is_current(&key)? {
                return self.reporter.report(Event::Warning(job::Warning {
                    path: None,
                    message: "a backup that was interrupted has parts for an earlier key. When it \
                              is complete, do this again: xxbackup key rewrite"
                        .into(),
                }));
            }
        }
        Ok(())
    }
}

/// Encrypt all snapshots that are not forgotten for the current key.
/// `signer` has to sign those that are signed, or they stay as they are.
pub fn rekey(
    repo: &mut Repository,
    mut signer: Option<SigningKey>,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    lease: &Lease,
) -> Result<Report> {
    if repo.identity().is_none() {
        return Err(Error::invalid_request("the repository is not encrypted"));
    }
    let trusted = signer
        .as_ref()
        .map(|key| TrustedKeys::parse(&key.public_text("this key")?))
        .transpose()?;
    reporter.report(Event::Phase(Phase::Reading))?;
    let mut rekeyer = Rekeyer {
        repo,
        reporter,
        lease,
        dry_run,
        done: Done::default(),
        current: HashMap::new(),
        written: 0,
        report: Report {
            dry_run,
            ..Report::default()
        },
    };
    // Without earlier keys all is as it should be.
    if rekeyer.repo.earlier().next().is_some() {
        let live: HashSet<String> = snapshots::list(rekeyer.repo, None)?
            .into_iter()
            .map(|summary| summary.id)
            .collect();
        let mut all = rekeyer.repo.snapshots()?;
        rekeyer.resume(&all)?;
        let mut renamed = HashMap::new();
        let mut replaced = Vec::new();
        for new in &all {
            // From a run that was interrupted, or prune would find them.
            let olds = all.iter().filter(|old| replaces(new, old));
            for old in olds.filter(|old| old.stats == new.stats) {
                renamed.insert(old.snapshot_id.clone(), new.snapshot_id.clone());
                replaced.push(old.snapshot_id.clone());
            }
        }
        all.retain(|snapshot| {
            let id = &snapshot.snapshot_id;
            live.contains(id.as_str()) && !renamed.contains_key(id)
        });
        replaced.retain(|id| live.contains(id.as_str()));
        for snapshot in &all {
            rekeyer.reporter.cancelled()?;
            let id = &snapshot.snapshot_id;
            let old = rekeyer.old_parts(snapshot)?;
            if old.is_empty() && rekeyer.repo.is_current(&rekeyer.repo.commit_key(id))? {
                continue;
            }
            let name = id.as_str().to_owned();
            if snapshot.signed
                && let Some(problem) = cannot_sign(rekeyer.repo, snapshot, trusted.as_ref())?
            {
                rekeyer.report.skipped += 1;
                rekeyer.reporter.incomplete();
                rekeyer.reporter.report(Event::Warning(job::Warning {
                    path: None,
                    message: format!("an earlier key still opens the snapshot {name}: {problem}"),
                }))?;
                continue;
            }
            rekeyer.write(&old)?;
            rekeyer.report.snapshots += 1;
            let new = if dry_run {
                None
            } else {
                // Only what was signed is signed again.
                if snapshot.signed
                    && let Some(key) = signer.take()
                {
                    rekeyer.repo.sign_with(key);
                }
                let new = rekeyer.commit(snapshot, &renamed);
                signer = rekeyer.repo.stop_signing().or(signer);
                let new = new?;
                renamed.insert(id.clone(), new.clone());
                replaced.push(id.clone());
                Some(new.as_str().to_owned())
            };
            rekeyer.reporter.report(Event::Replaced {
                old: name,
                new,
                lost_files: 0,
                lost_bytes: 0,
            })?;
        }
        if !dry_run && !replaced.is_empty() {
            ledger::forget(rekeyer.repo, &replaced, lease.timestamp()?)?;
        }
        rekeyer.unfinished()?;
    }
    let report = rekeyer.report;
    reporter.report(Event::Rekeyed(report.clone()))?;
    Ok(report)
}
