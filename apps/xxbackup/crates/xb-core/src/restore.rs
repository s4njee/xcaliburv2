//! Restore a snapshot or a part of it (RES-4). Every write goes through xc's
//! confined extractor, which never leaves the target, whatever a manifest or
//! a symlink in the target says.
//!
//! Folders come first and get their times last. Then several threads write
//! files, grouped by the part that has their content, and at the end come
//! links and special files. Content is checked before or while it is written,
//! and a file that fails the check does not stay.

use crate::attributes;
use crate::job::{self, EntryOutcome, Error, Event, Phase, Reporter, Result};
use crate::select::Patterns;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, MetadataExt};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use xb_format::PartReader;
use xb_format::snapshot::{
    Entry, EntryType, Location, Object, PartRef, Repository, Snapshot, Store,
};
use xc_core::diagnostics;
use xc_core::job::Limitation;
use xc_core::restore::{Owner, Permissions, RestorePolicy, Restorer};
use xc_core::stream::meta::{Keep, MemberKind, MemberMeta, Timestamp};

/// A worker takes files from one part until it has this much.
const RUN: u64 = 32 << 20;
/// Open parts that a worker keeps for chunked files.
const OPEN_PARTS: usize = 8;

/// What to do with files that are there already.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Overwrite {
    /// They stay.
    #[default]
    Never,
    /// Replace those whose size or time differs. This also completes a
    /// restore that was interrupted.
    IfChanged,
    /// Replace those that are older than in the snapshot.
    IfNewer,
    Always,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RestoreOptions {
    /// Restore what is in this directory of the snapshot, or this one file.
    pub path: Option<job::JobPath>,
    /// Restore only what matches, with the directories that lead to it.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub overwrite: Overwrite,
    /// Remove what the snapshot does not have from directories that it covers.
    pub delete: bool,
    /// Read every restored file again and compare its digest.
    pub verify: bool,
    /// Use the numbers of owners, not their names.
    pub numeric_ids: bool,
    /// Zero means the available parallelism.
    pub threads: usize,
    pub dry_run: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub entries: u64,
    pub files: u64,
    pub bytes: u64,
    /// Files that stayed as they were.
    pub kept: u64,
    pub deleted: u64,
    pub verified: u64,
    pub failed: u64,
}

/// An entry to restore and where it goes.
struct Item<'a> {
    entry: &'a Entry,
    path: PathBuf,
    /// Another name of the item at this index.
    link: Option<usize>,
}

/// The pattern matchers see the absolute path that was backed up.
fn absolute(path: &Path) -> PathBuf {
    Path::new("/").join(path)
}

struct Selected {
    path: PathBuf,
    include: Patterns,
    exclude: Patterns,
}

impl Selected {
    fn new(options: &RestoreOptions) -> Result<Self> {
        let patterns = |lines: &[String]| Patterns::new(lines.iter().map(|line| (&**line, false)));
        let path = options.path.as_ref().map_or(Path::new(""), |path| &path.0);
        Ok(Self {
            path: path
                .components()
                .collect::<PathBuf>()
                .strip_prefix("/")
                .map_or_else(|_| path.to_owned(), Path::to_owned),
            include: patterns(&options.include)?,
            exclude: patterns(&options.exclude)?,
        })
    }

    fn takes(&self, path: &Path, directory: bool) -> bool {
        let path = absolute(path);
        (self.include.is_empty() || self.include.covers(&path, directory))
            && !self.exclude.covers(&path, directory)
    }

    /// Where an entry goes, if it is below the path to restore.
    fn place(&self, entry: &Entry) -> Option<PathBuf> {
        let path = &entry.path.0;
        let rest = path.strip_prefix(&self.path).ok()?;
        if !rest.as_os_str().is_empty() {
            return Some(rest.to_owned());
        }
        // One file keeps its name. A directory gives only its contents.
        (entry.kind != EntryType::Dir).then(|| path.file_name().map(PathBuf::from))?
    }
}

