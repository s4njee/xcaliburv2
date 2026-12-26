//! Resolve selections against the same archive index used by the browser.

use super::{Extract, RestoreVisitor};
use crate::archive::Format;
use crate::browse::{Access, ArchiveIndex, Encoding, EntryId, EntryKind, OpenOptions};
use crate::codec::Filter;
use crate::entry::{self, Entry, Kind};
use crate::manifest::{ExtractionVerifier, VerifiedContent};
use crate::progress::{Phase, Progress};
use crate::questions::OnConflict;
use crate::{Error, Result};
use filetime::FileTime;
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Extract an explicit selection using the following destination and conflict policies.
///
/// # Example
///
/// ```
/// use xc_core::job::{Engine, Extract, ExtractSelected, Matching, MemberSelector, Request};
/// use xc_core::job::SpecialPermissions;
/// use xc_core::questions::OnConflict;
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let archive = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&archive)?);
/// for name in ["docs/a.txt", "docs/b.log", "src/main.rs"] {
///     tar.append_bytes(name, b"text")?;
/// }
/// tar.finish()?;
///
/// let out = folder.path().join("out");
/// let result = Engine::new().run(Request::ExtractSelected(ExtractSelected {
///     extract: Extract {
///         archive,
///         destination: out.clone(),
///         conflicts: OnConflict::Fail,
///         strip_components: 0,
///         members: vec![],
///         keep_going: false,
///         limits: Default::default(),
///     },
///     selection: vec![MemberSelector::Tree("docs".into())],
///     re_root: false,
///     flatten: false,
///     special_permissions: SpecialPermissions::Clear,
///     matching: Matching { exclude: vec!["*.log".into()], ..Matching::default() },
/// }));
/// assert!(result.succeeded());
/// assert!(out.join("docs/a.txt").exists());
/// assert!(!out.join("docs/b.log").exists() && !out.join("src").exists());
/// # Ok(())
/// # }
/// ```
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
    /// Extract every file right into the destination, without the folders it is in. Folders are left
    /// out. Files with the same name are in conflict, as with one that is there already.
    #[serde(default)]
    pub flatten: bool,
    /// What happens to the setuid and setgid bits of files.
    #[serde(default)]
    pub special_permissions: SpecialPermissions,
    /// How names are compared, and what to leave out.
    #[serde(default)]
    pub matching: Matching,
}

/// What happens to the setuid and setgid bits of files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SpecialPermissions {
    /// They are cleared, and the result counts the files.
    #[default]
    Clear,
    /// Ask for each file ([`crate::questions::Action::KeepSpecialPermissions`]).
    Ask,
}

/// How a selection compares names, and what it leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matching {
    /// Names and globs to leave out, each with everything below it. One without a `/` matches at
    /// any depth, and others from the top, as does one that starts with `/`. One that matches
    /// nothing is not an error. With these and no selector, everything else is selected.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Compare names and globs without regard to case.
    #[serde(default)]
    pub ignore_case: bool,
    /// Accept a selector that matches nothing.
    #[serde(default)]
    pub allow_empty: bool,
    /// Read names in this encoding instead of guessing. It counts for ZIP names without the UTF-8
    /// mark and for every tar name. With this and no selector, everything is selected.
    #[serde(default)]
    pub encoding: Option<Encoding>,
}

/// How to match members. IDs come from an index of the same archive.
///
/// # Example
///
/// ```
/// # fn main() -> xc_core::Result<()> {
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("a.tar");
/// # let mut tar = xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?);
/// # for name in ["docs/a.txt", "docs/b.log", "src/main.rs"] {
/// #     tar.append_bytes(name, b"text")?;
/// # }
/// # tar.finish()?;
/// use xc_core::ErrorKind;
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::job::{Matching, MemberSelector};
///
/// // The archive has docs/a.txt, docs/b.log and src/main.rs.
/// let index = ArchiveIndex::open(&path)?;
/// let count = |selector| {
///     index.select(&[selector], &Matching::default()).map(|found| found.len())
/// };
/// assert_eq!(count(MemberSelector::Path("docs/a.txt".into()))?, 1);
/// assert_eq!(count(MemberSelector::Tree("docs".into()))?, 2);
/// assert_eq!(count(MemberSelector::Glob("**/*.rs".into()))?, 1);
/// // A name with a typo is an error rather than nothing.
/// assert!(count(MemberSelector::Path("doc/a.txt".into())).is_err());
/// # Ok(())
/// # }
/// ```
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

    pub(super) fn selectors(&self) -> Result<Selectors> {
        Selectors::new(&self.extract.members, &self.selection, &self.matching)
    }
}

