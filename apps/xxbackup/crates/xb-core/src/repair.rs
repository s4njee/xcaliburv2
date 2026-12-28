//! Bring a damaged repository back to use (RET-4).
//!
//! Nothing that is stored is changed or deleted. A lost index is published
//! again when it can be made with the same bytes. A snapshot that needs lost
//! data gets a successor, as prune makes them, without the files that nobody
//! can bring back. The old snapshot stays until somebody forgets it.
//!
//! Before a file counts as lost, its content is looked for in all other parts
//! and, if a part can still be opened, in what is left of that part. What a
//! manifest describes in full, such as directories and links, is written anew.

use crate::dedup::is_unusable;
use crate::job::{self, Error, Event, JobPath, Phase, Reporter, Result};
use crate::ledger::{self, Ledger};
use crate::lock::Lease;
use crate::prune::repack::{Packer, Place, member_key};
use crate::repository::Repository;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use xb_format::snapshot::{
    ByteName, Entry, EntryList, EntryType, Location, PartRef, RecordStore, Snapshot, SnapshotId,
    Store,
};
use xb_format::{Record, SigningKey, TrustedKeys};

/// Parts that are read at the same time.
const READERS: usize = 6;
const CHUNKS: &str = ".xxb/c";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RepairOptions {
    /// Read all parts in full, and not only whether they are there.
    pub read_data: bool,
    /// Forget the snapshots that were replaced.
    pub forget: bool,
    /// Repair the snapshots that this key has signed, and not the others.
    pub sign: Option<JobPath>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub dry_run: bool,
    /// Indexes that were published again.
    pub indexes: u64,
    /// Lost indexes that cannot be made again. The copy in the part serves.
    pub lost_indexes: u64,
    /// Parts that are missing or damaged.
    pub damaged_parts: u64,
    /// Snapshots that got a successor.
    pub replaced: u64,
    pub forgotten: u64,
    /// Files that the successors do not have. One that several snapshots had
    /// counts for each.
    pub lost_files: u64,
    pub lost_bytes: u64,
    /// Snapshots or indexes that stay damaged.
    pub unrepaired: u64,
}

/// What the repository has, as far as it can be read.
struct Found {
    /// Without those that were forgotten, oldest first.
    snapshots: Vec<Snapshot>,
    parts: BTreeMap<String, PartRef>,
}

fn warn(reporter: &mut dyn Reporter, message: String) -> Result<()> {
    reporter.report(Event::Warning(job::Warning {
        path: None,
        message,
    }))
}

/// Tell of something that stays damaged.
fn unrepaired(reporter: &mut dyn Reporter, report: &mut Report, message: String) -> Result<()> {
    report.unrepaired += 1;
    reporter.incomplete();
    warn(reporter, message)
}

