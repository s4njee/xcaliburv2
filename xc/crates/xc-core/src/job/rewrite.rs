//! Writing an archive again from its members: conversion (CRT-5) and edits (CRT-4).

use super::check::Expected;
use super::{
    CheckedEdit, Convert, Edit, EntryReport, ErrorReport, Ledger, Limitation, Outcome, Selection,
    SourceMapping, Stdout, archive_format, authenticate_archive, limits, sink,
};
use crate::archive::{self, Format, MemberSink};
use crate::browse::{ArchiveIndex, EntryId, EntryKind, OpenOptions};
use crate::codec::Filter;
use crate::entry::{self, Entry, Kind, Source, WalkDecision, WalkSettings};
use crate::messages::Catalogued;
use crate::platform;
use crate::progress::{Phase, Progress};
use crate::tarball::NewMember;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

/// What a conversion did not carry over, because the new format or its writer has no place for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Loss {
    /// The numbers of the owning user and group.
    Owner,
    /// The names of the owning user and group.
    OwnerNames,
    /// Symbolic links became text files that hold the target.
    Symlinks,
    /// Hard links became files of their own.
    Hardlinks,
    /// Extended attributes and access control lists.
    ExtendedAttributes,
    /// The part of a time below a second.
    ExactTimes,
    /// Comments of the archive and of its members.
    Comments,
    /// Devices, pipes and other special entries were left out.
    SpecialFiles,
}

impl Loss {
    /// English text for it.
    pub fn message(self) -> &'static str {
        self.catalogued().english
    }
}

/// What writing the members of `index` as `target` does not keep, and of how many members.
#[doc(hidden)]
pub fn conversion_losses(index: &ArchiveIndex, target: Format) -> Vec<(Loss, u64)> {
    let tar = matches!(target, Format::Tar(_));
    let named = |name: &Option<String>| name.as_deref().is_some_and(|name| !name.is_empty());
    let mut found: Vec<(Loss, u64)> = Vec::new();
    let mut add = |lost: bool, loss| {
        if lost {
            match found.iter_mut().find(|(known, _)| *known == loss) {
                Some((_, count)) => *count += 1,
                None => found.push((loss, 1)),
            }
        }
    };
    for entry in index.entries() {
        add(
            matches!(target, Format::SevenZip | Format::Rar)
                && [entry.uid, entry.gid]
                    .iter()
                    .any(|id| id.is_some_and(|id| id != 0)),
            Loss::Owner,
        );
        add(named(&entry.user) || named(&entry.group), Loss::OwnerNames);
        add(
            entry.kind == EntryKind::Symlink && target == Format::Rar,
            Loss::Symlinks,
        );
        add(entry.kind == EntryKind::Hardlink && !tar, Loss::Hardlinks);
        add(
            index.has_attributes(entry.id) && !tar,
            Loss::ExtendedAttributes,
        );
        add(
            target == Format::Zip && entry.modified.is_some_and(|time| time.nanoseconds != 0),
            Loss::ExactTimes,
        );
        add(entry.comment.is_some(), Loss::Comments);
        add(entry.kind == EntryKind::Other, Loss::SpecialFiles);
    }
    // A ZIP keeps the comment of the archive itself.
    add(
        index.info().comment.is_some() && target != Format::Zip,
        Loss::Comments,
    );
    found.sort_by_key(|&(loss, _)| loss as u8);
    found
}

/// Pass one member of the archive behind `index` to the writer of a `target` archive: as `entry`,
/// which can have another name than `original`. Links that the new archive can't have become files.
#[doc(hidden)]
pub fn emit_member(
    (index, id): (&ArchiveIndex, EntryId),
    original: &Entry,
    mut entry: Entry,
    owner: Option<(u32, u32)>,
    data: &mut dyn entry::EntryContent,
    target: Format,
    emit: &mut MemberSink<'_>,
) -> Result<()> {
    if matches!(entry.kind, Kind::Unsupported) {
        return Ok(());
    }
    let _ = entry::stripped(&entry.path, 0)?;
    if matches!(original.kind, Kind::Hardlink(_))
        && (matches!(entry.kind, Kind::File) || !matches!(target, Format::Tar(_)))
    {
        let mut reader = index.read(id)?;
        entry.kind = Kind::File;
        entry.size = reader.size();
        return emit(&entry, owner, &mut (&mut reader as &mut dyn Read));
    }
    if let Kind::Symlink(link) = &entry.kind
        && target == Format::Rar
    {
        let payload = link.as_os_str().as_encoded_bytes().to_vec();
        entry.kind = Kind::File;
        entry.size = payload.len() as u64;
        return emit(&entry, owner, &mut (&mut &payload[..] as &mut dyn Read));
    }
    emit(&entry, owner, data)
}

