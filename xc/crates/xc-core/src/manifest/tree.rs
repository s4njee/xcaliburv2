//! Compare the filesystem with the tree represented by an ordered manifest.

use super::{
    Digests, Kind, Member, MemberHashing, MemberOptions, Reader, decode_path, encode_path,
};
use crate::entry::{self, open_comparison_file, open_directory};
use crate::error::{Error, Result};
use crate::platform;
#[cfg(windows)]
use crate::platform::MetadataExt;
use crate::progress::{Phase, Progress};
use crate::stream::tap::TapWriter;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, ReadDir};
#[cfg(unix)]
use cap_std::fs::{FileTypeExt, MetadataExt};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};

#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeProblemCode {
    Missing,
    Extra,
    TypeMismatch,
    SizeMismatch,
    DigestMismatch,
    ModeMismatch,
    UidMismatch,
    GidMismatch,
    MtimeMismatch,
    SymlinkMismatch,
    HardlinkMismatch,
    Unreadable,
}

#[derive(Debug, Serialize)]
pub struct TreeProblem {
    /// Name relative to the root, in the manifest's lossless path encoding.
    pub path: String,
    pub code: TreeProblemCode,
    pub message: String,
}

#[derive(Debug, Default, Serialize)]
pub struct TreeVerification {
    /// Number of explicit manifest paths encountered in the tree.
    pub checked: usize,
    pub problems: Vec<TreeProblem>,
}

impl TreeVerification {
    pub fn matches(&self) -> bool {
        self.problems.is_empty()
    }
}

#[derive(Clone, Copy)]
enum Content {
    None,
    Link(usize),
    Resolving,
    File(usize),
}

struct Record {
    path: PathBuf,
    member: Member,
    content: Content,
}

#[derive(Default)]
struct ExpectedPath {
    first: Option<usize>,
    last: Option<usize>,
    seen: bool,
}

pub(super) struct ExpectedTree {
    paths: BTreeMap<PathBuf, ExpectedPath>,
    records: Vec<Record>,
}

pub(super) struct RestoredEntry<'a> {
    pub path: &'a Path,
    /// None for a parent directory created implicitly by the extractor.
    pub member: Option<&'a Member>,
    pub file: Option<(usize, &'a Member)>,
}

impl ExpectedTree {
    pub(super) fn read(reader: &mut Reader<impl BufRead>) -> Result<Self> {
        let mut expected = Self::read_members(reader)?;
        expected.add_implicit_parents()?;
        Ok(expected)
    }

    pub(super) fn read_members(reader: &mut Reader<impl BufRead>) -> Result<Self> {
        let mut paths = BTreeMap::<PathBuf, ExpectedPath>::new();
        let mut records = Vec::new();
        let mut forward = Vec::new();
        while let Some(mut member) = reader.next_member()? {
            crate::check_interrupt()?;
            let path = confined_path(&member.decoded_path()?)?;
            if path.as_os_str().is_empty() && member.kind != Kind::Directory {
                return Err(Error::corrupt("a manifest root record must be a directory"));
            }
            let index = records.len();
            let content = match member.kind {
                Kind::File => Content::File(index),
                Kind::Hardlink => {
                    let encoded = member.link.as_deref().expect("validated hardlink target");
                    let target = confined_path(&decode_path(encoded)?)?;
                    match paths.get(&target).and_then(|entry| entry.last) {
                        Some(target) => Content::Link(target),
                        None => {
                            forward.push((index, target));
                            Content::None
                        }
                    }
                }
                _ => Content::None,
            };
            let expected = paths.entry(path.clone()).or_default();
            expected.first.get_or_insert(index);
            expected.last = Some(index);
            member.extensions.clear();
            records.push(Record {
                path,
                member,
                content,
            });
        }
        for (index, target) in forward {
            let first = paths
                .get(&target)
                .and_then(|entry| entry.first)
                .ok_or_else(|| {
                    Error::corrupt(format!(
                        "missing hardlink target {} in manifest",
                        display_path(&target)
                    ))
                })?;
            records[index].content = Content::Link(first);
        }
        resolve_links(&mut records)?;
        Ok(Self { paths, records })
    }