fn select<'a>(entries: &'a [Entry], selected: &Selected) -> Result<Vec<Item<'a>>> {
    let mut items: Vec<Item<'a>> = Vec::new();
    // Directories that may still be needed for something in them.
    let mut waiting: Vec<(&Entry, PathBuf)> = Vec::new();
    let mut groups: HashMap<u64, usize> = HashMap::new();
    let mut found = selected.path.as_os_str().is_empty();
    for entry in entries {
        found |= entry.path.0 == selected.path;
        let Some(path) = selected.place(entry) else {
            continue;
        };
        let directory = entry.kind == EntryType::Dir;
        waiting.retain(|(above, _)| entry.path.0.starts_with(&above.path.0));
        if !selected.takes(&entry.path.0, directory) {
            // With includes, a directory comes along when something in it does.
            if directory && !selected.exclude.covers(&absolute(&entry.path.0), true) {
                waiting.push((entry, path));
            }
            continue;
        }
        for (entry, path) in waiting.drain(..) {
            items.push(Item {
                entry,
                path,
                link: None,
            });
        }
        let link = entry.group.and_then(|group| match groups.entry(group) {
            std::collections::hash_map::Entry::Occupied(first) => Some(*first.get()),
            std::collections::hash_map::Entry::Vacant(free) => {
                free.insert(items.len());
                None
            }
        });
        items.push(Item { entry, path, link });
    }
    if !found {
        return Err(Error::no_such_member(format!(
            "the snapshot has no {}",
            absolute(&selected.path).display()
        )));
    }
    Ok(items)
}

fn member(item: &Item<'_>) -> io::Result<MemberMeta> {
    let entry = item.entry;
    let device = || {
        entry
            .device
            .as_ref()
            .map(|device| (device.major, device.minor))
            .ok_or_else(|| io::Error::other("a device without numbers"))
    };
    let kind = match entry.kind {
        // The first name of a file that is restored has the content.
        EntryType::File | EntryType::Hardlink => MemberKind::File,
        EntryType::Dir => MemberKind::Directory,
        EntryType::Symlink => {
            let target = entry.target.as_ref();
            let target = target.ok_or_else(|| io::Error::other("a symlink without a target"))?;
            MemberKind::Symlink(target.0.clone())
        }
        EntryType::Fifo => MemberKind::Fifo,
        EntryType::Char => {
            let (major, minor) = device()?;
            MemberKind::CharacterDevice { major, minor }
        }
        EntryType::Block => {
            let (major, minor) = device()?;
            MemberKind::BlockDevice { major, minor }
        }
    };
    let mut meta = MemberMeta::new(&item.path, kind);
    let name = |name: &Option<xb_format::snapshot::ByteName>| {
        use std::os::unix::ffi::OsStrExt;
        let name = name.as_ref()?;
        Some(name.0.as_os_str().as_bytes().to_vec())
    };
    meta.size = entry.size;
    meta.mode = entry.mode;
    meta.uid = entry.uid.into();
    meta.gid = entry.gid.into();
    meta.user = name(&entry.uname);
    meta.group = name(&entry.gname);
    meta.modified = Some(Timestamp {
        seconds: entry.mtime_ns.div_euclid(1_000_000_000),
        nanos: entry.mtime_ns.rem_euclid(1_000_000_000) as u32,
    });
    meta.data = entry.sparse.as_ref().map(|extents| {
        extents
            .iter()
            .map(|extent| extent.offset..extent.offset.saturating_add(extent.length))
            .collect()
    });
    attributes::member_meta(entry, &mut meta)?;
    Ok(meta)
}

/// Whether what is in the target stays.
fn keeps(target: Option<&Dir>, item: &Item<'_>, overwrite: Overwrite) -> bool {
    let Some(there) = target.and_then(|dir| dir.symlink_metadata(&item.path).ok()) else {
        return false;
    };
    let entry = item.entry;
    if entry.kind == EntryType::Dir && there.is_dir() {
        return false;
    }
    let there_ns = i128::from(there.mtime()) * 1_000_000_000 + i128::from(there.mtime_nsec());
    let time = i128::from(entry.mtime_ns);
    match overwrite {
        Overwrite::Never => true,
        Overwrite::Always => false,
        Overwrite::IfNewer => there_ns >= time,
        // Of a link only the target can be compared.
        Overwrite::IfChanged => match entry.kind {
            EntryType::File | EntryType::Hardlink => {
                there.is_file() && there.len() == entry.size && there_ns == time
            }
            EntryType::Symlink => target
                .and_then(|dir| dir.read_link_contents(&item.path).ok())
                .is_some_and(|link| entry.target.as_ref().is_some_and(|to| to.0 == link)),
            _ => false,
        },
    }
}