fn owner(index: &ArchiveIndex, id: EntryId) -> Option<(u32, u32)> {
    let info = index.entry(id)?;
    Some((info.uid?, info.gid?))
}

/// Read every member of `file`, as `change` returns it, or not at all.
fn rewrite(
    (archive, file): (&Path, &File),
    index: &ArchiveIndex,
    target: Format,
    emit: &mut MemberSink<'_>,
    mut change: impl FnMut(&Entry) -> Result<Option<Entry>>,
) -> Result<()> {
    let mut file = file.try_clone()?;
    file.rewind()?;
    let mut next = 0;
    // The new archive has the progress counters.
    let quiet = Progress::default();
    archive::visit_with_progress(
        archive,
        Some(file),
        &quiet,
        Phase::Reading,
        |original, data| {
            let id = EntryId(next);
            next += 1;
            let Some(entry) = change(original)? else {
                return Ok(());
            };
            let owner = owner(index, id);
            emit_member((index, id), original, entry, owner, data, target, emit)
        },
    )
}

fn special(entry: &Entry) -> EntryReport {
    let reason = Error::unsupported_format("a special file cannot be stored");
    EntryReport {
        path: entry.path.clone(),
        reason: ErrorReport::from(&reason),
    }
}

/// The comment that a new archive takes over from the one behind `index`.
#[doc(hidden)]
pub fn kept_comment(index: &ArchiveIndex, target: Format) -> Option<String> {
    let comment = index.info().comment.filter(|_| target == Format::Zip)?;
    crate::zip_comment::check(&comment)
        .is_ok()
        .then_some(comment)
}

fn limitations(index: &ArchiveIndex, target: Format) -> Vec<Limitation> {
    conversion_losses(index, target)
        .into_iter()
        .map(|(loss, entries)| Limitation::NotCopied { loss, entries })
        .collect()
}

impl Convert {
    pub(super) fn run(
        &self,
        stdout: &mut Option<&mut Stdout<'_>>,
        progress: &Progress,
        ledger: &mut Ledger,
    ) -> Result<Outcome> {
        let format = archive_format(self.format, &self.output)?;
        progress.phase(Phase::Scanning);
        crate::check_interrupt()?;
        let file = super::selection::source(&self.archive)?;
        let before = platform::file_metadata(&file)?;
        authenticate_archive(&self.archive, &file, &Selection::default())?;
        let index = ArchiveIndex::open_file(&self.archive, file.try_clone()?, &OpenOptions::new())?;
        if index.is_empty() {
            return Err(Error::invalid_request(
                "the archive has no members to convert",
            ));
        }
        ledger.losses = limitations(&index, format);
        progress.start(Some(index.info().unpacked_size));
        let mut budget = limits::Budget::new(
            limits::Limits::default(),
            Some(before.len()),
            match self.output.as_os_str().as_encoded_bytes() {
                b"-" => Path::new("."),
                _ => crate::parent_of(&self.output),
            },
        );
        let comment = kept_comment(&index, format);
        let mut entries = 0;
        crate::write_output(
            sink(stdout, &self.output)?,
            self.overwrite,
            None,
            |output| {
                crate::capabilities::with_rar(self.rar.as_deref(), || {
                    crate::zip_comment::write(
                        &mut progress.writer(output),
                        comment.as_deref(),
                        |output| {
                            archive::encode_members(format, output, self.level, progress, |emit| {
                                rewrite((&self.archive, &file), &index, format, emit, |entry| {
                                    budget
                                        .admit(entry)
                                        .map_err(|error| error.at_member(&entry.path))?;
                                    if matches!(entry.kind, Kind::Unsupported) {
                                        ledger.skipped.push(special(entry));
                                    } else {
                                        entries += 1;
                                    }
                                    Ok(Some(entry.clone()))
                                })
                            })
                        },
                    )
                })?;
                unchanged(&before, &platform::file_metadata(&file)?)
            },
        )
        .map_err(|error| error.in_archive(&self.archive))?;
        progress.finish();
        ledger.wrote(&self.output);
        Ok(Outcome::Converted { format, entries })
    }
}