    fn add_implicit_parents(&mut self) -> Result<()> {
        // An archive may omit directory headers for the parents it creates.
        let mut parents = BTreeSet::new();
        for path in self.paths.keys() {
            for parent in path.ancestors().skip(1) {
                if let Some(expected) = self.paths.get(parent) {
                    if self.records[expected.last.expect("explicit paths")]
                        .member
                        .kind
                        != Kind::Directory
                    {
                        return Err(Error::corrupt(format!(
                            "manifest path {} has a non-directory parent {}",
                            display_path(path),
                            display_path(parent)
                        )));
                    }
                    break;
                }
                if !parents.insert(parent.to_owned()) {
                    break;
                }
            }
        }
        self.paths.extend(
            parents
                .into_iter()
                .map(|path| (path, ExpectedPath::default())),
        );
        Ok(())
    }

    pub(super) fn record(&self, index: usize) -> Option<(&Member, Option<(usize, &Member)>)> {
        self.records.get(index).map(|record| {
            let file = match record.content {
                Content::File(index) => Some((index, &self.records[index].member)),
                _ => None,
            };
            (&record.member, file)
        })
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = RestoredEntry<'_>> {
        self.paths.iter().map(|(path, expected)| {
            let record = expected.last.map(|index| &self.records[index]);
            RestoredEntry {
                path,
                member: record.map(|record| &record.member),
                file: match record.map(|record| record.content) {
                    Some(Content::File(index)) => Some((index, &self.records[index].member)),
                    _ => None,
                },
            }
        })
    }
}

fn confined_path(path: &Path) -> Result<PathBuf> {
    Ok(entry::stripped(path, 0)?.expect("zero strip keeps the path"))
}

fn resolve_links(records: &mut [Record]) -> Result<()> {
    let mut chain = Vec::new();
    for start in 0..records.len() {
        crate::check_interrupt()?;
        if !matches!(records[start].content, Content::Link(_)) {
            continue;
        }
        let mut current = start;
        let source = loop {
            match records[current].content {
                Content::File(source) => break source,
                Content::Link(target) => {
                    chain.push(current);
                    records[current].content = Content::Resolving;
                    current = target;
                }
                Content::None | Content::Resolving => {
                    return Err(Error::corrupt(format!(
                        "hardlink {} does not resolve to a regular file in the manifest",
                        display_path(&records[start].path)
                    )));
                }
            }
        };
        for link in chain.drain(..) {
            records[link].content = Content::File(source);
        }
    }
    Ok(())
}

fn display_path(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".into()
    } else {
        encode_path(path.as_os_str())
    }
}

type Inode = (u64, u64);
type Stamp = (Inode, i64, i64);

fn inode(meta: &Metadata) -> Inode {
    (meta.dev(), meta.ino())
}

fn stamp(meta: &Metadata) -> Stamp {
    (inode(meta), meta.ctime(), meta.ctime_nsec())
}

struct Scan<'a> {
    expected: ExpectedTree,
    actual_files: BTreeMap<PathBuf, (usize, Inode)>,
    hashes: HashMap<Stamp, Digests>,
    unreadable: BTreeSet<PathBuf>,
    options: MemberOptions<'a>,
    hashing: MemberHashing,
    content_only: bool,
    progress: &'a Progress,
    report: TreeVerification,
}