/// The members that a request selects.
pub(crate) struct Selectors {
    include: Vec<Selector>,
    exclude: Exclusions,
    ignore_case: bool,
    /// An unmatched selector is no error.
    allow_empty: bool,
}

impl Selectors {
    /// Every member, without looking at names.
    pub(super) const ALL: Self = Self {
        include: Vec::new(),
        exclude: Exclusions {
            rules: Vec::new(),
            ignore_case: false,
        },
        ignore_case: false,
        allow_empty: true,
    };

    pub(crate) fn new(
        paths: &[PathBuf],
        selection: &[MemberSelector],
        matching: &Matching,
    ) -> Result<Self> {
        let everything = selection.is_empty() && paths.is_empty();
        if everything && matching.exclude.is_empty() && matching.encoding.is_none() {
            return Err(Error::invalid_request(
                "at least one archive member selector is required",
            ));
        }
        let ignore_case = matching.ignore_case;
        let literal = |path: &Path, subtree| literal(path, subtree, ignore_case);
        let mut include = paths
            .iter()
            .map(|path| literal(path, true))
            .chain(selection.iter().map(|selector| match selector {
                MemberSelector::Path(path) => literal(path, false),
                MemberSelector::Tree(path) => literal(path, true),
                MemberSelector::Glob(pattern) => {
                    self::glob(pattern, ignore_case).map(Selector::Glob)
                }
                MemberSelector::Id(id) => Ok(Selector::Id(*id)),
            }))
            .collect::<Result<Vec<_>>>()?;
        if everything {
            include.push(literal(Path::new(""), true)?);
        }
        Ok(Self {
            include,
            exclude: Exclusions::new(&matching.exclude, ignore_case)?,
            ignore_case,
            allow_empty: everything || matching.allow_empty,
        })
    }

    /// Whether this is [`Self::ALL`].
    pub(super) fn is_all(&self) -> bool {
        self.include.is_empty()
    }

    /// Whether some selector goes by position in the archive.
    pub(super) fn by_id(&self) -> bool {
        self.include
            .iter()
            .any(|selector| matches!(selector, Selector::Id(_)))
    }

    /// A record of which selectors matched something, for [`Self::check`].
    pub(super) fn unmatched(&self) -> Vec<bool> {
        vec![false; self.include.len()]
    }

    /// Whether the member is selected, noting which selectors matched it.
    pub(super) fn matches(&self, id: EntryId, name: &Path, matched: &mut [bool]) -> bool {
        let name = &*folded(name, self.ignore_case);
        let mut include = false;
        for (selector, matched) in self.include.iter().zip(matched) {
            if selector.matches(id, name) {
                *matched = true;
                include = true;
            }
        }
        include && !self.exclude.has_folded(name)
    }

    /// Whether a member with this name would be selected.
    pub(super) fn would_select(&self, name: &Path) -> bool {
        let name = &*folded(name, self.ignore_case);
        // No member has such an id.
        let nowhere = EntryId(usize::MAX as _);
        self.include
            .iter()
            .any(|selector| selector.matches(nowhere, name))
            && !self.exclude.has_folded(name)
    }

    /// Refuse a selection of which a part matched nothing.
    pub(super) fn check(&self, matched: &[bool]) -> Result<()> {
        if self.allow_empty {
            return Ok(());
        }
        let Some(position) = matched.iter().position(|matched| !matched) else {
            return Ok(());
        };
        Err(Error::no_such_member(match &self.include[position] {
            Selector::Literal { path, .. } => format!("no member named {}", path.display()),
            Selector::Glob(glob) => format!("no member matches {}", glob.glob()),
            Selector::Id(id) => format!("there is no entry {}", id.0),
        }))
    }
}

