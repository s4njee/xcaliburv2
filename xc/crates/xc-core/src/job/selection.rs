//! Resolve selections against the same archive index used by the browser.

use super::{Extract, RestoreVisitor};
use crate::archive::Format;
use crate::browse::{Access, ArchiveIndex, EntryId, EntryKind, OpenOptions};
use crate::codec::Filter;
use crate::entry::{self, Entry, Kind};
use crate::progress::{Phase, Progress};
use crate::questions::OnConflict;
use crate::{Error, Result};
use filetime::FileTime;
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Extract an explicit selection using the following destination and conflict policies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractSelected {
    /// Existing extraction options. Its member paths select subtrees.
    #[serde(flatten)]
    pub extract: Extract,
    /// Additional selectors, combined with the base request's paths.
    #[serde(default)]
    pub selection: Vec<MemberSelector>,
    /// Strip the parent of each literal or ID selection before applying
    /// `strip_components`. Glob matches retain their full archive paths.
    #[serde(default)]
    pub re_root: bool,
}

/// How to match members. IDs come from an index of the same archive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberSelector {
    /// Match an exact archive path.
    Path(PathBuf),
    /// Match a path and its descendants.
    Tree(PathBuf),
    /// Match a glob against archive paths. Use `**` to cross directory boundaries.
    Glob(String),
    /// Match a single member by its index position, even if a name is repeated.
    Id(EntryId),
}

impl ExtractSelected {
    pub(super) fn validate(&self) -> Result<()> {
        self.selectors().map(drop)
    }

    fn selectors(&self) -> Result<Vec<Selector>> {
        selectors(&self.extract.members, &self.selection)
    }
}

pub(super) fn selectors(paths: &[PathBuf], selection: &[MemberSelector]) -> Result<Vec<Selector>> {
    if selection.is_empty() && paths.is_empty() {
        return Err(Error::invalid_request(
            "at least one archive member selector is required",
        ));
    }
    paths
        .iter()
        .map(|path| literal(path, true))
        .chain(selection.iter().map(|selector| {
            match selector {
                MemberSelector::Path(path) => literal(path, false),
                MemberSelector::Tree(path) => literal(path, true),
                MemberSelector::Glob(pattern) => GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map(|glob| Selector::Glob(glob.compile_matcher()))
                    .map_err(|error| Error::invalid_request(error.to_string())),
                MemberSelector::Id(id) => Ok(Selector::Id(*id)),
            }
        }))
        .collect()
}

fn literal(path: &Path, subtree: bool) -> Result<Selector> {
    let path = entry::stripped(path, 0)?.unwrap_or_default();
    Ok(Selector::Literal { path, subtree })
}

pub(super) enum Selector {
    Literal { path: PathBuf, subtree: bool },
    Glob(GlobMatcher),
    Id(EntryId),
}

impl Selector {
    pub(super) fn matches(&self, id: EntryId, name: &Path) -> bool {
        match self {
            Self::Literal { path, subtree } => {
                if *subtree {
                    name.starts_with(path)
                } else {
                    name == path
                }
            }
            Self::Glob(matcher) => matcher.is_match(name),
            Self::Id(selected) => *selected == id,
        }
    }

    fn parent<'a>(&'a self, name: &'a Path) -> Option<&'a Path> {
        match self {
            Self::Literal { path, .. } => path.parent(),
            Self::Id(_) => name.parent(),
            Self::Glob(_) => None,
        }
    }
}

/// A resolved extraction selection tied to the opened archive.
#[doc(hidden)]
pub struct Selected {
    index: ArchiveIndex,
    rows: Vec<Row>,
}

struct Row {
    id: EntryId,
    original: PathBuf,
    entry: Entry,
    contents: Option<EntryId>,
    sparse: bool,
}