/// Compare a restored directory with the member records of a detached manifest.
/// All disk lookups below the supplied root use open directory handles.
pub fn verify_tree(
    root: &Path,
    manifest: impl BufRead,
    content_only: bool,
    progress: &Progress,
) -> Result<TreeVerification> {
    let mut reader = Reader::new(manifest)?;
    let algorithms = reader.header().algorithms.clone();
    super::check_key(&algorithms, None)?;
    progress.begin(None, Phase::Scanning);
    let expected = ExpectedTree::read(&mut reader)?;
    let dir = Dir::open_ambient_dir(root, ambient_authority())
        .map_err(|error| Error::io(error, "opening restored tree", root))?;
    let mut scan = Scan {
        expected,
        actual_files: BTreeMap::new(),
        hashes: HashMap::new(),
        unreadable: BTreeSet::new(),
        options: MemberOptions {
            algorithms: &algorithms,
            outboard: false,
            key: None,
        },
        hashing: MemberHashing::new(crate::resources::manifest_hash_threads()),
        content_only,
        progress,
        report: TreeVerification::default(),
    };
    progress.begin(None, Phase::Reading);
    scan.walk(dir)?;
    scan.finish();
    Ok(scan.report)
}

struct Directory {
    dir: Dir,
    entries: ReadDir,
    path: PathBuf,
    before: Metadata,
}

impl Directory {
    fn new(dir: Dir, path: PathBuf, before: Metadata) -> io::Result<Self> {
        let entries = dir.entries()?;
        Ok(Self {
            dir,
            entries,
            path,
            before,
        })
    }
}