fn glob(pattern: &str, ignore_case: bool) -> Result<GlobMatcher> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .case_insensitive(ignore_case)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| Error::invalid_request(error.to_string()))
}

/// Names and globs that leave files out: of what is read from an archive, and of what goes in.
/// [`Matching::exclude`] has the rules.
#[doc(hidden)]
pub struct Exclusions {
    rules: Vec<Exclusion>,
    ignore_case: bool,
}

struct Exclusion {
    pattern: Pattern,
    /// Compare with the name at every level instead of the path from the top.
    any_level: bool,
}

enum Pattern {
    Name(PathBuf),
    Glob(GlobMatcher),
}

impl Exclusions {
    pub fn new<T: AsRef<str>>(patterns: &[T], ignore_case: bool) -> Result<Self> {
        let rules = patterns
            .iter()
            .map(|text| {
                let text = text.as_ref();
                let end = text.trim_end_matches('/');
                let trimmed = end.trim_start_matches("./").trim_start_matches('/');
                if trimmed.is_empty() || trimmed == "." {
                    return Err(Error::invalid_request(format!(
                        "the exclusion {text:?} would leave everything out"
                    )));
                }
                let pattern = if trimmed.bytes().any(|byte| b"*?[]{}\\".contains(&byte)) {
                    Pattern::Glob(glob(trimmed, ignore_case)?)
                } else {
                    // An unsafe name can be left out too, so that the rest can be extracted.
                    let name = entry::stripped(Path::new(trimmed), 0)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| trimmed.into());
                    Pattern::Name(folded(&name, ignore_case).into_owned())
                };
                Ok(Exclusion {
                    pattern,
                    any_level: !end.contains('/'),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self { rules, ignore_case })
    }

    /// Whether `path`, or a folder it is in, is left out.
    pub fn has(&self, path: &Path) -> bool {
        !self.rules.is_empty() && self.has_folded(&folded(path, self.ignore_case))
    }

    fn has_folded(&self, path: &Path) -> bool {
        // As in the rules, so that `/etc/passwd` leaves out a member with that name.
        let path = path.strip_prefix("/").unwrap_or(path);
        self.rules.iter().any(|rule| {
            if rule.any_level {
                path.components().any(|name| rule.pattern.is(name.as_ref()))
            } else {
                path.ancestors().any(|path| rule.pattern.is(path))
            }
        })
    }
}

impl Pattern {
    fn is(&self, path: &Path) -> bool {
        match self {
            Self::Name(name) => path == name,
            Self::Glob(glob) => glob.is_match(path),
        }
    }
}

fn literal(path: &Path, subtree: bool, ignore_case: bool) -> Result<Selector> {
    let path = entry::stripped(path, 0)?.unwrap_or_default();
    Ok(Selector::Literal {
        path: folded(&path, ignore_case).into_owned(),
        subtree,
    })
}

/// `path` in the form in which names are compared.
fn folded(path: &Path, ignore_case: bool) -> Cow<'_, Path> {
    if !ignore_case {
        return Cow::Borrowed(path);
    }
    Cow::Owned(match path.to_str() {
        Some(text) => text.to_lowercase().into(),
        None => path.as_os_str().to_ascii_lowercase().into(),
    })
}

pub(super) enum Selector {
    Literal { path: PathBuf, subtree: bool },
    Glob(GlobMatcher),
    Id(EntryId),
}

impl Selector {
    /// `name` is folded as the selector was.
    fn matches(&self, id: EntryId, name: &Path) -> bool {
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

    /// The folder of `name` that re-rooting drops.
    fn parent<'a>(&self, name: &'a Path) -> Option<&'a Path> {
        match self {
            // By depth: `name` can differ from the selector in case.
            Self::Literal { path, .. } => {
                let below = name
                    .components()
                    .count()
                    .checked_sub(path.components().count())?;
                name.ancestors().nth(below)?.parent()
            }
            Self::Id(_) => name.parent(),
            Self::Glob(_) => None,
        }
    }
}

#[derive(Default)]
struct SelectorIndex<'a> {
    paths: HashMap<&'a Path, Vec<usize>>,
    trees: HashMap<&'a Path, Vec<usize>>,
    ids: HashMap<EntryId, Vec<usize>>,
    globs: Vec<(usize, &'a GlobMatcher)>,
}

