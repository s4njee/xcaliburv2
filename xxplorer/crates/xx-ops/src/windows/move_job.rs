//! WIN-O06. A resumable no-replace cross-volume move for a staged regular file.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xx_core::{path_codec, windows_path::validate_new_name};
use xx_winapi::{
    directory::transfer::{CheckedFile, VolumeSpace},
    file_identity::Stamp,
};

use super::durability::{Barrier, DurabilityReport};
use super::overwrite::{RecordedStamp, exact, observe};
use super::{Dir, DirectoryIdentity, PinnedDir, invalid_name};

const ITEM: &str = "item";
const MAX_BYTES: u64 = 512 * 1024;

#[derive(Clone, Copy)]
pub struct MoveRequest<'a> {
    pub source: &'a Dir,
    pub source_name: &'a OsStr,
    pub source_stamp: Stamp,
    pub destination: &'a Dir,
    pub destination_name: &'a OsStr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceCheck {
    pub available_to_caller: u64,
    pub required: u64,
    pub allocation_unit: u64,
}

impl SpaceCheck {
    pub fn fits(self) -> bool {
        self.required <= self.available_to_caller
    }

    fn calculate(space: VolumeSpace, streams: impl IntoIterator<Item = u64>) -> io::Result<Self> {
        let unit = space.allocation_unit;
        if unit == 0 {
            return Err(invalid(
                "The Windows destination reported zero cluster size",
            ));
        }
        // Budget a directory allocation unit and round each stream independently. Logical
        // stream lengths conservatively cover sparse/dense fallback and small resident data.
        let required = streams.into_iter().try_fold(unit, |total, len| {
            len.div_ceil(unit)
                .checked_mul(unit)
                .and_then(|rounded| total.checked_add(rounded))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::StorageFull,
                        "The move's allocation estimate overflowed",
                    )
                })
        })?;
        Ok(Self {
            available_to_caller: space.available_to_caller,
            required,
            allocation_unit: unit,
        })
    }
}

