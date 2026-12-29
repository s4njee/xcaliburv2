//! Read-only inspection of an extraction's archive and destination.

use super::conflicts::file_state;
use super::limits::Budget;
use super::names::NameRules;
use super::{
    Extract, Ledger, Outcome, Request, Selected, Selection, extract_into, restore_selection,
};
use crate::entry::{self, Entry, Extractor, Kind};
use crate::platform::{self, FileReadAt, Metadata, MetadataExt};
use crate::progress::{Phase, Progress};
use crate::questions::{self, Asker, Conflict, FileKind, FileState, OnConflict, Snapshot};
use crate::{Error, ErrorKind, ErrorReport, Result, archive};
use cap_std::{ambient_authority, fs::Dir};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An extraction prepared against one open archive and a revision of its
/// destination. Review [`preview`](Self::preview) before starting the plan with
/// [`super::Engine::start_planned`].
pub struct ExtractPlan {
    request: Request,
    archive: File,
    original: Metadata,
    selected: Option<Selected>,
    preview: ExtractPreview,
    observed: Observed,
    rejected_selection: Option<ErrorReport>,
    stops_at: Option<Error>,
    appledouble: bool,
    password: Option<Arc<crate::archive_secret::Secret>>,
}

/// What preflight found before any destination writes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ExtractPreview {
    /// The directory relative to which member paths are shown.
    pub destination: PathBuf,
    /// How the destination was chosen.
    pub choice: DestinationChoice,
    /// When completed members are committed to the destination.
    pub publication: ExtractPublication,
    /// One row per archive member considered, with its expected disposition.
    pub entries: Vec<PlannedEntry>,
    /// Conflicts in archive order, including conflicting names within the archive.
    pub conflicts: Vec<Conflict>,
    /// The number of entries expected to be written if unresolved conflicts allow it.
    pub write_entries: u64,
    /// The estimated logical payload bytes to be written. Counts full member
    /// sizes for sparse files, and assumes unresolved conflicts can be written.
    pub write_bytes: u64,
    /// Peak logical payload in the staging directory, including replaced
    /// files held there until commit.
    pub staging_bytes: u64,
    /// Logical payload needed on the destination filesystem. Staged bytes are
    /// counted once. Allocation, journal space, quotas, and other writers can
    /// change actual needs.
    pub required_bytes: u64,
    /// Bytes available to the current user on the destination filesystem at review time.
    pub available_bytes: u64,
    /// Metadata classes omitted by the extraction policy.
    pub omitted_metadata: Vec<MetadataOmission>,
}

/// Whether a failure rolls back earlier members of the job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ExtractPublication {
    /// Stage each new member and roll back the job on failure or cancellation.
    Transactional,
    /// Keep completed members after a failure. Suitable for large extractions
    /// where keeping the previous files until commit would take too much space.
    PerFile,
}

/// Why a particular extraction directory was chosen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DestinationChoice {
    /// The caller specified a destination directory.
    Explicit,
    /// Extract into the containing directory, keeping this single archive root.
    ArchiveRoot(PathBuf),
    /// Put the archive's content into an archive-named wrapper directory.
    Wrapper,
}

/// Metadata the extraction policy does not fully restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MetadataOmission {
    /// The stored owner and group.
    Owner,
    /// Extended attributes, access control lists and security labels.
    ExtendedAttributes,
    /// Access time and creation time.
    OtherTimestamps,
    /// Permission bits removed by the process umask.
    MaskedPermissions,
    /// Setuid, setgid and sticky mode bits.
    SpecialPermissions,
}

/// One member and what the extraction would do with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlannedEntry {
    /// Original member path.
    pub member: PathBuf,
    /// Projected destination path, relative to [`ExtractPreview::destination`].
    pub destination: Option<PathBuf>,
    /// Kind of the projected entry.
    pub kind: FileKind,
    /// Logical bytes in the file payload. Links with no independent payload use zero.
    pub bytes: u64,
    /// The disposition after applying the extraction policy.
    pub action: PlannedAction,
}