fn source(path: &Path) -> Result<File> {
    fn spool(input: impl Read) -> Result<File> {
        let mut file = tempfile::tempfile()?;
        super::copy_archive_stream(input, &mut file)?;
        file.rewind()?;
        Ok(file)
    }
    if path == Path::new("-") {
        return spool(crate::cancel::stdin()?);
    }
    let file = File::open(path).map_err(|error| Error::io(error, "opening", path))?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        spool(file)
    }
}

impl Selected {
    pub(super) fn open(request: &ExtractSelected, progress: &Progress) -> Result<Self> {
        let selectors = request.selectors()?;
        let file = source(&request.extract.archive)?;
        Self::resolve(request, file, progress, None, selectors)
    }

    pub(super) fn open_file(
        request: &ExtractSelected,
        file: File,
        progress: &Progress,
        omitted: &mut super::preflight::Omissions,
    ) -> Result<Self> {
        let selectors = request.selectors()?;
        Self::resolve(request, file, progress, Some(omitted), selectors)
    }

    fn resolve(
        request: &ExtractSelected,
        file: File,
        progress: &Progress,
        mut omitted: Option<&mut super::preflight::Omissions>,
        selectors: Vec<Selector>,
    ) -> Result<Self> {
        // Extraction owns the final progress event.
        progress.phase(Phase::Scanning);
        let index = ArchiveIndex::open_file(&request.extract.archive, file, &OpenOptions::new())?;
        let mut selected = Vec::new();
        let mut matched = vec![false; selectors.len()];
        for info in index.entries() {
            crate::check_interrupt()?;
            let member = index.extraction_entry(&info);
            let normalized = entry::stripped(&member.path, 0);
            let name = normalized
                .as_ref()
                .ok()
                .and_then(Option::as_deref)
                .unwrap_or(&member.path);
            let mut matching = None;
            for (selector, matched) in selectors.iter().zip(&mut matched) {
                if selector.matches(info.id, name) {
                    *matched = true;
                    matching.get_or_insert(selector);
                }
            }
            if let Some(selector) = matching {
                let normalized = match normalized {
                    Ok(path) => path.unwrap_or_default(),
                    Err(error) => match &mut omitted {
                        Some(omitted) => {
                            omitted.rejected(&member, error);
                            continue;
                        }
                        None => return Err(error),
                    },
                };
                let normalized = normalized.as_path();
                let name = if request.re_root {
                    selector
                        .parent(normalized)
                        .and_then(|parent| normalized.strip_prefix(parent).ok())
                        .unwrap_or(normalized)
                } else {
                    normalized
                };
                if let Some(path) = entry::stripped(name, request.extract.strip_components)?
                    && (!path.as_os_str().is_empty() || !matches!(member.kind, Kind::Directory))
                {
                    selected.push(Row {
                        id: info.id,
                        original: member.path.clone(),
                        entry: Entry {
                            path,
                            ..member.clone()
                        },
                        contents: matches!(member.kind, Kind::File).then_some(info.id),
                        sparse: info.sparse,
                    });
                } else if let Some(omitted) = omitted.as_deref_mut() {
                    omitted.stripped(&member);
                }
            }
        }
        if let Some(position) = matched.iter().position(|matched| !matched) {
            return Err(Error::invalid_request(format!(
                "member selector {} matched nothing",
                position + 1
            )));
        }

        Self::resolve_hardlinks(&index, &mut selected, request.extract.conflicts)?;
        Ok(Self {
            index,
            rows: selected,
        })
    }

    pub(super) fn planned_entries(&self) -> impl Iterator<Item = (&Path, &Entry)> {
        self.rows
            .iter()
            .map(|row| (row.original.as_path(), &row.entry))
    }