impl MoveRequest<'_> {
    /// A read-only admission estimate, not a reservation. No destination, stage, or journal
    /// has been created when this returns, including for a quota or space failure.
    pub fn preflight(self) -> io::Result<SpaceCheck> {
        validate_new_name(self.destination_name).map_err(invalid_name)?;
        if !self.source.0.is_cross_volume_with(&self.destination.0)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Use the same-volume Windows rename path",
            ));
        }
        if observe(self.destination, self.destination_name)?.is_some() {
            return Err(conflict("The move destination already exists"));
        }
        let sizes =
            checked(self.source, self.source_name, self.source_stamp).logical_stream_lengths()?;
        SpaceCheck::calculate(self.destination.0.volume_space()?, sizes)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveCheckpoint {
    Published,
    PublicationRecorded,
    SourceQuarantined,
    QuarantineRecorded,
    RetirementRecorded,
    SourceUnlinked,
    Finished,
    RestorationRecorded,
    SourceRestored,
    RestorationFinished,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum MoveCompletion {
    Moved,
    SourceRestored,
}

#[derive(Debug)]
pub struct MoveJournal {
    file: File,
    plan: Plan,
    step: Step,
    durability: DurabilityReport,
    good_len: u64,
    torn: bool,
    poisoned: bool,
    cleanup_error: Option<io::Error>,
}

impl MoveJournal {
    /// Prepare and stage an ordinary regular file. Failure before the complete intent is
    /// written can leave disposable stages, but neither live name is modified.
    pub fn begin(
        jobs: &Dir,
        job_id: &str,
        request: MoveRequest<'_>,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<Self> {
        let filename = journal_name(job_id)?;
        if matches_ascii(request.destination_name, &staging_name(job_id))
            || matches_ascii(request.source_name, &quarantine_name(job_id))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Move name collides with its staging directory",
            ));
        }
        let space = request.preflight()?;
        if !space.fits() {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                format!(
                    "Move needs {} bytes with cluster rounding but only {} bytes are available to the caller",
                    space.required, space.available_to_caller
                ),
            ));
        }
        let from = request.source.pin()?;
        let to = request.destination.pin()?;
        let source_name = encode(request.source_name)?;
        let target_name = encode(request.destination_name)?;
        let mut file = jobs.0.open_journal(OsStr::new(&filename), true)?;
        let quarantine = request.source.create_stage(&quarantine_name(job_id))?;
        let stage = request.destination.create_stage(&staging_name(job_id))?;
        let staged = stage
            .copy_regular_from(
                request.source,
                request.source_name,
                request.source_stamp,
                OsStr::new(ITEM),
                progress,
            )
            .map_err(io::Error::other)?;
        if !staged.differences.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "Move would lose Windows file metadata. The source was kept. {:?}",
                    staged.differences
                ),
            ));
        }
        let mut durability = DurabilityReport::new();
        durability.note(Barrier::FileData, staged.file.flush_status());
        flush_move_names(
            &mut durability,
            request.source,
            &quarantine,
            request.destination,
            &stage,
        )?;
        durability.note(Barrier::JournalDirectory, jobs.flush_namespace()?);
        let plan = Plan {
            record: "plan".into(),
            version: 2,
            platform: "windows".into(),
            path_codec: "xxp1".into(),
            operation: "cross_volume_move".into(),
            id: job_id.into(),
            source: from,
            destination: to,
            source_name,
            target_name,
            original: RecordedStamp::from_live(request.source_stamp)?,
            staged: RecordedStamp::from_live(staged.file.stamp())?,
            quarantine: DirectoryIdentity::checked(quarantine.stamp()?)?,
            stage: DirectoryIdentity::checked(stage.stamp()?)?,
            durability: durability.clone(),
        };
        plan.validate(job_id)?;
        let good_len = write_line(&mut file, &plan)?;
        Ok(Self {
            file,
            plan,
            step: Step::Prepared,
            durability,
            good_len,
            torn: false,
            poisoned: false,
            cleanup_error: None,
        })
    }

    pub fn open(jobs: &Dir, job_id: &str) -> io::Result<Self> {
        let filename = journal_name(job_id)?;
        let mut file = jobs.0.open_journal(OsStr::new(&filename), false)?;
        let mut buffer = Vec::new();
        (&mut file).take(MAX_BYTES + 1).read_to_end(&mut buffer)?;
        if buffer.len() as u64 > MAX_BYTES {
            return Err(invalid("Windows move journal exceeds maximum size"));
        }
        let good_len = buffer
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |end| end + 1);
        if good_len == 0 {
            return Err(invalid("Windows move has no complete plan"));
        }
        let mut lines = buffer[..good_len - 1].split(|&byte| byte == b'\n');
        let first = lines.next().expect("complete first line");
        let header: Header = serde_json::from_slice(first).map_err(invalid_format)?;
        header.check()?;
        let plan: Plan = serde_json::from_slice(first).map_err(invalid_format)?;
        plan.validate(job_id)?;
        let mut step = Step::Prepared;
        let mut durability = plan.durability.clone();
        for line in lines {
            let record: Record = serde_json::from_slice(line).map_err(invalid_format)?;
            step = step.after(&plan, &record)?;
            record.note(&mut durability);
        }
        Ok(Self {
            file,
            plan,
            step,
            durability,
            good_len: good_len as u64,
            torn: buffer.len() != good_len,
            poisoned: false,
            cleanup_error: None,
        })
    }

    pub fn is_finished(&self) -> bool {
        self.completion().is_some()
    }

    pub fn completion(&self) -> Option<MoveCompletion> {
        match self.step {
            Step::Finished => Some(MoveCompletion::Moved),
            Step::Restored => Some(MoveCompletion::SourceRestored),
            _ => None,
        }
    }

    pub fn durability(&self) -> &DurabilityReport {
        &self.durability
    }

    /// A post-completion empty-stage cleanup error does not undo the move or restoration.
    pub fn cleanup_error(&self) -> Option<&io::Error> {
        self.cleanup_error.as_ref()
    }

    /// Display hint only. Never use this pathname to authorize removing or restoring a file.
    pub fn quarantine_hint(&self) -> PathBuf {
        self.plan
            .source
            .path
            .join(quarantine_name(&self.plan.id))
            .join(ITEM)
    }

    pub fn resume(
        &mut self,
        mut progress: impl FnMut(MoveCheckpoint) -> io::Result<()>,
    ) -> io::Result<MoveCompletion> {
        if self.poisoned {
            return Err(io::Error::other(
                "Reopen the Windows move journal after a failed record write",
            ));
        }
        if let Some(result) = self.completion() {
            return Ok(self.clean_after_completion(result));
        }
        let parents = self.plan.parents()?;
        let source_name = decode(&self.plan.source_name)?;
        let target_name = decode(&self.plan.target_name)?;
        let item = OsStr::new(ITEM);
        loop {
            match self.step {
                Step::Prepared => {
                    let original = exact(
                        observe(&parents.source, &source_name)?,
                        self.plan.original,
                        "Source changed before publication",
                    )?;
                    let from = checked(&parents.source, &source_name, original);
                    if let Some(staged) = observe(&parents.stage, item)? {
                        if observe(&parents.destination, &target_name)?.is_some() {
                            return Err(conflict("Move target appeared before publication"));
                        }
                        let stage = exact(
                            Some(staged),
                            self.plan.staged,
                            "The staged move payload changed",
                        )?;
                        from.verify_copy(checked(&parents.stage, item, stage))?;
                        parents.destination.publish_from(
                            &parents.stage,
                            item,
                            stage,
                            &target_name,
                        )?;
                        progress(MoveCheckpoint::Published)?;
                    }
                    let published = observe(&parents.destination, &target_name)?
                        .ok_or_else(|| conflict("Published move file is missing"))?;
                    let recorded = RecordedStamp::from_live(published)?;
                    if !self.plan.staged.matches_after_tunneling(recorded) {
                        return Err(conflict("The move target is not the verified staged file"));
                    }
                    let current = checked(&parents.destination, &target_name, published);
                    from.verify_copy(current)?;
                    let published = if published.created != self.plan.staged.creation_time() {
                        current.restore_creation_time(self.plan.staged.creation_time())?;
                        parents.destination.open_entry(&target_name)?.stamp()?
                    } else {
                        published
                    };
                    let published = RecordedStamp::from_live(published)?;
                    if !self.plan.staged.matches_after_move(published) {
                        return Err(conflict(
                            "The published file changed while repairing metadata",
                        ));
                    }
                    let mut durability = DurabilityReport::new();
                    durability.note(Barrier::StageDirectory, parents.stage.flush_namespace()?);
                    durability.note(
                        Barrier::DestinationDirectory,
                        parents.destination.flush_namespace()?,
                    );
                    self.append(Record::Published {
                        destination: published,
                        durability,
                    })?;
                    progress(MoveCheckpoint::PublicationRecorded)?;
                }
                Step::Published(destination) => {
                    let published = exact(
                        observe(&parents.destination, &target_name)?,
                        destination,
                        "The published destination changed",
                    )?;
                    if observe(&parents.quarantine, item)?.is_none() {
                        let original = exact(
                            observe(&parents.source, &source_name)?,
                            self.plan.original,
                            "Source changed before quarantining",
                        )?;
                        checked(&parents.source, &source_name, original).verify_copy(checked(
                            &parents.destination,
                            &target_name,
                            published,
                        ))?;
                        parents.quarantine.publish_from(
                            &parents.source,
                            &source_name,
                            original,
                            item,
                        )?;
                        progress(MoveCheckpoint::SourceQuarantined)?;
                    }
                    let aside = observe(&parents.quarantine, item)?
                        .ok_or_else(|| conflict("The quarantined source is missing"))?;
                    let aside = RecordedStamp::from_live(aside)?;
                    if !self.plan.original.matches_after_move(aside) {
                        return Err(conflict(
                            "The quarantined source changed. It was not retired",
                        ));
                    }
                    let mut durability = DurabilityReport::new();
                    durability.note(Barrier::SourceDirectory, parents.source.flush_namespace()?);
                    durability.note(
                        Barrier::SourceQuarantine,
                        parents.quarantine.flush_namespace()?,
                    );
                    self.append(Record::Quarantined {
                        source: aside,
                        durability,
                    })?;
                    progress(MoveCheckpoint::QuarantineRecorded)?;
                }
                Step::Quarantined {
                    destination,
                    source,
                } => {
                    let published = exact(
                        observe(&parents.destination, &target_name)?,
                        destination,
                        "Destination changed. Source retained in quarantine",
                    )?;
                    let aside = exact(
                        observe(&parents.quarantine, item)?,
                        source,
                        "Quarantined source changed",
                    )?;
                    checked(&parents.quarantine, item, aside).verify_copy(checked(
                        &parents.destination,
                        &target_name,
                        published,
                    ))?;
                    self.append(Record::Retiring)?;
                    progress(MoveCheckpoint::RetirementRecorded)?;
                }
                Step::Retiring {
                    destination,
                    source,
                } => {
                    let published = exact(
                        observe(&parents.destination, &target_name)?,
                        destination,
                        "Destination changed. Any remaining source was kept",
                    )?;
                    if let Some(aside) = observe(&parents.quarantine, item)? {
                        let aside = exact(Some(aside), source, "Quarantined source changed")?;
                        checked(&parents.quarantine, item, aside).retire_verified(checked(
                            &parents.destination,
                            &target_name,
                            published,
                        ))?;
                        progress(MoveCheckpoint::SourceUnlinked)?;
                    }
                    if observe(&parents.quarantine, item)?.is_some() {
                        return Err(conflict("The quarantine name is still occupied"));
                    }
                    let mut durability = DurabilityReport::new();
                    durability.note(
                        Barrier::SourceQuarantine,
                        parents.quarantine.flush_namespace()?,
                    );
                    self.append(Record::Finished { durability })?;
                    progress(MoveCheckpoint::Finished)?;
                }
                Step::Restoring(expected) => {
                    let mut original = observe(&parents.source, &source_name)?;
                    if let Some(aside) = observe(&parents.quarantine, item)? {
                        if original.is_some() {
                            return Err(conflict(
                                "Original name is occupied. The source remains quarantined",
                            ));
                        }
                        let aside = exact(
                            Some(aside),
                            expected,
                            "The quarantined source changed before restoration",
                        )?;
                        // This is the recorded literal original name, not a newly proposed name.
                        parents.source.0.publish_from(
                            &parents.quarantine.0,
                            item,
                            aside,
                            &source_name,
                        )?;
                        progress(MoveCheckpoint::SourceRestored)?;
                        original = observe(&parents.source, &source_name)?;
                    }
                    let live =
                        original.ok_or_else(|| conflict("The restored source is missing"))?;
                    if !expected.matches_after_tunneling(RecordedStamp::from_live(live)?) {
                        return Err(conflict(
                            "The restored source is not the quarantined object",
                        ));
                    }
                    if live.created != expected.creation_time() {
                        checked(&parents.source, &source_name, live)
                            .restore_creation_time(expected.creation_time())?;
                    }
                    let restored = RecordedStamp::from_live(
                        parents.source.open_entry(&source_name)?.stamp()?,
                    )?;
                    let mut durability = DurabilityReport::new();
                    durability.note(Barrier::SourceDirectory, parents.source.flush_namespace()?);
                    durability.note(
                        Barrier::SourceQuarantine,
                        parents.quarantine.flush_namespace()?,
                    );
                    self.append(Record::Restored {
                        source: restored,
                        durability,
                    })?;
                    progress(MoveCheckpoint::RestorationFinished)?;
                }
                Step::Finished | Step::Restored => {
                    drop(parents);
                    let result = self.completion().expect("terminal move state");
                    return Ok(self.clean_after_completion(result));
                }
            }
        }
    }

    /// Keep the original instead of retiring it. This does not touch the published copy or
    /// replace anything that appeared at the original name.
    pub fn restore_source(
        &mut self,
        mut progress: impl FnMut(MoveCheckpoint) -> io::Result<()>,
    ) -> io::Result<MoveCompletion> {
        if self.poisoned {
            return Err(io::Error::other(
                "Reopen the Windows move journal before restoration",
            ));
        }
        if matches!(self.step, Step::Restoring(_) | Step::Restored) {
            return self.resume(progress);
        }
        let parents = self.plan.parents()?;
        let source_name = decode(&self.plan.source_name)?;
        let item = OsStr::new(ITEM);
        let aside = observe(&parents.quarantine, item)?
            .ok_or_else(|| conflict("There is no quarantined original to restore"))?;
        let recorded = RecordedStamp::from_live(aside)?;
        match self.step {
            Step::Published(_) if self.plan.original.matches_after_move(recorded) => (),
            Step::Quarantined { source, .. } | Step::Retiring { source, .. }
                if source == recorded => {}
            _ => {
                return Err(conflict(
                    "The quarantined original is no longer verified for restoration",
                ));
            }
        }
        if observe(&parents.source, &source_name)?.is_some() {
            return Err(conflict(
                "Original name is occupied. The source remains quarantined",
            ));
        }
        self.append(Record::Restoring { source: recorded })?;
        progress(MoveCheckpoint::RestorationRecorded)?;
        self.resume(progress)
    }

    fn append(&mut self, record: Record) -> io::Result<()> {
        let next = self.step.after(&self.plan, &record)?;
        self.poisoned = true;
        if self.torn {
            self.file.set_len(self.good_len)?;
        }
        self.file.seek(SeekFrom::Start(self.good_len))?;
        self.good_len += write_line(&mut self.file, &record)?;
        self.torn = false;
        self.step = next;
        record.note(&mut self.durability);
        self.poisoned = false;
        Ok(())
    }

    fn clean_after_completion(&mut self, result: MoveCompletion) -> MoveCompletion {
        let source = self.plan.source.open().and_then(|parent| {
            clean_stage(
                &parent,
                &quarantine_name(&self.plan.id),
                self.plan.quarantine,
            )
        });
        let destination =
            self.plan.destination.open().and_then(|parent| {
                clean_stage(&parent, &staging_name(&self.plan.id), self.plan.stage)
            });
        self.cleanup_error = source.and(destination).err();
        result
    }
}

