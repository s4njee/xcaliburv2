//! Durable Windows inline and batch rename, using exclusively claimed intermediate names.

use super::{Dir, DirectoryIdentity, PinnedDir, invalid_name};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
};
use xx_core::{path_codec, windows_path::validate_new_name};
use xx_winapi::{
    directory::validate_stage_name,
    file_identity::{FileId, Reliability, Stamp, VolumeGuid, share_id, valid_component},
};

pub use xx_winapi::directory::rename::{NameCase, RenameStamp};

const FORMAT: &str = "windows_rename_v1";
const MAX_BATCH: usize = 512;
const MAX_JOURNAL: u64 = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct RenameChoice {
    pub source: OsString,
    pub target: OsString,
    pub observed: RenameStamp,
}

/// Literal find-and-replace over Windows filename units. Unpaired UTF-16 units
/// outside the matched text are carried forward unchanged.
pub fn replace_name(source: &OsStr, find: &str, replacement: &str) -> Option<OsString> {
    if find.is_empty() || find == replacement {
        return None;
    }
    let source: Vec<_> = source.encode_wide().collect();
    let find: Vec<_> = find.encode_utf16().collect();
    let replacement: Vec<_> = replacement.encode_utf16().collect();
    let mut output = Vec::new();
    let mut rest = source.as_slice();
    while let Some(index) = rest.windows(find.len()).position(|units| units == find) {
        output.extend_from_slice(&rest[..index]);
        output.extend_from_slice(&replacement);
        rest = &rest[index + find.len()..];
    }
    if rest.len() == source.len() {
        return None;
    }
    output.extend_from_slice(rest);
    Some(OsString::from_wide(&output))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenameCheckpoint {
    ParkedItem(usize),
    Parked,
    PublishedItem(usize),
    Finished,
}

#[derive(Debug)]
pub struct RenameOutcome {
    pub renamed: usize,
    /// Publication succeeded. An occupied or moved stage is never removed by cleanup.
    pub cleanup_error: Option<io::Error>,
}

impl Dir {
    pub fn name_case(&self) -> io::Result<NameCase> {
        self.0.name_case()
    }

    pub fn inspect_rename(&self, name: &OsStr) -> io::Result<RenameStamp> {
        self.0.inspect_rename(name)
    }
}

pub struct RenameJob {
    journal: File,
    plan: Plan,
    names: Vec<Names>,
    step: Step,
    valid_len: u64,
    torn: bool,
    poisoned: bool,
}

impl RenameJob {
    /// Prepare a one-file or batch rename, without releasing a single original name.
    /// Parking is performed only after the complete plan has been flushed.
    pub fn begin(
        jobs: &Dir,
        id: &str,
        directory: &Dir,
        choices: &[RenameChoice],
    ) -> io::Result<Self> {
        let filename = journal_name(id)?;
        let stage_name = stage_name(id)?;
        let pin = directory.pin()?;
        let case = directory.name_case()?;
        let mut items = Vec::new();
        if choices.len() > MAX_BATCH {
            return Err(invalid("Windows batch rename exceeds 512 items"));
        }
        for choice in choices {
            require_source_name(&choice.source)?;
            validate_new_name(&choice.target).map_err(invalid_name)?;
            let observed = if choice.source == choice.target {
                directory.0.inspect_rename(&choice.source)?
            } else {
                directory.0.inspect_batch_rename(&choice.source)?
            };
            if observed != choice.observed {
                return Err(io::Error::other(
                    "A selected Windows file changed before rename",
                ));
            }
            if choice.source != choice.target {
                items.push(Item {
                    old: encode(&choice.source)?,
                    new: encode(&choice.target)?,
                    original: Proof::capture(observed)?,
                });
            }
        }
        if items.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "No Windows filenames would change",
            ));
        }
        let names = validate_names(&items, case, &pin.identity)?;
        for wanted in &names {
            let is_released = names.iter().try_fold(false, |found, candidate| {
                Ok::<_, io::Error>(
                    found || case.compare(&candidate.old_wide, &wanted.new_wide)?.is_eq(),
                )
            })?;
            if !is_released && directory.0.rename_name_occupied(&wanted.new, case)? {
                return Err(collision(
                    "A Windows rename destination is already occupied",
                ));
            }
        }
        let stage = directory.create_stage(&stage_name)?;
        let plan = Plan {
            format: FORMAT.into(),
            id: id.into(),
            directory: pin,
            stage: DirectoryIdentity::checked(stage.stamp()?)?,
            case_sensitive: case == NameCase::Sensitive,
            items,
        };
        let bytes = json_line(&plan)?;
        if bytes.len() as u64 > MAX_JOURNAL {
            return Err(invalid("Windows rename plan is too large"));
        }
        let mut journal = jobs.0.open_journal(OsStr::new(&filename), true)?;
        directory.flush_namespace()?;
        jobs.flush_namespace()?;
        journal.write_all(&bytes)?;
        journal.sync_all()?;
        Ok(Self {
            journal,
            plan,
            names,
            step: Step::Parking,
            valid_len: bytes.len() as u64,
            torn: false,
            poisoned: false,
        })
    }

    pub fn open(jobs: &Dir, id: &str) -> io::Result<Self> {
        let filename = journal_name(id)?;
        let mut journal = jobs.0.open_journal(OsStr::new(&filename), false)?;
        let mut bytes = Vec::new();
        (&mut journal)
            .take(MAX_JOURNAL + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_JOURNAL {
            return Err(invalid("Windows rename journal is too large"));
        }
        let end = bytes
            .iter()
            .rposition(|&byte| byte == b'\n')
            .ok_or_else(|| invalid("Missing complete Windows rename plan"))?;
        let mut lines = bytes[..end].split(|&byte| byte == b'\n');
        let plan: Plan = parse(lines.next().expect("complete plan"))?;
        if plan.format != FORMAT
            || plan.id != id
            || plan.stage.volume_guid != plan.directory.identity.volume_guid
            || plan.stage.volume_serial != plan.directory.identity.volume_serial
            || plan.stage.file_id == [0; 16]
            || plan.stage.created <= 0
        {
            return Err(invalid("Inconsistent Windows rename journal"));
        }
        let names = validate_names(&plan.items, plan.case(), &plan.directory.identity)?;
        let mut step = Step::Parking;
        for line in lines {
            step = step.advance(parse(line)?)?;
        }
        let valid_len = (end + 1) as u64;
        Ok(Self {
            journal,
            plan,
            names,
            step,
            valid_len,
            torn: bytes.len() as u64 != valid_len,
            poisoned: false,
        })
    }

    /// Match a listed private stage to this journal by locator and strong directory
    /// identity. A lookalike or a different folder never offers recovery.
    pub fn pending_selection(&self, directory: &PinnedDir) -> io::Result<Option<OsString>> {
        if self.step == Step::Finished || self.plan.directory != *directory {
            return Ok(None);
        }
        let stage = directory
            .open()?
            .open_dir(OsStr::new(&stage_name(&self.plan.id)?))?;
        self.plan.check_stage(&stage)?;
        Ok(self.names.first().map(|item| item.new.clone()))
    }

    /// Parse an app-owned stage name, without trusting it to correspond to a journal.
    pub fn candidate_id(name: &OsStr) -> Option<&str> {
        let name = name.to_str()?;
        let id = name.strip_prefix(".xxpart-rename-")?;
        (stage_name(id).ok()?.as_str() == name).then_some(id)
    }

    /// Recover by handle and identity. The old paths stop being authoritative once
    /// every selected object is durably parked. A foreign occupant is never replaced.
    pub fn resume(
        &mut self,
        mut report: impl FnMut(RenameCheckpoint) -> io::Result<()>,
    ) -> io::Result<RenameOutcome> {
        if self.poisoned {
            return Err(io::Error::other(
                "Reopen the Windows rename journal after a failed write",
            ));
        }
        let directory = self.plan.directory.open()?;
        let stage_name = stage_name(&self.plan.id)?;
        if self.step == Step::Finished {
            return Ok(self.outcome(&directory, &stage_name));
        }
        if directory.name_case()? != self.plan.case() {
            return Err(io::Error::other(
                "The Windows directory case mode changed during rename",
            ));
        }
        let stage = directory.open_dir(OsStr::new(&stage_name))?;
        self.plan.check_stage(&stage)?;
        if self.step == Step::Parking {
            for (index, (item, names)) in self.plan.items.iter().zip(&self.names).enumerate() {
                let temporary = slot(index);
                let temporary = OsStr::new(&temporary);
                if let Some(parked) = observe(&stage, temporary)? {
                    item.original.is_still_after_rename(parked, false)?;
                    continue;
                }
                let original = directory.0.inspect_batch_rename(&names.old)?;
                if !item.original.is_still(Proof::capture(original)?) {
                    return Err(io::Error::other("An original Windows rename item changed"));
                }
                stage
                    .0
                    .rename_item_from(&directory.0, &names.old, original, temporary, true)?;
                report(RenameCheckpoint::ParkedItem(index))?;
                item.original
                    .is_still_after_rename(stage.0.inspect_batch_rename(temporary)?, false)?;
            }
            directory.flush_namespace()?;
            stage.flush_namespace()?;
            self.append(Marker::Parked)?;
            report(RenameCheckpoint::Parked)?;
        }

        for (index, (item, names)) in self.plan.items.iter().zip(&self.names).enumerate() {
            let temporary = slot(index);
            let temporary = OsStr::new(&temporary);
            if let Some(parked) = observe(&stage, temporary)? {
                item.original.is_still_after_rename(parked, false)?;
                directory
                    .0
                    .rename_item_from(&stage.0, temporary, parked, &names.new, true)?;
                report(RenameCheckpoint::PublishedItem(index))?;
            }
            let published = directory.0.inspect_batch_rename(&names.new)?;
            item.original.is_still_after_rename(published, true)?;
            if published.stamp.created != item.original.created {
                let repaired = directory.0.restore_rename_creation(
                    &names.new,
                    published,
                    item.original.created,
                )?;
                item.original.is_still_after_rename(repaired, false)?;
            }
        }
        stage.flush_namespace()?;
        directory.flush_namespace()?;
        self.append(Marker::Finished)?;
        report(RenameCheckpoint::Finished)?;
        drop(stage);
        Ok(self.outcome(&directory, &stage_name))
    }

    fn outcome(&self, directory: &Dir, stage_name: &str) -> RenameOutcome {
        let cleanup_error = match directory.open_dir(OsStr::new(stage_name)) {
            Ok(stage) => self
                .plan
                .check_stage(&stage)
                .and_then(|()| directory.0.remove_empty_stage(stage_name, stage.stamp()?))
                .err(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => Some(error),
        };
        RenameOutcome {
            renamed: self.names.len(),
            cleanup_error,
        }
    }

    fn append(&mut self, record: Marker) -> io::Result<()> {
        let step = self.step.advance(record)?;
        let bytes = json_line(&record)?;
        self.poisoned = true;
        if self.torn {
            self.journal.set_len(self.valid_len)?;
        }
        self.journal.seek(SeekFrom::Start(self.valid_len))?;
        self.journal.write_all(&bytes)?;
        self.journal.sync_data()?;
        self.valid_len += bytes.len() as u64;
        self.step = step;
        self.torn = false;
        self.poisoned = false;
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Step {
    Parking,
    Publishing,
    Finished,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
enum Marker {
    Parked,
    Finished,
}

impl Step {
    fn advance(self, marker: Marker) -> io::Result<Self> {
        match (self, marker) {
            (Self::Parking, Marker::Parked) => Ok(Self::Publishing),
            (Self::Publishing, Marker::Finished) => Ok(Self::Finished),
            _ => Err(invalid("Invalid Windows rename journal transition")),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    format: String,
    id: String,
    directory: PinnedDir,
    stage: DirectoryIdentity,
    case_sensitive: bool,
    items: Vec<Item>,
}

impl Plan {
    fn case(&self) -> NameCase {
        if self.case_sensitive {
            NameCase::Sensitive
        } else {
            NameCase::Insensitive
        }
    }

    fn check_stage(&self, stage: &Dir) -> io::Result<()> {
        if DirectoryIdentity::checked(stage.stamp()?)? == self.stage {
            Ok(())
        } else {
            Err(io::Error::other("The Windows rename stage changed"))
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    old: String,
    new: String,
    original: Proof,
}

struct Names {
    old: OsString,
    new: OsString,
    old_wide: Vec<u16>,
    new_wide: Vec<u16>,
}

fn validate_names(
    items: &[Item],
    case: NameCase,
    parent: &DirectoryIdentity,
) -> io::Result<Vec<Names>> {
    if items.is_empty() || items.len() > MAX_BATCH {
        return Err(invalid("Invalid Windows batch rename item count"));
    }
    let mut names: Vec<Names> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let old = decode(&item.old)?;
        let new = decode(&item.new)?;
        require_source_name(&old)?;
        validate_new_name(&new).map_err(invalid_name)?;
        if old == new || !item.original.valid(parent) {
            return Err(invalid("Invalid saved Windows rename item"));
        }
        let old_wide: Vec<_> = old.encode_wide().collect();
        let new_wide: Vec<_> = new.encode_wide().collect();
        for (prior, pair) in items[..index].iter().zip(&names) {
            if prior.original.id == item.original.id
                || case.compare(&pair.old_wide, &old_wide)?.is_eq()
            {
                return Err(collision(
                    "Windows batch rename selected the same file or name twice",
                ));
            }
            if case.compare(&pair.new_wide, &new_wide)?.is_eq() {
                return Err(collision(
                    "Windows batch rename has two equivalent output names",
                ));
            }
        }
        names.push(Names {
            old,
            new,
            old_wide,
            new_wide,
        });
    }
    Ok(names)
}

/// An item's identity and contents as far as Windows tells without reading it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    pub(super) volume: [u8; 16],
    pub(super) serial: u64,
    pub(super) id: [u8; 16],
    pub(super) len: u64,
    pub(super) created: i64,
    pub(super) modified: i64,
    pub(super) changed: i64,
    pub(super) attributes: u32,
    pub(super) directory: bool,
    pub(super) reparse_tag: Option<u32>,
    /// On FAT, exFAT or a network share, where a rename may change the ID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) in_place: bool,
}

impl Proof {
    /// Its size, if it is a file.
    pub(super) fn len_of_file(self) -> u64 {
        if self.directory { 0 } else { self.len }
    }

    pub(super) fn capture(value: RenameStamp) -> io::Result<Self> {
        let stamp = value.stamp;
        if !stamp.delete_pending
            && stamp.reliability.is_tracked()
            && let (Some(volume), FileId::Full { serial, id }) = (stamp.volume_guid, stamp.file_id)
        {
            return Ok(Self {
                volume: volume.as_bytes(),
                serial,
                id,
                len: stamp.len,
                created: stamp.created,
                modified: stamp.modified,
                changed: stamp.changed,
                attributes: stamp.attributes,
                directory: stamp.directory,
                reparse_tag: value.reparse_tag,
                in_place: stamp.reliability == Reliability::InPlace,
            });
        }
        Err(invalid("Windows rename identity is not stable"))
    }

    /// What [`capture`](Self::capture) was given.
    pub(super) fn stamp(self) -> RenameStamp {
        RenameStamp {
            stamp: Stamp {
                file_id: FileId::Full {
                    serial: self.serial,
                    id: self.id,
                },
                volume_guid: Some(VolumeGuid::from_bytes(self.volume)),
                reliability: if self.in_place {
                    Reliability::InPlace
                } else {
                    Reliability::Strong
                },
                len: self.len,
                directory: self.directory,
                delete_pending: false,
                attributes: self.attributes,
                created: self.created,
                modified: self.modified,
                changed: self.changed,
            },
            reparse_tag: self.reparse_tag,
        }
    }

    /// The same item after a rename of it or of a folder it is in, as far as its volume tells.
    pub(super) fn same_after_move(self, live: Self) -> bool {
        (self.volume, self.serial, self.created, self.directory)
            == (live.volume, live.serial, live.created, live.directory)
            && self.in_place == live.in_place
            && (self.in_place || self.id == live.id)
    }

    /// Unchanged since. A folder on a share or a stick may show other dates of its own: Windows
    /// answers from memory there, so what was done in it a moment ago can show late. Whoever
    /// relies on what is in a folder looks at that itself.
    pub(super) fn is_still(self, live: Self) -> bool {
        self == self.with_late_dates(live)
    }

    /// [`after_rename`](Self::after_rename), with the same exception as [`is_still`](Self::is_still).
    pub(super) fn is_still_after_rename(self, stamp: RenameStamp, tunnel: bool) -> io::Result<()> {
        let live = self.with_late_dates(Self::capture(stamp)?);
        self.after_rename(live.stamp(), tunnel)
    }

    /// `live`, with the dates of this proof if they needn't be the same.
    fn with_late_dates(self, live: Self) -> Self {
        if self.in_place && self.directory && self.reparse_tag.is_none() {
            Self {
                modified: self.modified,
                changed: self.changed,
                ..live
            }
        } else {
            live
        }
    }

    /// Which item this is, on whatever way it was reached: a folder and a share of it say the same.
    pub(super) fn anywhere(self) -> (u32, [u8; 8]) {
        anywhere(self.serial, self.id)
    }

    pub(super) fn modified_time(self) -> Option<std::time::SystemTime> {
        const SECOND: i64 = 10_000_000;
        /// From 1601 to 1970, in Windows' steps of 100 ns.
        const EPOCH: i64 = 11_644_473_600 * SECOND;
        let since = self.modified - EPOCH;
        let below = std::time::Duration::from_nanos(since.rem_euclid(SECOND) as u64 * 100);
        Some(xx_core::dates::from_unix(since.div_euclid(SECOND))? + below)
    }

    /// The same file or folder, whatever it holds now.
    pub(super) fn same_item(self, other: Self) -> bool {
        (self.volume, self.serial, self.id) == (other.volume, other.serial, other.id)
    }

    pub(super) fn valid(self, parent: &DirectoryIdentity) -> bool {
        self.volume == parent.volume_guid
            && self.serial == parent.volume_serial
            && self.in_place == parent.in_place
            && (self.in_place || self.id != [0; 16] && self.changed > 0 && self.created > 0)
            && self.directory == (self.attributes & 0x10 != 0)
            && self.reparse_tag.is_some() == (self.attributes & 0x400 != 0)
    }

    pub(super) fn after_rename(self, stamp: RenameStamp, allow_tunnel: bool) -> io::Result<()> {
        let live = Self::capture(stamp)?;
        // A private stage cannot have a previously removed name. The final name
        // can have an NTFS tunnel (e.g. a late collision removed before retry).
        // Keep the full stable ID and all other metadata checks before repairing
        // creation time on a rechecked handle. Never use the name alone as proof.
        if (live.created == self.created || (allow_tunnel && live.created > 0))
            && live
                == (Self {
                    changed: live.changed,
                    created: live.created,
                    id: if self.in_place { live.id } else { self.id },
                    ..self
                })
        {
            Ok(())
        } else {
            Err(io::Error::other(
                "The parked or published Windows rename item changed",
            ))
        }
    }
}

/// The part of an identity that Windows also gives through a network share.
pub(super) fn anywhere(serial: u64, id: [u8; 16]) -> (u32, [u8; 8]) {
    (serial as u32, share_id(id))
}

fn observe(dir: &Dir, name: &OsStr) -> io::Result<Option<RenameStamp>> {
    match dir.0.inspect_batch_rename(name) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_source_name(name: &OsStr) -> io::Result<()> {
    if valid_component(name) && name.encode_wide().count() <= 255 {
        Ok(())
    } else {
        Err(invalid("Invalid literal Windows rename source name"))
    }
}

fn slot(index: usize) -> OsString {
    format!("entry-{index}").into()
}

fn journal_name(id: &str) -> io::Result<String> {
    stage_name(id).map(|_| format!("rename-{id}.windows-v1.jsonl"))
}

fn stage_name(id: &str) -> io::Result<String> {
    if id.is_empty()
        || id.len() > 48
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(invalid("Invalid Windows rename job ID"));
    }
    let name = format!(".xxpart-rename-{id}");
    validate_stage_name(&name)?;
    Ok(name)
}

pub(super) fn encode(name: &OsStr) -> io::Result<String> {
    path_codec::encode_text(name).map_err(io::Error::other)
}

pub(super) fn decode(name: &str) -> io::Result<OsString> {
    path_codec::decode_text(name).map_err(io::Error::other)
}

pub(super) fn json_line(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(data: &[u8]) -> io::Result<T> {
    serde_json::from_slice(data).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn collision(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, message)
}