fn policy(options: &RestoreOptions) -> RestorePolicy {
    let mut policy = RestorePolicy::default();
    // `keeps` has looked. Of what appeared since, `Fail` replaces nothing.
    policy.conflicts = match options.overwrite {
        Overwrite::Never => job::OnConflict::Fail,
        _ => job::OnConflict::Replace,
    };
    policy.permissions = Permissions::Special;
    if rustix::process::geteuid().is_root() {
        policy.owner = if options.numeric_ids {
            Owner::Numbers
        } else {
            Owner::Names
        };
        policy.keep = Keep::All;
    }
    policy
}

/// Files that one worker restores in one go.
struct Task {
    /// The part that has all of them, or `None` for one chunked file.
    part: Option<usize>,
    items: Vec<usize>,
}

/// Where the snapshot's content is.
struct Content<'a, S> {
    repo: &'a Repository<S>,
    parts: &'a [PartRef],
    /// Part, header offset and length of each chunk.
    chunks: HashMap<String, (usize, u64, u64)>,
}

type Part = PartReader<Box<dyn Object>>;

impl<S: Store> Content<'_, S> {
    fn open(&self, part: usize) -> io::Result<Part> {
        self.repo.part_reader(&self.parts[part])
    }
}

/// The content of a chunked file, checked chunk by chunk and as a whole.
struct Chunks<'a, S> {
    content: &'a Content<'a, S>,
    open: &'a mut VecDeque<(usize, Part)>,
    left: std::slice::Iter<'a, String>,
    data: io::Cursor<Vec<u8>>,
    hasher: blake3::Hasher,
    expected: &'a str,
    checked: bool,
}

impl<S: Store> Chunks<'_, S> {
    fn next(&mut self) -> io::Result<bool> {
        let Some(id) = self.left.next() else {
            if !self.checked && self.hasher.finalize().to_hex().as_str() != self.expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the content does not have the digest in the manifest",
                ));
            }
            self.checked = true;
            return Ok(false);
        };
        let &(part, offset, length) = self
            .content
            .chunks
            .get(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "a chunk is missing"))?;
        let mut reader = match self.open.iter().position(|(open, _)| *open == part) {
            Some(at) => self.open.remove(at).expect("it was found").1,
            None => self.content.open(part)?,
        };
        let data = self.data.get_mut();
        data.clear();
        let result = reader.read_at(offset, length, &mut *data);
        self.data.set_position(0);
        self.open.push_back((part, reader));
        if self.open.len() > OPEN_PARTS {
            self.open.pop_front();
        }
        result?;
        self.hasher.update(self.data.get_ref());
        Ok(true)
    }
}

impl<S: Store> Read for Chunks<'_, S> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.data.read(buffer)?;
            // Check the whole file together with its last bytes, because the
            // reader stops asking when it has them all.
            if n > 0 {
                let end = self.data.position() == self.data.get_ref().len() as u64;
                if end && self.left.len() == 0 {
                    self.next()?;
                }
                return Ok(n);
            }
            if !self.next()? {
                return Ok(0);
            }
        }
    }
}

/// What a worker says about the file at an index.
enum Word {
    Started(usize),
    Done(usize, Result<()>, Vec<String>),
}

struct Shared<'a, S> {
    items: &'a [Item<'a>],
    tasks: &'a [Task],
    next: AtomicUsize,
    stop: AtomicBool,
    content: Content<'a, S>,
    target: &'a Path,
    policy: RestorePolicy,
}

fn scoped<T>(work: impl FnOnce() -> T) -> (T, Vec<String>) {
    let notes = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&notes);
    let result = diagnostics::scope(
        move |warning| sink.borrow_mut().push(attributes::describe(warning)),
        work,
    );
    (result, notes.take())
}

