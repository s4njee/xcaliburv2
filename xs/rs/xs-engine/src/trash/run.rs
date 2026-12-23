//! One run's part of the trash: `DST/.xs-trash/DATE/`.
//!
//! `files/` holds what the run took out of the way, each under its path in the destination.
//! `record` is a text file with a line for each thing the run did, written before it is done,
//! so that a run that is cut off can be taken back too:
//!
//! ```text
//! xs trash 1 ID KIND
//! - PATH                              moved into files/
//! + PATH                              added a file, link or device
//! +/ PATH                             added a folder
//! d MODE UID GID SECONDS NANOS PATH   removed a folder that had these attributes
//! a MODE UID GID SECONDS NANOS PATH   changed an entry that had these attributes
//! < RUN                               for a restore: the run whose files it put back
//! ```
//!
//! `done` is made at the end of the run: what the filesystem says changed later than that was
//! not changed by the run. The folder is made with the first change, so a run that changes
//! nothing leaves none.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::backup::dates;
use crate::plan::{escape, unescape};

pub const FILES: &str = "files";
pub const RECORD: &str = "record";
pub const DONE: &str = "done";
const HEADER: &str = "xs trash 1";
const CUT: &str = "\u{1}\n";
/// How long the run this one goes on from may take to stop, after its connection was lost.
const LOCK_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Copy,
    /// `xs mv`: what it added is the only copy left.
    Move,
    Undo,
    Restore,
}

const KINDS: [(Kind, &str); 4] = [(Kind::Copy, "copy"), (Kind::Move, "move"), (Kind::Undo, "undo"), (Kind::Restore, "restore")];

impl Kind {
    fn word(self) -> &'static str {
        KINDS.iter().find(|(kind, _)| *kind == self).map_or("", |(_, word)| word)
    }

    fn from_word(word: &str) -> Option<Kind> {
        KINDS.iter().find(|(_, known)| *known == word).map(|(kind, _)| *kind)
    }
}

/// Which run this is: when it began, and a word that no other run has. Runs of one
/// `--reconnect` share both, and so one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    seconds: i64,
    id: String,
    kind: Kind,
}

impl Request {
    pub fn new(kind: Kind) -> Request {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        Request { seconds: now.as_secs() as i64, id: format!("{:x}-{:x}", std::process::id(), now.subsec_nanos()), kind }
    }

    /// `SECONDS ID KIND`, for the far end or a child.
    pub fn text(&self) -> String {
        format!("{} {} {}", self.seconds, self.id, self.kind.word())
    }

    /// The file that the second pass of `xs mv` puts in the folders at the top of the
    /// destination: seen at the source too, both are the same folder (`transfer::moving`).
    pub fn mark(&self) -> String {
        format!(".xs-moving-{}-{}", self.seconds, self.id)
    }

    pub fn parse(text: &str) -> Option<Request> {
        let mut words = text.split(' ');
        let seconds = words.next()?.parse().ok().filter(|seconds| (0..=253_402_300_799).contains(seconds))?;
        let id =
            words.next().filter(|id| (1..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))?;
        let kind = Kind::from_word(words.next()?)?;
        words.next().is_none().then(|| Request { seconds, id: id.into(), kind })
    }
}

/// What an entry had besides its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Had {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: i64,
    pub nanos: i64,
}

impl From<&fs::Metadata> for Had {
    fn from(meta: &fs::Metadata) -> Had {
        Had { mode: meta.mode() & 0o7777, uid: meta.uid(), gid: meta.gid(), mtime: meta.mtime(), nanos: meta.mtime_nsec() }
    }
}

/// The run's folder, once there is something for it.
#[derive(Debug)]
struct Open {
    dir: PathBuf,
    /// Locked for as long as the run goes on.
    record: File,
}

#[derive(Debug)]
struct State {
    /// The top of the destination.
    root: PathBuf,
    open: Option<Open>,
    /// The run that a restore takes its files from.
    source: Option<String>,
}

/// The trash of the run going on, which every worker of a receiver shares.
#[derive(Debug)]
pub struct Trash {
    request: Request,
    state: Mutex<State>,
}

/// A failure that says which part of the trash it was about.
fn about(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("the trash folder: {}: {}", path.display(), crate::errors::describe(&error)))
}