    fn resolve_hardlinks(
        index: &ArchiveIndex,
        selected: &mut [Row],
        conflicts: OnConflict,
    ) -> Result<()> {
        if !selected
            .iter()
            .any(|row| matches!(row.entry.kind, Kind::Hardlink(_)))
        {
            return Ok(());
        }

        let mut by_name = HashMap::<PathBuf, Vec<EntryId>>::new();
        for info in index.entries() {
            crate::check_interrupt()?;
            let member = index.extraction_entry(&info);
            if let Ok(Some(path)) = entry::stripped(&member.path, 0) {
                by_name.entry(path).or_default().push(info.id);
            }
        }

        // Use the nearest earlier entry of a given name, falling back to a
        // later target for tar producers that emit forward links.
        let link_target = |id: EntryId, path: &Path| -> Result<EntryId> {
            let normalized = entry::stripped(path, 0)?.unwrap_or_default();
            let ids = by_name.get(&normalized).ok_or_else(|| {
                Error::corrupt(format!("missing hardlink target {}", path.display()))
            })?;
            let at = ids.partition_point(|candidate| *candidate < id);
            at.checked_sub(1)
                .and_then(|previous| ids.get(previous))
                .or_else(|| ids.get(at).filter(|candidate| **candidate != id))
                .copied()
                .ok_or_else(|| {
                    Error::corrupt(format!("invalid hardlink target {}", path.display()))
                })
        };
        let destinations: HashMap<_, _> = selected
            .iter()
            .map(|row| (row.id, row.entry.path.clone()))
            .collect();
        let mut unique = HashSet::new();
        let duplicates: HashSet<_> = selected
            .iter()
            .filter_map(|row| {
                let path = &row.entry.path;
                (!unique.insert(path)).then_some(path.clone())
            })
            .collect();

        for row in selected {
            let Kind::Hardlink(target) = &row.entry.kind else {
                continue;
            };
            let immediate = link_target(row.id, target)?;
            let mut target = immediate;
            let mut seen = HashSet::from([row.id]);
            let size = loop {
                crate::check_interrupt()?;
                if !seen.insert(target) {
                    return Err(Error::corrupt("archive hardlink cycle").at_member(&row.original));
                }
                let info = index.entry(target).expect("target from the index");
                match &index.extraction_entry(&info).kind {
                    Kind::File => break info.size,
                    Kind::Hardlink(path) => target = link_target(target, path)?,
                    _ => {
                        return Err(Error::corrupt("hardlink target is not a regular file")
                            .at_member(&row.original));
                    }
                }
            };

            // Policies that can skip a target may leave unrelated content at its
            // destination. Copy the archive's bytes for those policies.
            if matches!(conflicts, OnConflict::Fail | OnConflict::Replace)
                && let Some(path) = destinations.get(&immediate)
                && *path != row.entry.path
                && !duplicates.contains(path)
            {
                row.entry.kind = Kind::Hardlink(path.clone());
            } else {
                row.entry.kind = Kind::File;
                row.entry.size = size;
                row.contents = Some(target);
            }
        }
        Ok(())
    }

    /// Whether the selected archive is a ZIP.
    pub fn is_zip(&self) -> bool {
        self.index.format() == Format::Zip
    }

    /// Common top-level directory, when all selected paths have one.
    pub fn root(&self, skip_mac_metadata: bool) -> Option<&OsStr> {
        let mut root = None;
        for row in &self.rows {
            if skip_mac_metadata && entry::is_mac_metadata(&row.original) {
                continue;
            }
            let mut components = row.entry.path.iter();
            let first = components.next()?;
            if root.is_some_and(|root| root != first)
                || components.next().is_none() && !matches!(row.entry.kind, Kind::Directory)
            {
                return None;
            }
            root = Some(first);
        }
        root
    }

    pub(super) fn authenticate(&self, skip_mac_metadata: bool) -> Result<()> {
        let mut authenticated = HashSet::new();
        for row in &self.rows {
            if let Some(id) = row.contents
                && (!skip_mac_metadata || !entry::is_mac_metadata(&row.original))
                && self.index.entry(id).is_some_and(|info| info.encrypted)
                && authenticated.insert(id)
            {
                self.index.authenticate(id)?;
            }
        }
        Ok(())
    }