fn work<S: Store>(shared: &Shared<'_, S>, words: &mpsc::Sender<Word>) -> Result<Vec<Limitation>> {
    let mut restorer = Restorer::new(shared.target, shared.policy)?;
    let mut open = VecDeque::new();
    let mut data = Vec::new();
    while let Some(task) = shared
        .tasks
        .get(shared.next.fetch_add(1, Ordering::Relaxed))
    {
        let mut reader = None;
        let mut offsets = HashMap::new();
        if let Some(part) = task.part {
            match shared.content.open(part) {
                Ok(opened) => {
                    let wanted: HashSet<&Path> = task
                        .items
                        .iter()
                        .filter_map(|&i| match &shared.items[i].entry.loc {
                            Location::Whole { member, .. } => Some(member.0.as_path()),
                            Location::Chunks { .. } => None,
                        })
                        .collect();
                    offsets = opened
                        .records()
                        .iter()
                        .filter(|record| wanted.contains(record.member.as_path()))
                        .map(|record| (record.member.clone(), record.header_offset))
                        .collect();
                    reader = Some(Ok(opened));
                }
                Err(error) => reader = Some(Err(error.to_string())),
            }
        }
        for &i in &task.items {
            if shared.stop.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }
            let item = &shared.items[i];
            if words.send(Word::Started(i)).is_err() {
                return Ok(Vec::new());
            }
            let (result, notes) = scoped(|| -> Result<()> {
                let meta = member(item)?;
                match (&item.entry.loc, &mut reader) {
                    (Location::Whole { member, .. }, Some(Ok(reader))) => {
                        let offset = *offsets.get(&member.0).ok_or_else(|| {
                            Error::corrupt("the part does not have the file's content")
                        })?;
                        data.clear();
                        reader.read_at(offset, item.entry.size, &mut data)?;
                        // The member's own digest is right. Is it this file's?
                        if blake3::hash(&data).to_hex().as_str() != item.entry.b3 {
                            return Err(Error::corrupt(
                                "the content does not have the digest in the manifest",
                            ));
                        }
                        restorer.restore(&meta, &item.path, &mut data.as_slice())?;
                    }
                    (Location::Whole { .. }, Some(Err(error))) => {
                        return Err(Error::corrupt(error.clone()));
                    }
                    (Location::Chunks { chunks }, _) => {
                        let mut chunks = Chunks {
                            content: &shared.content,
                            open: &mut open,
                            left: chunks.iter(),
                            data: io::Cursor::default(),
                            hasher: blake3::Hasher::new(),
                            expected: &item.entry.b3,
                            checked: false,
                        };
                        restorer.restore(&meta, &item.path, &mut chunks)?;
                    }
                    (Location::Whole { .. }, None) => {
                        return Err(Error::corrupt("the file has no part"));
                    }
                }
                Ok(())
            });
            if words.send(Word::Done(i, result, notes)).is_err() {
                return Ok(Vec::new());
            }
        }
    }
    restorer.finish()
}

/// Group files by part. A part with much to restore feeds several workers.
fn plan(items: &[Item<'_>], restore: &[usize], parts: &[PartRef]) -> Result<Vec<Task>> {
    let numbers: HashMap<&str, usize> = parts
        .iter()
        .enumerate()
        .map(|(i, part)| (part.id.as_str(), i))
        .collect();
    let mut by_part: Vec<Vec<usize>> = parts.iter().map(|_| Vec::new()).collect();
    let mut tasks = Vec::new();
    for &i in restore {
        match &items[i].entry.loc {
            Location::Whole { part, .. } => {
                let part = numbers.get(part.as_str()).ok_or_else(|| {
                    Error::corrupt(format!("the snapshot does not list the part {part}"))
                })?;
                by_part[*part].push(i);
            }
            Location::Chunks { .. } => tasks.push(Task {
                part: None,
                items: vec![i],
            }),
        }
    }
    // The largest files first, so that none is left alone at the end.
    tasks.sort_by_key(|task| std::cmp::Reverse(items[task.items[0]].entry.size));
    for (part, files) in by_part.into_iter().enumerate() {
        let mut run = Vec::new();
        let mut size = 0;
        for i in files {
            run.push(i);
            size += items[i].entry.size;
            if size >= RUN {
                tasks.push(Task {
                    part: Some(part),
                    items: std::mem::take(&mut run),
                });
                size = 0;
            }
        }
        if !run.is_empty() {
            tasks.push(Task {
                part: Some(part),
                items: run,
            });
        }
    }
    Ok(tasks)
}

fn chunk_places<S: Store>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    items: &[Item<'_>],
    restore: &[usize],
) -> Result<HashMap<String, (usize, u64, u64)>> {
    let mut wanted: HashSet<&str> = HashSet::new();
    for &i in restore {
        if let Location::Chunks { chunks } = &items[i].entry.loc {
            wanted.extend(chunks.iter().map(String::as_str));
        }
    }
    let mut places = HashMap::new();
    if wanted.is_empty() {
        return Ok(places);
    }
    for (number, part) in snapshot.parts.iter().enumerate() {
        if places.len() == wanted.len() {
            break;
        }
        for record in repo.part_records(part)? {
            if record.member.starts_with(".xxb/c") && wanted.contains(record.id.as_str()) {
                places
                    .entry(record.id)
                    .or_insert((number, record.header_offset, record.length));
            }
        }
    }
    Ok(places)
}

struct Progress<'r> {
    reporter: &'r mut dyn Reporter,
    counters: Counters,
}