fn unchanged(before: &platform::Metadata, now: &platform::Metadata) -> Result<()> {
    if !entry::unchanged_file(before, now) {
        return Err(Error::source_changed(
            "the archive changed while it was read",
        ));
    }
    Ok(())
}

/// A member's new name, for [`Edit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renaming {
    /// The member. What is below a folder moves with it.
    pub from: PathBuf,
    /// Its whole new name.
    pub to: PathBuf,
}

/// What an edit does to each member of an archive. Names have no `./` in front.
#[doc(hidden)]
#[derive(Default)]
pub struct Changes {
    /// Members that go.
    pub remove: HashSet<PathBuf>,
    /// Members whose place a source takes.
    pub replace: HashSet<PathBuf>,
    /// New names.
    pub moved: HashMap<PathBuf, PathBuf>,
    /// What is added, after the rest.
    pub sources: Vec<Source>,
    heirs: Heirs,
}

/// The hard links that became files because their own file went. The other links to it lead there.
#[derive(Default)]
struct Heirs {
    /// By the name of the file that went.
    by_file: HashMap<PathBuf, PathBuf>,
    /// The other way around.
    files: HashMap<PathBuf, PathBuf>,
}

impl Heirs {
    /// Another member has the name `path` from here on: neither a file that went nor an heir is the
    /// one that was meant before.
    fn forget(&mut self, path: &Path) {
        if let Some(heir) = self.by_file.remove(path) {
            self.files.remove(&heir);
        }
        if let Some(file) = self.files.remove(path) {
            self.by_file.remove(&file);
        }
    }
}

/// A member's name as edits compare it.
#[doc(hidden)]
pub fn clean_name(path: &Path) -> Result<PathBuf> {
    Ok(entry::stripped(path, 0)?.unwrap_or_default())
}

/// The names in an archive, as edits compare them.
#[doc(hidden)]
pub fn clean_names(index: &ArchiveIndex) -> Result<BTreeSet<PathBuf>> {
    index
        .entries()
        .map(|item| {
            if index.format() == Format::Zip {
                clean_name(Path::new(&item.name))
            } else {
                clean_name(&PathBuf::from(crate::platform::os_string(&item.raw_name)))
            }
        })
        .collect()
}

impl Changes {
    /// Add `sources`, each in the place of a member with its name.
    pub fn add(&mut self, sources: Vec<Source>, names: &BTreeSet<PathBuf>) -> Result<()> {
        for source in &sources {
            let path = clean_name(&source.entry.path)?;
            if !self.replace.insert(path.clone()) {
                return Err(Error::invalid_request(format!(
                    "two files would write {}",
                    path.display()
                )));
            }
            if !matches!(source.entry.kind, Kind::Directory) {
                self.remove.extend(
                    names
                        .iter()
                        .filter(|name| name.starts_with(&path) && **name != path)
                        .cloned(),
                );
            }
        }
        self.sources = sources;
        Ok(())
    }

    /// Give the members new names: each that `renames` has, with what is below it. `keep` says which
    /// ones stay as they are.
    pub fn rename(
        &mut self,
        renames: &HashMap<PathBuf, PathBuf>,
        names: &BTreeSet<PathBuf>,
        keep: impl Fn(&Path) -> bool,
    ) -> Result<()> {
        for (from, to) in renames {
            if to.as_os_str().is_empty() || from.as_os_str().is_empty() {
                return Err(Error::invalid_request("a member needs a name"));
            }
            if to.starts_with(from) && to != from {
                return Err(Error::invalid_request("cannot move a member inside itself"));
            }
        }
        let mut used = HashSet::new();
        for path in names.iter().filter(|path| !self.remove.contains(*path)) {
            let new = (!keep(path)).then(|| moved(path, renames)).flatten();
            if !used.insert(new.as_ref().unwrap_or(path).clone()) {
                return Err(Error::invalid_request(format!(
                    "rename would collide at {}",
                    new.as_ref().unwrap_or(path).display()
                )));
            }
            if let Some(new) = new {
                self.moved.insert(path.clone(), new);
            }
        }
        Ok(())
    }