impl Trash {
    pub fn new(root: &Path, request: Request) -> Trash {
        Trash { request, state: Mutex::new(State { root: root.to_path_buf(), open: None, source: None }) }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The destination turned out to be a new name for one file, in `root`.
    pub fn in_folder(&self, root: &Path) {
        self.state().root = root.to_path_buf();
    }

    /// The run puts back files that the run `name` keeps.
    pub fn restores(&self, name: &str) {
        self.state().source = Some(name.to_string());
    }

    /// The folder's name, if the run has changed anything.
    pub fn name(&self) -> Option<String> {
        self.state().open.as_ref().and_then(|open| Some(open.dir.file_name()?.to_str()?.to_string()))
    }

    fn note(&self, path: &Path, line: impl FnOnce(&str) -> String) -> io::Result<PathBuf> {
        let mut state = self.state();
        let rel = path
            .strip_prefix(&state.root)
            .map_err(|_| io::Error::other(format!("{} is outside the destination", path.display())))?;
        let rel = rel.to_path_buf();
        if state.open.is_none() {
            let root = if state.root.as_os_str().is_empty() { Path::new(".") } else { &state.root };
            let mut open = begin(root, &self.request)?;
            if let Some(source) = &state.source {
                open.record
                    .write_all(format!("< {source}\n").as_bytes())
                    .map_err(|error| about(&open.dir.join(RECORD), error))?;
            }
            state.open = Some(open);
        }
        let Some(open) = state.open.as_mut() else { unreachable!() };
        let line = line(&escape(rel.as_os_str().as_bytes()));
        open.record.write_all(format!("{line}\n").as_bytes()).map_err(|error| about(&open.dir.join(RECORD), error))?;
        Ok(open.dir.join(FILES).join(rel))
    }

    /// Where `path` goes instead of being lost. The caller moves it there.
    pub fn place(&self, path: &Path) -> io::Result<PathBuf> {
        let place = self.note(path, |name| format!("- {name}"))?;
        if let Some(parent) = place.parent() {
            fs::create_dir_all(parent).map_err(|error| about(parent, error))?;
        }
        Ok(place)
    }

    /// Move `path`, which is no folder, out of the way. What an earlier step of the same run put
    /// there is not what the run found, and goes.
    pub fn keep(&self, path: &Path) -> io::Result<()> {
        let place = self.place(path)?;
        if place.symlink_metadata().is_ok() {
            return fs::remove_file(path);
        }
        super::keeper::move_file(path, &place)
    }

    /// `path` is about to be made, or has been, where nothing was.
    pub fn added(&self, path: &Path, folder: bool) -> io::Result<()> {
        self.note(path, |name| format!("{} {name}", if folder { "+/" } else { "+" })).map(|_| ())
    }

    fn attributes(&self, word: &str, path: &Path, had: Had) -> io::Result<()> {
        let Had { mode, uid, gid, mtime, nanos } = had;
        self.note(path, |name| format!("{word} {mode:o} {uid} {gid} {mtime} {nanos} {name}")).map(|_| ())
    }

    /// The folder `path` is about to be removed.
    pub fn removed_folder(&self, path: &Path, had: Had) -> io::Result<()> {
        self.attributes("d", path, had)
    }

    /// The mode, owner or time of `path` is about to change.
    pub fn changed(&self, path: &Path, had: Had) -> io::Result<()> {
        self.attributes("a", path, had)
    }

    /// The run is over, and let go of.
    pub fn finish(&self) {
        if let Some(open) = self.state().open.take() {
            let _ = open.record.sync_all();
            let _ = File::create(open.dir.join(DONE)).and_then(|done| done.sync_all());
        }
    }
}

/// Make the run's folder, or find the one that an earlier connection of the same run made.
fn begin(root: &Path, request: &Request) -> io::Result<Open> {
    let trash = root.join(super::DIR);
    match DirBuilder::new().mode(0o700).create(&trash) {
        // Not a link: it could lead anywhere.
        Err(error)
            if error.kind() == io::ErrorKind::AlreadyExists && trash.symlink_metadata().is_ok_and(|meta| meta.is_dir()) => {}
        result => result.map_err(|error| about(&trash, error))?,
    }
    // Several runs can start within a second.
    for later in 0..60 {
        let dir = trash.join(dates::name_at(request.seconds + later));
        let path = dir.join(RECORD);
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {
                let mut record =
                    File::options().append(true).create_new(true).mode(0o600).open(&path).map_err(|error| about(&path, error))?;
                record.try_lock().map_err(|_| io::Error::other("the trash folder: another run took this one's record"))?;
                record
                    .write_all(format!("{HEADER} {} {}\n", request.id, request.kind.word()).as_bytes())
                    .map_err(|error| about(&path, error))?;
                return Ok(Open { dir, record });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let same = Record::read(&dir).is_ok_and(|record| record.id == request.id && record.kind == request.kind);
                if !same {
                    continue;
                }
                let mut record = File::options().append(true).open(&path).map_err(|error| about(&path, error))?;
                let started = Instant::now();
                while record.try_lock().is_err() {
                    if started.elapsed() > LOCK_WAIT {
                        return Err(io::Error::other("the trash folder: the run whose connection was lost has not stopped yet"));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                let _ = fs::remove_file(dir.join(DONE));
                // The last line may be cut off: the mark, which no name has, says to leave it out.
                record.write_all(CUT.as_bytes()).map_err(|error| about(&path, error))?;
                return Ok(Open { dir, record });
            }
            Err(error) => return Err(about(&dir, error)),
        }
    }
    Err(io::Error::other("the trash folder: too many runs began at the same moment"))
}

/// A record read back.
#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub kind: Kind,
    /// Files that were there before the run, and are in `files/` unless the run was cut off.
    pub kept: Vec<PathBuf>,
    pub added: Vec<PathBuf>,
    pub added_folders: Vec<PathBuf>,
    pub removed_folders: Vec<(PathBuf, Had)>,
    pub changed: Vec<(PathBuf, Had)>,
    pub source: Option<String>,
}

/// A path from a record, which must stay inside the destination.
fn path(name: &str) -> Option<PathBuf> {
    let path = PathBuf::from(OsString::from_vec(unescape(name)));
    path.components().all(|part| matches!(part, Component::Normal(_))).then_some(path)
}

fn had(rest: &str) -> Option<(PathBuf, Had)> {
    let mut words = rest.splitn(6, ' ');
    let mode = u32::from_str_radix(words.next()?, 8).ok()? & 0o7777;
    let (uid, gid) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    let (mtime, nanos) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    Some((path(words.next()?)?, Had { mode, uid, gid, mtime, nanos }))
}

impl Record {
    pub fn read(dir: &Path) -> Result<Record, String> {
        let file = dir.join(RECORD);
        let mut bytes = Vec::new();
        File::open(&file)
            .and_then(|mut open| open.read_to_end(&mut bytes))
            .map_err(|error| crate::backup::keeper::said(&file, &error))?;
        Record::parse(&String::from_utf8_lossy(&bytes))
            .ok_or_else(|| format!("{}: this is not a record that this xs can read", file.display()))
    }