/// The action expected for a member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PlannedAction {
    /// Create the entry.
    Create,
    /// Update a directory that is already present.
    Merge,
    /// Replace a conflicting entry.
    Replace,
    /// Preserve the existing entry as a numbered backup and write the incoming one.
    Backup,
    /// Write under the new name shown in the row.
    KeepBoth,
    /// Ask what to do before writing this member.
    Ask,
    /// Leave the entry out for the reason given.
    Skip(String),
    /// Refuse the entry for the reason given.
    Reject(ErrorReport),
}

impl PlannedAction {
    fn writes(&self) -> bool {
        !matches!(self, Self::Skip(_) | Self::Reject(_))
    }
}

#[derive(Default)]
pub(super) struct Omissions {
    entries: Vec<PlannedEntry>,
    first_rejection: Option<ErrorReport>,
}

impl Omissions {
    pub(super) fn rejected(&mut self, member: &Entry, error: Error) {
        let report = ErrorReport::from(&error.at_member(&member.path));
        self.first_rejection.get_or_insert_with(|| report.clone());
        self.entries.push(row(
            &member.path,
            member,
            None,
            PlannedAction::Reject(report),
        ));
    }

    pub(super) fn stripped(&mut self, member: &Entry) {
        self.entries.push(row(
            &member.path,
            member,
            None,
            PlannedAction::Skip("removed by strip-components or the archive root marker".into()),
        ));
    }
}

impl ExtractPlan {
    pub(super) fn prepare(
        request: Request,
        here: bool,
        publication: ExtractPublication,
        skip_mac_metadata: bool,
    ) -> Result<Self> {
        crate::browse::with_name_encoding(request.name_encoding(), || {
            Self::prepare_named(request, here, publication, skip_mac_metadata)
        })
    }