impl<'a> SelectorIndex<'a> {
    fn new(selectors: &'a [Selector]) -> Result<Self> {
        let mut index = Self::default();
        for (i, selector) in selectors.iter().enumerate() {
            crate::check_interrupt()?;
            match selector {
                Selector::Literal {
                    path,
                    subtree: false,
                } => index.paths.entry(path).or_default().push(i),
                Selector::Literal {
                    path,
                    subtree: true,
                } => index.trees.entry(path).or_default().push(i),
                Selector::Id(id) => index.ids.entry(*id).or_default().push(i),
                Selector::Glob(glob) => index.globs.push((i, glob)),
            }
        }
        Ok(index)
    }

    /// Mark every matching selector and return the earliest one for re-rooting.
    fn find(&self, id: EntryId, name: &Path, matched: &mut [bool]) -> Option<usize> {
        self.paths
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .chain(self.ids.get(&id).into_iter().flatten().copied())
            .chain(
                name.ancestors()
                    .chain([Path::new("")])
                    .filter_map(|path| self.trees.get(path))
                    .flatten()
                    .copied(),
            )
            .chain(
                self.globs
                    .iter()
                    .filter_map(|&(i, matcher)| matcher.is_match(name).then_some(i)),
            )
            .inspect(|&i| matched[i] = true)
            .min()
    }
}

/// A resolved extraction selection tied to the opened archive.
#[doc(hidden)]
pub struct Selected {
    index: Arc<ArchiveIndex>,
    rows: Vec<Row>,
    pub(super) special_permissions: SpecialPermissions,
}

struct Row {
    id: EntryId,
    original: PathBuf,
    entry: Entry,
    contents: Option<EntryId>,
    sparse: bool,
    extras: entry::Extras,
}

/// Content with what the index knows of its member.
struct Indexed<'a> {
    input: &'a mut dyn entry::EntryContent,
    extras: entry::Extras,
    /// Its attributes, when they don't come with `input`.
    attributes: Option<crate::tarball::Pax>,
}

impl Read for Indexed<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.input.read(output)
    }
}

impl entry::EntryContent for Indexed<'_> {
    fn write_file(&mut self, file: &mut File) -> io::Result<u64> {
        self.input.write_file(file)
    }

    fn write_file_within(&mut self, file: &mut File, size: u64) -> io::Result<u64> {
        self.input.write_file_within(file, size)
    }

    fn write_to(&mut self, output: &mut entry::FileOutput<'_>) -> io::Result<u64> {
        self.input.write_to(output)
    }

    fn extras(&self) -> entry::Extras {
        self.extras
    }

    fn take_attributes(&mut self) -> crate::tarball::Pax {
        self.attributes
            .take()
            .unwrap_or_else(|| self.input.take_attributes())
    }

    fn extraction_digest(&self) -> Option<&crate::manifest::ExtractionDigest> {
        self.input.extraction_digest()
    }

    #[cfg(all(target_os = "macos", feature = "libarchive"))]
    fn take_macos_metadata(&mut self) -> Option<Vec<u8>> {
        self.input.take_macos_metadata()
    }
}

pub(super) struct BoundedContent<'a> {
    pub(super) input: &'a mut dyn entry::EntryContent,
    pub(super) size: u64,
}

impl Read for BoundedContent<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.input.read(output)
    }
}

impl entry::EntryContent for BoundedContent<'_> {
    fn extras(&self) -> entry::Extras {
        self.input.extras()
    }

    fn take_attributes(&mut self) -> crate::tarball::Pax {
        self.input.take_attributes()
    }

    fn write_file(&mut self, file: &mut File) -> io::Result<u64> {
        self.input
            .write_to(&mut entry::FileOutput::bounded(file, self.size))
    }

    fn write_file_within(&mut self, file: &mut File, size: u64) -> io::Result<u64> {
        self.input.write_file_within(file, size.min(self.size))
    }
}