    fn parse(text: &str) -> Option<Record> {
        let (header, lines) = text.split_once('\n')?;
        let mut words = header.strip_prefix(HEADER)?.strip_prefix(' ')?.split(' ');
        let (id, kind) = (words.next()?.to_string(), Kind::from_word(words.next()?)?);
        let mut record = Record {
            id,
            kind,
            kept: Vec::new(),
            added: Vec::new(),
            added_folders: Vec::new(),
            removed_folders: Vec::new(),
            changed: Vec::new(),
            source: None,
        };
        let mut known = HashSet::new();
        // What a crash cut off was not done yet.
        for line in lines.split_inclusive('\n').filter(|line| !line.ends_with(CUT)).filter_map(|line| line.strip_suffix('\n')) {
            let Some((word, rest)) = line.split_once(' ') else { continue };
            match word {
                "<" => record.source = Some(rest.to_string()).filter(|name| dates::is_name(name)),
                "-" | "+" => {
                    // The first line of a path says whether the run found it there: later ones
                    // are of what the run itself had put in its place.
                    if let Some(path) = path(rest).filter(|path| known.insert(path.clone())) {
                        if word == "-" { &mut record.kept } else { &mut record.added }.push(path);
                    }
                }
                "+/" => record.added_folders.extend(path(rest)),
                "d" => record.removed_folders.extend(had(rest)),
                "a" => record.changed.extend(had(rest)),
                _ => {}
            }
        }
        // Of an entry changed twice, the first line has what it was before the run.
        for list in [&mut record.removed_folders, &mut record.changed] {
            let mut seen = HashSet::new();
            list.retain(|(path, _)| seen.insert(path.clone()));
        }
        Some(record)
    }

