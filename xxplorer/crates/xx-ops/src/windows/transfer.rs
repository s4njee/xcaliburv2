//! Copy and move on Windows, for files and whole folders: the same job, conflicts and reports as
//! on Linux and the Mac.
//!
//! The plan is on disk before anything is changed. A copy is made in a hidden folder beside where
//! it goes and gets its name by a rename that never replaces anything. A move to another drive
//! removes the original only while that is still exactly what was copied. After a crash, items
//! are recognised by file ID, never by name alone. FAT, exFAT and network shares have no such ID, so there it is
//! everything else that is known of the item: size, dates, attributes and kind, in the place where
//! the job put it.

use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use xx_core::windows_path::validate_new_name;
use xx_winapi::directory::rename::RenameStamp;
use xx_winapi::directory::transfer::CheckedFile;
use xx_winapi::directory::{Flush, SYNC};
use xx_winapi::file_identity::Stamp;

use super::blame::Blame;
use super::copy::{CopyError, MetadataDifference, SHARED_FROM, UPLOAD};
use super::delete::ReadOnlyPolicy;
use super::durability::FlushStatus;
use super::edit::Past;
use super::redo::{self, Again};
use super::rename::{Proof, anywhere, decode, encode, json_line, parse};
use super::trash::Trash;
use super::undo::Inverse;
use super::{Dir, DirectoryIdentity, PinnedDir};
use crate::Transfer;
use crate::control::Reservation;
use crate::report::{
    Conflict, EntryDetails, JobError, JobOutcome, JobProgress, LastOperation, MergeRequest,
    NoSpace, OperationKind, OverwritePermit, PendingJob,
};

const VERSION: u8 = 1;
const ITEM: &str = "item";
/// The item an overwrite replaces, until the new one has its name.
const DISPLACED: &str = "replaced";
const SUFFIX: &str = ".windows-v1.jsonl";
const MAX_CHILDREN: usize = 10_000_000;
/// Deeper trees than any program makes by intent. Each level holds a folder open.
const MAX_DEPTH: usize = 512;

/// Nothing is locked on Windows the way it is on a Mac, so nothing makes one.
#[derive(Clone, Copy, Debug)]
pub struct UnlockPermit(Infallible);

impl UnlockPermit {
    pub fn source(&self) -> bool {
        match self.0 {}
    }

    pub fn replaced(&self) -> bool {
        match self.0 {}
    }
}

impl From<Proof> for EntryDetails {
    fn from(proof: Proof) -> Self {
        /// 1970 in Windows' 100 ns steps since 1601.
        const EPOCH: i64 = 116_444_736_000_000_000;
        let since = proof.modified.saturating_sub(EPOCH);
        let distance = Duration::from_nanos(since.unsigned_abs().saturating_mul(100));
        Self {
            size: (!proof.directory).then_some(proof.len),
            modified: if since >= 0 {
                SystemTime::UNIX_EPOCH.checked_add(distance)
            } else {
                SystemTime::UNIX_EPOCH.checked_sub(distance)
            },
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u8,
    operation: Transfer,
    target: PinnedDir,
    /// Its path as the caller had it, for messages and for jobs that follow from this one.
    folder: String,
    items: Vec<Item>,
    /// Part of an undo, so not something to take back itself.
    internal: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    source: PinnedDir,
    /// The source's path as the caller had it.
    folder: String,
    name: String,
    /// Its name in the target, if not its own.
    requested: Option<String>,
    original: Proof,
    bytes: u64,
    /// What a copy takes on the target, in whole clusters.
    space: u64,
}

/// A path from the plan, for people and for new jobs.
fn shown(path: &str) -> PathBuf {
    decode(path).unwrap_or_else(|_| path.into()).into()
}

impl Plan {
    fn folder(&self) -> PathBuf {
        shown(&self.folder)
    }
}

impl Item {
    fn folder(&self) -> PathBuf {
        shown(&self.folder)
    }
}

/// What a copy left out.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lost {
    streams: bool,
    /// Only the mark that a file came from the internet, on a disk that can't hold it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mark: bool,
    /// What xxplorer itself keeps beside a file, on a disk that can't hold it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notes: bool,
    attributes: bool,
    created: bool,
    modified: bool,
    /// The disk didn't confirm that it has the data.
    unconfirmed: bool,
}

impl Lost {
    fn add(&mut self, differences: &[MetadataDifference]) {
        /// Compressed and encrypted are how the disk keeps a file, not what the file says.
        const STORAGE: u32 = 0x800 | 0x4000;
        /// See `xx_core::tags` and `xx_core::notes`.
        const NOTES: [&str; 3] = ["xdg.tags", "xdg.comment", "baloo.rating"];
        for difference in differences {
            match difference {
                MetadataDifference::NamedStream(name)
                    if name.eq_ignore_ascii_case("Zone.Identifier") =>
                {
                    self.mark = true;
                }
                MetadataDifference::NamedStream(name)
                    if NOTES.iter().any(|note| name.eq_ignore_ascii_case(note)) =>
                {
                    self.notes = true;
                }
                MetadataDifference::NamedStream(_) => self.streams = true,
                MetadataDifference::Attributes { missing, added } => {
                    self.attributes |= (missing | added) & !STORAGE != 0;
                }
                MetadataDifference::CreationTime => self.created = true,
                MetadataDifference::ModifiedTime => self.modified = true,
                MetadataDifference::SparseAllocation | MetadataDifference::AccessTime => {}
            }
        }
    }

    fn merge(&mut self, other: Self) {
        self.streams |= other.streams;
        self.mark |= other.mark;
        self.notes |= other.notes;
        self.attributes |= other.attributes;
        self.created |= other.created;
        self.modified |= other.modified;
        self.unconfirmed |= other.unconfirmed;
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Side {
    Source,
    Target,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Name {
        index: usize,
        name: String,
    },
    Overwrite {
        index: usize,
        name: String,
        expected: Proof,
    },
    Stage {
        index: usize,
        side: Side,
        name: String,
        identity: DirectoryIdentity,
    },
    /// One entry of the original as it was copied, by its path below the item. For a move.
    Copied {
        index: usize,
        path: String,
        proof: Proof,
    },
    Ready {
        index: usize,
        staged: Proof,
        lost: Lost,
    },
    Replaced {
        index: usize,
    },
    PutBack {
        index: usize,
    },
    Published {
        index: usize,
        at: Proof,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unconfirmed: bool,
    },
    Quarantined {
        index: usize,
    },
    Returned {
        index: usize,
    },
    Purging {
        index: usize,
    },
    Done {
        index: usize,
    },
    Skipped {
        index: usize,
    },
    Finished {
        at: SystemTime,
    },
    Undone {
        index: usize,
    },
}

#[derive(Clone)]
struct Stage {
    name: String,
    identity: DirectoryIdentity,
}

#[derive(Default)]
struct State {
    name: Option<OsString>,
    overwrite: Option<(OsString, Proof)>,
    source_stage: Option<Stage>,
    target_stage: Option<Stage>,
    copied: BTreeMap<PathBuf, Proof>,
    ready: Option<Proof>,
    lost: Lost,
    replaced: bool,
    published: Option<Proof>,
    quarantined: bool,
    purging: bool,
    done: bool,
    skipped: bool,
    undone: bool,
}

impl State {
    fn stage(&mut self, side: Side) -> &mut Option<Stage> {
        match side {
            Side::Source => &mut self.source_stage,
            Side::Target => &mut self.target_stage,
        }
    }
}

/// The journal could not be written, so the job has to stop.
#[derive(Debug)]
struct JournalWrite(io::Error);

impl std::fmt::Display for JournalWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Writing transfer journal failed ({})", self.0)
    }
}

impl std::error::Error for JournalWrite {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub struct Job {
    /// Held, so that no other process opens it.
    journal: File,
    path: PathBuf,
    id: String,
    plan: Plan,
    states: Vec<State>,
    /// When everything was done or skipped.
    finished: Option<SystemTime>,
    valid: u64,
    /// The last write failed, or a crash cut one short: cut back to `valid` first.
    torn: bool,
}

impl Job {
    /// Look at every item, and write down what will be done before changing anything.
    pub fn create(
        job_dir: &Path,
        sources: &[PathBuf],
        target: &Path,
        operation: Transfer,
        report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        let items = sources.iter().map(|path| (path.clone(), None)).collect();
        Self::create_named(job_dir, items, target, operation, false, report)
    }