    fn prepare_named(
        mut request: Request,
        here: bool,
        publication: ExtractPublication,
        skip_mac_metadata: bool,
    ) -> Result<Self> {
        let selected_request = match &request {
            Request::Extract(_) => None,
            Request::ExtractSelected(request) => Some(request),
            _ => {
                return Err(Error::invalid_request(
                    "preflight needs an extraction request",
                ));
            }
        };
        request.validate()?;
        let extract = extraction(&request);
        if extract.archive == Path::new("-") {
            return Err(Error::invalid_request(
                "preflight needs a regular archive file",
            ));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NONBLOCK);
        let mut archive = options
            .open(&extract.archive)
            .map_err(|error| Error::io(error, "opening", &extract.archive))?;
        if crate::browse::volumes::Volumes::find(&extract.archive)?.is_some() {
            archive = crate::browse::volumes::open(&extract.archive)?;
        }
        let original = platform::file_metadata(&archive)?;
        if !original.is_file() {
            return Err(Error::invalid_request(
                "preflight needs a regular archive file",
            ));
        }
        let progress = Progress::default();
        let mut omitted = Omissions::default();
        let selected = selected_request
            .map(|request| {
                Selected::open_file(request, archive.try_clone()?, &progress, &mut omitted)
            })
            .transpose()?;
        let rejected_selection = omitted.first_rejection.take();
        let mut members = Vec::new();
        if let Some(selected) = &selected {
            members.extend(selected.planned_entries().map(|(member, entry)| {
                (
                    member.to_owned(),
                    entry.clone(),
                    Ok(Some(entry.path.clone())),
                )
            }));
        } else {
            let selection = Selection::from(extract);
            archive::visit_with_progress(
                &extract.archive,
                Some(archive.try_clone()?),
                &progress,
                Phase::Scanning,
                |entry, _| {
                    let path = if selection.includes(&entry.path) {
                        entry::stripped(&entry.path, selection.strip)
                    } else {
                        omitted.entries.push(row(
                            &entry.path,
                            entry,
                            None,
                            PlannedAction::Skip("excluded by member selection".into()),
                        ));
                        return Ok(());
                    };
                    members.push((entry.path.clone(), entry.clone(), path));
                    Ok(())
                },
            )?;
        }
        distinguish_source(&archive, &original)?;
        archive.rewind()?;
        if skip_mac_metadata
            && match &selected {
                Some(selected) => selected.is_zip(),
                None => {
                    let mut prefix = [0; 8];
                    let read = archive.read_at(&mut prefix, 0)?;
                    archive::Format::detect(&prefix[..read]) == archive::Format::Zip
                }
            }
        {
            members.retain(|(member, entry, _)| {
                let skip = entry::is_mac_metadata(member);
                if skip {
                    omitted.entries.push(row(
                        member,
                        entry,
                        None,
                        PlannedAction::Skip("Finder metadata".into()),
                    ));
                }
                !skip
            });
        }

        let (base, existing) = locate(&extract.destination)?;
        let mut observed = Observed::new(&existing)?;
        let (destination, choice) = if here {
            choose_destination(&extract.archive, base, &mut observed, &members)?
        } else {
            (base, DestinationChoice::Explicit)
        };
        let (_, available_at) = locate(&destination)?;
        let available_bytes = super::limits::free_bytes_at(&available_at)?;
        let mut inspector = Inspector::new(
            &destination,
            &mut observed,
            extract.conflicts,
            (original.dev(), original.ino()),
            publication,
            NameRules::for_directory(&available_at),
        );
        inspector.observe_root()?;
        let strip = if selected.is_some() {
            0
        } else {
            extract.strip_components
        };
        let mut entries = omitted.entries;
        let archive_bytes = Some(original.len());
        let mut budget = Budget::new(extract.limits, archive_bytes, &available_at);
        let mut stops_at = rejected_selection.as_ref().map(ErrorReport::to_error);
        for (member, entry, path) in members {
            crate::check_interrupt()?;
            let counts = match &path {
                Ok(Some(path)) => {
                    !path.as_os_str().is_empty() || !matches!(entry.kind, Kind::Directory)
                }
                Ok(None) => false,
                Err(_) => true,
            };
            if counts
                && stops_at.is_none()
                && let Err(error) = budget.admit(&entry)
            {
                stops_at = Some(error.at_member(&entry.path));
            }
            let row = inspector.inspect(&member, &entry, path, strip)?;
            if let PlannedAction::Reject(report) = &row.action {
                stops_at.get_or_insert_with(|| report.to_error());
            }
            entries.push(row);
        }
        let conflicts = inspector.conflicts;
        let staging_bytes = inspector.staging_bytes;
        let omitted_metadata = vec![
            MetadataOmission::Owner,
            MetadataOmission::ExtendedAttributes,
            MetadataOmission::OtherTimestamps,
            MetadataOmission::MaskedPermissions,
            MetadataOmission::SpecialPermissions,
        ];
        let (write_entries, write_bytes) = entries
            .iter()
            .filter(|entry| entry.action.writes())
            .fold((0u64, 0u64), |(count, bytes), entry| {
                (count + 1, bytes.saturating_add(entry.bytes))
            });
        let preview = ExtractPreview {
            destination: destination.clone(),
            choice,
            publication,
            entries,
            conflicts,
            write_entries,
            write_bytes,
            staging_bytes,
            required_bytes: write_bytes,
            available_bytes,
            omitted_metadata,
        };
        match &mut request {
            Request::Extract(request) => request.destination = destination,
            Request::ExtractSelected(request) => request.extract.destination = destination,
            _ => unreachable!("validated extraction request"),
        }

        Ok(Self {
            request,
            archive,
            original,
            selected,
            preview,
            observed,
            rejected_selection,
            stops_at,
            appledouble: crate::macos_metadata::enabled(),
            password: crate::archive_secret::current(),
        })
    }

    /// The read-only summary to display before starting extraction.
    pub fn preview(&self) -> &ExtractPreview {
        &self.preview
    }

    pub(super) fn into_preview(self) -> (ExtractPreview, Option<Error>) {
        (self.preview, self.stops_at)
    }

    pub(super) fn request(&self) -> &Request {
        &self.request
    }

    pub(super) fn password(&self) -> Option<Arc<crate::archive_secret::Secret>> {
        self.password.clone()
    }

    pub(super) fn appledouble(&self) -> bool {
        self.appledouble
    }