impl Progress<'_> {
    fn started(&mut self, i: usize, item: &Item<'_>) -> Result<()> {
        self.reporter.report(Event::EntryStarted {
            id: i as u64,
            path: item.path.clone().into(),
            size: item.entry.is_regular().then_some(item.entry.size),
        })
    }

    fn warn(&mut self, path: &Path, message: impl std::fmt::Display) -> Result<()> {
        self.reporter.report(Event::Warning(job::Warning {
            path: Some(path.into()),
            message: format!("{}: {message}", path.display()),
        }))
    }

    fn finished(&mut self, i: usize, item: &Item<'_>, result: Result<()>) -> Result<bool> {
        let done = result.is_ok();
        match result {
            Ok(()) => {
                self.counters.entries += 1;
                if item.entry.is_regular() {
                    self.counters.files += 1;
                    if item.link.is_none() {
                        self.counters.bytes += item.entry.size;
                    }
                }
            }
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                self.counters.failed += 1;
                // The path is in the message already.
                self.warn(&item.path, error.message())?;
            }
        }
        self.outcome(
            i,
            if done {
                EntryOutcome::Done
            } else {
                EntryOutcome::Failed
            },
        )?;
        Ok(done)
    }

    fn outcome(&mut self, i: usize, outcome: EntryOutcome) -> Result<()> {
        let counters = &self.counters;
        self.reporter.report(Event::EntryFinished {
            id: i as u64,
            outcome,
            entries_done: counters.entries + counters.kept + counters.failed,
        })
    }
}

/// Restore `snapshot` below `target`, which is made if it is not there.
/// Entries that fail are counted and reported, and the others go on.
pub fn restore<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    target: &Path,
    options: &RestoreOptions,
    reporter: &mut dyn Reporter,
) -> Result<Counters> {
    reporter.report(Event::Phase(Phase::Scanning))?;
    let entries = repo.manifest(snapshot)?;
    restore_entries(repo, snapshot, &entries, target, options, reporter)
}