    pub(super) fn read(
        &self,
        progress: &Progress,
        skip_mac_metadata: bool,
        visit: &mut RestoreVisitor<'_>,
    ) -> Result<()> {
        let file = self.index.extraction_input()?;
        let indexed = self.rows.iter().all(|row| {
            !row.sparse
                && row.contents.is_none_or(|id| {
                    matches!(
                        self.index.access(id),
                        Ok(Access::Direct | Access::Decoded { .. } | Access::Framed { .. })
                    )
                })
        });
        if indexed {
            progress.begin(None, Phase::Extracting);
            for row in &self.rows {
                if !skip_mac_metadata || !entry::is_mac_metadata(&row.original) {
                    self.restore(row, visit, None, progress)?;
                }
            }
            return Ok(());
        }
        let mut position = 0u32;
        let mut rows = self.rows.iter().peekable();
        let mut selected = |entry: &Entry, data: &mut dyn entry::EntryContent| {
            let id = EntryId(position);
            position += 1;
            if let Some(row) = rows.next_if(|row| row.id == id) {
                if entry::stripped(&entry.path, 0)? != entry::stripped(&row.original, 0)? {
                    return Err(
                        Error::corrupt("archive index and extraction order disagree")
                            .at_member(&entry.path),
                    );
                }
                if !skip_mac_metadata || !entry::is_mac_metadata(&row.original) {
                    self.restore(row, visit, Some(data), progress)?;
                }
            }
            Ok(())
        };
        if self.index.format() == Format::Tar(Filter::None) {
            progress.begin(Some(file.metadata()?.len()), Phase::Extracting);
            let mut input = BufReader::new(file);
            let input = crate::tarball::input::Seekable::new(&mut input, 512)?;
            crate::tarball::visit_options(
                input,
                Default::default(),
                || {},
                |entry, header, _, data| {
                    if matches!(header.entry_type().as_byte(), b'V' | b'g') {
                        return Ok(());
                    }
                    selected(entry, data)
                },
            )?;
        } else {
            crate::archive::visit_with_progress(
                self.index.path(),
                Some(file),
                progress,
                Phase::Extracting,
                selected,
            )?;
        }
        if rows.peek().is_some() {
            return Err(Error::corrupt("archive ended before its selected members"));
        }
        Ok(())
    }

    fn restore(
        &self,
        row: &Row,
        visit: &mut RestoreVisitor<'_>,
        stream: Option<&mut dyn entry::EntryContent>,
        progress: &Progress,
    ) -> Result<()> {
        crate::check_interrupt()?;
        let Some(id) = row.contents else {
            let mut empty: &mut dyn Read = &mut io::empty();
            return visit(&row.entry, &mut empty);
        };
        if id == row.id
            && let Some(stream) = stream
        {
            return visit(&row.entry, stream);
        }
        let mut input = progress.reader(self.index.read(id)?);
        let mut data: &mut dyn Read = &mut input;
        visit(&row.entry, &mut data)
    }
}

pub(crate) fn indexed_entry(
    info: &crate::browse::EntryInfo,
    name: PathBuf,
    target: PathBuf,
) -> Entry {
    let kind = match info.kind {
        EntryKind::File => Kind::File,
        EntryKind::Directory => Kind::Directory,
        EntryKind::Hardlink => Kind::Hardlink(target),
        EntryKind::Symlink => Kind::Symlink(target),
        EntryKind::Other => Kind::Unsupported,
    };
    Entry {
        path: name,
        kind,
        size: info.size,
        mode: info.mode.unwrap_or(if info.kind == EntryKind::Directory {
            0o755
        } else {
            0o644
        }),
        mtime: info
            .modified
            .map(|time| FileTime::from_unix_time(time.seconds, time.nanoseconds)),
    }
}

pub(crate) fn raw_path(bytes: &[u8]) -> PathBuf {
    OsString::from(OsStr::from_bytes(bytes)).into()
}