    /// The member as it goes into the new archive, or nothing. The members come in their order.
    pub fn apply(&mut self, original: &Entry) -> Result<Option<Entry>> {
        let member = clean_name(&original.path)?;
        let gone = |name: &PathBuf| self.remove.contains(name) || self.replace.contains(name);
        if gone(&member) {
            self.heirs.forget(&member);
            return Ok(None);
        }
        if matches!(original.kind, Kind::Unsupported) {
            return Err(Error::unsupported_format(
                "the archive holds a special file, which the new one cannot have",
            )
            .at_member(&original.path));
        }
        let mut entry = original.clone();
        if let Some(new) = self.moved.get(&member) {
            entry.path = new.clone();
        }
        let name = clean_name(&entry.path)?;
        self.heirs.forget(&name);
        if let Kind::Hardlink(target) = &entry.kind {
            let target = clean_name(target)?;
            if gone(&target) {
                entry.kind = match self.heirs.by_file.get(&target) {
                    Some(heir) => Kind::Hardlink(heir.clone()),
                    None => {
                        self.heirs.files.insert(name.clone(), target.clone());
                        self.heirs.by_file.insert(target, name);
                        Kind::File
                    }
                };
            } else if let Some(new) = self.moved.get(&target) {
                entry.kind = Kind::Hardlink(new.clone());
            }
        }
        Ok(Some(entry))
    }

    /// Write what is added.
    pub fn append(&self, emit: &mut MemberSink<'_>) -> Result<()> {
        for source in &self.sources {
            if matches!(source.entry.kind, Kind::File) {
                let mut file = source.open()?;
                let opened = file.try_clone()?;
                let mut member = NewMember::new(source, Some(&opened), &mut file)?;
                emit(&source.entry, None, &mut member)?;
                source.check_file(&file)?;
            } else {
                let mut nothing = io::empty();
                let mut member = NewMember::new(source, None, &mut nothing)?;
                emit(&source.entry, None, &mut member)?;
            }
        }
        Ok(())
    }
}

/// `path` with the longest of its folders that `renames` has replaced.
fn moved(path: &Path, renames: &HashMap<PathBuf, PathBuf>) -> Option<PathBuf> {
    path.ancestors().find_map(|prefix| {
        let to = renames.get(prefix)?;
        let below = path.strip_prefix(prefix).expect("an ancestor");
        Some(if below.as_os_str().is_empty() {
            to.clone()
        } else {
            to.join(below)
        })
    })
}

impl CheckedEdit {
    /// Prepare a verified edit against the same file the index describes.
    /// Release any browsing handles before running the request on Windows.
    pub fn new(index: &ArchiveIndex, mut edit: Edit) -> Result<Self> {
        check_editable(index)?;
        edit.archive = index.path().to_owned();
        edit.verify = true;
        edit.validate()?;
        Ok(Self {
            edit,
            original: index.edit_revision()?,
        })
    }

    pub(super) fn validate(&self) -> Result<()> {
        if !self.edit.verify {
            return Err(Error::invalid_request(
                "an edit of an open archive must be verified",
            ));
        }
        self.edit.validate()
    }
}

impl Edit {
    pub(super) fn validate(&self) -> Result<()> {
        if self.add.is_empty()
            && self.add_as.is_empty()
            && self.remove.is_empty()
            && self.rename.is_empty()
            && self.comment.is_none()
        {
            return Err(Error::invalid_request("the edit changes nothing"));
        }
        if self.archive == Path::new("-") {
            return Err(Error::invalid_request("editing needs a named archive"));
        }
        for path in self
            .remove
            .iter()
            .chain(
                self.rename
                    .iter()
                    .flat_map(|rename| [&rename.from, &rename.to]),
            )
            .chain(self.add_as.iter().map(|added| &added.member))
        {
            if clean_name(path)?.as_os_str().is_empty() {
                return Err(Error::invalid_request("a member needs a name"));
            }
        }
        Ok(())
    }