    pub(super) fn create_named(
        job_dir: &Path,
        sources: Vec<(PathBuf, Option<OsString>)>,
        target: &Path,
        operation: Transfer,
        internal: bool,
        mut report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        ensure!(!sources.is_empty(), "Nothing to transfer");
        ensure!(
            operation != Transfer::Link,
            "Links are made one at a time on Windows"
        );
        // A move takes nothing off a share that is only read.
        if operation == Transfer::Move {
            for (path, _) in &sources {
                xx_core::shares::refuse_writes(path)?;
            }
        }
        let to =
            Dir::open_to_change(target).with_context(|| format!("Opening {}", target.display()))?;
        let folder = encode(target.as_os_str())?;
        let target = to.pin()?;
        let case = to.name_case()?;
        let limits = Limits {
            unit: to.0.volume_space()?.allocation_unit.max(1),
            longest: to.0.longest_file()?,
            links: to.0.holds_links()?,
            named_streams: to.0.holds_named_streams()?,
            shares: (!target.identity.in_place && to.0.shares_blocks()?)
                .then_some(target.identity.volume_guid),
        };
        let above = folders_above(&target)?;
        let mut items: Vec<Item> = Vec::with_capacity(sources.len());
        let mut names: Vec<OsString> = Vec::with_capacity(sources.len());
        let mut tally = Tally::default();
        for (path, requested) in sources {
            let (parent, name) = path
                .parent()
                .zip(path.file_name())
                .context("A whole drive can't be copied or moved")?;
            let source = PinnedDir::resolve(parent)
                .with_context(|| format!("Opening {}", parent.display()))?;
            let output = requested.as_deref().unwrap_or(name).to_owned();
            validate_new_name(&output)
                .with_context(|| format!("{} can't be made here", output.display()))?;
            let dir = source.open()?;
            let live = look(&dir, name)?.context("Source no longer exists")?;
            let original = Proof::capture(live)?;
            ensure!(
                !items.iter().any(|item| item.original.id == original.id
                    && item.original.serial == original.serial
                    && item.source == source),
                "Item selected more than once: {}",
                path.display()
            );
            for other in &names {
                ensure!(
                    !case.same_name(other, &output)?,
                    "More than one item has the same destination name"
                );
            }
            ensure!(
                operation != Transfer::Move || source.identity != target.identity || name != output,
                "Choose a different destination folder"
            );
            ensure!(
                !above.contains(&original.anywhere()),
                "Cannot transfer a folder into itself"
            );
            let before = tally;
            if operation == Transfer::Copy
                || source.identity.volume_guid != target.identity.volume_guid
            {
                scan(&dir, name, original, limits, 0, &mut tally, &mut report)
                    .with_context(|| format!("Planning {}", path.display()))?;
            } else {
                tally.entries += 1;
            }
            items.push(Item {
                source,
                folder: encode(parent.as_os_str())?,
                name: encode(name)?,
                requested: requested.as_deref().map(encode).transpose()?,
                original,
                bytes: tally.bytes - before.bytes,
                space: tally.space - before.space,
            });
            names.push(output);
        }
        fs::create_dir_all(job_dir)?;
        let jobs = Dir::open_shown(job_dir)?;
        let (id, journal) = loop {
            let id = format!("{:016x}", RandomState::new().build_hasher().finish());
            match jobs.0.open_journal(OsStr::new(&journal_name(&id)), true) {
                Ok(file) => break (id, file),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let mut job = Self {
            journal,
            path: job_dir.join(journal_name(&id)),
            id,
            states: items.iter().map(|_| State::default()).collect(),
            plan: Plan {
                version: VERSION,
                operation,
                target,
                folder,
                items,
                internal,
            },
            finished: None,
            valid: 0,
            torn: false,
        };
        let plan = json_line(&job.plan)?;
        job.append(&plan, true)?;
        jobs.flush_namespace()?;
        Ok(job)
    }

    /// Open a job from earlier, and hold it. A last line cut short describes a step whose
    /// preparation was already on disk.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let (parent, name) = path.parent().zip(path.file_name()).context("Not a job")?;
        let id = name
            .to_str()
            .and_then(|name| name.strip_prefix("job-")?.strip_suffix(SUFFIX))
            .filter(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .context("Not a job")?
            .to_owned();
        let mut journal = Dir::open_shown(parent)?.0.open_journal(name, false)?;
        let mut bytes = Vec::new();
        journal.read_to_end(&mut bytes)?;
        // A power cut can leave zeros where the last write was.
        let sound = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        let valid = bytes[..sound]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .context("Missing job plan")?
            + 1;
        let mut lines = bytes[..valid - 1].split(|&byte| byte == b'\n');
        let plan: Plan = parse(lines.next().context("Missing job plan")?)?;
        ensure!(plan.version == VERSION, "Unsupported job journal version");
        for item in &plan.items {
            ensure!(
                item.original.valid(&item.source.identity),
                "Invalid job plan"
            );
        }
        let mut job = Self {
            journal,
            path: path.to_owned(),
            id,
            states: plan.items.iter().map(|_| State::default()).collect(),
            plan,
            finished: None,
            valid: valid as u64,
            torn: valid != bytes.len(),
        };
        for line in lines {
            job.apply(parse(line)?)?;
        }
        Ok(job)
    }

    pub(super) fn is_journal(name: &OsStr) -> bool {
        name.to_str()
            .is_some_and(|name| name.starts_with("job-") && name.ends_with(SUFFIX))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn item_count(&self) -> usize {
        self.plan.items.len()
    }

    pub fn operation(&self) -> Transfer {
        self.plan.operation
    }

    /// Where item `index` comes from.
    pub fn item_source(&self, index: usize) -> Option<PathBuf> {
        let item = self.plan.items.get(index)?;
        Some(item.folder().join(decode(&item.name).ok()?))
    }

    fn summary(&self) -> PendingJob {
        PendingJob {
            journal: self.path.clone(),
            operation: self.plan.operation,
            destination: self.plan.folder(),
            completed: self.states.iter().filter(|state| state.done).count(),
            items: self.plan.items.len(),
        }
    }

    fn append(&mut self, bytes: &[u8], sync: bool) -> anyhow::Result<()> {
        let write = (|| {
            if self.torn {
                self.journal.set_len(self.valid)?;
            }
            self.torn = true;
            self.journal.seek(SeekFrom::Start(self.valid))?;
            self.journal.write_all(bytes)?;
            if sync {
                self.journal.sync_data()?;
            }
            Ok(())
        })();
        write.map_err(JournalWrite)?;
        self.valid += bytes.len() as u64;
        self.torn = false;
        Ok(())
    }

    fn record(&mut self, record: Record) -> anyhow::Result<()> {
        self.record_all(vec![record])
    }

    /// Note what a run that goes on after a power cut finds out for itself if the note is lost.
    /// The next [`record`](Self::record) makes sure of it too.
    fn record_soon(&mut self, record: Record) -> anyhow::Result<()> {
        self.append(&json_line(&record)?, false)?;
        self.apply(record)
    }

    fn record_all(&mut self, records: Vec<Record>) -> anyhow::Result<()> {
        let mut bytes = Vec::new();
        for record in &records {
            bytes.extend(json_line(record)?);
        }
        self.append(&bytes, true)?;
        for record in records {
            self.apply(record)?;
        }
        Ok(())
    }

    fn apply(&mut self, record: Record) -> anyhow::Result<()> {
        let at = match &record {
            Record::Finished { at } => {
                self.finished = Some(*at);
                return Ok(());
            }
            Record::Name { index, .. }
            | Record::Overwrite { index, .. }
            | Record::Stage { index, .. }
            | Record::Copied { index, .. }
            | Record::Ready { index, .. }
            | Record::Replaced { index }
            | Record::PutBack { index }
            | Record::Published { index, .. }
            | Record::Quarantined { index }
            | Record::Returned { index }
            | Record::Purging { index }
            | Record::Done { index }
            | Record::Skipped { index }
            | Record::Undone { index } => *index,
        };
        let state = self.states.get_mut(at).context("Invalid job journal")?;
        match record {
            Record::Name { name, .. } => {
                state.name = Some(decode(&name)?);
                state.overwrite = None;
            }
            Record::Overwrite { name, expected, .. } => {
                state.overwrite = Some((decode(&name)?, expected));
            }
            Record::Stage {
                side,
                name,
                identity,
                ..
            } => {
                xx_winapi::directory::validate_stage_name(&name)?;
                *state.stage(side) = Some(Stage { name, identity });
                if side == Side::Target {
                    state.copied.clear();
                    state.ready = None;
                }
            }
            Record::Copied { path, proof, .. } => {
                state.copied.insert(decode(&path)?.into(), proof);
            }
            Record::Ready { staged, lost, .. } => {
                state.ready = Some(staged);
                state.lost = lost;
            }
            Record::Replaced { .. } => state.replaced = true,
            Record::PutBack { .. } => {
                state.replaced = false;
                state.overwrite = None;
            }
            Record::Published {
                at, unconfirmed, ..
            } => {
                state.published = Some(at);
                state.lost.unconfirmed |= unconfirmed;
            }
            Record::Quarantined { .. } => state.quarantined = true,
            Record::Returned { .. } => state.quarantined = false,
            Record::Purging { .. } => state.purging = true,
            Record::Done { .. } => {
                state.done = true;
                // A finished job is kept for Undo, which doesn't need these.
                state.copied = BTreeMap::new();
            }
            Record::Skipped { .. } => state.skipped = true,
            Record::Undone { .. } => state.undone = true,
            Record::Finished { .. } => {}
        }
        Ok(())
    }

    fn target_name(&self, index: usize) -> anyhow::Result<OsString> {
        let item = &self.plan.items[index];
        Ok(match &self.states[index].name {
            Some(name) => name.clone(),
            None => decode(item.requested.as_ref().unwrap_or(&item.name))?,
        })
    }

    /// Its data is copied: a copy, or a move to another volume.
    fn copies(&self, item: &Item) -> bool {
        self.plan.operation == Transfer::Copy
            || item.source.identity.volume_guid != self.plan.target.identity.volume_guid
    }

    /// Do everything that isn't done or skipped yet. An item that can't be done is reported and
    /// the others go on; an error from `report` stops the job, which can then be run again.
    pub fn run(
        &mut self,
        mut report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<JobOutcome> {
        let mut outcome = JobOutcome {
            completed: self.states.iter().filter(|state| state.done).count(),
            skipped: self.states.iter().filter(|state| state.skipped).count(),
            ..JobOutcome::default()
        };
        if self.finished.is_some() {
            return Ok(outcome);
        }
        let volumes: HashSet<u64> = (self.plan.items.iter())
            .map(|item| item.original.serial)
            .chain([self.plan.target.identity.volume_serial])
            .collect();
        let _reservation = Reservation::acquire(volumes, || report(JobProgress::Queued))?;
        let target = (self.plan.target.open())
            .map_err(|error| Blame::default().name(error.into(), &[&self.plan.folder()]))?;
        self.check_space(&target)?;
        let size = |job: &Self, index: usize| {
            let item = &job.plan.items[index];
            if job.copies(item) { item.bytes } else { 0 }
        };
        let left = (0..self.states.len())
            .filter(|&index| !self.states[index].done && !self.states[index].skipped)
            .fold(0_u64, |total, index| {
                total.saturating_add(size(self, index))
            });
        report(JobProgress::Started {
            items: self.plan.items.len(),
            bytes: left,
            resolved: outcome.completed + outcome.skipped,
        })?;
        let mut blame = Blame::default();
        for index in 0..self.plan.items.len() {
            if self.states[index].done || self.states[index].skipped {
                continue;
            }
            match self.run_item(index, &target, &mut report) {
                Ok(()) => {
                    outcome.completed += 1;
                    report(JobProgress::FinishedItem {
                        index,
                        bytes: size(self, index),
                        resolved: outcome.completed + outcome.skipped,
                    })?;
                }
                Err(error) => {
                    let kind = error
                        .chain()
                        .find_map(|cause| cause.downcast_ref::<io::Error>())
                        .map(io::Error::kind);
                    if error.is::<JournalWrite>() || kind == Some(io::ErrorKind::Interrupted) {
                        return Err(error);
                    }
                    let conflict = kind == Some(io::ErrorKind::AlreadyExists);
                    let conflict_details = if conflict {
                        self.conflict(index, &target).ok().flatten()
                    } else {
                        None
                    };
                    let source = self.item_source(index).unwrap_or_default();
                    let destination = self.plan.folder().join(self.target_name(index)?);
                    let error = blame.name(error, &[&source, &destination]);
                    outcome.errors.push(JobError {
                        index,
                        source,
                        destination,
                        conflict,
                        conflict_details,
                        unlock: None,
                        error,
                    });
                }
            }
        }
        if outcome.errors.is_empty() {
            self.finish()?;
        }
        let mut lost = Lost::default();
        for state in &self.states {
            lost.merge(state.lost);
        }
        outcome.cached_writes = lost.unconfirmed;
        outcome.metadata_dropped = [
            (lost.created, "creation dates"),
            (lost.modified, "modification dates"),
            (lost.attributes, "attributes"),
            (lost.streams, "extra data streams"),
            (lost.mark, "the marks of downloaded files"),
            (lost.notes, "tags, comments and ratings"),
        ]
        .into_iter()
        .filter_map(|(missing, name)| missing.then_some(name))
        .collect();
        Ok(outcome)
    }

    fn finish(&mut self) -> anyhow::Result<()> {
        let at = SystemTime::now();
        self.record(Record::Finished { at })
    }

    fn conflict(&self, index: usize, target: &Dir) -> anyhow::Result<Option<Conflict>> {
        let to = self.target_name(index)?;
        let Some((_, stamp)) = target.0.occupant(&to, target.name_case()?)? else {
            return Ok(None);
        };
        let original = self.plan.items[index].original;
        let present = Proof::capture(stamp?)?;
        let same = present.anywhere() == original.anywhere();
        Ok(Some(Conflict {
            source: original.into(),
            destination: present.into(),
            overwrite: (!original.directory && !present.directory && !same).then_some(
                OverwritePermit {
                    index,
                    expected: present,
                },
            ),
        }))
    }

    /// Refuse before the first write when what is left can't fit.
    fn check_space(&self, target: &Dir) -> anyhow::Result<()> {
        let needed = self.space_needed(target);
        let available = target.0.volume_space()?.available_to_caller;
        if needed > available {
            return Err(NoSpace {
                destination: self.plan.folder(),
                needed,
                available,
            }
            .into());
        }
        Ok(())
    }

    fn space_needed(&self, target: &Dir) -> u64 {
        let mut needed = 0_u64;
        for (index, (item, state)) in self.plan.items.iter().zip(&self.states).enumerate() {
            if !self.copies(item) || state.done || state.skipped || state.published.is_some() {
                continue;
            }
            // A Ready record can outlive its staged file. Count its allocation again unless
            // the copy is still staged or the rename already happened before interruption.
            if state.ready.is_some()
                && (matches!(self.is_staged(index, target), Ok(true))
                    || matches!(self.interrupted_publication(index, target), Ok(Some(_))))
            {
                continue;
            }
            needed = needed.saturating_add(item.space);
        }
        needed
    }

    fn run_item(
        &mut self,
        index: usize,
        target: &Dir,
        report: &mut dyn FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let item = self.plan.items[index].clone();
        report(JobProgress::Copying { index, bytes: 0 })?;
        if self.states[index].published.is_none() && !self.already_in_place(index, target)? {
            if self.copies(&item) && !self.is_staged(index, target)? {
                self.stage_copy(index, &item, target, report)?;
            }
            self.put_in_place(index, &item, target, report)?;
        }
        if self.states[index].replaced
            && let Some(stage) = self.open_stage(index, Side::Target, target)?
        {
            clear(&stage, DISPLACED).with_context(|| {
                format!(
                    "Copied, but the item it replaced could not be removed from {}",
                    self.stage_path(index, Side::Target).display()
                )
            })?;
        }
        if self.copies(&item) && self.plan.operation == Transfer::Move {
            self.retire_source(index, &item, report)?;
        }
        self.remove_stage(index, Side::Target, target);
        self.record_soon(Record::Done { index })
    }

    /// Whether the item can have its name: nothing has it, or the user agreed to replace what
    /// does.
    fn require_free(&self, index: usize, target: &Dir) -> anyhow::Result<()> {
        let to = self.target_name(index)?;
        let Some((name, stamp)) = target.0.occupant(&to, target.name_case()?)? else {
            return Ok(());
        };
        let (state, item) = (&self.states[index], &self.plan.items[index]);
        // The item itself, when only the case of its name changes.
        if !self.copies(item)
            && item.source.identity == self.plan.target.identity
            && name == decode(&item.name)?
        {
            return Ok(());
        }
        if !state.replaced
            && let Some((agreed, expected)) = &state.overwrite
            && *agreed == name
            && Proof::capture(stamp?)? == *expected
        {
            return Ok(());
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists).into())
    }

    fn stage_copy(
        &mut self,
        index: usize,
        item: &Item,
        target: &Dir,
        report: &mut dyn FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        self.require_free(index, target)?;
        let name = decode(&item.name)?;
        let source = item.source.open()?;
        let live = look(&source, &name)?.context("Source no longer exists")?;
        ensure!(
            Proof::capture(live)? == item.original,
            "Source changed since planning"
        );
        let stage = self.make_stage(index, Side::Target, target)?;
        // What an interrupted copy left. It starts again.
        clear(&stage, ITEM)?;
        clear(&stage, UPLOAD)?;
        clear(&stage, SYNC)?;
        // A folder's files are made sure of together, once all are written.
        let flush = match live.stamp.directory {
            true => Flush::Data,
            false => Flush::Now,
        };
        let mut copier = Copier {
            index,
            flush,
            report,
            bytes: 0,
            copied: Vec::new(),
            lost: Lost::default(),
        };
        copier.copy(
            (&source, &name, live),
            (&stage, OsStr::new(ITEM)),
            Path::new(""),
            Path::new(&name),
        )?;
        let Copier {
            copied, mut lost, ..
        } = copier;
        ensure!(
            self.plan.operation == Transfer::Copy || !lost.streams,
            "Moving it would lose data that this disk can't store. The original was kept"
        );
        stage.flush_namespace()?;
        if flush == Flush::Data {
            lost.unconfirmed |= stage.0.sync_drive()? != FlushStatus::Acknowledged;
        }
        let staged = Proof::capture(stage.0.inspect_rename(OsStr::new(ITEM))?)?;
        let mut records = Vec::new();
        if self.plan.operation == Transfer::Move {
            for (path, proof) in copied {
                records.push(Record::Copied {
                    index,
                    path: encode(path.as_os_str())?,
                    proof,
                });
            }
        }
        records.push(Record::Ready {
            index,
            staged,
            lost,
        });
        self.record_all(records)?;
        report(JobProgress::Ready { index })?;
        Ok(())
    }

    /// Where the item is before it gets its name: its copy in the stage, or itself.
    fn origin(
        &self,
        index: usize,
        item: &Item,
        target: &Dir,
    ) -> anyhow::Result<(Option<Dir>, OsString, Proof)> {
        if self.copies(item) {
            let ready = self.states[index].ready.context("Nothing was copied yet")?;
            let stage = self.open_stage(index, Side::Target, target)?;
            Ok((stage, ITEM.into(), ready))
        } else {
            Ok((
                Some(item.source.open()?),
                decode(&item.name)?,
                item.original,
            ))
        }
    }

    /// Its finished copy waits in the stage. Someone may have removed one from an earlier run.
    fn is_staged(&self, index: usize, target: &Dir) -> anyhow::Result<bool> {
        let Some(ready) = self.states[index].ready else {
            return Ok(false);
        };
        let Some(stage) = self.open_stage(index, Side::Target, target)? else {
            return Ok(false);
        };
        Ok(match look(&stage, OsStr::new(ITEM))? {
            Some(live) => Proof::capture(live)? == ready,
            None => false,
        })
    }

    /// Whether the item already has its name, from a run that stopped before noting it.
    fn already_in_place(&mut self, index: usize, target: &Dir) -> anyhow::Result<bool> {
        let Some((name, proof)) = self.interrupted_publication(index, target)? else {
            return Ok(false);
        };
        self.settle(index, target, &name, proof)?;
        Ok(true)
    }

    /// Find a rename that survived interruption without writing to the journal or destination.
    fn interrupted_publication(
        &self,
        index: usize,
        target: &Dir,
    ) -> anyhow::Result<Option<(OsString, Proof)>> {
        let item = &self.plan.items[index];
        if self.copies(item) && self.states[index].ready.is_none() {
            return Ok(None);
        }
        let (from, name, proof) = self.origin(index, item, target)?;
        if let Some(from) = from
            && look(&from, &name)?.is_some()
        {
            return Ok(None);
        }
        let name = self.target_name(index)?;
        match look(target, &name)? {
            Some(live) if proof.after_rename(live, true).is_ok() => Ok(Some((name, proof))),
            _ => Ok(None),
        }
    }

    fn put_in_place(
        &mut self,
        index: usize,
        item: &Item,
        target: &Dir,
        report: &mut dyn FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let (from, name, proof) = self.origin(index, item, target)?;
        let from = from.context("The unfinished copy is gone")?;
        let live = look(&from, &name)?.context("Source no longer exists")?;
        ensure!(
            Proof::capture(live)? == proof,
            "Source changed since planning"
        );
        self.displace(index, target)?;
        self.require_free(index, target)?;
        let to = self.target_name(index)?;
        if let Err(error) = target.0.rename_item_from(&from.0, &name, live, &to, false) {
            self.return_replaced(index, target)?;
            return Err(error.into());
        }
        report(JobProgress::Published { index })?;
        from.flush_namespace()?;
        self.settle(index, target, &to, proof)
    }

    /// The item has its name. Give it its creation date back if Windows gave it the date of
    /// something that had the name a moment ago.
    fn settle(
        &mut self,
        index: usize,
        target: &Dir,
        to: &OsStr,
        proof: Proof,
    ) -> anyhow::Result<()> {
        let mut live = target.0.inspect_rename(to)?;
        proof.after_rename(live, true)?;
        if live.stamp.created != proof.created {
            // A file with more than one hard link is left with the wrong date.
            if let Ok(repaired) = target.0.restore_rename_creation(to, live, proof.created) {
                live = repaired;
            }
        }
        let unconfirmed = target.flush_namespace()? != FlushStatus::Acknowledged;
        let published = Record::Published {
            index,
            at: Proof::capture(live)?,
            unconfirmed,
        };
        // Nothing is removed on the strength of it.
        if self.plan.operation == Transfer::Copy && !self.states[index].replaced {
            self.record_soon(published)
        } else {
            self.record(published)
        }
    }

    /// Take the item being replaced out of the way, into the stage.
    fn displace(&mut self, index: usize, target: &Dir) -> anyhow::Result<()> {
        let state = &self.states[index];
        let Some((name, expected)) = state.overwrite.clone().filter(|_| !state.replaced) else {
            return Ok(());
        };
        match look(target, &name)? {
            Some(live) if Proof::capture(live)? == expected => {
                let stage = self.make_stage(index, Side::Target, target)?;
                stage
                    .0
                    .rename_item_from(&target.0, &name, live, OsStr::new(DISPLACED), false)?;
                stage.flush_namespace()?;
                self.record(Record::Replaced { index })
            }
            Some(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
            None => {
                if let Some(stage) = self.open_stage(index, Side::Target, target)?
                    && let Some(live) = look(&stage, OsStr::new(DISPLACED))?
                    && expected.after_rename(live, false).is_ok()
                {
                    self.record(Record::Replaced { index })?;
                }
                Ok(())
            }
        }
    }

    /// Give the item that was to be replaced its name back.
    fn return_replaced(&mut self, index: usize, target: &Dir) -> anyhow::Result<()> {
        // It may have been taken away just before a crash.
        if self.states[index].overwrite.is_none() {
            return Ok(());
        }
        let (name, expected) = self.states[index].overwrite.clone().expect("checked above");
        if let Some(stage) = self.open_stage(index, Side::Target, target)?
            && let Some(live) = look(&stage, OsStr::new(DISPLACED))?
        {
            expected.after_rename(live, false)?;
            target
                .0
                .rename_item_from(&stage.0, OsStr::new(DISPLACED), live, &name, false)
                .with_context(|| {
                    format!(
                        "The item that was to be replaced is kept in {}",
                        self.stage_path(index, Side::Target).display()
                    )
                })?;
            target.flush_namespace()?;
        }
        self.record(Record::PutBack { index })
    }

    /// After a move to another volume: remove the original, if it is still what was copied.
    fn retire_source(
        &mut self,
        index: usize,
        item: &Item,
        report: &mut dyn FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let source = item.source.open()?;
        let name = decode(&item.name)?;
        let inside = OsStr::new(ITEM);
        if !self.states[index].quarantined {
            if let Some(live) = look(&source, &name)? {
                ensure!(
                    Proof::capture(live)? == item.original,
                    "The original changed after it was copied. Both are kept"
                );
                let stage = self.make_stage(index, Side::Source, &source)?;
                stage
                    .0
                    .rename_item_from(&source.0, &name, live, inside, false)?;
                report(JobProgress::SourceQuarantined { index })?;
            } else {
                let kept = match self.open_stage(index, Side::Source, &source)? {
                    Some(stage) => look(&stage, inside)?,
                    None => None,
                };
                if kept.is_none_or(|live| item.original.after_rename(live, false).is_err()) {
                    // Someone else removed it, so nothing is left to do.
                    return Ok(());
                }
            }
            self.record(Record::Quarantined { index })?;
        }
        let stage = self
            .open_stage(index, Side::Source, &source)?
            .context("The original's temporary folder is gone")?;
        if !self.states[index].purging {
            if let Err(error) = self.verify_original(index, item, &stage) {
                self.return_source(index, item, &source)?;
                return Err(
                    error.context("The original changed while it was copied. Both are kept")
                );
            }
            self.record(Record::Purging { index })?;
            report(JobProgress::SourcePurgeStarted { index })?;
        }
        if let Some(live) = look(&stage, inside)? {
            // Someone may have added or changed something since it was compared, or since a crash.
            let copied = &self.states[index].copied;
            still_as_copied(copied, Path::new(""), live.stamp).with_context(|| {
                format!(
                    "Moved, but {} has something else in it now",
                    self.stage_path(index, Side::Source).display()
                )
            })?;
            stage
                .0
                .delete_known(
                    inside,
                    live.stamp,
                    ReadOnlyPolicy::DeleteConfirmed,
                    |path, stamp| still_as_copied(copied, path, stamp),
                )
                .map_err(|failure| failure.source)
                .with_context(|| {
                    format!(
                        "Moved, but the original could not be removed completely from {}",
                        self.stage_path(index, Side::Source).display()
                    )
                })?;
        }
        drop(stage);
        self.remove_stage(index, Side::Source, &source);
        source.flush_namespace()?;
        Ok(())
    }

    /// Everything in the original is what was copied, and nothing was added.
    fn verify_original(&self, index: usize, item: &Item, stage: &Dir) -> anyhow::Result<()> {
        let copied = &self.states[index].copied;
        let live = look(stage, OsStr::new(ITEM))?.context("The original is gone")?;
        item.original.after_rename(live, false)?;
        let mut seen = 1;
        if item.original.directory && item.original.reparse_tag.is_none() {
            let list = listing(stage, OsStr::new(ITEM), item.original)?;
            verify(&list, Path::new(""), copied, &mut seen, 0)?;
        }
        ensure!(seen == copied.len(), "Something was removed from it");
        Ok(())
    }

    fn return_source(&mut self, index: usize, item: &Item, source: &Dir) -> anyhow::Result<()> {
        if let Some(stage) = self.open_stage(index, Side::Source, source)?
            && let Some(live) = look(&stage, OsStr::new(ITEM))?
        {
            source
                .0
                .rename_item_from(
                    &stage.0,
                    OsStr::new(ITEM),
                    live,
                    &decode(&item.name)?,
                    false,
                )
                .with_context(|| {
                    format!(
                        "The original is kept in {}",
                        self.stage_path(index, Side::Source).display()
                    )
                })?;
            source.flush_namespace()?;
            drop(stage);
        }
        self.remove_stage(index, Side::Source, source);
        self.record(Record::Returned { index })
    }

    fn stage_path(&self, index: usize, side: Side) -> PathBuf {
        let state = &self.states[index];
        let (parent, stage) = match side {
            Side::Source => (self.plan.items[index].folder(), &state.source_stage),
            Side::Target => (self.plan.folder(), &state.target_stage),
        };
        match stage {
            Some(stage) => parent.join(&stage.name),
            None => parent,
        }
    }

    /// The item's hidden folder in `parent`, if it was made and is still the same one.
    fn open_stage(&self, index: usize, side: Side, parent: &Dir) -> anyhow::Result<Option<Dir>> {
        let state = &self.states[index];
        let stage = match side {
            Side::Source => &state.source_stage,
            Side::Target => &state.target_stage,
        };
        let Some(stage) = stage else {
            return Ok(None);
        };
        match parent.open_dir(OsStr::new(&stage.name)) {
            Ok(dir) => {
                ensure!(
                    DirectoryIdentity::checked(dir.stamp()?)? == stage.identity,
                    "The transfer's temporary folder was replaced"
                );
                Ok(Some(dir))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn make_stage(&mut self, index: usize, side: Side, parent: &Dir) -> anyhow::Result<Dir> {
        if let Some(stage) = self.open_stage(index, side, parent)? {
            return Ok(stage);
        }
        let letter = match side {
            Side::Source => 's',
            Side::Target => 't',
        };
        for attempt in 0..1000 {
            let name = format!(".xxpart-{}-{index}{letter}{attempt}", self.id);
            match parent.create_stage(&name) {
                Ok(dir) => {
                    let identity = DirectoryIdentity::checked(dir.stamp()?)?;
                    self.record(Record::Stage {
                        index,
                        side,
                        name,
                        identity,
                    })?;
                    return Ok(dir);
                }
                // Made just before a crash, so nothing says that it is ours.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        bail!("No free name for a temporary folder")
    }

    /// Remove the item's hidden folder if it is empty. One with something in it stays.
    fn remove_stage(&self, index: usize, side: Side, parent: &Dir) {
        let state = &self.states[index];
        let stage = match side {
            Side::Source => &state.source_stage,
            Side::Target => &state.target_stage,
        };
        if let Some(stage) = stage
            && let Ok(Some(dir)) = self.open_stage(index, side, parent)
            && let Ok(stamp) = dir.stamp()
        {
            drop(dir);
            let _ = parent.0.remove_empty_stage(&stage.name, stamp);
        }
    }

    /// The item isn't finished or on its way, so it can still get another name or be left out.
    fn can_change(&mut self, index: usize, target: &Dir) -> anyhow::Result<()> {
        let state = self.states.get(index).context("Invalid transfer item")?;
        ensure!(
            self.finished.is_none() && !state.done && !state.skipped && !state.quarantined,
            "Item is already committed or recovering"
        );
        ensure!(
            state.published.is_none() && !self.already_in_place(index, target)?,
            "Item is already published"
        );
        Ok(())
    }

    /// Resolve a folder conflict by merging: skip the folder itself and return its contents as a
    /// new job into the existing folder.
    pub fn merge(&mut self, index: usize) -> anyhow::Result<MergeRequest> {
        let target = self.plan.target.open()?;
        self.can_change(index, &target)?;
        let item = self.plan.items[index].clone();
        ensure!(item.original.directory, "Only folders can be merged");
        let to = self.target_name(index)?;
        let (existing, stamp) = target
            .0
            .occupant(&to, target.name_case()?)?
            .context("The existing folder is gone. Retry instead")?;
        let present = Proof::capture(stamp?)?;
        ensure!(
            present.directory && present.reparse_tag.is_none(),
            "Only folders can be merged"
        );
        ensure!(
            present.anywhere() != item.original.anywhere(),
            "Source and destination are the same folder"
        );
        let name = decode(&item.name)?;
        let source_path = item.folder().join(&name);
        let sources = listing(&item.source.open()?, &name, item.original)
            .context("Source changed since planning")?
            .0
            .attribute_children(MAX_CHILDREN)?
            .into_iter()
            .map(|child| source_path.join(child.name))
            .collect();
        self.skip(index)?;
        Ok(MergeRequest {
            operation: self.plan.operation,
            sources,
            destination: self.plan.folder().join(existing),
            emptied_source: (self.plan.operation == Transfer::Move).then_some(source_path),
        })
    }

    /// Give the item a free "name (2)". It still never replaces anything, even if that name is
    /// taken a moment later.
    pub fn keep_both(&mut self, index: usize) -> anyhow::Result<OsString> {
        let target = self.plan.target.open()?;
        self.can_change(index, &target)?;
        self.return_replaced(index, &target)?;
        let case = target.name_case()?;
        let item = &self.plan.items[index];
        let original = decode(item.requested.as_ref().unwrap_or(&item.name))?;
        for count in 2..100_000 {
            let name = numbered(&original, count);
            let mut reserved = false;
            for other in (0..self.states.len()).filter(|&other| other != index) {
                reserved |= case.same_name(&self.target_name(other)?, &name)?;
            }
            if !reserved && target.0.occupant(&name, case)?.is_none() {
                self.record(Record::Name {
                    index,
                    name: encode(&name)?,
                })?;
                return Ok(name);
            }
        }
        bail!("No free name for {}", original.display())
    }

    /// The user agreed to replace the item they were shown.
    pub fn overwrite(&mut self, permit: OverwritePermit) -> anyhow::Result<()> {
        let index = permit.index;
        let target = self.plan.target.open()?;
        self.can_change(index, &target)?;
        ensure!(
            !self.states[index].replaced,
            "The item replaced before is still in {}",
            self.stage_path(index, Side::Target).display()
        );
        let to = self.target_name(index)?;
        let (name, stamp) = target
            .0
            .occupant(&to, target.name_case()?)?
            .context("Destination changed since the conflict was displayed")?;
        ensure!(
            Proof::capture(stamp?)? == permit.expected,
            "Destination changed since the conflict was displayed"
        );
        self.record(Record::Overwrite {
            index,
            name: encode(&name)?,
            expected: permit.expected,
        })
    }

    pub fn unlock(&mut self, permit: UnlockPermit) -> anyhow::Result<()> {
        match permit.0 {}
    }

    pub fn skip(&mut self, index: usize) -> anyhow::Result<()> {
        let target = self.plan.target.open()?;
        let state = self.states.get(index).context("Invalid transfer item")?;
        // Copied to another volume, and the original could not be taken away: keep both.
        if state.published.is_none() || self.plan.operation == Transfer::Copy {
            self.can_change(index, &target)?;
        }
        ensure!(
            !self.states[index].purging,
            "This move already started removing the source. Resume it to finish recovery."
        );
        self.leave(index, &target)
    }

    /// Stop with this item, leaving what it was and what it was to replace where they were.
    fn leave(&mut self, index: usize, target: &Dir) -> anyhow::Result<()> {
        // The original may have been set aside just before a crash, with no note of it.
        if self.states[index].source_stage.is_some() {
            let item = self.plan.items[index].clone();
            self.return_source(index, &item, &item.source.open()?)?;
        }
        let stage = self.open_stage(index, Side::Target, target)?;
        if self.states[index].published.is_none() {
            if let Some(stage) = &stage
                && look(stage, OsStr::new(ITEM))?.is_some()
            {
                let item = &self.plan.items[index];
                let original = || -> anyhow::Result<bool> {
                    let source = item.source.open()?;
                    let name = decode(&item.name)?;
                    let Some(live) = look(&source, &name)? else {
                        return Ok(false);
                    };
                    Ok(Proof::capture(live)? == item.original)
                };
                ensure!(
                    original().unwrap_or(false),
                    "The original could not be verified. The staged copy was kept in {}",
                    self.stage_path(index, Side::Target).join(ITEM).display()
                );
            }
            self.return_replaced(index, target)?;
        }
        if let Some(stage) = stage {
            clear(&stage, ITEM)?;
            clear(&stage, UPLOAD)?;
            clear(&stage, SYNC)?;
            if self.states[index].published.is_some() {
                clear(&stage, DISPLACED)?;
            }
        }
        self.remove_stage(index, Side::Target, target);
        self.record(Record::Skipped { index })
    }

    /// Give up on what isn't done and remove the unfinished copies.
    pub fn discard(&mut self) -> anyhow::Result<()> {
        if self.finished.is_some() {
            return Ok(());
        }
        let target = self.plan.target.open()?;
        for index in 0..self.states.len() {
            if self.states[index].done || self.states[index].skipped {
                continue;
            }
            ensure!(
                !self.states[index].purging,
                "This move already started removing the source. Resume it to finish recovery."
            );
            if self.states[index].published.is_none() {
                self.already_in_place(index, &target)?;
            }
            let item = &self.plan.items[index];
            if self.states[index].published.is_some()
                && (!self.copies(item) || self.plan.operation == Transfer::Copy)
                && !self.states[index].replaced
            {
                self.remove_stage(index, Side::Target, &target);
                self.record(Record::Done { index })?;
            } else {
                self.leave(index, &target)?;
            }
        }
        self.finish()
    }

    /// A copy is taken back through the Recycle Bin, which sticks and shares don't have.
    fn can_undo(&self, state: &State) -> bool {
        state.done
            && !state.undone
            && state.overwrite.is_none()
            && (state.published)
                .is_some_and(|at| !at.in_place || self.plan.operation == Transfer::Move)
    }

    /// When it finished, if something in it can still be undone.
    pub(super) fn undo_candidate(&self) -> Option<SystemTime> {
        let some = !self.plan.internal && self.states.iter().any(|state| self.can_undo(state));
        self.finished.filter(|_| some)
    }

    pub(super) fn last_operation(&self) -> Option<LastOperation> {
        let mut left = (0..self.states.len()).filter(|&at| self.can_undo(&self.states[at]));
        let first = left.next()?;
        Some(LastOperation {
            kind: match self.plan.operation {
                Transfer::Copy => OperationKind::Copy,
                Transfer::Move => OperationKind::Move,
                Transfer::Link => OperationKind::Link,
            },
            count: 1 + left.count(),
            name: decode(&self.plan.items[first].name).ok()?,
        })
    }

    pub(super) fn nothing_undone(&self) -> bool {
        self.states.iter().all(|state| !state.undone)
    }

    /// For Redo: this job again, with nothing in it yet.
    pub(super) fn again(&self) -> Again {
        if self.plan.operation == Transfer::Copy {
            return Again::Steps(Vec::new());
        }
        Again::Moves {
            target: self.plan.target.clone(),
            folder: self.plan.folder.clone(),
            made_for_it: false,
            items: Vec::new(),
        }
    }

    /// The folder a move put its items in.
    pub(super) fn moved_into(&self) -> Option<&PinnedDir> {
        (self.plan.operation == Transfer::Move).then_some(&self.plan.target)
    }

    /// Take a finished job back, last item first: copies go to the Recycle Bin, and moved items
    /// go back. What replaced something, or changed since, is refused. Returns how many items
    /// were taken back; run it again to go on after an error.
    pub fn undo(&mut self, trash: &Trash) -> anyhow::Result<usize> {
        self.undo_noting(trash, &mut None, &Past::default())
    }

    /// [`undo`](Self::undo), putting in `again` what does each item again. That becomes `None`
    /// if it can't be told for one of them.
    pub(super) fn undo_noting(
        &mut self,
        trash: &Trash,
        again: &mut Option<Again>,
        past: &Past,
    ) -> anyhow::Result<usize> {
        ensure!(
            self.finished.is_some() && !self.plan.internal,
            "Only a finished transfer can be undone"
        );
        xx_core::shares::refuse_writes(&self.plan.folder())?;
        let mut undone = 0;
        for index in (0..self.states.len()).rev() {
            let state = &self.states[index];
            let Some(published) = state.published.filter(|_| self.can_undo(state)) else {
                continue;
            };
            let published = past.resolve(published);
            let item = self.plan.items[index].clone();
            let name = decode(&item.name)?;
            if self.plan.operation == Transfer::Move {
                xx_core::shares::refuse_writes(&item.folder())?;
            }
            let to = self.target_name(index)?;
            let target = self.plan.target.open()?;
            let there = self.plan.folder().join(&to);
            let live = look(&target, &to)?;
            let source = item.source.open().ok();
            if live.is_none()
                && self.plan.operation == Transfer::Move
                && let Some(source) = &source
                && let Some(back) = look(source, &name)?
                && published.after_rename(back, true).is_ok()
            {
                // Moved back just before a crash.
                *again = None;
                self.record(Record::Undone { index })?;
                undone += 1;
                continue;
            }
            let live = live.with_context(|| format!("{} is gone", there.display()))?;
            ensure!(
                Proof::capture(live)? == published,
                "{} changed since",
                there.display()
            );
            if self.plan.operation == Transfer::Copy && live.reparse_tag.is_some() {
                // The Recycle Bin takes no links, and there is nothing in one to lose.
                (target.0)
                    .delete_confirmed(&to, live.stamp, ReadOnlyPolicy::DeleteConfirmed, |_, _| {
                        Ok(())
                    })
                    .map_err(|failure| failure.source)?;
                *again = None;
            } else if self.plan.operation == Transfer::Copy {
                let entry = trash.recycle(target.prepare_trash(&to)?)?;
                redo::add_step(again, Inverse::trashed(&entry).ok());
            } else if self.copies(&item) {
                let jobs = self.path.parent().context("Not a job")?;
                let mut back = Self::create_named(
                    jobs,
                    vec![(there, Some(name))],
                    &item.folder(),
                    Transfer::Move,
                    true,
                    |_| Ok(()),
                )?;
                let outcome = back.run(|_| Ok(()))?;
                if let Some(error) = outcome.errors.into_iter().next() {
                    let context = format!("Moving back to {}", error.destination.display());
                    back.discard()?;
                    return Err(error.error.context(context));
                }
            } else {
                let source = source.context("The folder it came from is gone")?;
                source
                    .0
                    .rename_item_from(&target.0, &to, live, &name, false)
                    .with_context(|| format!("Moving back {}", name.display()))?;
                source.flush_namespace()?;
            }
            self.record(Record::Undone { index })?;
            undone += 1;
            if self.plan.operation == Transfer::Move {
                redo::add_move(again, &item.source, &item.folder, &item.name, &to);
            }
        }
        Ok(undone)
    }
}

/// The jobs in `job_dir` that aren't finished and that no other process is running.
pub fn pending_jobs(job_dir: &Path) -> Vec<PendingJob> {
    let Ok(entries) = fs::read_dir(job_dir) else {
        return Vec::new();
    };
    let mut pending: Vec<_> = entries
        .flatten()
        .filter_map(|entry| Job::open(&entry.path()).ok())
        .filter(|job| job.finished.is_none())
        .map(|job| job.summary())
        .collect();
    pending.sort_by(|a, b| a.journal.cmp(&b.journal));
    pending
}

fn journal_name(id: &str) -> String {
    format!("job-{id}{SUFFIX}")
}

/// The item with exactly this name, not followed if it is a link.
pub(super) fn look(dir: &Dir, name: &OsStr) -> io::Result<Option<RenameStamp>> {
    match dir.0.inspect_rename(name) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn proof_of(stamp: Stamp) -> io::Result<Proof> {
    Proof::capture(RenameStamp {
        stamp,
        reparse_tag: None,
    })
}

/// The folder `name`, open for listing, if it is still the one with this identity.
fn listing(parent: &Dir, name: &OsStr, expected: Proof) -> io::Result<Dir> {
    let dir = parent.0.open_attribute_directory(name, |live| {
        let live = proof_of(live)?;
        if expected.same_after_move(live) {
            Ok(())
        } else {
            Err(io::Error::other("A folder was replaced meanwhile"))
        }
    })?;
    Ok(Dir(dir))
}

/// The identities of a folder and those it is in.
fn folders_above(target: &PinnedDir) -> io::Result<HashSet<(u32, [u8; 8])>> {
    let mut above = HashSet::new();
    for path in target.path.ancestors() {
        if path.file_name().is_some() {
            let dir = xx_winapi::directory::Directory::open_verbatim(path)?;
            let identity = DirectoryIdentity::checked(dir.stamp()?)?;
            above.insert(anywhere(identity.volume_serial, identity.file_id));
        }
    }
    Ok(above)
}

/// `FILE_ATTRIBUTE_OFFLINE`, `_RECALL_ON_OPEN` and `_RECALL_ON_DATA_ACCESS`: the contents are with
/// a cloud provider. xxplorer downloads them before it starts a job that reads them.
const NOT_HERE: u32 = 0x1000 | 0x4_0000 | 0x40_0000;

#[derive(Clone, Copy, Default)]
struct Tally {
    entries: u64,
    bytes: u64,
    space: u64,
}

/// The entry of a listing, which says of some only that they aren't ordinary. Links can be
/// copied, and what is online only is refused by [`scan`].
fn observe(dir: &Dir, name: &OsStr, opaque: bool, shown: &Path) -> anyhow::Result<RenameStamp> {
    if opaque {
        return dir.0.inspect_rename(name).with_context(|| {
            let shown = shown.display();
            format!("{shown} is a special link or on an archive disk, which can't be copied")
        });
    }
    Ok(RenameStamp {
        stamp: dir.0.observe_entry(name)?,
        reparse_tag: None,
    })
}

/// What the target's format allows.
#[derive(Clone, Copy)]
struct Limits {
    /// Files take whole clusters of this size.
    unit: u64,
    longest: Option<u64>,
    links: bool,
    named_streams: bool,
    /// The volume, if a copy of a file on it shares its blocks there and takes no space.
    shares: Option<[u8; 16]>,
}

/// Count what a copy will hold, and refuse what can't be copied before anything is written.
fn scan(
    parent: &Dir,
    name: &OsStr,
    proof: Proof,
    limits: Limits,
    depth: usize,
    tally: &mut Tally,
    report: &mut dyn FnMut(JobProgress) -> io::Result<()>,
) -> anyhow::Result<()> {
    ensure!(depth < MAX_DEPTH, "The folders in it go too deep");
    tally.entries += 1;
    if proof.reparse_tag.is_some() {
        let shown = Path::new(name).display();
        ensure!(
            limits.links && !proof.in_place,
            "{shown} is a link, which can't be copied to or from this disk or share"
        );
        (parent.0.link_data(name, proof.stamp()))
            .with_context(|| format!("The link {shown} can't be copied"))?;
        return Ok(());
    }
    ensure!(
        proof.attributes & NOT_HERE == 0,
        "{} is online only. Download it first",
        Path::new(name).display()
    );
    tally.bytes = tally.bytes.saturating_add(proof.len_of_file());
    if let Some(longest) = limits.longest {
        ensure!(
            proof.len_of_file() <= longest,
            "{} is larger than 4 GB, which this disk's format (FAT32) can't hold. exFAT can",
            Path::new(name).display()
        );
    }
    let shared = proof.len_of_file() >= SHARED_FROM && limits.shares == Some(proof.volume);
    let mut clusters = match shared {
        true => 1,
        false => proof.len_of_file().div_ceil(limits.unit).max(1),
    };
    if limits.named_streams && !proof.directory {
        let source = CheckedFile {
            parent: &parent.0,
            name,
            observed: proof.stamp().stamp,
        };
        for length in source.named_stream_lengths()? {
            clusters = clusters.saturating_add(length.div_ceil(limits.unit));
        }
    }
    tally.space = tally
        .space
        .saturating_add(clusters.saturating_mul(limits.unit));
    report(JobProgress::Planning {
        entries: tally.entries,
        bytes: tally.bytes,
    })?;
    if proof.directory {
        let dir = listing(parent, name, proof)?;
        for child in dir.0.attribute_children(MAX_CHILDREN)? {
            let shown = Path::new(name).join(&child.name);
            let stamp = observe(&dir, &child.name, child.opaque, &shown)?;
            scan(
                &dir,
                &child.name,
                Proof::capture(stamp)?,
                limits,
                depth + 1,
                tally,
                report,
            )?;
        }
    }
    Ok(())
}

struct Copier<'a> {
    index: usize,
    flush: Flush,
    report: &'a mut dyn FnMut(JobProgress) -> io::Result<()>,
    bytes: u64,
    /// Every entry of the original as it was copied, by its path below the item.
    copied: Vec<(PathBuf, Proof)>,
    lost: Lost,
}

impl Copier<'_> {
    /// Copy one entry and all in it. `below` is its path in the item, `shown` the same for people.
    fn copy(
        &mut self,
        (from, name, seen): (&Dir, &OsStr, RenameStamp),
        (to, new): (&Dir, &OsStr),
        below: &Path,
        shown: &Path,
    ) -> anyhow::Result<()> {
        let index = self.index;
        let stamp = seen.stamp;
        (self.report)(JobProgress::Entering {
            index,
            path: shown.to_owned(),
            file: !stamp.directory,
        })?;
        let proof = Proof::capture(seen)?;
        if seen.reparse_tag.is_some() {
            to.0.copy_link_from(&from.0, name, seen, new)
                .with_context(|| format!("Copying the link {}", shown.display()))?;
            self.copied.push((below.to_owned(), proof));
            return Ok(());
        }
        if !stamp.directory {
            let before = self.bytes;
            let report = &mut *self.report;
            let copy = to
                .copy_regular_with(from, name, stamp, new, self.flush, |count| {
                    report(JobProgress::Copying {
                        index,
                        bytes: before.saturating_add(count),
                    })
                })
                .map_err(|error| match error {
                    CopyError::Io(error) => anyhow::Error::from(error),
                    other => other.into(),
                })
                .with_context(|| format!("Copying {}", shown.display()))?;
            self.bytes = before.saturating_add(stamp.len);
            self.lost.add(&copy.differences);
            self.lost.unconfirmed |= copy.file.flush_status() != FlushStatus::Acknowledged;
            self.copied.push((below.to_owned(), proof));
            return Ok(());
        }
        let source = listing(from, name, proof)?;
        let made = to.claim_folder(new)?;
        for child in source.0.attribute_children(MAX_CHILDREN)? {
            let shown = shown.join(&child.name);
            let stamp = observe(&source, &child.name, child.opaque, &shown)?;
            self.copy(
                (&source, &child.name, stamp),
                (&made, &child.name),
                &below.join(&child.name),
                &shown,
            )?;
        }
        self.lost.unconfirmed |= made.flush_namespace()? != FlushStatus::Acknowledged;
        drop(made);
        self.lost.add(&to.0.finish_directory_copy(new, &source.0)?);
        self.copied.push((below.to_owned(), proof));
        Ok(())
    }
}

/// Every entry in `dir` was copied as it is now.
fn verify(
    dir: &Dir,
    below: &Path,
    copied: &BTreeMap<PathBuf, Proof>,
    seen: &mut usize,
    depth: usize,
) -> anyhow::Result<()> {
    ensure!(depth < MAX_DEPTH, "The folders in it go too deep");
    for child in dir.0.attribute_children(MAX_CHILDREN)? {
        let path = below.join(&child.name);
        let known = copied
            .get(&path)
            .with_context(|| format!("{} was added", path.display()))?;
        *seen += 1;
        if known.directory && child.directory && !child.opaque {
            let list = listing(dir, &child.name, *known)?;
            verify(&list, &path, copied, seen, depth + 1)?;
        } else {
            let live = Proof::capture(observe(dir, &child.name, child.opaque, &path)?)?;
            let same = if known.in_place {
                known.same_after_move(live)
                    && (known.len, known.modified, known.attributes)
                        == (live.len, live.modified, live.attributes)
            } else {
                live == *known
            };
            ensure!(same, "{} changed", path.display());
        }
    }
    Ok(())
}

/// This entry of an original was copied, and is still what it was then.
fn still_as_copied(copied: &BTreeMap<PathBuf, Proof>, path: &Path, stamp: Stamp) -> io::Result<()> {
    let refuse = |what| {
        let name = match path.file_name() {
            Some(_) => path.display().to_string(),
            None => "The original".into(),
        };
        Err(io::Error::other(format!("{name} {what}")))
    };
    let Some(known) = copied.get(path) else {
        return refuse("was added after the copy. It is kept");
    };
    let live = Proof::capture(RenameStamp {
        stamp,
        reparse_tag: known.reparse_tag,
    })?;
    // Its change date moves as well when another hard link to the same file goes, and a folder's
    // dates when anything in it does.
    let same = known.same_after_move(live)
        && (known.directory && known.reparse_tag.is_none()
            || (known.len, known.modified, known.attributes)
                == (live.len, live.modified, live.attributes));
    if same {
        Ok(())
    } else {
        refuse("changed after the copy. It is kept")
    }
}

/// Remove one of our own entries from a stage.
fn clear(stage: &Dir, name: &str) -> anyhow::Result<()> {
    let name = OsStr::new(name);
    let stamp = match stage.0.inspect_delete_entry(name) {
        Ok(stamp) => stamp,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    stage
        .0
        .delete_confirmed(name, stamp, ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))
        .map_err(|failure| failure.source)?;
    Ok(())
}

/// `Report.pdf` and 2 make `Report (2).pdf`; `.tar.gz` and its kind stay together. A name that
/// gets too long loses the end of its stem.
fn numbered(name: &OsStr, count: usize) -> OsString {
    const LIMIT: usize = 255;
    let units: Vec<u16> = name.encode_wide().collect();
    let dot = u16::from(b'.');
    let ends = |suffix: &str| {
        let tail = units.len().checked_sub(suffix.len())?;
        let same = (units[tail..].iter().zip(suffix.bytes())).all(|(&unit, byte)| {
            u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte))
        });
        (tail > 0 && same).then_some(tail)
    };
    let cut = [
        ".tar.gz",
        ".tar.xz",
        ".tar.zst",
        ".tar.bz2",
        ".tar.lz",
        ".tar.lzma",
    ]
    .into_iter()
    .find_map(ends)
    .or_else(|| (units.iter().rposition(|&unit| unit == dot)).filter(|&at| at > 0))
    .unwrap_or(units.len());
    let number: Vec<u16> = format!(" ({count})").encode_utf16().collect();
    let room = LIMIT.saturating_sub(number.len() + units.len() - cut);
    let mut end = cut.min(room);
    // Not between the halves of one character.
    if end < cut && end > 0 && (0xd800..0xdc00).contains(&units[end - 1]) {
        end -= 1;
    }
    let mut out = units[..end].to_vec();
    out.extend(number);
    out.extend_from_slice(&units[cut..]);
    OsString::from_wide(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discard_keeps_a_staged_copy_when_the_original_is_gone() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("file.bin");
        let payload = b"contents only in the stage after the source is removed";
        fs::write(&source, payload)?;
        let destination = scratch.path().join("destination");
        fs::create_dir(&destination)?;
        let jobs = scratch.path().join("jobs");
        let mut job = Job::create(
            &jobs,
            std::slice::from_ref(&source),
            &destination,
            Transfer::Copy,
            |_| Ok(()),
        )?;
        job.run(|event| match event {
            JobProgress::Ready { .. } => Err(io::ErrorKind::Interrupted.into()),
            _ => Ok(()),
        })
        .expect_err("stop with an unpublished copy");
        let journal = job.path().to_owned();
        let stage = job.stage_path(0, Side::Target).join(ITEM);
        fs::remove_file(source)?;
        drop(job);

        let mut job = Job::open(&journal)?;
        assert!(job.skip(0).unwrap_err().to_string().contains("was kept"));
        assert!(job.discard().unwrap_err().to_string().contains("was kept"));
        assert_eq!(fs::read(&stage)?, payload);
        assert_eq!(job.run(|_| Ok(()))?.completed, 1);
        assert_eq!(fs::read(destination.join("file.bin"))?, payload);
        Ok(())
    }

    #[test]
    fn resume_budgets_a_missing_stage_but_not_a_copy_that_already_landed() -> anyhow::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("file.bin");
        let payload = vec![0x5a; 32 * 1024];
        fs::write(&source, &payload)?;
        let destination = scratch.path().join("destination");
        fs::create_dir(&destination)?;
        let jobs = scratch.path().join("jobs");
        let mut job = Job::create(&jobs, &[source], &destination, Transfer::Copy, |_| Ok(()))?;
        let target = job.plan.target.open()?;
        let planned = job.plan.items[0].space;
        assert!(planned >= payload.len() as u64);

        job.run(|event| match event {
            JobProgress::Ready { .. } => Err(io::ErrorKind::Interrupted.into()),
            _ => Ok(()),
        })
        .expect_err("stop just before publication");
        let journal = job.path().to_owned();
        let stage = job.stage_path(0, Side::Target).join(ITEM);
        assert!(stage.is_file());
        assert_eq!(job.space_needed(&target), 0, "the intact copy is ready");
        drop(job);

        fs::remove_file(&stage)?;
        let mut job = Job::open(&journal)?;
        assert_eq!(
            job.space_needed(&target),
            planned,
            "the journal's staged copy is gone"
        );
        assert!(!stage.exists() && !destination.join("file.bin").exists());

        job.run(|event| match event {
            JobProgress::Published { .. } => Err(io::ErrorKind::Interrupted.into()),
            _ => Ok(()),
        })
        .expect_err("stop after the rename and before recording it");
        drop(job);

        let mut job = Job::open(&journal)?;
        assert_eq!(
            job.space_needed(&target),
            0,
            "the staged copy already has its final name"
        );
        let outcome = job.run(|_| Ok(()))?;
        assert!(outcome.errors.is_empty());
        assert_eq!(outcome.completed, 1);
        assert_eq!(fs::read(destination.join("file.bin"))?, payload);
        Ok(())
    }

    #[test]
    fn planning_budgets_each_named_stream_only_if_the_destination_keeps_it() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        fs::write(folder.path().join("data"), b"main")?;
        fs::write(folder.path().join("data:Zone.Identifier"), b"mark")?;
        fs::write(folder.path().join("data:notes"), b"notes")?;
        fs::write(folder.path().join("data:empty"), b"")?;
        let dir = Dir::open_shown(folder.path())?;
        let name = OsStr::new("data");
        let proof = Proof::capture(look(&dir, name)?.context("missing fixture")?)?;
        let mut limits = Limits {
            unit: 4096,
            longest: None,
            links: false,
            named_streams: true,
            shares: None,
        };
        let mut with_streams = Tally::default();
        scan(&dir, name, proof, limits, 0, &mut with_streams, &mut |_| {
            Ok(())
        })?;
        assert_eq!(with_streams.space, 3 * limits.unit);
        assert_eq!(with_streams.bytes, 4);

        limits.named_streams = false;
        let mut without_streams = Tally::default();
        scan(
            &dir,
            name,
            proof,
            limits,
            0,
            &mut without_streams,
            &mut |_| Ok(()),
        )?;
        assert_eq!(without_streams.space, limits.unit);
        assert_eq!(without_streams.bytes, 4);
        Ok(())
    }

    #[test]
    fn numbered_names_keep_their_type_and_fit() {
        let name = |name: &str| numbered(OsStr::new(name), 2).into_string().unwrap();
        assert_eq!(name("Report.PDF"), "Report (2).PDF");
        assert_eq!(name("a.tar.gz"), "a (2).tar.gz");
        assert_eq!(name(".gitignore"), ".gitignore (2)");
        assert_eq!(name("Makefile"), "Makefile (2)");
        let long = name(&format!("{}.txt", "x".repeat(251)));
        assert_eq!(long.len(), 255);
        assert!(long.ends_with("x (2).txt"));
        let pair = name(&format!("{}😀😀.txt", "x".repeat(246)));
        assert!(pair.ends_with("x (2).txt") || pair.ends_with("😀 (2).txt"));
    }

    #[test]
    fn a_windows_date_becomes_a_system_date() {
        let mut proof = Proof {
            volume: [1; 16],
            serial: 1,
            id: [1; 16],
            len: 5,
            created: 1,
            modified: 116_444_736_000_000_000 + 10_000_000,
            changed: 1,
            attributes: 0x20,
            directory: false,
            reparse_tag: None,
            in_place: false,
        };
        let details = EntryDetails::from(proof);
        assert_eq!(details.size, Some(5));
        assert_eq!(
            details.modified,
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
        );
        proof.modified -= 20_000_000;
        assert_eq!(
            EntryDetails::from(proof).modified,
            Some(SystemTime::UNIX_EPOCH - Duration::from_secs(1))
        );
    }
}