    pub(super) fn execute(
        self,
        progress: &Progress,
        asker: &Asker,
        ledger: &mut Ledger,
    ) -> Result<Outcome> {
        crate::check_interrupt()?;
        let extract = extraction(&self.request);
        distinguish_source(&self.archive, &self.original)?;
        let publication = Some(self.preview.publication);
        Extractor::recover(&extract.destination)?;
        self.observed.revalidate()?;
        if let Some(report) = self.rejected_selection {
            return Err(report.to_error());
        }
        for rejected in self
            .preview
            .entries
            .iter()
            .filter_map(|entry| match &entry.action {
                PlannedAction::Reject(report) => Some(report),
                _ => None,
            })
        {
            if !extract.keep_going || matches!(rejected.kind, ErrorKind::UnsafePath { .. }) {
                return Err(rejected.to_error());
            }
        }
        let entries = match self.selected {
            Some(selected) => restore_selection(
                extract,
                &selected,
                progress,
                Some(asker),
                None,
                false,
                ledger,
                publication,
            )?,
            None => extract_into(
                (&extract.archive, Some(self.archive)),
                &extract.destination,
                Selection {
                    report_restored: true,
                    skip_root_marker: true,
                    publication,
                    ..extract.into()
                },
                progress,
                Some(asker),
                None,
                ledger,
            )?,
        };
        Ok(Outcome::Extracted { entries })
    }
}

fn extraction(request: &Request) -> &Extract {
    match request {
        Request::Extract(extract) => extract,
        Request::ExtractSelected(request) => &request.extract,
        _ => unreachable!("validated extraction request"),
    }
}

fn distinguish_source(archive: &File, original: &Metadata) -> Result<()> {
    if !entry::unchanged_file(original, &platform::file_metadata(archive)?) {
        return Err(Error::source_changed(
            "archive changed since preflight started",
        ));
    }
    Ok(())
}

/// Resolve existing ancestors of a user-supplied destination. The returned
/// root is absolute so a later change of working directory cannot move it.
fn locate(path: &Path) -> Result<(PathBuf, PathBuf)> {
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    let path = std::path::absolute(path)?;
    for ancestor in path.ancestors() {
        match fs::canonicalize(ancestor) {
            Ok(existing) => {
                let suffix = path
                    .strip_prefix(ancestor)
                    .expect("ancestor of destination");
                if suffix
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                {
                    return Err(Error::invalid_request(
                        "a missing destination directory cannot be followed by '..'",
                    ));
                }
                let destination = if suffix.as_os_str().is_empty() {
                    existing.clone()
                } else {
                    existing.join(suffix)
                };
                return Ok((destination, existing));
            }
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && ancestor.parent().is_some() => {}
            Err(error) => return Err(Error::io(error, "checking destination", ancestor)),
        }
    }
    unreachable!("absolute paths have a root")
}

struct Observed {
    root: Dir,
    /// Where `root` is.
    root_path: PathBuf,
    paths: BTreeMap<PathBuf, Option<Snapshot>>,
    ancestors: BTreeMap<PathBuf, Option<(u64, u64)>>,
}

impl Observed {
    /// `existing` is the folder on disk that the destination is, or is to be made in.
    fn new(existing: &Path) -> Result<Self> {
        let open = |path: &Path| Dir::open_ambient_dir(path, ambient_authority());
        let mut root_path = Path::new("/");
        let root = match open(root_path) {
            // In a sandbox only the destination can be opened.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                root_path = existing;
                open(existing)?
            }
            root => root?,
        };
        Ok(Self {
            root,
            root_path: root_path.to_owned(),
            paths: BTreeMap::new(),
            ancestors: BTreeMap::new(),
        })
    }

    fn snapshot(&self, path: &Path) -> Result<Option<Snapshot>> {
        let metadata = match self.relative(path) {
            Some(relative) => self.root.symlink_metadata(relative),
            None => platform::cap_metadata(path, false),
        };
        Snapshot::from_metadata(metadata, path)
    }

    /// `path` from `root`, or `None` if it is not in there.
    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let relative = path.strip_prefix(&self.root_path).ok()?;
        Some(if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        })
    }

    fn see(&mut self, path: &Path) -> Result<Option<Snapshot>> {
        if let Some(snapshot) = self.paths.get(path) {
            return Ok(*snapshot);
        }
        let snapshot = self.snapshot(path)?;
        self.paths.insert(path.to_owned(), snapshot);
        Ok(snapshot)
    }

    fn revalidate(&self) -> Result<()> {
        for (path, before) in &self.ancestors {
            crate::check_interrupt()?;
            let after = self.snapshot(path);
            if !after.is_ok_and(|after| {
                after.is_none_or(|after| after.state.kind == FileKind::Directory)
                    && *before == directory_identity(after)
            }) {
                return Err(changed(path));
            }
        }
        for (path, before) in &self.paths {
            crate::check_interrupt()?;
            let after = self.snapshot(path);
            if !after.is_ok_and(|after| *before == after) {
                return Err(changed(path));
            }
        }
        Ok(())
    }
}