pub(super) fn source(path: &Path) -> Result<File> {
    fn spool(mut input: impl Read) -> Result<File> {
        let mut file = tempfile::tempfile()?;
        crate::copy(&mut input, &mut file)?;
        file.rewind()?;
        Ok(file)
    }
    if path == Path::new("-") {
        return spool(crate::cancel::stdin()?);
    }
    let file = crate::browse::volumes::open(path)?;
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
        Self::open_index(request, file, progress, None, &selectors)
    }

    pub(super) fn open_file(
        request: &ExtractSelected,
        file: File,
        progress: &Progress,
        omitted: &mut super::preflight::Omissions,
    ) -> Result<Self> {
        let selectors = request.selectors()?;
        Self::open_index(request, file, progress, Some(omitted), &selectors)
    }

    fn open_index(
        request: &ExtractSelected,
        file: File,
        progress: &Progress,
        omitted: Option<&mut super::preflight::Omissions>,
        selectors: &Selectors,
    ) -> Result<Self> {
        // Extraction owns the final progress event.
        progress.phase(Phase::Scanning);
        let index = Arc::new(ArchiveIndex::open_file(
            &request.extract.archive,
            file,
            &OpenOptions::new(),
        )?);
        Self::resolve(index, request, selectors, omitted)
    }

    pub(super) fn for_members(index: Arc<ArchiveIndex>, request: &ExtractSelected) -> Result<Self> {
        Self::resolve(index, request, &request.selectors()?, None)
    }

    fn resolve(
        index: Arc<ArchiveIndex>,
        request: &ExtractSelected,
        selectors: &Selectors,
        mut omitted: Option<&mut super::preflight::Omissions>,
    ) -> Result<Self> {
        let lookup = SelectorIndex::new(&selectors.include)?;
        let mut selected = Vec::new();
        let mut matched = selectors.unmatched();
        for info in index.entries() {
            crate::check_interrupt()?;
            let member = index.extraction_entry(&info);
            let normalized = entry::stripped(&member.path, 0);
            let name = normalized
                .as_ref()
                .ok()
                .and_then(Option::as_deref)
                .unwrap_or(&member.path);
            let folded = folded(name, selectors.ignore_case);
            if let Some(selector) = lookup.find(info.id, &folded, &mut matched)
                && !selectors.exclude.has_folded(&folded)
            {
                let selector = &selectors.include[selector];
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
                let directory = matches!(member.kind, Kind::Directory);
                if request.flatten && directory {
                    continue;
                }
                if let Some(mut path) = entry::stripped(name, request.extract.strip_components)?
                    && (!path.as_os_str().is_empty() || !directory)
                {
                    if request.flatten
                        && let Some(name) = path.file_name()
                    {
                        path = name.into();
                    }
                    selected.push(Row {
                        id: info.id,
                        original: member.path.clone(),
                        entry: Entry {
                            path,
                            ..member.clone()
                        },
                        contents: matches!(member.kind, Kind::File).then_some(info.id),
                        sparse: info.sparse,
                        extras: index.extras(&info),
                    });
                } else if let Some(omitted) = omitted.as_deref_mut() {
                    omitted.stripped(&member);
                }
            }
        }
        selectors.check(&matched)?;

        Self::resolve_hardlinks(&index, &mut selected, request.extract.conflicts)?;
        Ok(Self {
            index,
            rows: selected,
            special_permissions: request.special_permissions,
        })
    }

    pub(super) fn check_limits(&self, max_entries: u64, mut remaining: u64) -> Result<()> {
        if self.rows.len() as u64 > max_entries {
            return Err(Error::new(
                crate::ErrorKind::LimitExceeded {
                    limit: "extraction entries".into(),
                },
                format!("select at most {max_entries} archive entries"),
            ));
        }
        let max_bytes = remaining;
        for row in &self.rows {
            crate::check_interrupt()?;
            if matches!(row.entry.kind, Kind::File) {
                remaining = remaining.checked_sub(row.entry.size).ok_or_else(|| {
                    Error::new(
                        crate::ErrorKind::LimitExceeded {
                            limit: "extraction bytes".into(),
                        },
                        format!("the selection would write more than {max_bytes} bytes"),
                    )
                })?;
            }
        }
        Ok(())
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
        let mut seen = HashSet::new();
        let ids = self
            .rows
            .iter()
            .filter(|row| !skip_mac_metadata || !entry::is_mac_metadata(&row.original))
            .filter_map(|row| row.contents)
            .filter(|&id| self.index.entry(id).is_some_and(|info| info.encrypted))
            .filter(|&id| seen.insert(id))
            .collect();
        self.index.authenticate_all(ids)
    }

    pub(super) fn read(
        &self,
        progress: &Progress,
        skip_mac_metadata: bool,
        verify_manifest: bool,
        visit: &mut RestoreVisitor<'_>,
    ) -> Result<()> {
        let mut file = self.index.extraction_input()?;
        let verifier = if verify_manifest {
            ExtractionVerifier::load(self.index.path(), Some(&mut file))?
        } else {
            None
        };
        let mut decoded = 0u64;
        let indexed = self.rows.iter().all(|row| {
            !row.sparse
                && row.contents.is_none_or(|id| match self.index.access(id) {
                    Ok(Access::Direct | Access::Decoded { .. }) => true,
                    Ok(Access::Framed { decoded: more, .. }) => {
                        decoded = decoded.saturating_add(more);
                        true
                    }
                    _ => false,
                })
        });
        // Each member decodes its frames again, so for many small ones, reading everything is less.
        let indexed = indexed && self.index.framed_size().is_none_or(|size| decoded <= size);
        if indexed {
            progress.begin(None, Phase::Extracting);
            for row in &self.rows {
                if !skip_mac_metadata || !entry::is_mac_metadata(&row.original) {
                    self.restore(row, visit, None, progress, verifier.as_ref())?;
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
                    // A link in an encrypted 7z shows where it goes once there is a password, which
                    // can be after the selection was made.
                    let known = match (&row.entry.kind, &entry.kind) {
                        (Kind::Symlink(before), Kind::Symlink(_))
                            if before.as_os_str().is_empty() =>
                        {
                            Some(Entry {
                                kind: entry.kind.clone(),
                                ..row.entry.clone()
                            })
                        }
                        _ => None,
                    };
                    if let Some(known) = known {
                        visit(&known, data)?;
                    } else {
                        self.restore(row, visit, Some(data), progress, verifier.as_ref())?;
                    }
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
                    selected(&crate::browse::tar_entry(entry), data)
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
        verifier: Option<&ExtractionVerifier>,
    ) -> Result<()> {
        crate::check_interrupt()?;
        let digest = if let Some(verifier) = verifier {
            let info = self.index.entry(row.id).expect("selected record");
            let original = self.index.extraction_entry(&info);
            verifier.member(row.id.0 as usize, &original)?
        } else {
            None
        };
        let mut restore = |input: &mut dyn entry::EntryContent, attributes| {
            let extras = row.extras;
            let data = &mut Indexed {
                input,
                extras,
                attributes,
            };
            if let Some(digest) = &digest {
                visit(&row.entry, &mut VerifiedContent::new(data, digest))
            } else {
                visit(&row.entry, data)
            }
        };
        let Some(id) = row.contents else {
            if let Some(stream) = stream {
                return restore(stream, None);
            }
            let mut empty: &mut dyn Read = &mut io::empty();
            return restore(&mut empty, Some(self.index.attributes(row.id)?));
        };
        if id == row.id
            && let Some(stream) = stream
        {
            return restore(stream, None);
        }
        let mut input = progress.reader(self.index.read(id)?);
        let mut data: &mut dyn Read = &mut input;
        restore(&mut data, Some(self.index.attributes(id)?))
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

impl ArchiveIndex {
    /// The entries that a selection matches, in archive order. A selector that matches nothing
    /// is an error unless `matching` allows it.
    pub fn select(
        &self,
        selection: &[MemberSelector],
        matching: &Matching,
    ) -> Result<Vec<EntryId>> {
        let selectors = Selectors::new(&[], selection, matching)?;
        let mut matched = selectors.unmatched();
        let mut selected = Vec::new();
        for info in self.entries() {
            crate::check_interrupt()?;
            let path = self.extraction_entry(&info).path;
            let normalized = entry::stripped(&path, 0).ok().flatten();
            if selectors.matches(
                info.id,
                normalized.as_deref().unwrap_or(&path),
                &mut matched,
            ) {
                selected.push(info.id);
            }
        }
        selectors.check(&matched)?;
        Ok(selected)
    }
}