fn clean_stage(parent: &Dir, name: &str, identity: DirectoryIdentity) -> io::Result<()> {
    let Some(stamp) = observe(parent, OsStr::new(name))? else {
        return Ok(());
    };
    if DirectoryIdentity::checked(stamp)? != identity {
        return Err(conflict(
            "The completed move's staging directory was replaced",
        ));
    }
    parent.0.remove_empty_stage(name, stamp)
}

fn flush_move_names(
    report: &mut DurabilityReport,
    source: &Dir,
    quarantine: &Dir,
    target: &Dir,
    stage: &Dir,
) -> io::Result<()> {
    report.note(Barrier::StageDirectory, stage.flush_namespace()?);
    report.note(Barrier::DestinationDirectory, target.flush_namespace()?);
    report.note(Barrier::SourceDirectory, source.flush_namespace()?);
    report.note(Barrier::SourceQuarantine, quarantine.flush_namespace()?);
    Ok(())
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
    fn check(&self) -> io::Result<()> {
        if self.record != "plan"
            || self.version != 2
            || self.platform != "windows"
            || self.path_codec != "xxp1"
            || self.operation != "cross_volume_move"
        {
            return Err(invalid("Unrecognized Windows cross-volume move journal"));
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    record: String,
    version: u8,
    platform: String,
    path_codec: String,
    operation: String,
    id: String,
    source: PinnedDir,
    destination: PinnedDir,
    source_name: String,
    target_name: String,
    original: RecordedStamp,
    staged: RecordedStamp,
    quarantine: DirectoryIdentity,
    stage: DirectoryIdentity,
    durability: DurabilityReport,
}

struct Parents {
    source: Dir,
    destination: Dir,
    quarantine: Dir,
    stage: Dir,
}

impl Plan {
    fn validate(&self, id: &str) -> io::Result<()> {
        let source = decode(&self.source_name)?;
        let target = decode(&self.target_name)?;
        // Source may be a legacy literal name. It must still be one path component.
        if !valid_source_component(&source)
            || validate_new_name(&target).is_err()
            || matches_ascii(&source, &quarantine_name(id))
            || matches_ascii(&target, &staging_name(id))
            || self.id != id
            || self.source.identity.volume_guid == self.destination.identity.volume_guid
            || !same_volume(self.source.identity, self.quarantine)
            || !same_volume(self.destination.identity, self.stage)
            || !self
                .original
                .belongs_to_regular_volume(self.source.identity)
            || !self
                .staged
                .belongs_to_regular_volume(self.destination.identity)
        {
            return Err(invalid("Invalid Windows move name or volume binding"));
        }
        Ok(())
    }

    fn parents(&self) -> io::Result<Parents> {
        let source = self.source.open()?;
        let destination = self.destination.open()?;
        let quarantine = source.open_dir(OsStr::new(&quarantine_name(&self.id)))?;
        let stage = destination.open_dir(OsStr::new(&staging_name(&self.id)))?;
        if DirectoryIdentity::checked(quarantine.stamp()?)? != self.quarantine
            || DirectoryIdentity::checked(stage.stamp()?)? != self.stage
        {
            return Err(conflict("A Windows cross-volume staging directory changed"));
        }
        Ok(Parents {
            source,
            destination,
            quarantine,
            stage,
        })
    }
}

fn same_volume(parent: DirectoryIdentity, child: DirectoryIdentity) -> bool {
    parent.volume_guid == child.volume_guid
        && parent.volume_serial == child.volume_serial
        && child.file_id != [0; 16]
        && child.file_id != parent.file_id
        && child.created > 0
}

fn valid_source_component(name: &OsStr) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.encode_wide().any(|unit| {
            unit < 32
                || matches!(
                    unit,
                    0x2f | 0x5c | 0x3a | 0x3c | 0x3e | 0x22 | 0x7c | 0x3f | 0x2a
                )
        })
}

fn matches_ascii(name: &OsStr, other: &str) -> bool {
    name.to_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(other))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Published {
        destination: RecordedStamp,
        durability: DurabilityReport,
    },
    Quarantined {
        source: RecordedStamp,
        durability: DurabilityReport,
    },
    Retiring,
    Finished {
        durability: DurabilityReport,
    },
    Restoring {
        source: RecordedStamp,
    },
    Restored {
        source: RecordedStamp,
        durability: DurabilityReport,
    },
}