fn directory_identity(snapshot: Option<Snapshot>) -> Option<(u64, u64)> {
    snapshot
        .filter(|snapshot| snapshot.state.kind == FileKind::Directory)
        .map(|snapshot| snapshot.identity())
}

fn changed(path: &Path) -> Error {
    Error::new(
        ErrorKind::Conflict,
        format!(
            "{} changed since preflight; review a new extraction plan",
            path.display()
        ),
    )
}

type Member = (PathBuf, Entry, Result<Option<PathBuf>>);

fn choose_destination(
    archive: &Path,
    base: PathBuf,
    observed: &mut Observed,
    members: &[Member],
) -> Result<(PathBuf, DestinationChoice)> {
    let mut roots = members.iter().filter_map(|(_, entry, path)| {
        let mut parts = path.as_ref().ok()?.as_ref()?.iter();
        let first = parts.next()?;
        Some((
            first,
            parts.next().is_some() || matches!(entry.kind, Kind::Directory),
        ))
    });
    if let Some((first, true)) = roots.next()
        && roots.all(|(part, directory)| part == first && directory)
    {
        return Ok((base, DestinationChoice::ArchiveRoot(first.into())));
    }
    let stem = archive_stem(archive);
    for number in 1u64.. {
        crate::check_interrupt()?;
        let mut name = stem.clone();
        if number > 1 {
            name.push(format!("-{number}"));
        }
        let candidate = base.join(name);
        if observed.see(&candidate)?.is_none() {
            return Ok((candidate, DestinationChoice::Wrapper));
        }
    }
    unreachable!("exhausted wrapper names")
}

/// The name of an archive without what tells its format, that it is encrypted, or which part it is.
#[doc(hidden)]
pub fn archive_stem(archive_path: &Path) -> OsString {
    let archive = crate::browse::volumes::whole_name(archive_path);
    let archive = archive.as_ref().map_or(archive_path, Path::new);
    let sealed = archive
        .extension()
        .is_some_and(|end| end.eq_ignore_ascii_case("age"));
    let archive = if sealed {
        Path::new(archive.file_stem().unwrap_or_default())
    } else {
        archive
    };
    let Some(name) = archive.file_name() else {
        return "archive".into();
    };
    let bytes = name.as_encoded_bytes();
    let valid = |name: &OsStr| !name.is_empty() && name != "." && name != "..";
    super::capabilities::formats()
        .into_iter()
        .flat_map(|format| format.suffixes())
        .filter_map(|suffix| {
            let at = bytes.len().checked_sub(suffix.len())?;
            let (stem, ending) = bytes.split_at(at);
            if !ending.eq_ignore_ascii_case(suffix.as_bytes()) {
                return None;
            }
            // SAFETY: the ASCII suffix starts at a boundary of this encoded OsStr.
            let stem = unsafe { OsStr::from_encoded_bytes_unchecked(stem) };
            valid(stem).then_some(stem)
        })
        .min_by_key(|stem| stem.len())
        .or_else(|| archive.file_stem().filter(|stem| valid(stem)))
        .unwrap_or(name)
        .to_owned()
}

struct Inspector<'a> {
    root: &'a Path,
    observed: &'a mut Observed,
    occupied: HashMap<PathBuf, FileState>,
    // These directories do not exist on disk, or will replace non-directories.
    created: HashSet<PathBuf>,
    populated: HashSet<PathBuf>,
    renames: Vec<(PathBuf, PathBuf)>,
    skipped: Vec<PathBuf>,
    conflicts: Vec<Conflict>,
    policy: OnConflict,
    archive_identity: (u64, u64),
    publication: ExtractPublication,
    held_bytes: u64,
    staging_bytes: u64,
    rules: NameRules,
    directory_spellings: HashMap<PathBuf, PathBuf>,
}