    fn sources(&self, archive: &Path) -> Result<Vec<Source>> {
        let mut roots: Vec<_> = crate::tarball::source_roots(self.add.iter().cloned())?;
        for SourceMapping { source, member } in &self.add_as {
            roots.push((source.clone(), clean_name(member)?));
        }
        if roots.is_empty() {
            return Ok(Vec::new());
        }
        entry::walk_sources(
            roots,
            &[archive],
            WalkSettings {
                depth_limit: usize::MAX,
                report_output: true,
                ..WalkSettings::default()
            },
            |_| Ok(WalkDecision::Include),
            |_, _, _| true,
        )
    }

    fn changes(&self, archive: &Path, index: &ArchiveIndex) -> Result<Changes> {
        let names = clean_names(index)?;
        let mut changes = Changes::default();
        for path in &self.remove {
            let path = clean_name(path)?;
            let before = changes.remove.len();
            changes
                .remove
                .extend(names.iter().filter(|name| name.starts_with(&path)).cloned());
            if changes.remove.len() == before && !changes.remove.contains(&path) {
                return Err(Error::no_such_member(format!(
                    "no member named {}",
                    path.display()
                )));
            }
        }
        let mut renames = HashMap::new();
        for Renaming { from, to } in &self.rename {
            let (from, to) = (clean_name(from)?, clean_name(to)?);
            if !names
                .iter()
                .any(|name| name.starts_with(&from) && !changes.remove.contains(name))
            {
                return Err(Error::no_such_member(format!(
                    "no member named {}",
                    from.display()
                )));
            }
            if renames.insert(from.clone(), to).is_some() {
                return Err(Error::invalid_request(format!(
                    "two new names for {}",
                    from.display()
                )));
            }
        }
        changes.rename(&renames, &names, |_| false)?;
        // What is added takes the place of what is there after the rest.
        let mut now = BTreeSet::new();
        for name in names.iter().filter(|name| !changes.remove.contains(*name)) {
            now.insert(changes.moved.get(name).unwrap_or(name).clone());
        }
        let mut added = Changes::default();
        added.add(self.sources(archive)?, &now)?;
        // Back to the names that the archive has.
        for name in &names {
            let new = changes.moved.get(name).unwrap_or(name);
            if added.remove.contains(new) || added.replace.contains(new) {
                changes.remove.insert(name.clone());
            }
        }
        changes.sources = added.sources;
        Ok(changes)
    }