/// `restore` with the entries as they are, for tests with hostile ones.
#[doc(hidden)]
pub fn restore_entries<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    entries: &[Entry],
    target: &Path,
    options: &RestoreOptions,
    reporter: &mut dyn Reporter,
) -> Result<Counters> {
    let selected = Selected::new(options)?;
    let items = select(entries, &selected)?;
    let mut there = Dir::open_ambient_dir(target, ambient_authority()).ok();
    reporter.report(Event::Totals {
        entries: Some(items.len() as u64),
        bytes: Some(
            items
                .iter()
                .filter(|item| item.link.is_none())
                .map(|item| item.entry.size)
                .sum(),
        ),
    })?;
    let mut progress = Progress {
        reporter,
        counters: Counters::default(),
    };

    // Decide before the first write changes anything.
    let mut directories = Vec::new();
    let mut files = Vec::new();
    let mut others = Vec::new();
    for (i, item) in items.iter().enumerate() {
        progress.reporter.cancelled()?;
        if keeps(there.as_ref(), item, options.overwrite) {
            progress.counters.kept += 1;
            progress.outcome(i, EntryOutcome::Skipped)?;
        } else if item.entry.kind == EntryType::Dir {
            directories.push(i);
        } else if item.entry.is_regular() && item.link.is_none() {
            files.push(i);
        } else {
            others.push(i);
        }
    }

    if options.dry_run {
        for i in directories.into_iter().chain(files).chain(others) {
            progress.started(i, &items[i])?;
            progress.finished(i, &items[i], Ok(()))?;
        }
        if let (true, Some(dir)) = (options.delete, &there) {
            delete(
                dir,
                snapshot,
                entries,
                &items,
                &selected,
                true,
                &mut progress,
            )?;
        }
        return Ok(progress.counters);
    }

    progress.reporter.report(Event::Phase(Phase::Extracting))?;
    let policy = policy(options);
    let mut main = Restorer::new(target, policy)?;
    let mut simple = |i: usize, progress: &mut Progress<'_>| -> Result<()> {
        progress.reporter.cancelled()?;
        let item = &items[i];
        progress.started(i, item)?;
        let (result, notes) = scoped(|| match item.link {
            Some(first) => main.link(&item.path, &items[first].path).map(drop),
            None => main
                .restore(&member(item)?, &item.path, &mut io::empty())
                .map(drop),
        });
        for note in notes {
            progress.warn(&item.path, note)?;
        }
        progress.finished(i, item, result)?;
        Ok(())
    };
    for &i in &directories {
        simple(i, &mut progress)?;
    }

    let mut limits = Vec::new();
    if !files.is_empty() {
        let tasks = plan(&items, &files, &snapshot.parts)?;
        let shared = Shared {
            items: &items,
            tasks: &tasks,
            next: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            content: Content {
                repo,
                parts: &snapshot.parts,
                chunks: chunk_places(repo, snapshot, &items, &files)?,
            },
            target,
            policy,
        };
        let threads = match options.threads {
            0 => thread::available_parallelism().map_or(4, |n| n.get()),
            n => n,
        };
        limits = thread::scope(|scope| {
            let (sender, words) = mpsc::channel();
            let workers: Vec<_> = (0..threads.min(tasks.len()))
                .map(|_| {
                    let (shared, sender) = (&shared, sender.clone());
                    scope.spawn(move || work(shared, &sender))
                })
                .collect();
            drop(sender);
            let reported = (|| -> Result<()> {
                for word in &words {
                    progress.reporter.cancelled()?;
                    let (i, result, notes) = match word {
                        Word::Started(i) => {
                            progress.started(i, &items[i])?;
                            continue;
                        }
                        Word::Done(i, result, notes) => (i, result, notes),
                    };
                    let item = &items[i];
                    for note in notes {
                        progress.warn(&item.path, note)?;
                    }
                    progress.finished(i, item, result)?;
                    let bytes = progress.counters.bytes;
                    progress.reporter.report(Event::Bytes {
                        input: bytes,
                        output: bytes,
                    })?;
                }
                Ok(())
            })();
            if reported.is_err() {
                shared.stop.store(true, Ordering::Relaxed);
            }
            let mut limits = Vec::new();
            for worker in workers {
                limits.extend(worker.join().expect("a worker does not panic")?);
            }
            reported.map(|()| limits)
        })?;
    }
    for &i in &others {
        simple(i, &mut progress)?;
    }
    progress
        .reporter
        .report(Event::Phase(Phase::FinishingExtraction))?;
    if options.delete {
        there = there.or_else(|| Dir::open_ambient_dir(target, ambient_authority()).ok());
        if let Some(dir) = &there {
            delete(
                dir,
                snapshot,
                entries,
                &items,
                &selected,
                false,
                &mut progress,
            )?;
        }
    }
    // After the last change in a folder.
    limits.extend(main.finish()?);
    for (attribute, count) in left_out(&limits) {
        progress.reporter.report(Event::Warning(job::Warning {
            path: None,
            message: format!("{count} entries did not get their {attribute}"),
        }))?;
    }
    if options.verify {
        let dir = Dir::open_ambient_dir(target, ambient_authority())?;
        verify(&dir, &items, &mut progress)?;
    }
    Ok(progress.counters)
}