impl Scan<'_> {
    fn walk(&mut self, root: Dir) -> Result<()> {
        let before = root.dir_metadata()?;
        let root_path = PathBuf::new();
        self.inspect(&root_path, &root, Path::new("."), &before)?;
        let mut stack = Vec::new();
        match Directory::new(root, root_path.clone(), before) {
            Ok(directory) => stack.push(directory),
            Err(error) => self.unreadable(&root_path, error),
        }
        while let Some(parent) = stack.last_mut() {
            crate::check_interrupt()?;
            let item = match parent.entries.next() {
                Some(Ok(item)) => item,
                Some(Err(error)) => {
                    self.unreadable(&parent.path, error);
                    stack.pop();
                    continue;
                }
                None => {
                    match parent.dir.dir_metadata() {
                        Ok(current) if stamp(&parent.before) == stamp(&current) => {}
                        Ok(_) => {
                            self.unreadable(&parent.path, "directory changed during verification")
                        }
                        Err(error) => self.unreadable(&parent.path, error),
                    }
                    stack.pop();
                    continue;
                }
            };
            let name = PathBuf::from(item.file_name());
            let path = parent.path.join(&name);
            let meta = match parent.dir.symlink_metadata(&name) {
                Ok(meta) => meta,
                Err(error) => {
                    self.unreadable(&path, error);
                    continue;
                }
            };
            self.inspect(&path, &parent.dir, &name, &meta)?;
            if meta.is_dir() {
                match open_directory(&parent.dir, &name).and_then(|file| {
                    let dir = Dir::from_std_file(file);
                    if stamp(&meta) != stamp(&dir.dir_metadata()?) {
                        return Err(io::Error::other("directory changed during verification"));
                    }
                    Directory::new(dir, path.clone(), meta)
                }) {
                    Ok(directory) => stack.push(directory),
                    Err(error) => self.unreadable(&path, error),
                }
            }
        }
        Ok(())
    }

    fn inspect(&mut self, path: &Path, parent: &Dir, name: &Path, meta: &Metadata) -> Result<()> {
        let Some(expected) = self.expected.paths.get_mut(path) else {
            if !path.as_os_str().is_empty() {
                self.problem(path, TreeProblemCode::Extra, "extra path");
            }
            return Ok(());
        };
        expected.seen = true;
        let Some(index) = expected.last else {
            if !meta.is_dir() {
                self.problem(
                    path,
                    TreeProblemCode::TypeMismatch,
                    "expected an implicit directory",
                );
            }
            return Ok(());
        };
        self.report.checked += 1;
        let record = &self.expected.records[index];
        if !matches_kind(record.member.kind, meta) {
            self.problem(path, TreeProblemCode::TypeMismatch, "entry type differs");
            return Ok(());
        }
        let source = match record.content {
            Content::File(source) => Some(source),
            _ => None,
        };
        if !self.content_only {
            let expected = source.map_or(&record.member, |source| {
                &self.expected.records[source].member
            });
            check_metadata(&mut self.report, path, expected, meta);
        }
        self.progress.file(
            path,
            source.map(|source| self.expected.records[source].member.size),
        );
        let content = if let Some(source) = source {
            if !self.content_only {
                self.actual_files
                    .insert(path.to_owned(), (source, inode(meta)));
            }
            self.compare_file(path, parent, name, meta, source)
        } else if record.member.kind == Kind::Symlink {
            let expected = decode_path(
                record
                    .member
                    .link
                    .as_deref()
                    .expect("validated symlink target"),
            )?;
            compare_symlink(parent, name, meta, &expected).map(|matches| {
                if !matches {
                    self.problem(
                        path,
                        TreeProblemCode::SymlinkMismatch,
                        "symbolic link target differs",
                    );
                }
            })
        } else {
            Ok(())
        };
        match content {
            Ok(()) => self.progress.file_done(),
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                self.progress.file_failed();
                self.unreadable(path, error.message());
            }
        }
        Ok(())
    }

    fn compare_file(
        &mut self,
        path: &Path,
        parent: &Dir,
        name: &Path,
        meta: &Metadata,
        source: usize,
    ) -> Result<()> {
        let expected = &self.expected.records[source].member;
        if meta.len() != expected.size {
            self.problem(
                path,
                TreeProblemCode::SizeMismatch,
                format!(
                    "size differs: expected {}, found {}",
                    expected.size,
                    meta.len()
                ),
            );
            return Ok(());
        }
        let key = stamp(meta);
        let matches = if let Some(digests) = self.hashes.get(&key) {
            digests == &expected.digests
        } else {
            let mut file = open_comparison_file(parent, name)?;
            let opened = platform::file_metadata(&file)?;
            #[cfg(unix)]
            let opened_stamp = stamp(&Metadata::from_just_metadata(opened.clone()));
            #[cfg(windows)]
            let opened_stamp = stamp(&opened);
            if opened_stamp != key {
                return Err(Error::source_changed(
                    "file changed before it could be read",
                ));
            }
            let mut tap =
                TapWriter::new(io::sink(), self.hashing.start(expected.size, self.options)?);
            crate::copy(&mut self.progress.reader(&mut file), &mut tap)?;
            let (_, digests, _) = tap.finish();
            if !entry::unchanged_file(&opened, &platform::file_metadata(&file)?)
                || stamp(&parent.symlink_metadata(name)?) != key
            {
                return Err(Error::source_changed("file changed during verification"));
            }
            let digests = digests?.digests;
            let matches = digests == expected.digests;
            if meta.nlink() > 1 {
                self.hashes.insert(key, digests);
            }
            matches
        };
        if !matches {
            self.problem(
                path,
                TreeProblemCode::DigestMismatch,
                "file contents differ",
            );
        }
        Ok(())
    }

    fn unreadable(&mut self, path: &Path, error: impl ToString) {
        self.unreadable.insert(path.to_owned());
        self.problem(path, TreeProblemCode::Unreadable, error.to_string());
    }

    fn problem(&mut self, path: &Path, code: TreeProblemCode, message: impl Into<String>) {
        self.report.problems.push(TreeProblem {
            path: display_path(path),
            code,
            message: message.into(),
        });
    }

    fn finish(&mut self) {
        for (path, expected) in &self.expected.paths {
            if expected.seen || expected.last.is_none() || self.unreadable.contains(path) {
                continue;
            }
            let blocked = path
                .ancestors()
                .skip(1)
                .any(|parent| self.unreadable.contains(parent));
            let (code, message) = if blocked {
                (
                    TreeProblemCode::Unreadable,
                    "could not inspect a parent directory",
                )
            } else {
                (TreeProblemCode::Missing, "missing path")
            };
            self.report.problems.push(TreeProblem {
                path: display_path(path),
                code,
                message: message.into(),
            });
        }
        if !self.content_only {
            self.check_hardlinks();
        }
        self.report
            .problems
            .sort_by(|a, b| a.path.cmp(&b.path).then(a.code.cmp(&b.code)));
    }

    fn check_hardlinks(&mut self) {
        let mut expected_groups = HashMap::new();
        let mut actual_groups = HashMap::new();
        for (path, &(source, actual)) in &self.actual_files {
            // Prefer the stored regular file as a reference if it survives.
            let original = &self.expected.records[source].path;
            let reference = self
                .actual_files
                .get(original)
                .filter(|(current_source, _)| *current_source == source)
                .map_or((path, actual), |(_, inode)| (original, *inode));
            let (peer, inode) = *expected_groups.entry(source).or_insert(reference);
            let (other, other_source) = *actual_groups.entry(actual).or_insert((path, source));
            let message = if actual != inode {
                Some(format!("hardlink to {} differs", display_path(peer)))
            } else if other_source != source {
                Some(format!("unexpected hardlink to {}", display_path(other)))
            } else {
                None
            };
            if let Some(message) = message {
                self.report.problems.push(TreeProblem {
                    path: display_path(path),
                    code: TreeProblemCode::HardlinkMismatch,
                    message,
                });
            }
        }
    }
}