impl<'a> Inspector<'a> {
    fn new(
        root: &'a Path,
        observed: &'a mut Observed,
        policy: OnConflict,
        archive_identity: (u64, u64),
        publication: ExtractPublication,
        rules: NameRules,
    ) -> Self {
        Self {
            root,
            observed,
            occupied: HashMap::new(),
            created: HashSet::new(),
            populated: HashSet::new(),
            renames: Vec::new(),
            skipped: Vec::new(),
            conflicts: Vec::new(),
            policy,
            archive_identity,
            publication,
            held_bytes: 0,
            staging_bytes: 0,
            rules,
            directory_spellings: HashMap::new(),
        }
    }

    fn observe_root(&mut self) -> Result<()> {
        for ancestor in self.root.ancestors().skip(1) {
            let snapshot = self.observed.snapshot(ancestor)?;
            if snapshot.is_some_and(|snapshot| snapshot.state.kind != FileKind::Directory) {
                return Err(changed(ancestor));
            }
            self.observed
                .ancestors
                .insert(ancestor.to_owned(), directory_identity(snapshot));
        }
        if let Some(state) = self.observed.see(self.root)?
            && state.state.kind != FileKind::Directory
        {
            return Err(Error::new(
                ErrorKind::Conflict,
                format!("{} is not an extraction directory", self.root.display()),
            ));
        }
        Ok(())
    }

    fn current(&mut self, path: &Path) -> Result<Option<FileState>> {
        if let Some(state) = self.occupied.get(self.rules.key(path).as_ref()) {
            return Ok(Some(*state));
        }
        if path
            .ancestors()
            .skip(1)
            .any(|parent| self.created.contains(self.rules.key(parent).as_ref()))
        {
            return Ok(None);
        }
        self.observed
            .see(&self.root.join(path))
            .map(|s| s.map(|s| s.state))
    }

    fn inspect(
        &mut self,
        member: &Path,
        entry: &Entry,
        path: Result<Option<PathBuf>>,
        strip: usize,
    ) -> Result<PlannedEntry> {
        let mut path = match path {
            Err(error) => return Ok(rejected(member, entry, None, error)),
            Ok(None) => {
                return Ok(row(
                    member,
                    entry,
                    None,
                    PlannedAction::Skip("removed by strip-components".into()),
                ));
            }
            Ok(Some(path))
                if path.as_os_str().is_empty() && matches!(entry.kind, Kind::Directory) =>
            {
                return Ok(row(
                    member,
                    entry,
                    None,
                    PlannedAction::Skip("archive root marker".into()),
                ));
            }
            Ok(Some(path)) => path,
        };
        if let Some((suffix, new)) = self
            .renames
            .iter()
            .rev()
            .find_map(|(old, new)| self.rules.remainder(&path, old).map(|suffix| (suffix, new)))
        {
            path = if suffix.as_os_str().is_empty() {
                new.clone()
            } else {
                new.join(suffix)
            };
        }
        if self
            .skipped
            .iter()
            .any(|ancestor| self.rules.remainder(&path, ancestor).is_some())
        {
            return Ok(row(
                member,
                entry,
                Some(path),
                PlannedAction::Skip("directory kept by conflict policy".into()),
            ));
        }
        if let Err(error) = validate_member(entry, &path, strip) {
            return Ok(rejected(member, entry, Some(path), error));
        }

        let mut parent = PathBuf::new();
        let mut new_parents = Vec::new();
        for component in crate::parent_of(&path).iter() {
            if component == "." {
                continue;
            }
            parent.push(component);
            match self.current(&parent)? {
                Some(state) if state.kind == FileKind::Directory => {}
                Some(state) => {
                    let kind = if state.kind == FileKind::Symlink {
                        ErrorKind::UnsafePath {
                            entry: member.to_owned(),
                        }
                    } else {
                        ErrorKind::Conflict
                    };
                    let error = Error::new(
                        kind,
                        format!("{} blocks the parent directory", parent.display()),
                    );
                    return Ok(rejected(member, entry, Some(path), error));
                }
                None => new_parents.push(parent.clone()),
            }
        }

        let incoming = file_state(entry);
        let previous = self.current(&path)?;
        let (action, destination) = match previous {
            None => (PlannedAction::Create, path),
            Some(existing)
                if existing.kind == FileKind::Directory
                    && incoming.kind == FileKind::Directory
                    && self
                        .directory_spellings
                        .get(self.rules.key(&path).as_ref())
                        .is_none_or(|prior| *prior == path) =>
            {
                (PlannedAction::Merge, path)
            }
            Some(existing) => self.place(member, entry, path, existing, incoming)?,
        };
        if action.writes() {
            if let Some(existing) = previous
                && existing.kind == FileKind::File
                && matches!(action, PlannedAction::Replace | PlannedAction::Ask)
            {
                self.held_bytes = self.held_bytes.saturating_add(existing.size);
            }
            let member_bytes = if matches!(entry.kind, Kind::File) {
                entry.size
            } else {
                0
            };
            self.staging_bytes = self
                .staging_bytes
                .max(self.held_bytes.saturating_add(member_bytes));
            if self.publication == ExtractPublication::PerFile {
                self.held_bytes = 0;
            }
            for parent in new_parents {
                self.populated
                    .insert(self.rules.key(crate::parent_of(&parent)).into_owned());
                let key = self.rules.key(&parent).into_owned();
                self.created.insert(key.clone());
                self.occupied.insert(
                    key,
                    FileState {
                        kind: FileKind::Directory,
                        size: 0,
                        modified: None,
                    },
                );
            }
            let key = self.rules.key(&destination).into_owned();
            if incoming.kind == FileKind::Directory {
                if matches!(action, PlannedAction::Create | PlannedAction::KeepBoth)
                    || previous.is_some_and(|prior| prior.kind != FileKind::Directory)
                {
                    self.created.insert(key.clone());
                }
                if self.rules.fold_case || self.rules.normalize {
                    self.directory_spellings
                        .entry(key.clone())
                        .or_insert_with(|| destination.clone());
                }
            }
            self.populated
                .insert(self.rules.key(crate::parent_of(&destination)).into_owned());
            self.occupied.insert(key, incoming);
        }
        Ok(row(member, entry, Some(destination), action))
    }