    /// The record of `dir`, locked against a run that still writes it. `None` while one does.
    pub fn lock(dir: &Path) -> Result<Option<File>, String> {
        let path = dir.join(RECORD);
        let file = File::options().append(true).open(&path).map_err(|error| crate::backup::keeper::said(&path, &error))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(crate::backup::keeper::said(&path, &error)),
        }
    }
}

/// `name` as people see it.
pub fn shown(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".into()
    } else {
        escape(path.as_os_str().as_bytes())
    }
}

/// Whether a name at the top of a source or destination is the trash's.
pub fn is_trash(name: &[u8]) -> bool {
    OsStr::from_bytes(name) == super::DIR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_crosses_the_wire_and_a_hostile_one_does_not() {
        for (kind, _) in KINDS {
            let request = Request::new(kind);
            assert_eq!(Request::parse(&request.text()), Some(request));
        }
        for wrong in
            ["", "1 a", "1 a copy more", "-1 a copy", "x a copy", "1 ../a copy", "1  copy", "1 a steal", "999999999999999 a copy"]
        {
            assert_eq!(Request::parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_record_reads_back() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::new(root.path(), Request::new(Kind::Copy));
        assert_eq!(trash.name(), None);
        assert!(!root.path().join(crate::trash::DIR).exists(), "nothing is made for a run that changes nothing");
        let first = Had { mode: 0o755, uid: 1, gid: 2, mtime: -3, nanos: 4 };
        let odd = OsString::from_vec(b"a b\n\xff".to_vec());
        trash.added(&root.path().join(&odd), false).unwrap();
        trash.added(&root.path().join("new"), true).unwrap();
        let place = trash.place(&root.path().join("x/y")).unwrap();
        trash.removed_folder(&root.path().join("x"), first).unwrap();
        trash.changed(root.path(), first).unwrap();
        trash.changed(root.path(), Had { mode: 0o700, ..first }).unwrap();
        let dir = root.path().join(crate::trash::DIR).join(trash.name().unwrap());
        assert_eq!(place, dir.join("files/x/y"));
        assert!(place.parent().unwrap().is_dir());
        assert!(Record::lock(&dir).unwrap().is_none(), "the run goes on");
        // A cut off line is left out.
        fs::OpenOptions::new().append(true).open(dir.join(RECORD)).unwrap().write_all(b"+ half").unwrap();
        let record = Record::read(&dir).unwrap();
        assert_eq!(record.added, [PathBuf::from(odd)]);
        assert_eq!(record.added_folders, [PathBuf::from("new")]);
        assert_eq!(record.kept, [PathBuf::from("x/y")]);
        assert_eq!(record.removed_folders, [("x".into(), first)]);
        assert_eq!(record.changed, [(PathBuf::new(), first)], "the first is what it was before the run");
        // The same run after a lost connection goes on in its folder; another run does not.
        let request = trash.request.clone();
        trash.finish();
        assert!(dir.join(DONE).exists());
        let again = Trash::new(root.path(), request);
        again.added(&root.path().join("later"), false).unwrap();
        assert_eq!(dir.file_name().unwrap().to_str(), again.name().as_deref());
        assert!(!dir.join(DONE).exists());
        assert_eq!(Record::read(&dir).unwrap().added.last().unwrap(), Path::new("later"));
        let other = Trash::new(root.path(), Request { id: "b".into(), ..again.request.clone() });
        other.added(&root.path().join("other"), false).unwrap();
        assert_ne!(other.name(), again.name());
    }

    #[test]
    fn paths_that_leave_the_destination_are_not_read() {
        let record = Record::parse("xs trash 1 a copy\n+ ../x\n+ /etc/x\n- a/../../b\na 755 0 0 0 0 ../c\n+ fine\n").unwrap();
        let both = Record::parse("xs trash 1 a copy\n- there\n+ there\n+ new\n- new\n").unwrap();
        assert_eq!((both.kept, both.added), (vec!["there".into()], vec!["new".into()]), "what was there before the run");
        assert_eq!((record.added, record.kept.len(), record.changed.len()), (vec![PathBuf::from("fine")], 0, 0));
        assert!(Record::parse("xs trash 2 a copy\n").is_none());
        assert!(Record::parse("").is_none());
    }
}
