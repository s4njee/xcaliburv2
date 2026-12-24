//! WIN-O03. A single confirmed replacement implemented as two no-replace renames.
//! The journal is written in the caller's Windows jobs directory. Both the completed
//! stage and the displaced entry stay on the destination volume. The displaced entry
//! is retained as a recovery copy, not unlinked by the overwrite transaction.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xx_core::{path_codec, windows_path::validate_new_name};
use xx_winapi::{
    directory::validate_stage_name,
    file_identity::{FileId, MetadataHandle, Reliability, Stamp},
};

use super::durability::{Barrier, DurabilityReport, FinishedFile, Limitation};
use super::{Dir, DirectoryIdentity, PinnedDir, invalid_name};

pub const STAGED_ITEM: &str = "item";
pub const DISPLACED_ITEM: &str = "replaced";
const VERSION: u8 = 2;
const PLATFORM: &str = "windows";
const CODEC: &str = "xxp1";
const OPERATION: &str = "confirmed_overwrite";
const MAX_BYTES: u64 = 512 * 1024;

/// The destination and exact stamp shown to the user at the time of the offer.
/// Inspecting an offer is read-only. The caller must obtain confirmation separately.
#[derive(Debug)]
pub struct OverwriteOffer {
    target: PinnedDir,
    name: OsString,
    observed: Stamp,
}

impl OverwriteOffer {
    pub fn inspect(target: &Dir, name: &OsStr) -> io::Result<Self> {
        validate_new_name(name).map_err(invalid_name)?;
        let observed = target.open_entry(name)?.stamp()?;
        RecordedStamp::from_live(observed)?;
        Ok(Self {
            target: target.pin()?,
            name: name.to_owned(),
            observed,
        })
    }