    fn place(
        &mut self,
        member: &Path,
        entry: &Entry,
        path: PathBuf,
        existing: FileState,
        incoming: FileState,
    ) -> Result<(PlannedAction, PathBuf)> {
        let keep_both_name = if matches!(self.policy, OnConflict::KeepBoth | OnConflict::Ask) {
            questions::keep_both_name(&path, 2, |candidate| {
                self.current(candidate).map(|s| s.is_some())
            })?
        } else {
            path.clone()
        };
        self.conflicts.push(Conflict {
            path: path.clone(),
            existing,
            incoming,
            keep_both_name: keep_both_name.clone(),
        });
        if !matches!(self.policy, OnConflict::Skip | OnConflict::KeepBoth)
            && self
                .observed
                .paths
                .get(&self.root.join(&path))
                .and_then(|snapshot| *snapshot)
                .is_some_and(|snapshot| snapshot.identity() == self.archive_identity)
        {
            let error = Error::new(
                ErrorKind::UnsafePath {
                    entry: member.to_owned(),
                },
                "extraction would replace the input archive",
            );
            return Ok((
                PlannedAction::Reject(ErrorReport::from(&error.at_member(member))),
                path,
            ));
        }
        let action = match self.policy {
            OnConflict::Fail => PlannedAction::Reject(ErrorReport::from(
                &Error::new(
                    ErrorKind::Conflict,
                    format!("{} already exists", path.display()),
                )
                .at_member(member),
            )),
            OnConflict::Skip => PlannedAction::Skip("an entry already exists".into()),
            OnConflict::ReplaceIfNewer
                if !incoming
                    .modified
                    .zip(existing.modified)
                    .is_some_and(|(a, b)| a > b) =>
            {
                PlannedAction::Skip("an entry at least as new already exists".into())
            }
            OnConflict::KeepBoth => {
                self.renames.push((path, keep_both_name.clone()));
                return Ok((PlannedAction::KeepBoth, keep_both_name));
            }
            OnConflict::Ask => PlannedAction::Ask,
            OnConflict::Backup => PlannedAction::Backup,
            OnConflict::Replace | OnConflict::ReplaceIfNewer => PlannedAction::Replace,
        };
        if matches!(action, PlannedAction::Replace)
            && ((incoming.kind == FileKind::Directory && existing.kind == FileKind::Symlink)
                || (incoming.kind != FileKind::Directory
                    && existing.kind == FileKind::Directory
                    && self.nonempty_directory(&path)?))
        {
            let error = Error::new(
                ErrorKind::Conflict,
                format!("{} cannot be replaced by this entry", path.display()),
            );
            return Ok((
                PlannedAction::Reject(ErrorReport::from(&error.at_member(member))),
                path,
            ));
        }
        if matches!(action, PlannedAction::Skip(_)) && matches!(entry.kind, Kind::Directory) {
            self.skipped.push(path.clone());
        }
        Ok((action, path))
    }