    pub(super) fn run(
        &self,
        original: Option<crate::browse::source::EditRevision>,
        progress: &Progress,
        ledger: &mut Ledger,
    ) -> Result<Outcome> {
        progress.phase(Phase::Scanning);
        // Through a link, the file that it names is changed.
        let path = fs::canonicalize(&self.archive)
            .map_err(|error| Error::io(error, "opening", &self.archive))?;
        if crate::browse::volumes::Volumes::find(&path)?.is_some() {
            return Err(split());
        }
        let file = File::open(&path).map_err(|error| Error::io(error, "opening", &path))?;
        let before = platform::file_metadata(&file)?;
        if let Some(original) = original
            && crate::browse::source::EditRevision::of(&file, &before)? != original
        {
            return Err(Error::source_changed(
                "the archive changed since it was opened",
            ));
        }
        if !before.is_file() {
            return Err(Error::invalid_request(
                "editing needs a regular archive file",
            ));
        }
        let kept = is_age(&file)?
            .then(|| crate::envelope::keep(&path))
            .transpose()?;
        let index = ArchiveIndex::open_file(&path, file.try_clone()?, &OpenOptions::new())?;
        let format = index.format();
        check_editable(&index)?;
        refuse_manifest(&path, kept.is_none().then_some(&file), format)?;
        let mark = crate::downloaded::Mark::read(&path, Some(&file))?;
        ledger.losses = limitations(&index, format);
        if let Some(comment) = &self.comment {
            if format != Format::Zip {
                return Err(Error::invalid_request("only a ZIP archive has a comment"));
            }
            crate::zip_comment::check(comment)?;
        }
        let comment = self
            .comment
            .clone()
            .or_else(|| kept_comment(&index, format));
        let mut changes = self.changes(&path, &index)?;
        progress.start(None);
        let mut entries = 0;
        let mut approve = |dest: &Path| {
            if let Some(original) = original {
                let current =
                    File::open(dest).map_err(|error| Error::io(error, "checking", dest))?;
                let metadata = platform::file_metadata(&current)?;
                if crate::browse::source::EditRevision::of(&current, &metadata)? != original {
                    return Err(Error::source_changed(
                        "the archive changed while the edit was prepared",
                    ));
                }
            } else {
                unchanged(&before, &platform::metadata(dest)?)?;
            }
            Ok(true)
        };
        let expected = RefCell::new(Expected::new(self.verify));
        crate::write_output_verified(
            crate::Sink::File(&path),
            &mut approve,
            Some(&before),
            mark.as_ref(),
            |output| {
                // The read handles must be closed before the staged archive replaces the file.
                // Windows can refuse replacement while any of these handles remain open.
                let (file, index, kept) = (file, index, kept);
                expected.borrow_mut().write(output, |expected, output| {
                    let mut encode = |output: &mut dyn Write| {
                        let mut output = progress.writer(output);
                        crate::zip_comment::write(&mut output, comment.as_deref(), |output| {
                            archive::encode_members_with_index(
                                format,
                                output,
                                None,
                                progress,
                                |emit| {
                                    let emit: &mut MemberSink<'_> = &mut |entry, owner, data| {
                                        entries += 1;
                                        expected.member(&entry.path, &entry.kind, entry.size);
                                        emit(entry, owner, data)
                                    };
                                    rewrite((&path, &file), &index, format, emit, |entry| {
                                        changes.apply(entry)
                                    })?;
                                    changes.append(emit)
                                },
                            )
                        })
                    };
                    match &kept {
                        Some(kept) => kept.write(format, output, encode).map(drop),
                        None => encode(output).map(drop),
                    }
                })
            },
            |file| expected.borrow_mut().check(&path, file, progress),
        )
        .map_err(|error| error.in_archive(&self.archive))?;
        progress.finish();
        ledger.wrote(&self.archive);
        Ok(Outcome::Edited { format, entries })
    }
}

/// Check that an archive can be changed in place, with everything in it that is not to change.
#[doc(hidden)]
pub fn check_editable(index: &ArchiveIndex) -> Result<()> {
    check_editable_info(&index.info())
}

/// Check edit support using facts already collected by an archive browser.
pub fn check_editable_info(info: &crate::browse::ArchiveInfo) -> Result<()> {
    let format = info.format;
    if !matches!(format, Format::Tar(_) | Format::Zip | Format::SevenZip) {
        return Err(Error::unsupported_format(
            "editing supports tar, ZIP and 7z",
        ));
    }
    format.check_create(None)?;
    if info.encrypted_headers || info.encrypted_entries > 0 {
        return Err(encrypted());
    }
    if info.volumes > 1 {
        return Err(split());
    }
    if info.multi_volume || info.prefix > 0 {
        return Err(Error::unsupported_format(
            "an archive of several volumes, or inside another file, cannot be changed",
        ));
    }
    Ok(())
}

/// Writing the changed archive in place of one volume would lose the others.
fn split() -> Error {
    Error::unsupported_format(
        "a split archive cannot be changed; make one file of it with convert first",
    )
}

#[doc(hidden)]
pub fn encrypted() -> Error {
    Error::unsupported_format(
        "an encrypted archive cannot be changed, because the new one would not be encrypted",
    )
}

fn is_age(file: &File) -> Result<bool> {
    use crate::platform::FileReadAt;
    let mut magic = [0; 64];
    let n = file.read_at(&mut magic, 0)?;
    Ok(crate::envelope::is_age(&magic[..n]))
}

/// A manifest would describe the archive as it was. `file` is missing for an archive inside age,
/// which gets a new one.
fn refuse_manifest(path: &Path, file: Option<&File>, format: Format) -> Result<()> {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".manifest");
    let embedded = match file {
        Some(file) if format == Format::Tar(Filter::Zstd) => {
            crate::manifest::embedded_tar_zstd(&mut file.try_clone()?)?.is_some()
        }
        _ => false,
    };
    if embedded || fs::symlink_metadata(&beside).is_ok() {
        return Err(Error::unsupported_format(
            "the archive has a manifest, which would no longer describe it; use xc add, rm or mv",
        ));
    }
    Ok(())
}