impl Record {
    fn note(&self, total: &mut DurabilityReport) {
        match self {
            Self::Published { durability, .. }
            | Self::Quarantined { durability, .. }
            | Self::Finished { durability }
            | Self::Restored { durability, .. } => total.extend(Some(durability)),
            Self::Retiring | Self::Restoring { .. } => (),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Prepared,
    Published(RecordedStamp),
    Quarantined {
        destination: RecordedStamp,
        source: RecordedStamp,
    },
    Retiring {
        destination: RecordedStamp,
        source: RecordedStamp,
    },
    Finished,
    Restoring(RecordedStamp),
    Restored,
}

impl Step {
    fn after(self, plan: &Plan, record: &Record) -> io::Result<Self> {
        match (self, record) {
            (Self::Prepared, Record::Published { destination, .. })
                if plan.staged.matches_after_move(*destination) =>
            {
                Ok(Self::Published(*destination))
            }
            (Self::Published(destination), Record::Quarantined { source, .. })
                if plan.original.matches_after_move(*source) =>
            {
                Ok(Self::Quarantined {
                    destination,
                    source: *source,
                })
            }
            (
                Self::Quarantined {
                    destination,
                    source,
                },
                Record::Retiring,
            ) => Ok(Self::Retiring {
                destination,
                source,
            }),
            (Self::Retiring { .. }, Record::Finished { .. }) => Ok(Self::Finished),
            (Self::Published(_), Record::Restoring { source })
                if plan.original.matches_after_move(*source) =>
            {
                Ok(Self::Restoring(*source))
            }
            (
                Self::Quarantined { source, .. } | Self::Retiring { source, .. },
                Record::Restoring { source: checked },
            ) if source == *checked => Ok(Self::Restoring(source)),
            (Self::Restoring(expected), Record::Restored { source, .. })
                if expected.matches_after_move(*source) =>
            {
                Ok(Self::Restored)
            }
            _ => Err(invalid("Invalid transition in Windows move journal")),
        }
    }
}

fn checked<'a>(dir: &'a Dir, name: &'a OsStr, observed: Stamp) -> CheckedFile<'a> {
    CheckedFile {
        parent: &dir.0,
        name,
        observed,
    }
}

fn staging_name(id: &str) -> String {
    format!(".xxpart-{id}-copy")
}
fn quarantine_name(id: &str) -> String {
    format!(".xxpart-{id}-source")
}

fn journal_name(id: &str) -> io::Result<String> {
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Windows move job ID",
        ));
    }
    Ok(format!("move-{id}.windows-v2.jsonl"))
}

fn encode(name: &OsStr) -> io::Result<String> {
    path_codec::encode_text(name).map_err(invalid_format)
}
fn decode(name: &str) -> io::Result<OsString> {
    path_codec::decode_text(name).map_err(invalid_format)
}
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn conflict(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, reason)
}
fn invalid_format(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn write_line(file: &mut File, line: &impl Serialize) -> io::Result<u64> {
    let mut bytes = serde_json::to_vec(line).map_err(invalid_format)?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separately_rounded_streams_cannot_spend_more_than_the_caller_quota() {
        let space = VolumeSpace {
            allocation_unit: 4096,
            available_to_caller: 8192,
        };
        let check = SpaceCheck::calculate(space, [1, 1, 0]).unwrap();
        assert_eq!(check.required, 12_288);
        assert!(!check.fits());
        assert!(SpaceCheck::calculate(space, [4096, 0]).unwrap().fits());
        assert_eq!(
            SpaceCheck::calculate(space, [u64::MAX]).unwrap_err().kind(),
            io::ErrorKind::StorageFull
        );
    }
}