fn matches_kind(kind: Kind, metadata: &Metadata) -> bool {
    let actual = metadata.file_type();
    match kind {
        Kind::File | Kind::Hardlink => actual.is_file(),
        Kind::Directory => actual.is_dir(),
        Kind::Symlink => actual.is_symlink(),
        #[cfg(unix)]
        Kind::Fifo => actual.is_fifo(),
        #[cfg(unix)]
        Kind::CharacterDevice => actual.is_char_device(),
        #[cfg(unix)]
        Kind::BlockDevice => actual.is_block_device(),
        #[cfg(windows)]
        Kind::Fifo | Kind::CharacterDevice | Kind::BlockDevice => false,
        Kind::Other => {
            let common = actual.is_file() || actual.is_dir() || actual.is_symlink();
            #[cfg(unix)]
            let common =
                common || actual.is_fifo() || actual.is_char_device() || actual.is_block_device();
            !common
        }
    }
}

fn compare_symlink(dir: &Dir, name: &Path, before: &Metadata, expected: &Path) -> Result<bool> {
    let actual = dir.read_link_contents(name)?;
    if stamp(before) != stamp(&dir.symlink_metadata(name)?) {
        return Err(Error::source_changed(
            "symbolic link changed during verification",
        ));
    }
    // Path equality is lexical by components; a link target needs byte equality.
    Ok(actual.as_os_str() == expected.as_os_str())
}

fn check_metadata(
    report: &mut TreeVerification,
    path: &Path,
    expected: &Member,
    actual: &Metadata,
) {
    let mut difference = |code: TreeProblemCode, message: String| {
        report.problems.push(TreeProblem {
            path: display_path(path),
            code,
            message,
        });
    };
    #[cfg(unix)]
    if expected.kind != Kind::Symlink
        && let Some(mode) = expected.mode
        && mode != actual.mode() & 0o7777
    {
        difference(
            TreeProblemCode::ModeMismatch,
            format!(
                "mode differs: expected {mode:04o}, found {:04o}",
                actual.mode() & 0o7777
            ),
        );
    }
    #[cfg(unix)]
    if let Some(uid) = expected.uid
        && uid != u64::from(actual.uid())
    {
        difference(
            TreeProblemCode::UidMismatch,
            format!("owner differs: expected {uid}, found {}", actual.uid()),
        );
    }
    #[cfg(unix)]
    if let Some(gid) = expected.gid
        && gid != u64::from(actual.gid())
    {
        difference(
            TreeProblemCode::GidMismatch,
            format!("group differs: expected {gid}, found {}", actual.gid()),
        );
    }
    if let Some(time) = expected.mtime
        && (time.seconds, i64::from(time.nanos)) != (actual.mtime(), actual.mtime_nsec())
    {
        difference(
            TreeProblemCode::MtimeMismatch,
            "modification time differs".into(),
        );
    }
}