fn left_out(limits: &[Limitation]) -> Vec<(String, u64)> {
    let mut counts: Vec<(String, u64)> = Vec::new();
    for limit in limits {
        let Limitation::NotRestored {
            attribute, entries, ..
        } = limit
        else {
            continue;
        };
        // `ExtendedAttributes` as words.
        let mut name = String::new();
        for letter in format!("{attribute:?}").chars() {
            if letter.is_uppercase() && !name.is_empty() {
                name.push(' ');
            }
            name.extend(letter.to_lowercase());
        }
        match counts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += entries,
            None => counts.push((name, *entries)),
        }
    }
    counts
}

/// Read what is in the target and compare it with the manifest.
fn verify(dir: &Dir, items: &[Item<'_>], progress: &mut Progress<'_>) -> Result<()> {
    progress.reporter.report(Event::Phase(Phase::Verifying))?;
    let next = AtomicUsize::new(0);
    let threads = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    thread::scope(|scope| {
        let (sender, results) = mpsc::channel();
        for _ in 0..threads {
            let (sender, next) = (sender.clone(), &next);
            scope.spawn(move || {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !item.entry.is_regular() {
                        continue;
                    }
                    let digest = (|| {
                        let there = dir.symlink_metadata(&item.path)?;
                        if !there.is_file() {
                            return Err(io::Error::other("it is not a regular file"));
                        }
                        let mut hasher = blake3::Hasher::new();
                        hasher.update_reader(dir.open(&item.path)?)?;
                        Ok(hasher.finalize().to_hex().to_string())
                    })();
                    if sender.send((item, digest)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let result = (|| {
            for (item, digest) in &results {
                progress.reporter.cancelled()?;
                let reason = match digest {
                    Ok(digest) if digest == item.entry.b3 => {
                        progress.counters.verified += 1;
                        continue;
                    }
                    Ok(_) => "the file differs from the snapshot".to_owned(),
                    Err(error) => format!("the file could not be verified: {error}"),
                };
                progress.counters.failed += 1;
                progress.warn(&item.path, reason)?;
                progress.outcome(0, EntryOutcome::Failed)?;
            }
            Ok(())
        })();
        // Without a receiver the workers stop.
        drop(results);
        result
    })
}

/// Remove what the snapshot does not have. Only directories that the backup
/// covered in full are cleaned: not those above its sources, and not those
/// where something else is mounted.
fn delete(
    dir: &Dir,
    snapshot: &Snapshot,
    entries: &[Entry],
    items: &[Item<'_>],
    selected: &Selected,
    dry_run: bool,
    progress: &mut Progress<'_>,
) -> Result<()> {
    let known: HashSet<PathBuf> = entries
        .iter()
        .filter_map(|entry| selected.place(entry))
        .collect();
    let sources: Vec<PathBuf> = snapshot
        .paths
        .iter()
        .map(|path| path.0.strip_prefix("/").unwrap_or(&path.0).to_owned())
        .collect();
    let device = dir.dir_metadata()?.dev();
    for item in items {
        progress.reporter.cancelled()?;
        let covered = sources
            .iter()
            .any(|source| item.entry.path.0.starts_with(source));
        if item.entry.kind != EntryType::Dir || !covered {
            continue;
        }
        let Ok(there) = dir.symlink_metadata(&item.path) else {
            continue;
        };
        if !there.is_dir() || there.dev() != device {
            continue;
        }
        let names: Vec<_> = dir
            .open_dir(&item.path)?
            .entries()?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<_>>()?;
        for name in names {
            let path = item.path.join(&name);
            if known.contains(&path) {
                continue;
            }
            let Ok(extra) = dir.symlink_metadata(&path) else {
                continue;
            };
            let original = item.entry.path.0.join(&name);
            if !selected.takes(&original, extra.is_dir()) || extra.dev() != device {
                continue;
            }
            let removed = if dry_run {
                Ok(())
            } else if extra.is_dir() {
                dir.remove_dir_all(&path)
            } else {
                dir.remove_file(&path)
            };
            match removed {
                Ok(()) => {
                    progress.counters.deleted += 1;
                    progress.warn(&path, "removed, because the snapshot does not have it")?;
                }
                Err(error) => {
                    progress.counters.failed += 1;
                    progress.warn(&path, format!("could not be removed: {error}"))?;
                    progress.outcome(0, EntryOutcome::Failed)?;
                }
            }
        }
    }
    Ok(())
}
