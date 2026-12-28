//! WIN-O10. Journal metadata-only edits without traversing links or writing Windows ACLs.

use super::{Dir, PinnedDir};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};
use xx_core::{path_codec, windows_path::validate_new_name};
pub use xx_winapi::directory::attributes::{AttributePatch, EditableAttribute};
use xx_winapi::{
    directory::{Directory, attributes::AttributeChild},
    file_identity::{FileId, RecheckError, Reliability, Stamp, valid_component},
};

const FORMAT: &str = "windows_attributes_v1";
const MAX_ITEMS: usize = 250_000;
const MAX_JOURNAL: u64 = 128 * 1024 * 1024;
const MAX_ERROR: usize = 1024;

#[derive(Debug, Clone)]
pub struct AttributeFailure {
    pub index: usize,
    pub path: PathBuf,
    pub error: String,
    pub win32_code: Option<i32>,
}

#[derive(Debug, Default)]
pub struct AttributeOutcome {
    /// Entries whose selected bits were confirmed, including no-ops and recovered writes.
    pub applied: usize,
    pub skipped: usize,
    pub opaque: usize,
    pub failed: Vec<AttributeFailure>,
    pub finished: bool,
    pub discarded: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttributeCheckpoint {
    Before {
        index: usize,
    },
    /// Windows accepted the write. The Done record has not yet been appended.
    Applied {
        index: usize,
    },
}

pub struct AttributeJob {
    journal: File,
    plan: Plan,
    patch: AttributePatch,
    states: Vec<State>,
    ending: Option<Ending>,
    poisoned: bool,
}

#[derive(Debug)]
pub struct PendingAttributeJob {
    pub name: String,
    pub root_hint: PathBuf,
    pub items: usize,
    pub outcome: AttributeOutcome,
}

#[derive(Debug, Default)]
pub struct AttributeJobs {
    pub pending: Vec<PendingAttributeJob>,
    /// An active writer or damaged job is reported separately, never treated as finished.
    pub unavailable: Vec<(String, io::Error)>,
}

pub fn pending_attribute_jobs(jobs: &Dir) -> io::Result<AttributeJobs> {
    let mut result = AttributeJobs::default();
    let listing = jobs.0.metadata_listing()?;
    for entry in listing.attribute_children(MAX_ITEMS)? {
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        if entry.opaque || entry.directory || validate_job_name(name).is_err() {
            continue;
        }
        match AttributeJob::open(jobs, name) {
            Ok(job) if job.ending.is_none() => result.pending.push(PendingAttributeJob {
                name: name.to_owned(),
                root_hint: job.root_hint(),
                items: job.item_count(),
                outcome: job.outcome(),
            }),
            Ok(_) => (),
            Err(error) => result.unavailable.push((name.to_owned(), error)),
        }
    }
    Ok(result)
}

impl AttributeJob {
    /// Inspect the selected tree read-only and sync its complete snapshot before editing.
    /// The caller provides a dedicated, application-owned directory for the journal.
    pub fn create(
        jobs: &Dir,
        job_name: &str,
        parent: &Dir,
        name: &OsStr,
        patch: AttributePatch,
    ) -> io::Result<Self> {
        validate_job_name(job_name)?;
        let plan = capture(parent, name, patch)?;
        plan.validate()?;
        let bytes = line(&plan)?;
        if bytes.len() as u64 > MAX_JOURNAL {
            return Err(invalid(
                "Windows attribute plan exceeds the journal size limit",
            ));
        }
        let mut journal = jobs.0.open_journal(OsStr::new(job_name), true)?;
        journal.write_all(&bytes)?;
        journal.sync_all()?;
        let states = vec![State::Pending; plan.items.len()];
        Ok(Self {
            journal,
            plan,
            patch,
            states,
            ending: None,
            poisoned: false,
        })
    }