fn find(repo: &Repository, report: &mut Report, reporter: &mut dyn Reporter) -> Result<Found> {
    reporter.report(Event::Phase(Phase::Reading))?;
    let mut forgotten = HashSet::new();
    for name in Ledger::names(repo)? {
        forgotten.extend(Ledger::read(repo, &name)?.snapshots(repo));
    }
    let mut found = Found {
        snapshots: Vec::new(),
        parts: BTreeMap::new(),
    };
    let mut names = repo.store().snapshot_names()?;
    names.sort_unstable();
    for name in names {
        reporter.cancelled()?;
        let Ok(id) = name.parse::<SnapshotId>() else {
            continue;
        };
        if forgotten.contains(&id) {
            continue;
        }
        match repo.snapshot(&id) {
            Ok(Some(snapshot)) => {
                for part in &snapshot.parts {
                    found
                        .parts
                        .entry(part.id.clone())
                        .or_insert_with(|| part.clone());
                }
                found.snapshots.push(snapshot);
            }
            // An interrupted backup.
            Ok(None) => {}
            Err(error) if is_unusable(&error) => unrepaired(
                reporter,
                report,
                format!(
                    "snapshot {name}: its record is damaged, and nothing else says which data it \
                     had: {error}"
                ),
            )?,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(found)
}

/// Publish the indexes again that are missing.
pub fn index(
    repo: &Repository,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    lease: &Lease,
) -> Result<Report> {
    let mut report = Report {
        dry_run,
        ..Report::default()
    };
    let found = find(repo, &mut report, reporter)?;
    let objects: HashSet<String> = repo.store().list("parts/")?.into_iter().collect();
    let encrypted = !repo.config().age_suffix().is_empty();
    for part in found.parts.values() {
        reporter.cancelled()?;
        let tar = part.tar_key_for(repo.config())?;
        let index = part.index_key_for(repo.config())?;
        if !objects.contains(&tar) {
            report.damaged_parts += 1;
            unrepaired(
                reporter,
                &mut report,
                format!("{tar}: the part is missing. See repair snapshots"),
            )?;
            continue;
        }
        let missing = !objects.contains(&index);
        if missing && encrypted {
            report.lost_indexes += 1;
            continue;
        }
        let result = if missing && !dry_run {
            lease.check()?;
            repo.rebuild_index(part)
        } else {
            // For one that is there this says whether it is good.
            repo.part_reader(part)
                .map(|reader| missing || reader.index_source() == xb_format::IndexSource::Detached)
        };
        match result {
            Ok(true) if missing => report.indexes += 1,
            Ok(true) => {}
            Ok(false) if missing => report.lost_indexes += 1,
            // Objects are written once, so this does not replace it.
            Ok(false) => unrepaired(
                reporter,
                &mut report,
                format!(
                    "{index}: the index is damaged. The copy in the part serves instead. Delete \
                     this object and repair again to get a good one"
                ),
            )?,
            Err(error) if is_unusable(&error) => {
                report.damaged_parts += 1;
                unrepaired(
                    reporter,
                    &mut report,
                    format!("{tar}: {error}. See repair snapshots"),
                )?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    if report.lost_indexes > 0 {
        warn(
            reporter,
            format!(
                "{} lost indexes cannot be made again with the same bytes. The copy in each part \
                 serves instead, so nothing is lost",
                report.lost_indexes
            ),
        )?;
    }
    reporter.report(Event::Repaired(report.clone()))?;
    Ok(report)
}

/// What is known of a part.
enum State {
    Good(Range<u64>),
    /// It has bytes that are not what they should be. Some members may be good.
    Damaged(Range<u64>),
    Lost,
}

/// Where a member is now.
#[derive(Clone)]
enum Target {
    Known(String, PathBuf),
    New(Place, PathBuf),
}

struct Repair<'a> {
    repo: &'a Repository,
    reporter: &'a mut dyn Reporter,
    parts: BTreeMap<String, PartRef>,
    states: HashMap<String, State>,
    records: RecordStore,
}

/// What the damaged snapshots need from parts that are not good.
#[derive(Default)]
struct Needs {
    /// An entry for each member, by [`member_key`].
    whole: HashMap<[u8; 16], (String, Entry)>,
    chunks: HashSet<String>,
}

/// Where that was found.
#[derive(Default)]
struct Cure {
    whole: HashMap<[u8; 16], Target>,
    /// Parts that have a chunk.
    chunks: HashMap<String, Target>,
    /// The new parts.
    published: HashMap<Place, PartRef>,
}

/// An entry whose content is not in the manifest.
fn has_content(entry: &Entry) -> bool {
    entry.is_regular() && entry.size > 0
}

fn is_good(states: &HashMap<String, State>, part: &str) -> bool {
    matches!(states.get(part), Some(State::Good(_)))
}

fn chunk_id(record: &Record) -> Option<&str> {
    record
        .member
        .starts_with(CHUNKS)
        .then_some(record.id.as_str())
}

impl Repair<'_> {
    /// Find out which parts are of use.
    fn examine(&mut self, read_data: bool) -> Result<u64> {
        let mut damaged = 0;
        for (id, part) in &self.parts {
            self.reporter.cancelled()?;
            // A connection that broke must not count as damage, so ask twice.
            let state = match self.repo.part_records(part).or_else(|error| {
                if is_unusable(&error) {
                    self.repo.part_records(part)
                } else {
                    Err(error)
                }
            }) {
                Ok(rows) => State::Good(self.records.put(&rows)?),
                Err(error) if is_unusable(&error) => {
                    damaged += 1;
                    let key = part.tar_key_for(self.repo.config())?;
                    let what = match error.kind() {
                        io::ErrorKind::NotFound => "the part is missing".to_owned(),
                        _ => error.to_string(),
                    };
                    warn(self.reporter, format!("{key}: {what}"))?;
                    State::Lost
                }
                Err(error) => return Err(error.into()),
            };
            self.states.insert(id.clone(), state);
        }
        if read_data {
            damaged += self.read()?;
        }
        Ok(damaged)
    }

    /// Read the parts that look good.
    fn read(&mut self) -> Result<u64> {
        self.reporter.report(Event::Phase(Phase::Verifying))?;
        let parts: Vec<&PartRef> = self
            .parts
            .values()
            .filter(|part| matches!(self.states[&part.id], State::Good(_)))
            .collect();
        let (repo, reporter) = (self.repo, &mut *self.reporter);
        let next = AtomicUsize::new(0);
        let threads = thread::available_parallelism().map_or(4, |n| n.get());
        let mut damaged = Vec::new();
        thread::scope(|scope| {
            let (sender, results) = mpsc::channel();
            for _ in 0..threads.min(READERS).min(parts.len()) {
                let (sender, next, parts) = (sender.clone(), &next, &parts);
                scope.spawn(move || {
                    while let Some(part) = parts.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let result = repo.verify_part(part).or_else(|error| {
                            if is_unusable(&error) {
                                repo.verify_part(part)
                            } else {
                                Err(error)
                            }
                        });
                        if sender.send((*part, result)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(sender);
            let result: Result<()> = (|| {
                let mut input = 0;
                for (part, result) in &results {
                    reporter.cancelled()?;
                    match result {
                        Ok(()) => {}
                        Err(error) if is_unusable(&error) => {
                            let key = part.tar_key_for(repo.config())?;
                            warn(reporter, format!("{key}: {error}"))?;
                            damaged.push(part.id.clone());
                        }
                        Err(error) => return Err(error.into()),
                    }
                    input += part.size;
                    reporter.report(Event::Bytes { input, output: 0 })?;
                }
                Ok(())
            })();
            if result.is_err() {
                // The readers stop after the part that they have.
                next.store(parts.len(), Ordering::Relaxed);
            }
            result
        })?;
        for id in &damaged {
            if let Some(state) = self.states.get_mut(id)
                && let State::Good(range) = state
            {
                *state = State::Damaged(range.clone());
            }
        }
        Ok(damaged.len() as u64)
    }

    /// The chunks in the good parts of a snapshot.
    fn chunks(&self, snapshot: &Snapshot) -> io::Result<HashSet<String>> {
        let mut chunks = HashSet::new();
        for part in &snapshot.parts {
            if let State::Good(range) = &self.states[&part.id] {
                let rows = self.records.get(range)?;
                chunks.extend(rows.iter().filter_map(chunk_id).map(str::to_owned));
            }
        }
        Ok(chunks)
    }

    /// Add what the snapshot misses.
    fn needs(&self, snapshot: &Snapshot, needs: &mut Needs) -> io::Result<()> {
        let have = self.chunks(snapshot)?;
        self.repo.read_manifest(snapshot, |entry| {
            match &entry.loc {
                Location::Whole { part, member } if !is_good(&self.states, part) => {
                    let key = member_key(part, &member.0);
                    let known = needs.whole.get(&key);
                    // The entry of a hard link says less than that of its file.
                    if known.is_none_or(|(_, entry)| entry.kind == EntryType::Hardlink) {
                        needs.whole.insert(key, (part.clone(), entry));
                    }
                }
                Location::Whole { .. } => {}
                Location::Chunks { chunks } => {
                    let missing = chunks.iter().filter(|id| !have.contains(*id));
                    needs.chunks.extend(missing.cloned());
                }
            }
            Ok(())
        })
    }

    fn cure(&mut self, needs: &Needs, dry_run: bool) -> Result<Cure> {
        let mut cure = Cure::default();
        // The same content in good parts.
        let mut contents: HashMap<&str, Vec<[u8; 16]>> = HashMap::new();
        for (key, (_, entry)) in &needs.whole {
            if has_content(entry) {
                contents.entry(&entry.b3).or_default().push(*key);
            }
        }
        for (id, state) in &self.states {
            let State::Good(range) = state else { continue };
            for record in self.records.get(range)? {
                if let Some(chunk) = chunk_id(&record) {
                    if needs.chunks.contains(chunk) {
                        let target = Target::Known(id.clone(), record.member.clone());
                        cure.chunks.entry(chunk.to_owned()).or_insert(target);
                    }
                } else if record.length > 0
                    && let Some(keys) = contents.remove(record.b3.as_str())
                {
                    for key in keys {
                        let target = Target::Known(id.clone(), record.member.clone());
                        cure.whole.insert(key, target);
                    }
                }
            }
        }

        let mut packer = Packer::new(self.repo);
        // What is left in damaged parts.
        for (id, state) in &self.states {
            let State::Damaged(range) = state else {
                continue;
            };
            let Ok(mut reader) = self.repo.part_reader(&self.parts[id]) else {
                continue;
            };
            for record in self.records.get(range)? {
                self.reporter.cancelled()?;
                let key = member_key(id, &record.member);
                let chunk = chunk_id(&record);
                let wanted = match chunk {
                    Some(chunk) => needs.chunks.contains(chunk) && !cure.chunks.contains_key(chunk),
                    None => needs.whole.contains_key(&key) && !cure.whole.contains_key(&key),
                };
                if !wanted {
                    continue;
                }
                let copied = if dry_run {
                    reader
                        .read_at(record.header_offset, u64::MAX, io::sink())
                        .map(|_| ((0, 0), record.clone()))
                } else {
                    packer.copy(&mut reader, &record)
                };
                let target = match copied {
                    Ok((place, new)) => Target::New(place, new.member),
                    Err(error)
                        if is_unusable(&error) || error.kind() == io::ErrorKind::Unsupported =>
                    {
                        continue;
                    }
                    Err(error) => return Err(error.into()),
                };
                match chunk {
                    Some(chunk) => cure.chunks.insert(chunk.to_owned(), target),
                    None => cure.whole.insert(key, target),
                };
            }
        }
        // What the manifest knows in full.
        for (key, (_, entry)) in &needs.whole {
            if has_content(entry)
                || entry.kind == EntryType::Hardlink
                || cure.whole.contains_key(key)
            {
                continue;
            }
            let (place, member) = if dry_run {
                ((0, 0), entry.path.0.clone())
            } else {
                let (place, record) = packer.append_empty(&entry.path.0, entry.metadata()?)?;
                if record.b3 != entry.b3 {
                    return Err(Error::corrupt(format!(
                        "the manifest contradicts itself about {:?}",
                        entry.path.0
                    )));
                }
                (place, record.member)
            };
            cure.whole.insert(*key, Target::New(place, member));
        }
        cure.published = packer.finish()?;
        Ok(cure)
    }

    /// Commit the successor. `None` if nothing would be left of the snapshot.
    fn replace(
        &mut self,
        snapshot: &Snapshot,
        cure: &Cure,
        renamed: &HashMap<SnapshotId, SnapshotId>,
        dry_run: bool,
        lease: &Lease,
        report: &mut Report,
    ) -> Result<Option<SnapshotId>> {
        let old = snapshot.snapshot_id.as_str().to_owned();
        let have = self.chunks(snapshot)?;
        let mut extra: BTreeMap<String, PartRef> = BTreeMap::new();
        let mut entries = EntryList::new();
        let (mut left, mut lost_files, mut lost_bytes) = (0u64, 0u64, 0u64);
        let (parts, states, reporter) = (&self.parts, &self.states, &mut *self.reporter);
        let place = |target: &Target| -> Option<(PartRef, PathBuf)> {
            Some(match target {
                Target::Known(part, member) => (parts[part].clone(), member.clone()),
                Target::New(..) if dry_run => return None,
                Target::New(place, member) => (cure.published[place].clone(), member.clone()),
            })
        };
        let mut failed = Ok(());
        self.repo.read_manifest(snapshot, |mut entry| {
            let mut found = true;
            match &mut entry.loc {
                Location::Whole { part, member } if !is_good(states, part) => {
                    match cure.whole.get(&member_key(part, &member.0)) {
                        Some(target) => {
                            if let Some((info, name)) = place(target) {
                                part.clone_from(&info.id);
                                *member = ByteName(name);
                                extra.insert(info.id.clone(), info);
                            }
                        }
                        None => found = false,
                    }
                }
                Location::Whole { .. } => {}
                Location::Chunks { chunks } => {
                    found = chunks
                        .iter()
                        .all(|id| have.contains(id) || cure.chunks.contains_key(id));
                    if found {
                        for id in chunks.iter_mut().filter(|id| !have.contains(*id)) {
                            if let Some((info, name)) = place(&cure.chunks[id]) {
                                // Another one if an earlier key encrypted it.
                                if let Some(name) = name.file_name() {
                                    *id = name.to_string_lossy().into_owned();
                                }
                                extra.insert(info.id.clone(), info);
                            }
                        }
                    }
                }
            }
            if found {
                left += 1;
                return entries.push(&entry);
            }
            lost_files += 1;
            lost_bytes += entry.size;
            if failed.is_ok() {
                failed = reporter.report(Event::Lost {
                    snapshot: old.clone(),
                    path: entry.path.0.into(),
                    size: entry.size,
                });
            }
            Ok(())
        })?;
        failed?;
        if left == 0 {
            return Ok(None);
        }
        let new = if dry_run {
            None
        } else {
            let mut info = snapshot.info();
            info.snapshot_id = snapshot.snapshot_id.successor()?;
            // Its parts are no longer its own.
            info.standalone = false;
            if let Some(new) = info.parent.as_ref().and_then(|parent| renamed.get(parent)) {
                info.parent = Some(new.clone());
            }
            let mut writer = self.repo.begin(info)?;
            let mut listed = HashSet::new();
            for part in &snapshot.parts {
                if let State::Good(range) = &self.states[&part.id]
                    && listed.insert(part.id.clone())
                {
                    writer.reference_known_part(part.clone(), self.records.get(range)?)?;
                }
            }
            for (id, part) in extra {
                if listed.insert(id) {
                    writer.reference_part(part)?;
                }
            }
            lease.check()?;
            Some(writer.commit(entries)?.snapshot_id)
        };
        report.replaced += 1;
        report.lost_files += lost_files;
        report.lost_bytes += lost_bytes;
        if lost_files > 0 {
            self.reporter.incomplete();
        }
        self.reporter.report(Event::Replaced {
            old,
            new: new.as_ref().map(|id| id.as_str().to_owned()),
            lost_files,
            lost_bytes,
        })?;
        Ok(Some(new.unwrap_or_else(|| snapshot.snapshot_id.clone())))
    }
}

/// Why there can be no successor. Nobody may sign what another key has signed,
/// and a signature must not get lost.
pub(crate) fn cannot_sign(
    repo: &Repository,
    snapshot: &Snapshot,
    key: Option<&TrustedKeys>,
) -> Result<Option<String>> {
    Ok(match (key, snapshot.signed) {
        (None, true) => {
            Some("it is signed, so --sign with the key that signed it is necessary".to_owned())
        }
        (Some(_), false) => Some("it is not signed, so --sign is not for it".to_owned()),
        (None, false) => None,
        (Some(trusted), true) => match repo.signer(snapshot, trusted) {
            Ok(_) => None,
            Err(error)
                if is_unusable(&error) || error.kind() == io::ErrorKind::PermissionDenied =>
            {
                Some(format!("it cannot be signed again: {error}"))
            }
            Err(error) => return Err(error.into()),
        },
    })
}

/// Whether `new` stands in the place of `old`.
pub(crate) fn replaces(new: &Snapshot, old: &Snapshot) -> bool {
    new.snapshot_id != old.snapshot_id
        && new
            .snapshot_id
            .as_str()
            .starts_with(&old.snapshot_id.successor_prefix())
        && (&new.time, &new.host, &new.paths) == (&old.time, &old.host, &old.paths)
}

/// Give each snapshot a successor that needs what is not there any more.
pub fn snapshots(
    repo: &mut Repository,
    signer: Option<SigningKey>,
    options: &RepairOptions,
    dry_run: bool,
    reporter: &mut dyn Reporter,
    lease: &Lease,
) -> Result<Report> {
    let trusted = signer
        .as_ref()
        .map(|key| TrustedKeys::parse(&key.public_text("this key")?))
        .transpose()?;
    if let Some(signer) = signer {
        repo.sign_with(signer);
    }
    let repo = &*repo;
    let mut report = Report {
        dry_run,
        ..Report::default()
    };
    let found = find(repo, &mut report, reporter)?;
    let mut repair = Repair {
        repo,
        reporter,
        parts: found.parts,
        states: HashMap::new(),
        records: RecordStore::default(),
    };
    report.damaged_parts = repair.examine(options.read_data)?;

    repair.reporter.report(Event::Phase(Phase::Reading))?;
    let mut damaged = Vec::new();
    let mut good = Vec::new();
    for snapshot in found.snapshots {
        repair.reporter.cancelled()?;
        let mut whole = snapshot
            .parts
            .iter()
            .all(|part| is_good(&repair.states, &part.id));
        for error in [
            repo.verify_manifest(&snapshot, |_| Ok(())).err(),
            repo.restore_kit(&snapshot).err(),
        ]
        .into_iter()
        .flatten()
        {
            // A successor gets new lists and a new kit.
            if !is_unusable(&error) {
                return Err(error.into());
            }
            whole = false;
        }
        if whole {
            good.push(snapshot);
        } else {
            damaged.push(snapshot);
        }
    }

    // What was replaced before is only of interest to be forgotten.
    let mut old = Vec::new();
    let mut work = Vec::new();
    let mut needs = Needs::default();
    for snapshot in damaged {
        repair.reporter.cancelled()?;
        let name = snapshot.snapshot_id.as_str();
        if let Some(new) = good.iter().find(|new| replaces(new, &snapshot)) {
            let new = new.snapshot_id.as_str();
            if !options.forget {
                let message = format!("snapshot {name} is damaged, and {new} is there for it");
                warn(repair.reporter, message)?;
            }
            old.push(snapshot.snapshot_id);
            continue;
        }
        let problem = cannot_sign(repo, &snapshot, trusted.as_ref())?;
        let problem = match problem {
            Some(problem) => Some(problem),
            None => match repair.needs(&snapshot, &mut needs) {
                Ok(()) => None,
                Err(error) if is_unusable(&error) => {
                    Some(format!("its list of files is damaged: {error}"))
                }
                Err(error) => return Err(error.into()),
            },
        };
        match problem {
            Some(problem) => unrepaired(
                repair.reporter,
                &mut report,
                format!("snapshot {name} stays damaged: {problem}"),
            )?,
            None => work.push(snapshot),
        }
    }

    if !work.is_empty() {
        repair.reporter.report(Event::Phase(Phase::Compressing))?;
        lease.check()?;
        let cure = repair.cure(&needs, dry_run)?;
        let mut renamed = HashMap::new();
        for snapshot in work {
            repair.reporter.cancelled()?;
            let new = repair.replace(&snapshot, &cure, &renamed, dry_run, lease, &mut report)?;
            let id = snapshot.snapshot_id;
            match new {
                Some(new) => {
                    old.push(id.clone());
                    renamed.insert(id, new);
                }
                None => unrepaired(
                    repair.reporter,
                    &mut report,
                    format!(
                        "snapshot {} stays damaged: nothing is left of it",
                        id.as_str()
                    ),
                )?,
            }
        }
    }
    if options.forget && !old.is_empty() {
        if !dry_run {
            ledger::forget(repo, &old, lease.timestamp()?)?;
        }
        report.forgotten = old.len() as u64;
    }
    repair.reporter.report(Event::Repaired(report.clone()))?;
    Ok(report)
}