    fn nonempty_directory(&self, path: &Path) -> Result<bool> {
        let key = self.rules.key(path);
        if self.populated.contains(key.as_ref()) {
            return Ok(true);
        }
        if self.created.contains(key.as_ref()) {
            return Ok(false);
        }
        let path = self.root.join(path);
        let relative = self.observed.relative(&path).expect("in the destination");
        let mut entries = self
            .observed
            .root
            .read_dir(relative)
            .map_err(|error| Error::io(error, "checking whether directory is empty", &path))?;
        Ok(entries.next().transpose()?.is_some())
    }
}

fn validate_member(entry: &Entry, path: &Path, strip: usize) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err(Error::corrupt("empty archive file name"));
    }
    match &entry.kind {
        Kind::Symlink(target) => entry::check_symlink(path, target),
        Kind::Hardlink(target) => match entry::stripped(target, strip)? {
            Some(target) if !target.as_os_str().is_empty() && target != path => Ok(()),
            _ => Err(Error::corrupt("invalid or stripped hardlink target")),
        },
        Kind::Unsupported => Err(Error::unsupported_format("unsupported entry type")),
        Kind::File | Kind::Directory => Ok(()),
    }
}

fn rejected(member: &Path, entry: &Entry, path: Option<PathBuf>, error: Error) -> PlannedEntry {
    row(
        member,
        entry,
        path,
        PlannedAction::Reject(ErrorReport::from(&error.at_member(member))),
    )
}

fn row(member: &Path, entry: &Entry, path: Option<PathBuf>, action: PlannedAction) -> PlannedEntry {
    PlannedEntry {
        member: member.to_owned(),
        destination: path,
        kind: file_state(entry).kind,
        bytes: if matches!(entry.kind, Kind::File) {
            entry.size
        } else {
            0
        },
        action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_and_normalization_aliases_are_planned_as_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let mut observed = Observed::new(temp.path()).unwrap();
        let mut inspector = Inspector::new(
            temp.path(),
            &mut observed,
            OnConflict::KeepBoth,
            (0, 0),
            ExtractPublication::Transactional,
            NameRules {
                fold_case: true,
                normalize: true,
            },
        );
        let directory = Entry {
            path: "Café".into(),
            kind: Kind::Directory,
            size: 0,
            mode: 0o755,
            mtime: None,
        };
        let plan = inspector
            .inspect(
                &directory.path,
                &directory,
                Ok(Some(directory.path.clone())),
                0,
            )
            .unwrap();
        assert_eq!(plan.action, PlannedAction::Create);

        let alias = Entry {
            path: "CAFE\u{301}".into(),
            ..directory
        };
        let plan = inspector
            .inspect(&alias.path, &alias, Ok(Some(alias.path.clone())), 0)
            .unwrap();
        assert_eq!(plan.action, PlannedAction::KeepBoth);
        let renamed = plan.destination.unwrap();
        assert_eq!(renamed, Path::new("CAFE\u{301} (2)"));

        let child = Entry {
            path: "cafe\u{301}/new".into(),
            kind: Kind::File,
            size: 3,
            mode: 0o644,
            mtime: None,
        };
        let plan = inspector
            .inspect(&child.path, &child, Ok(Some(child.path.clone())), 0)
            .unwrap();
        assert_eq!(plan.destination.unwrap(), renamed.join("new"));
        assert_eq!(inspector.conflicts.len(), 1);
    }
}