    /// Recover the complete prefix, refusing damaged complete records and trimming only
    /// a torn final record. No target is inspected or modified until run/retry is called.
    pub fn open(jobs: &Dir, job_name: &str) -> io::Result<Self> {
        validate_job_name(job_name)?;
        let mut journal = jobs.0.open_journal(OsStr::new(job_name), false)?;
        let mut bytes = Vec::new();
        (&mut journal)
            .take(MAX_JOURNAL + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_JOURNAL {
            return Err(invalid("Windows attribute journal exceeds its size limit"));
        }
        let end = bytes
            .iter()
            .rposition(|&byte| byte == b'\n')
            .ok_or_else(|| invalid("Missing complete Windows attribute plan"))?;
        let mut records = bytes[..end].split(|&byte| byte == b'\n');
        let plan: Plan = parse(records.next().expect("complete first record"))?;
        let patch = plan.validate()?;
        let states = vec![State::Pending; plan.items.len()];
        let mut job = Self {
            journal,
            plan,
            patch,
            states,
            ending: None,
            poisoned: false,
        };
        for record in records {
            let record = parse(record)?;
            job.validate_record(&record)?;
            job.apply_record(record);
        }
        let valid = (end + 1) as u64;
        if bytes.len() as u64 != valid {
            job.journal.set_len(valid)?;
            job.journal.sync_data()?;
        }
        job.journal.seek(SeekFrom::Start(valid))?;
        Ok(job)
    }

    /// Where the item was when the job was made.
    pub fn root_hint(&self) -> PathBuf {
        self.plan.parent.path.join(&self.plan.items[0].name)
    }

    pub fn item_count(&self) -> usize {
        self.plan.items.len()
    }

    pub fn outcome(&self) -> AttributeOutcome {
        let mut outcome = AttributeOutcome {
            opaque: self.plan.opaque,
            finished: self.ending.is_some(),
            discarded: self.ending == Some(Ending::Discarded),
            ..AttributeOutcome::default()
        };
        for (index, state) in self.states.iter().enumerate() {
            match state {
                State::Pending => (),
                State::Done => outcome.applied += 1,
                State::Skipped => outcome.skipped += 1,
                State::Failed(failure) => outcome.failed.push(AttributeFailure {
                    index,
                    path: self.plan.relative(index),
                    error: failure.error.clone(),
                    win32_code: failure.win32_code,
                }),
            }
        }
        outcome
    }

    pub fn run(
        &mut self,
        mut checkpoint: impl FnMut(AttributeCheckpoint) -> io::Result<()>,
    ) -> io::Result<AttributeOutcome> {
        self.check_writer()?;
        if self.ending.is_none() {
            let parent = self.open_checked_root_parent()?;
            for index in 0..self.states.len() {
                if self.states[index] != State::Pending {
                    continue;
                }
                checkpoint(AttributeCheckpoint::Before { index })?;
                let item = &self.plan.items[index];
                let result = self.plan.with_parent(&parent, index, |directory| {
                    directory.update_attributes(&item.name, self.patch, item.before, |stamp| {
                        item.identity.check(stamp)
                    })
                });
                match result {
                    Ok(mutated) => {
                        if mutated {
                            checkpoint(AttributeCheckpoint::Applied { index })?;
                        }
                        self.record(Record::Done { index })?;
                    }
                    Err(error) => self.record(Record::Failed {
                        index,
                        failure: Failure::from_error(error),
                    })?,
                }
            }
            self.finish_if_done()?;
        }
        Ok(self.outcome())
    }

    /// Explicitly accept the current targeted bits of the same object. Never adopt
    /// another object at the old name, even during Retry.
    pub fn retry(&mut self, index: usize) -> io::Result<()> {
        self.check_writer()?;
        if self.ending.is_some() || !matches!(self.states.get(index), Some(State::Failed(_))) {
            return Err(invalid("Only an unresolved failure can be retried"));
        }
        let root_parent = self.open_checked_root_parent()?;
        let item = &self.plan.items[index];
        let observed = self.plan.with_parent(&root_parent, index, |directory| {
            let stamp = directory.observe_attributes(&item.name)?;
            item.identity.check(stamp)?;
            Ok(self.patch.observed(stamp))
        })?;
        self.record(Record::Retry { index, observed })
    }

    pub fn skip(&mut self, index: usize) -> io::Result<()> {
        self.record(Record::Skipped { index })?;
        self.finish_if_done()
    }

    pub fn discard(&mut self) -> io::Result<()> {
        self.record(Record::Discarded)
    }

    fn open_checked_root_parent(&self) -> io::Result<Dir> {
        let parent = self.plan.parent.open()?;
        let root = &self.plan.items[0];
        root.identity
            .check(parent.0.observe_attributes(&root.name)?)?;
        Ok(parent)
    }

    fn finish_if_done(&mut self) -> io::Result<()> {
        if self.ending.is_none() && self.all_resolved() {
            self.record(Record::Finished)?;
        }
        Ok(())
    }

    fn all_resolved(&self) -> bool {
        self.states
            .iter()
            .all(|state| matches!(state, State::Done | State::Skipped))
    }

    fn check_writer(&self) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other(
                "Reopen the interrupted Windows attribute journal before continuing",
            ));
        }
        Ok(())
    }

    fn validate_record(&self, record: &Record) -> io::Result<()> {
        let valid = self.ending.is_none()
            && match record {
                Record::Done { index } => matches!(self.states.get(*index), Some(State::Pending)),
                Record::Failed { index, failure } => {
                    matches!(self.states.get(*index), Some(State::Pending))
                        && !failure.error.is_empty()
                        && failure.error.len() <= MAX_ERROR
                }
                Record::Skipped { index } => {
                    matches!(
                        self.states.get(*index),
                        Some(State::Pending | State::Failed(_))
                    )
                }
                Record::Retry { index, observed } => {
                    matches!(self.states.get(*index), Some(State::Failed(_)))
                        && self.patch.validate_observed(
                            self.plan.items[*index].identity.directory,
                            *observed,
                        )
                }
                Record::Finished => self.all_resolved(),
                Record::Discarded => true,
            };
        if valid {
            Ok(())
        } else {
            Err(invalid("Invalid Windows attribute journal transition"))
        }
    }

    fn record(&mut self, record: Record) -> io::Result<()> {
        self.check_writer()?;
        self.validate_record(&record)?;
        let bytes = line(&record)?;
        if self
            .journal
            .stream_position()?
            .saturating_add(bytes.len() as u64)
            > MAX_JOURNAL
        {
            return Err(invalid("Windows attribute journal size limit reached"));
        }
        if let Err(error) = self
            .journal
            .write_all(&bytes)
            .and_then(|()| self.journal.sync_data())
        {
            self.poisoned = true;
            return Err(error);
        }
        self.apply_record(record);
        Ok(())
    }

    fn apply_record(&mut self, record: Record) {
        match record {
            Record::Done { index } => self.states[index] = State::Done,
            Record::Failed { index, failure } => self.states[index] = State::Failed(failure),
            Record::Skipped { index } => self.states[index] = State::Skipped,
            Record::Retry { index, observed } => {
                self.plan.items[index].before = observed;
                self.states[index] = State::Pending;
            }
            Record::Finished => self.ending = Some(Ending::Finished),
            Record::Discarded => self.ending = Some(Ending::Discarded),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ending {
    Finished,
    Discarded,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum State {
    Pending,
    Done,
    Skipped,
    Failed(Failure),
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Failure {
    error: String,
    win32_code: Option<i32>,
}

impl Failure {
    fn from_error(error: io::Error) -> Self {
        let mut text = error.to_string();
        text.truncate(text.floor_char_boundary(MAX_ERROR));
        if text.is_empty() {
            text = "Windows attribute update failed".into();
        }
        Self {
            error: text,
            win32_code: error.raw_os_error(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Done { index: usize },
    Failed { index: usize, failure: Failure },
    Skipped { index: usize },
    Retry { index: usize, observed: u32 },
    Finished,
    Discarded,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    format: String,
    parent: PinnedDir,
    mask: u32,
    desired: u32,
    items: Vec<Item>,
    opaque: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    parent: Option<usize>,
    #[serde(with = "coded_name")]
    name: OsString,
    identity: Identity,
    before: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    volume: [u8; 16],
    serial: u64,
    id: [u8; 16],
    created: i64,
    directory: bool,
    /// On FAT, exFAT or a share: see [`Reliability::InPlace`]. Nothing moves in this job, and an
    /// item that was moved since is refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    in_place: bool,
}

impl Identity {
    fn capture(stamp: Stamp) -> io::Result<Self> {
        if !stamp.delete_pending
            && stamp.reliability.is_tracked()
            && let (Some(volume), FileId::Full { serial, id }) = (stamp.volume_guid, stamp.file_id)
        {
            return Ok(Self {
                volume: volume.as_bytes(),
                serial,
                id,
                created: stamp.created,
                directory: stamp.directory,
                in_place: stamp.reliability == Reliability::InPlace,
            });
        }
        Err(io::Error::other(RecheckError::WeakIdentity))
    }

    fn check(self, stamp: Stamp) -> io::Result<()> {
        if Self::capture(stamp)? == self {
            Ok(())
        } else {
            Err(io::Error::other(RecheckError::Changed))
        }
    }
}

impl Plan {
    fn validate(&self) -> io::Result<AttributePatch> {
        let patch = AttributePatch::from_bits(self.mask, self.desired)?;
        if self.format != FORMAT
            || self.items.is_empty()
            || self.items.len().saturating_add(self.opaque) > MAX_ITEMS
        {
            return Err(invalid("Invalid Windows attribute plan"));
        }
        let mut siblings = HashSet::with_capacity(self.items.len());
        for (index, item) in self.items.iter().enumerate() {
            let parent_valid = match item.parent {
                None => index == 0,
                Some(parent) => parent < index && self.items[parent].identity.directory,
            };
            if !parent_valid
                || !valid_component(&item.name)
                || !siblings.insert((item.parent, &item.name))
                || item.identity.volume != self.parent.identity.volume_guid
                || item.identity.serial != self.parent.identity.volume_serial
                || item.identity.in_place != self.parent.identity.in_place
                || !item.identity.in_place
                    && (item.identity.id == [0; 16] || item.identity.created <= 0)
                || !patch.validate_observed(item.identity.directory, item.before)
            {
                return Err(invalid("Invalid Windows attribute plan item"));
            }
        }
        Ok(patch)
    }

    fn ancestors(&self, mut index: usize) -> Vec<usize> {
        let mut ancestors = Vec::new();
        while let Some(parent) = self.items[index].parent {
            ancestors.push(parent);
            index = parent;
        }
        ancestors
    }

    fn relative(&self, index: usize) -> PathBuf {
        let mut path = PathBuf::new();
        for relative in self.ancestors(index).into_iter().rev().chain([index]) {
            path.push(&self.items[relative].name);
        }
        path
    }

    fn with_parent<T>(
        &self,
        root: &Dir,
        index: usize,
        use_dir: impl FnOnce(&Directory) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut guards = Vec::new();
        for ancestor in self.ancestors(index).into_iter().rev() {
            let item = &self.items[ancestor];
            let parent = guards.last().unwrap_or(&root.0);
            guards.push(
                parent.open_attribute_directory(&item.name, |stamp| item.identity.check(stamp))?,
            );
        }
        use_dir(guards.last().unwrap_or(&root.0))
    }
}

fn capture(parent: &Dir, name: &OsStr, patch: AttributePatch) -> io::Result<Plan> {
    let pin = parent.pin()?;
    let stamp = parent.0.observe_attributes(name)?;
    let identity = Identity::capture(stamp)?;
    let mut items = vec![Item {
        parent: None,
        name: name.to_os_string(),
        identity,
        before: patch.observed(stamp),
    }];
    let mut opaque = 0;
    if stamp.directory {
        let root = parent
            .0
            .open_attribute_directory(name, |stamp| identity.check(stamp))?;
        let mut stack = vec![Frame::new(0, root, MAX_ITEMS - 1)?];
        while let Some(frame) = stack.last_mut() {
            let Some(child) = frame.children.next() else {
                stack.pop();
                continue;
            };
            if items.len() + opaque == MAX_ITEMS {
                return Err(invalid("Windows attribute job exceeds its item limit"));
            }
            if child.opaque {
                opaque += 1;
                continue;
            }
            let stamp = frame.directory.observe_attributes(&child.name)?;
            let next = Identity::capture(stamp)?;
            // Some exFAT and server listings leave the ID out.
            let unnumbered = next.in_place && child.id == [0; 16];
            if next.id != child.id && !unnumbered
                || next.directory != child.directory
                || next.volume != identity.volume
                || next.serial != identity.serial
            {
                return Err(io::Error::other(RecheckError::Changed));
            }
            let index = items.len();
            let directory = if child.directory {
                Some(
                    frame
                        .directory
                        .open_attribute_directory(&child.name, |stamp| next.check(stamp))?,
                )
            } else {
                None
            };
            items.push(Item {
                parent: Some(frame.index),
                name: child.name,
                identity: next,
                before: patch.observed(stamp),
            });
            if let Some(directory) = directory {
                stack.push(Frame::new(
                    index,
                    directory,
                    MAX_ITEMS - items.len() - opaque,
                )?);
            }
        }
    }
    let (mask, desired) = patch.bits();
    Ok(Plan {
        format: FORMAT.into(),
        parent: pin,
        mask,
        desired,
        items,
        opaque,
    })
}

struct Frame {
    index: usize,
    directory: Directory,
    children: std::vec::IntoIter<AttributeChild>,
}

impl Frame {
    fn new(index: usize, directory: Directory, limit: usize) -> io::Result<Self> {
        let children = directory.attribute_children(limit)?.into_iter();
        Ok(Self {
            index,
            directory,
            children,
        })
    }
}

fn validate_job_name(name: &str) -> io::Result<()> {
    if name
        .strip_prefix("attr-")
        .and_then(|suffix| suffix.strip_suffix(".jsonl"))
        .is_some_and(|key| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
        && validate_new_name(OsStr::new(name)).is_ok()
    {
        Ok(())
    } else {
        Err(invalid("Invalid Windows attribute job filename"))
    }
}

fn line(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

mod coded_name {
    use super::*;
    use serde::{Deserializer, Serializer, de, ser};

    pub fn serialize<S: Serializer>(name: &OsStr, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&path_codec::encode_text(name).map_err(ser::Error::custom)?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OsString, D::Error> {
        path_codec::decode_text(&String::deserialize(deserializer)?).map_err(de::Error::custom)
    }
}