    pub fn observed(&self) -> Stamp {
        self.observed
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Checkpoint {
    OldMoved,
    QuarantineRecorded,
    NewMoved,
    PublicationRecorded,
    RollbackRecorded,
    OldRestored,
    RestorationRecorded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completion {
    /// The new item was published. The old item is retained under `DISPLACED_ITEM`.
    Published,
    /// The old item is back at the original name. Rollback does not touch the staging payload.
    Restored,
}

/// A verified locator for the retained original. The name is a display/recovery hint. A
/// later caller must reopen and verify the object rather than trusting this pathname for I/O.
#[derive(Debug)]
pub struct RetainedOriginal {
    stage: PinnedDir,
    expected: RecordedStamp,
}

impl RetainedOriginal {
    pub fn path_hint(&self) -> PathBuf {
        self.stage.path.join(DISPLACED_ITEM)
    }

    pub fn open(&self) -> io::Result<MetadataHandle> {
        let handle = self.stage.open()?.open_entry(OsStr::new(DISPLACED_ITEM))?;
        exact(
            Some(handle.stamp()?),
            self.expected,
            "The retained original changed",
        )?;
        Ok(handle)
    }
}

#[derive(Debug)]
pub struct OverwriteJournal {
    file: File,
    plan: Plan,
    state: State,
    durability: DurabilityReport,
    valid_len: u64,
    torn_tail: bool,
    poisoned: bool,
}

impl OverwriteJournal {
    /// Call after explicit confirmation and after closing the staged data writers. Creates a
    /// fresh journal and syncs its intent before any rename. `job_id` selects a distinct ledger
    /// in the supplied private jobs directory, not a filename or path from the destination.
    pub fn begin_confirmed(
        jobs: &Dir,
        job_id: &str,
        offer: OverwriteOffer,
        stage: &Dir,
        stage_name: &str,
        ready: Stamp,
    ) -> io::Result<Self> {
        Self::begin(
            jobs,
            job_id,
            offer,
            stage,
            stage_name,
            Payload::Unverified(ready),
        )
    }

    /// Begin with the flush evidence produced by the original staging writer. The receipt's
    /// stamp must still match the actual staged item before any journal or rename is attempted.
    pub fn begin_confirmed_flushed(
        jobs: &Dir,
        job_id: &str,
        offer: OverwriteOffer,
        stage: &Dir,
        stage_name: &str,
        ready: &FinishedFile,
    ) -> io::Result<Self> {
        Self::begin(
            jobs,
            job_id,
            offer,
            stage,
            stage_name,
            Payload::Finished(ready),
        )
    }

    fn begin(
        jobs: &Dir,
        job_id: &str,
        offer: OverwriteOffer,
        stage: &Dir,
        stage_name: &str,
        payload: Payload<'_>,
    ) -> io::Result<Self> {
        let filename = journal_name(job_id)?;
        let ready = match payload {
            Payload::Unverified(stamp) => stamp,
            Payload::Finished(file) => file.stamp(),
        };
        validate_stage_name(stage_name)?;
        let target = offer.target.open()?;
        let stage_identity = DirectoryIdentity::checked(stage.stamp()?)?;
        if stage_identity
            != DirectoryIdentity::checked(target.open_dir(OsStr::new(stage_name))?.stamp()?)?
        {
            return Err(conflict("The staging directory changed"));
        }
        target.0.require_same_publication_volume(&stage.0)?;
        let mut plan = Plan {
            record: "plan".into(),
            version: VERSION,
            platform: PLATFORM.into(),
            path_codec: CODEC.into(),
            operation: OPERATION.into(),
            target: offer.target,
            stage_name: encode(OsStr::new(stage_name))?,
            stage_identity,
            destination: encode(&offer.name)?,
            old: RecordedStamp::from_live(offer.observed)?,
            ready: RecordedStamp::from_live(ready)?,
            durability: None,
        };
        plan.validate()?;
        let snapshot = Snapshot::read(&plan, &target, stage)?;
        snapshot.require_initial(&plan)?;
        let mut durability = DurabilityReport::new();
        match payload {
            Payload::Finished(file) => durability.note(Barrier::FileData, file.flush_status()),
            Payload::Unverified(stamp) if stamp.directory => {
                durability.limit(Barrier::FileData, Limitation::TreePayloadNotVerified)
            }
            Payload::Unverified(_) => {
                durability.limit(Barrier::FileData, Limitation::WriteHandleNotFlushed)
            }
        }
        let namespace = flush_parents(&target, stage)?;
        durability.extend(Some(&namespace));
        let mut file = jobs.0.open_journal(OsStr::new(&filename), true)?;
        durability.note(Barrier::JournalDirectory, jobs.flush_namespace()?);
        plan.durability = Some(durability.clone());
        let valid_len = write_line(&mut file, &plan)?;
        Ok(Self {
            file,
            plan,
            state: State::Prepared,
            durability,
            valid_len,
            torn_tail: false,
            poisoned: false,
        })
    }

    /// Lock and validate a saved journal before resolving any of its filesystem locators.
    pub fn open(jobs: &Dir, job_id: &str) -> io::Result<Self> {
        let filename = journal_name(job_id)?;
        let mut file = jobs.0.open_journal(OsStr::new(&filename), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(invalid("Windows overwrite journal is too large"));
        }
        let valid_len = bytes
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |n| n + 1);
        if valid_len == 0 {
            return Err(invalid("Windows overwrite journal has no complete plan"));
        }
        let mut lines = bytes[..valid_len - 1].split(|&byte| byte == b'\n');
        let first = lines
            .next()
            .expect("the complete prefix contains a plan line");
        let header: Header = serde_json::from_slice(first).map_err(format_error)?;
        header.validate()?;
        let plan: Plan = serde_json::from_slice(first).map_err(format_error)?;
        plan.validate()?;
        let mut state = State::Prepared;
        let mut durability = DurabilityReport::new();
        durability.extend(plan.durability.as_ref());
        for line in lines {
            let record: Record = serde_json::from_slice(line).map_err(format_error)?;
            state = state.after(&plan, &record)?;
            record.note_durability(&mut durability);
        }
        Ok(Self {
            file,
            plan,
            state,
            durability,
            valid_len: valid_len as u64,
            torn_tail: bytes.len() != valid_len,
            poisoned: false,
        })
    }

    pub fn resume(&mut self) -> io::Result<Completion> {
        self.recover(|_| Ok(()))
    }

    /// Windows acknowledgements and limitations for the completed checkpoints so far.
    /// A pending or failed transaction is not a finished, durable operation.
    pub fn durability(&self) -> &DurabilityReport {
        &self.durability
    }

    pub fn retained_original(&self) -> io::Result<Option<RetainedOriginal>> {
        self.ensure_usable()?;
        let State::Published(expected) = self.state else {
            return Ok(None);
        };
        let (_, stage) = self.parents()?;
        let backup = RetainedOriginal {
            stage: stage.pin()?,
            expected,
        };
        backup.open()?;
        Ok(Some(backup))
    }

    /// Report mutation and synced-record boundaries separately. Returning from a callback
    /// with an error stops at a recoverable checkpoint without automatically rolling back.
    pub fn recover(
        &mut self,
        mut report: impl FnMut(Checkpoint) -> io::Result<()>,
    ) -> io::Result<Completion> {
        self.ensure_usable()?;
        loop {
            match self.state {
                State::Published(_) => return Ok(Completion::Published),
                State::Restored => return Ok(Completion::Restored),
                State::Cancelling(aside) => {
                    self.restore(aside, &mut report)?;
                }
                State::Prepared => {
                    let (target, stage) = self.parents()?;
                    let mut snapshot = Snapshot::read(&self.plan, &target, &stage)?;
                    snapshot.require_ready(&self.plan)?;
                    if snapshot.aside.is_none() {
                        let old = exact(
                            snapshot.destination,
                            self.plan.old,
                            "The confirmed destination changed",
                        )?;
                        stage.publish_from(
                            &target,
                            &self.plan.destination_name()?,
                            old,
                            OsStr::new(DISPLACED_ITEM),
                        )?;
                        report(Checkpoint::OldMoved)?;
                        snapshot = Snapshot::read(&self.plan, &target, &stage)?;
                    }
                    if snapshot.destination.is_some() {
                        return Err(conflict(
                            "The destination is occupied. The staged item and any backup were retained",
                        ));
                    }
                    let aside = moved(
                        snapshot.aside,
                        self.plan.old,
                        "The displaced entry is missing or changed",
                    )?;
                    self.append(Record::Quarantined {
                        old: aside,
                        durability: Some(flush_parents(&target, &stage)?),
                    })?;
                    report(Checkpoint::QuarantineRecorded)?;
                }
                State::Quarantined(aside) => {
                    let (target, stage) = self.parents()?;
                    let mut snapshot = Snapshot::read(&self.plan, &target, &stage)?;
                    exact(snapshot.aside, aside, "The quarantined original changed")?;
                    if snapshot.staged.is_some() {
                        if snapshot.destination.is_some() {
                            return Err(conflict(
                                "The destination is occupied. Both entries were retained",
                            ));
                        }
                        let ready = snapshot.require_ready(&self.plan)?;
                        target.publish_from(
                            &stage,
                            OsStr::new(STAGED_ITEM),
                            ready,
                            &self.plan.destination_name()?,
                        )?;
                        report(Checkpoint::NewMoved)?;
                        snapshot = Snapshot::read(&self.plan, &target, &stage)?;
                    }
                    exact(snapshot.aside, aside, "The quarantined original changed")?;
                    if snapshot.staged.is_some() {
                        return Err(conflict("The staging name is occupied after publication"));
                    }
                    let missing = "The published entry is missing or changed";
                    let new = RecordedStamp::from_live(
                        snapshot.destination.ok_or_else(|| conflict(missing))?,
                    )?;
                    if !self.plan.matches_published(new) {
                        return Err(conflict(missing));
                    }
                    self.append(Record::Published {
                        new,
                        durability: Some(flush_parents(&target, &stage)?),
                    })?;
                    report(Checkpoint::PublicationRecorded)?;
                }
            }
        }
    }

    /// Restore a confirmed original without touching or requiring the staged payload. Never
    /// remove an intervening entry. After publication, recover to finish recording it.
    pub fn rollback(
        &mut self,
        mut report: impl FnMut(Checkpoint) -> io::Result<()>,
    ) -> io::Result<Completion> {
        self.ensure_usable()?;
        match self.state {
            State::Published(_) => return Err(conflict("Replacement was already published")),
            State::Restored => return Ok(Completion::Restored),
            State::Cancelling(_) => return self.recover(report),
            State::Prepared | State::Quarantined(_) => (),
        }
        let (target, stage) = self.parents()?;
        let destination = observe(&target, &self.plan.destination_name()?)?;
        let backup = observe(&stage, OsStr::new(DISPLACED_ITEM))?;
        let aside = match self.state {
            State::Prepared if backup.is_none() => {
                exact(
                    destination,
                    self.plan.old,
                    "The confirmed destination changed",
                )?;
                None
            }
            State::Prepared => Some(moved(backup, self.plan.old, "The displaced entry changed")?),
            State::Quarantined(aside) => {
                exact(backup, aside, "The quarantined original changed")?;
                Some(aside)
            }
            _ => unreachable!("handled closed or cancelling journal above"),
        };
        if aside.is_some() && destination.is_some() {
            return Err(conflict(
                "The destination is occupied. The old item is still in quarantine",
            ));
        }
        self.append(Record::Cancelling { aside })?;
        report(Checkpoint::RollbackRecorded)?;
        self.recover(report)
    }

    fn restore(
        &mut self,
        aside: Option<RecordedStamp>,
        report: &mut impl FnMut(Checkpoint) -> io::Result<()>,
    ) -> io::Result<()> {
        let (target, stage) = self.parents()?;
        let destination_name = self.plan.destination_name()?;
        let backup_name = OsStr::new(DISPLACED_ITEM);
        let mut destination = observe(&target, &destination_name)?;
        let mut backup = observe(&stage, backup_name)?;
        let restored = if let Some(aside) = aside {
            if backup.is_some() {
                if destination.is_some() {
                    return Err(conflict(
                        "The destination is occupied. The old item is still in quarantine",
                    ));
                }
                let old = exact(backup, aside, "The quarantined original changed")?;
                target.publish_from(&stage, backup_name, old, &destination_name)?;
                report(Checkpoint::OldRestored)?;
                destination = observe(&target, &destination_name)?;
                backup = observe(&stage, backup_name)?;
            }
            if backup.is_some() {
                return Err(conflict(
                    "The quarantine name is occupied after restoration",
                ));
            }
            moved(
                destination,
                aside,
                "The restored entry is missing or changed",
            )?
        } else {
            if backup.is_some() {
                return Err(conflict("Unexpected quarantine entry while cancelling"));
            }
            RecordedStamp::from_live(exact(
                destination,
                self.plan.old,
                "The confirmed destination changed",
            )?)?
        };
        self.append(Record::Restored {
            old: restored,
            durability: Some(flush_parents(&target, &stage)?),
        })?;
        report(Checkpoint::RestorationRecorded)
    }

    fn parents(&self) -> io::Result<(Dir, Dir)> {
        let target = self.plan.target.open()?;
        let stage_name = decode(&self.plan.stage_name)?;
        let stage = target.open_dir(&stage_name)?;
        if DirectoryIdentity::checked(stage.stamp()?)? != self.plan.stage_identity {
            return Err(conflict("The staging directory changed"));
        }
        Ok((target, stage))
    }

    fn ensure_usable(&self) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other(
                "Journal write failed. Reopen the journal before continuing",
            ));
        }
        Ok(())
    }

    fn append(&mut self, record: Record) -> io::Result<()> {
        let next = self.state.after(&self.plan, &record)?;
        // A failed write/flush can have changed the file. Do not retry on stale in-memory state.
        self.poisoned = true;
        if self.torn_tail {
            self.file.set_len(self.valid_len)?;
        }
        self.file.seek(SeekFrom::Start(self.valid_len))?;
        self.valid_len += write_line(&mut self.file, &record)?;
        self.torn_tail = false;
        self.state = next;
        record.note_durability(&mut self.durability);
        self.poisoned = false;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Payload<'a> {
    Unverified(Stamp),
    Finished(&'a FinishedFile),
}

#[derive(Debug)]
struct Snapshot {
    destination: Option<Stamp>,
    staged: Option<Stamp>,
    aside: Option<Stamp>,
}

impl Snapshot {
    fn read(plan: &Plan, target: &Dir, stage: &Dir) -> io::Result<Self> {
        Ok(Self {
            destination: observe(target, &plan.destination_name()?)?,
            staged: observe(stage, OsStr::new(STAGED_ITEM))?,
            aside: observe(stage, OsStr::new(DISPLACED_ITEM))?,
        })
    }

    fn require_ready(&self, plan: &Plan) -> io::Result<Stamp> {
        exact(
            self.staged,
            plan.ready,
            "The staged replacement is missing or changed",
        )
    }

    fn require_initial(&self, plan: &Plan) -> io::Result<()> {
        self.require_ready(plan)?;
        exact(
            self.destination,
            plan.old,
            "The confirmed destination changed",
        )?;
        if self.aside.is_some() {
            return Err(conflict("The quarantine name is already occupied"));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Header {
    record: String,
    version: u8,
    platform: String,
    path_codec: String,
    operation: String,
}

impl Header {
    fn validate(&self) -> io::Result<()> {
        if self.record != "plan"
            || self.version != VERSION
            || self.platform != PLATFORM
            || self.path_codec != CODEC
            || self.operation != OPERATION
        {
            return Err(invalid("Unrecognized Windows overwrite journal format"));
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    record: String,
    version: u8,
    platform: String,
    path_codec: String,
    operation: String,
    target: PinnedDir,
    stage_name: String,
    stage_identity: DirectoryIdentity,
    destination: String,
    old: RecordedStamp,
    ready: RecordedStamp,
    #[serde(default)]
    durability: Option<DurabilityReport>,
}

impl Plan {
    fn destination_name(&self) -> io::Result<OsString> {
        decode(&self.destination)
    }

    fn matches_published(&self, next: RecordedStamp) -> bool {
        // NTFS can tunnel the creation time of the removed destination name onto the file
        // renamed into it. Accept only that one known alternate creation time, and still
        // require the incoming full object ID, volume, size, attributes and last-write time.
        self.ready.matches_after_move(next)
            || RecordedStamp {
                created: self.old.created,
                ..self.ready
            }
            .matches_after_move(next)
    }

    fn validate(&self) -> io::Result<()> {
        let stage = decode(&self.stage_name)?;
        let stage = stage
            .to_str()
            .ok_or_else(|| invalid("Expected ASCII staging name"))?;
        validate_stage_name(stage).map_err(|_| invalid("Invalid recorded staging name"))?;
        let name = self.destination_name()?;
        validate_new_name(&name).map_err(|_| invalid("Invalid recorded destination name"))?;
        if name
            .to_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(stage))
        {
            return Err(invalid("The staging name cannot be the destination"));
        }
        let target = self.target.identity;
        if !self.old.valid()
            || !self.ready.valid()
            || self.old.file_id == self.ready.file_id
            || self.stage_identity.file_id == [0; 16]
            || self.stage_identity.created <= 0
            || self.stage_identity.file_id == target.file_id
            || self.stage_identity.file_id == self.old.file_id
            || self.stage_identity.file_id == self.ready.file_id
            || self.stage_identity.volume_guid != target.volume_guid
            || self.stage_identity.volume_serial != target.volume_serial
            || [self.old, self.ready].iter().any(|s| {
                s.volume_guid != target.volume_guid || s.volume_serial != target.volume_serial
            })
        {
            return Err(invalid("Inconsistent Windows overwrite identities"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RecordedStamp {
    volume_guid: [u8; 16],
    volume_serial: u64,
    file_id: [u8; 16],
    created: i64,
    modified: i64,
    changed: i64,
    len: u64,
    attributes: u32,
    directory: bool,
}

impl RecordedStamp {
    pub(super) fn from_live(live: Stamp) -> io::Result<Self> {
        if !live.delete_pending
            && !live.is_reparse_point()
            && let (Reliability::Strong, Some(guid), FileId::Full { serial, id }) =
                (live.reliability, live.volume_guid, live.file_id)
        {
            let stamp = Self {
                volume_guid: guid.as_bytes(),
                volume_serial: serial,
                file_id: id,
                created: live.created,
                modified: live.modified,
                changed: live.changed,
                len: live.len,
                attributes: live.attributes,
                directory: live.directory,
            };
            if stamp.valid() {
                return Ok(stamp);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Overwrite requires strong local identity",
        ))
    }

    fn valid(self) -> bool {
        // FILE_ATTRIBUTE_REPARSE_POINT and FILE_ATTRIBUTE_DIRECTORY in the persisted stamp.
        self.file_id != [0; 16]
            && self.created > 0
            && self.changed > 0
            && self.attributes & 0x400 == 0
            && self.directory == (self.attributes & 0x10 != 0)
    }

    pub(super) fn matches_after_move(self, next: Self) -> bool {
        next.valid()
            && Self {
                changed: next.changed,
                ..self
            } == next
    }

    pub(super) fn matches_after_tunneling(self, next: Self) -> bool {
        Self {
            created: next.created,
            ..self
        }
        .matches_after_move(next)
    }

    pub(super) fn belongs_to_regular_volume(self, dir: DirectoryIdentity) -> bool {
        self.valid()
            && !self.directory
            && self.volume_guid == dir.volume_guid
            && self.volume_serial == dir.volume_serial
            && self.file_id != dir.file_id
    }

    pub(super) fn creation_time(self) -> i64 {
        self.created
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Quarantined {
        old: RecordedStamp,
        #[serde(default)]
        durability: Option<DurabilityReport>,
    },
    Published {
        new: RecordedStamp,
        #[serde(default)]
        durability: Option<DurabilityReport>,
    },
    Cancelling {
        aside: Option<RecordedStamp>,
    },
    Restored {
        old: RecordedStamp,
        #[serde(default)]
        durability: Option<DurabilityReport>,
    },
}

impl Record {
    fn note_durability(&self, total: &mut DurabilityReport) {
        match self {
            Self::Quarantined { durability, .. }
            | Self::Published { durability, .. }
            | Self::Restored { durability, .. } => total.extend(durability.as_ref()),
            Self::Cancelling { .. } => (),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Prepared,
    Quarantined(RecordedStamp),
    Cancelling(Option<RecordedStamp>),
    Published(RecordedStamp),
    Restored,
}

impl State {
    fn after(self, plan: &Plan, record: &Record) -> io::Result<Self> {
        match (self, record) {
            (Self::Prepared, Record::Quarantined { old, .. })
                if plan.old.matches_after_move(*old) =>
            {
                Ok(Self::Quarantined(*old))
            }
            (Self::Quarantined(old), Record::Published { new, .. })
                if plan.matches_published(*new) =>
            {
                Ok(Self::Published(old))
            }
            (Self::Prepared, Record::Cancelling { aside })
                if aside.is_none_or(|old| plan.old.matches_after_move(old)) =>
            {
                Ok(Self::Cancelling(*aside))
            }
            (Self::Quarantined(old), Record::Cancelling { aside: Some(aside) })
                if old == *aside =>
            {
                Ok(Self::Cancelling(Some(old)))
            }
            (Self::Cancelling(None), Record::Restored { old, .. }) if *old == plan.old => {
                Ok(Self::Restored)
            }
            (Self::Cancelling(Some(aside)), Record::Restored { old, .. })
                if aside.matches_after_move(*old) =>
            {
                Ok(Self::Restored)
            }
            _ => Err(invalid("Invalid Windows overwrite journal transition")),
        }
    }
}

fn flush_parents(target: &Dir, stage: &Dir) -> io::Result<DurabilityReport> {
    let mut report = DurabilityReport::new();
    report.note(Barrier::StageDirectory, stage.flush_namespace()?);
    report.note(Barrier::DestinationDirectory, target.flush_namespace()?);
    Ok(report)
}

pub(super) fn observe(dir: &Dir, name: &OsStr) -> io::Result<Option<Stamp>> {
    match dir.open_entry(name) {
        Ok(entry) => entry.stamp().map(Some),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn exact(
    live: Option<Stamp>,
    recorded: RecordedStamp,
    message: &'static str,
) -> io::Result<Stamp> {
    let live = live.ok_or_else(|| conflict(message))?;
    if RecordedStamp::from_live(live)? != recorded {
        return Err(conflict(message));
    }
    Ok(live)
}

fn moved(
    live: Option<Stamp>,
    previous: RecordedStamp,
    message: &'static str,
) -> io::Result<RecordedStamp> {
    let actual = RecordedStamp::from_live(live.ok_or_else(|| conflict(message))?)?;
    if !previous.matches_after_move(actual) {
        return Err(conflict(message));
    }
    Ok(actual)
}

fn journal_name(id: &str) -> io::Result<String> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Windows overwrite job ID",
        ));
    }
    Ok(format!("overwrite-{id}.windows-v2.jsonl"))
}

fn encode(value: &OsStr) -> io::Result<String> {
    path_codec::encode_text(value).map_err(format_error)
}

fn decode(value: &str) -> io::Result<OsString> {
    path_codec::decode_text(value).map_err(format_error)
}

fn write_line(file: &mut File, record: &impl Serialize) -> io::Result<u64> {
    let mut line = serde_json::to_vec(record).map_err(format_error)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_all()?;
    Ok(line.len() as u64)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn conflict(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, message)
}

fn format_error(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}
