//! A snapshot on a tape (STO-9): a standalone repository with this one snapshot, in one tar.
//!
//! Parts go to the drive as they are made, so the computer needs no room for the whole copy. What is
//! small stays in a temporary folder until the end. xc drives the tape.

use crate::backup::{self, BackupSpec};
use crate::dedup::MemoryIndex;
use crate::job::{Error, Event, JobContext, JobPath, Phase, Reporter, Result, Secret, Warning};
use crate::repository;
use crate::snapshots::Summary;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::SystemTime;
use tar::{Builder, EntryType, Header};
use xb_format::snapshot::{Compression, Config, Snapshot};
use xb_store::{Backend, Capabilities, LocalStore, Object, ObjectStat, Store};
use xc_core::stream::tape::{LastRecord, Tape};

/// `tar -b 512`. A tape drive at full speed takes hundreds of these per second.
const RECORD: usize = 256 << 10;
/// How long a label may be in the header of a tar.
const MAX_LABEL: usize = 99;

/// How to use a drive.
#[derive(Clone, Debug)]
pub struct Options {
    /// The device that does not rewind, such as `/dev/nst0`.
    pub device: PathBuf,
    /// The name of the volume in the tar. By default the repository and the snapshot.
    pub label: Option<String>,
    /// Write from the start of the tape and give up all that is on it.
    pub overwrite: bool,
    /// Read the tape afterwards and compare.
    pub verify: bool,
    /// The list of what is on which tape.
    pub catalog: Option<PathBuf>,
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub time: String,
    pub label: String,
    /// Which file on the tape, from 0.
    pub file: u32,
    pub device: String,
    /// The repository that the snapshot is from.
    pub repo_id: String,
    pub snapshot: String,
    /// When the snapshot was made.
    pub made: String,
    pub host: String,
    pub paths: Vec<JobPath>,
    /// The length of the tar and its BLAKE3, without what fills the last record.
    pub bytes: u64,
    pub b3: String,
    pub verified: bool,
}

/// `tapes.jsonl` with the other files that the service keeps.
pub fn usual_catalog() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let folder = if rustix::process::geteuid().is_root() {
        PathBuf::from("/var/lib")
    } else if let Some(folder) = set("XDG_STATE_HOME") {
        folder.into()
    } else {
        Path::new(&set("HOME")?).join(".local/state")
    };
    Some(folder.join("xxbackup/tapes.jsonl"))
}

/// What the list says, oldest first. There may be no list yet.
pub fn catalog(path: &Path) -> Result<Vec<Entry>> {
    let failed = |error| Error::io(error, "read", path);
    let file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        file => file.map_err(failed)?,
    };
    let mut entries = Vec::new();
    for (number, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(failed)?;
        if line.is_empty() {
            continue;
        }
        entries.push(serde_json::from_str(&line).map_err(|error| {
            Error::corrupt(format!("{} line {}: {error}", path.display(), number + 1))
        })?);
    }
    Ok(entries)
}

fn remember(path: &Path, entry: &Entry) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(folder) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    let mut file = File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&line)?;
    file.sync_all()
}

/// A drive with the tape at the place where the snapshot goes.
pub struct Drive {
    tape: Tape,
    options: Options,
}

impl Drive {
    /// Open it before anybody types a password.
    pub fn open(options: Options) -> Result<Self> {
        if let Some(label) = &options.label
            && (label.is_empty() || label.len() > MAX_LABEL || label.chars().any(char::is_control))
        {
            return Err(Error::invalid_request(format!(
                "a label has 1 to {MAX_LABEL} bytes"
            )));
        }
        let failed = |error| Error::io(error, "use the tape in", &options.device);
        let mut tape = Tape::open_write(&options.device).map_err(failed)?;
        // This finds out whether the drive takes such records.
        tape.writer(RECORD).map_err(failed)?;
        // After it was switched on a drive does not know where it is, and then the end has no number.
        tape.rewind().map_err(failed)?;
        if !options.overwrite {
            tape.go_to_end().map_err(failed)?;
        }
        Ok(Self { tape, options })
    }
}

/// An object on its way to the tape.
struct Member {
    name: String,
    size: u64,
    data: Box<dyn Read + Send>,
    done: mpsc::Sender<io::Result<()>>,
}

struct Hashing<W> {
    output: W,
    hasher: blake3::Hasher,
    bytes: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.output.write(data)?;
        self.hasher.update(&data[..written]);
        self.bytes += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn header(size: u64, mode: u32) -> Header {
    let mut header = Header::new_gnu();
    header.set_size(size);
    header.set_mode(mode);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(Timestamp::now().as_second().max(0) as u64);
    header
}

/// Write a tar with all members that come. After an error the others get it too.
fn write_tar<W: Write>(
    output: W,
    label: &str,
    folder: &str,
    members: &mpsc::Receiver<Member>,
) -> io::Result<(W, u64, blake3::Hash)> {
    let mut tar = Builder::new(Hashing {
        output,
        hasher: blake3::Hasher::new(),
        bytes: 0,
    });
    let begin = |tar: &mut Builder<_>| {
        // What `tar --label` writes.
        let mut volume = header(0, 0);
        volume.set_entry_type(EntryType::new(b'V'));
        let name = &mut volume.as_gnu_mut().expect("it is a GNU header").name;
        name[..label.len()].copy_from_slice(label.as_bytes());
        volume.set_cksum();
        tar.append(&volume, io::empty())?;
        let mut top = header(0, 0o700);
        top.set_entry_type(EntryType::Directory);
        tar.append_data(&mut top, format!("{folder}/"), io::empty())
    };
    let mut failed = begin(&mut tar).err().map(|error| again(&error));
    for member in members {
        let written = match &failed {
            Some(error) => Err(again(error)),
            None => {
                let path = format!("{folder}/{}", member.name);
                let mut header = header(member.size, 0o600);
                tar.append_data(&mut header, path, member.data)
                    .map_err(|error| again(&error))
            }
        };
        if let (Err(error), None) = (&written, &failed) {
            failed = Some(again(error));
        }
        // The other end can have given up.
        let _ = member.done.send(written);
    }
    if let Some(error) = failed {
        return Err(error);
    }
    let hashing = tar.into_inner().map_err(|error| again(&error))?;
    Ok((hashing.output, hashing.bytes, hashing.hasher.finalize()))
}

/// The disk of the computer can be full too, so say which one it is.
fn again(error: &io::Error) -> io::Error {
    let message = match error.kind() {
        ErrorKind::StorageFull => "the tape is full".into(),
        _ => error.to_string(),
    };
    io::Error::new(error.kind(), message)
}

/// A repository whose parts go to a tape. All else waits in a folder.
struct TapeStore {
    folder: PathBuf,
    small: LocalStore,
    members: Mutex<Option<mpsc::SyncSender<Member>>>,
    sent: Mutex<BTreeMap<String, ObjectStat>>,
}

impl TapeStore {
    fn new(folder: &Path, members: mpsc::SyncSender<Member>) -> io::Result<Self> {
        Ok(Self {
            folder: folder.to_owned(),
            small: LocalStore::open(folder)?,
            members: Mutex::new(Some(members)),
            sent: Mutex::default(),
        })
    }

    fn send(&self, name: &str, size: u64, data: Box<dyn Read + Send>) -> io::Result<()> {
        let stat = ObjectStat {
            size,
            modified: SystemTime::now(),
        };
        if self
            .sent
            .lock()
            .unwrap()
            .insert(name.to_owned(), stat)
            .is_some()
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let gone = || io::Error::other("the tape is closed already");
        let members = self.members.lock().unwrap().clone().ok_or_else(gone)?;
        let (done, answer) = mpsc::channel();
        let member = Member {
            name: name.to_owned(),
            size,
            data,
            done,
        };
        members.send(member).map_err(|_| gone())?;
        answer.recv().map_err(|_| gone())?
    }

    /// Send what waits in the folder.
    fn send_small(&self) -> io::Result<()> {
        for name in self.small.list("")? {
            // Nobody can work on a tape at the same time.
            if name.starts_with("locks/") || self.sent.lock().unwrap().contains_key(&name) {
                continue;
            }
            let size = self.small.stat(&name)?.size;
            self.send(&name, size, Box::new(File::open(self.folder.join(&name))?))?;
        }
        Ok(())
    }

    /// Nothing more comes, so the tar ends.
    fn end(&self) {
        *self.members.lock().unwrap() = None;
    }
}

impl Store for TapeStore {
    fn open(&self, name: &str) -> io::Result<Box<dyn Object>> {
        self.small.open(name)
    }

    fn put_once(&self, name: &str, data: &mut dyn Read) -> io::Result<()> {
        if !name.starts_with("parts/") || !name.contains(".tar") {
            return self.small.put_once(name, data);
        }
        // A tar says the size of a member first.
        let mut spool = tempfile::tempfile_in(&self.folder)?;
        let size = io::copy(data, &mut spool)?;
        spool.rewind()?;
        self.send(name, size, Box::new(spool))
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.small.snapshot_names()
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.small.checkpoint_names()
    }
}

impl Backend for TapeStore {
    fn capabilities(&self) -> Capabilities {
        self.small.capabilities()
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let mut names = self.small.list(prefix)?;
        let sent = self.sent.lock().unwrap();
        names.extend(sent.keys().filter(|name| name.starts_with(prefix)).cloned());
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    fn delete(&self, name: &str) -> io::Result<()> {
        self.small.delete(name)
    }

    fn stat(&self, name: &str) -> io::Result<ObjectStat> {
        match self.sent.lock().unwrap().get(name) {
            Some(stat) => Ok(*stat),
            None => self.small.stat(name),
        }
    }
}

/// What the new repository on the tape is like.
pub struct Copy {
    pub compression: Compression,
    /// It is encrypted if there is one.
    pub password: Option<Secret>,
}

/// The snapshot, and what its copy is called.
#[derive(Clone, Copy)]
pub(crate) struct Original<'a> {
    pub(crate) repo: &'a repository::Repository,
    pub(crate) snapshot: &'a Snapshot,
    pub(crate) spec: &'a BackupSpec,
}

/// Write a standalone copy of the snapshot as one tar to `output`. Gives what `output` was, and the
/// length and digest of the tar.
fn write_copy<W: Write + Send>(
    from: Original<'_>,
    copy: &Copy,
    label: &str,
    output: W,
    ctx: &mut dyn Reporter,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<(W, u64, blake3::Hash)> {
    let folder = tempfile::Builder::new()
        .prefix("xxbackup-tape-")
        .tempdir()?;
    let place = folder.path().join("repository");
    drop(repository::create(
        &place,
        copy.compression,
        copy.password.as_ref(),
        None,
    )?);
    let top = format!("xxbackup-{}", from.snapshot.snapshot_id.as_str());
    thread::scope(|scope| {
        let (sender, members) = mpsc::sync_channel(1);
        let top = &top;
        let writer = thread::Builder::new()
            .name("xb-tape".into())
            .spawn_scoped(scope, move || write_tar(output, label, top, &members))?;
        let store = Arc::new(TapeStore::new(&place, sender)?);
        let copied: Result<()> = (|| {
            // Its description comes first, for people who look.
            store.send_small()?;
            let to = open(Arc::clone(&store) as _, copy.password.as_ref())?;
            let mut index = MemoryIndex::default();
            backup::export(
                from.repo,
                from.snapshot,
                &to,
                from.spec,
                &mut index,
                ctx,
                check,
            )?;
            store.send_small()?;
            Ok(())
        })();
        store.end();
        let written = writer.join().expect("the writer does not panic");
        copied?;
        Ok(written?)
    })
}

fn open(store: Arc<dyn Backend>, password: Option<&Secret>) -> Result<repository::Repository> {
    let config = Config::read(&store)?;
    repository::unlock_with(store, &config, &mut |_| {
        Ok(password.map(|password| Secret::new(password.expose())))
    })
}

/// Read the tar back. The rest of its last record has to be empty.
fn verify(input: &mut impl Read, bytes: u64, b3: &blake3::Hash) -> io::Result<bool> {
    let mut hasher = blake3::Hasher::new();
    let read = io::copy(&mut input.by_ref().take(bytes), &mut hasher)?;
    let mut rest = Vec::new();
    input.take(RECORD as u64 + 1).read_to_end(&mut rest)?;
    Ok(read == bytes
        && hasher.finalize() == *b3
        && rest.len() < RECORD
        && rest.iter().all(|byte| *byte == 0))
}

/// Copy a snapshot to the tape, read it back and write it down in the list.
pub(crate) fn export(
    from: Original<'_>,
    copy: &Copy,
    drive: Drive,
    ctx: &mut JobContext,
    check: &mut dyn FnMut() -> Result<()>,
) -> Result<Entry> {
    let Drive { mut tape, options } = drive;
    let snapshot = from.snapshot;
    let repo_id = &from.repo.config().repo_id;
    let label = options.label.clone().unwrap_or_else(|| {
        let short = repo_id.get(..8).unwrap_or(repo_id);
        format!("xxbackup {short} {}", snapshot.snapshot_id.as_str())
    });
    let name = options.device.display().to_string();
    let failed = |error: io::Error| Error::io(again(&error), "write to", &options.device);
    let written = (|| {
        let output = tape.writer(RECORD).map_err(failed)?;
        let (output, bytes, b3) = write_copy(from, copy, &label, output, ctx, check)?;
        output.finish(LastRecord::Pad).map_err(failed)?;
        Result::Ok((bytes, b3))
    })();
    let (bytes, b3) = match written {
        Ok(written) => written,
        Err(error) => {
            // The system ends the file on the tape in any case.
            ctx.report(Event::Warning(Warning {
                path: None,
                message: format!(
                    "the last file on the tape in {name} is not complete. Do not use it"
                ),
            }))?;
            return Err(error);
        }
    };
    // At the end of the data Linux knows the file but not the block, and xc wants both. They are exact
    // behind the filemark of this file.
    let file = tape.file_number().map_err(failed)?.saturating_sub(1);
    if options.verify {
        ctx.report(Event::Phase(Phase::Verifying))?;
        let failed = |error| Error::io(error, "read back from", &options.device);
        tape.go_to_file(file).map_err(failed)?;
        let mut input = tape.reader(RECORD).map_err(failed)?;
        if !verify(&mut input, bytes, &b3).map_err(failed)? {
            return Err(Error::corrupt(format!(
                "file {file} on the tape in {name} does not have what was written to it"
            )));
        }
    }
    let failed = |error| Error::io(error, "close", &options.device);
    tape.close().map_err(failed)?;
    let summary = Summary::from(snapshot);
    let entry = Entry {
        time: repository::timestamp(),
        label,
        file,
        device: name,
        repo_id: repo_id.clone(),
        snapshot: summary.id,
        made: summary.time,
        host: summary.host,
        paths: summary.paths,
        bytes,
        b3: b3.to_hex().to_string(),
        verified: options.verify,
    };
    if let Some(catalog) = &options.catalog
        && let Err(error) = remember(catalog, &entry)
    {
        // The tape is good without it.
        ctx.report(Event::Warning(Warning {
            path: None,
            message: format!("cannot add the tape to {}: {error}", catalog.display()),
        }))?;
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::Pace;
    use crate::job::Silent;
    use crate::scan::{DiskScanner, ScanOptions};
    use std::process::Command;

    const PASSWORD: &[u8] = b"on the tape";

    fn noise(seed: u8, size: usize) -> Vec<u8> {
        let mut data = vec![0; size];
        blake3::Hasher::new()
            .update(&[seed])
            .finalize_xof()
            .fill(&mut data);
        data
    }

    struct Lab {
        _folder: tempfile::TempDir,
        root: PathBuf,
        repo: repository::Repository,
        snapshot: Snapshot,
    }

    fn spec(root: &Path, standalone: bool) -> BackupSpec {
        BackupSpec {
            time: "2026-12-26T10:00:00Z".into(),
            host: "laptop".into(),
            user: "sam".into(),
            tags: Vec::new(),
            description: String::new(),
            parent: None,
            program: "test".into(),
            sources: vec![backup::Source {
                disk: root.join("source"),
                tree: "source".into(),
                from: None,
            }],
            scan: ScanOptions::default(),
            numeric_ids: true,
            read_special: false,
            standalone,
            dry_run: false,
            pace: Pace::default(),
        }
    }

    /// A repository with a snapshot of more than one part.
    fn lab() -> Lab {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("source/deep")).unwrap();
        std::fs::write(root.join("source/large"), noise(1, 40 << 20)).unwrap();
        std::fs::write(root.join("source/deep/small"), b"small").unwrap();
        let repo = repository::create(&root.join("repo"), Compression::Auto, None, None).unwrap();
        let mut index = MemoryIndex::default();
        let report = backup::backup(
            &repo,
            &spec(&root, false),
            &DiskScanner,
            None,
            &mut index,
            &mut Silent,
            &mut || Ok(()),
        )
        .unwrap();
        let snapshot = report.snapshot.unwrap();
        Lab {
            _folder: folder,
            root,
            repo,
            snapshot,
        }
    }

    fn write<W: Write + Send>(lab: &Lab, output: W) -> Result<(W, u64, blake3::Hash)> {
        let copy = Copy {
            compression: Compression::Auto,
            password: Some(Secret::new(PASSWORD)),
        };
        write_copy(
            Original {
                repo: &lab.repo,
                snapshot: &lab.snapshot,
                spec: &spec(&lab.root, true),
            },
            &copy,
            "a label",
            output,
            &mut Silent,
            &mut || Ok(()),
        )
    }

    #[test]
    fn stock_tar_brings_back_an_encrypted_repository() {
        let lab = lab();
        let file = lab.root.join("tape");
        let (mut output, bytes, b3) = write(&lab, File::create(&file).unwrap()).unwrap();
        // The last record.
        output.write_all(&vec![0; RECORD - 1]).unwrap();
        assert!(verify(&mut File::open(&file).unwrap(), bytes, &b3).unwrap());
        for (at, wrong) in [(bytes / 2, 1), (bytes + 5, 1)] {
            use std::os::unix::fs::FileExt;
            let file = File::options().read(true).write(true).open(&file).unwrap();
            let mut before = [0];
            file.read_exact_at(&mut before, at).unwrap();
            file.write_all_at(&[before[0] ^ wrong], at).unwrap();
            assert!(!verify(&mut &file, bytes, &b3).unwrap(), "{at}");
            file.write_all_at(&before, at).unwrap();
        }

        let back = lab.root.join("back");
        std::fs::create_dir(&back).unwrap();
        let tar = Command::new("tar")
            .arg("-xf")
            .arg(&file)
            .arg("-C")
            .arg(&back)
            .status();
        assert!(tar.unwrap().success());
        let top = back.join(format!("xxbackup-{}", lab.snapshot.snapshot_id.as_str()));
        assert_eq!(std::fs::read_dir(&back).unwrap().count(), 1);
        assert!(top.join("RECOVERY.md").is_file() && !top.join("locks").exists());

        let mut wrong = |_| Ok(Some(Secret::new(b"another".as_slice())));
        assert!(repository::open(&top, Default::default(), &mut wrong).is_err());
        let mut right = |_| Ok(Some(Secret::new(PASSWORD)));
        let repo = repository::open(&top, Default::default(), &mut right).unwrap();
        let found = crate::snapshots::list(&repo, None).unwrap();
        assert_eq!((found.len(), found[0].standalone), (1, true));
        let restored = lab.root.join("restored");
        let snapshot = repo.snapshot(&found[0].id.parse().unwrap()).unwrap();
        crate::restore::restore(
            &repo,
            &snapshot.unwrap(),
            &restored,
            &Default::default(),
            &mut Silent,
        )
        .unwrap();
        assert!(std::fs::read(restored.join("source/large")).unwrap() == noise(1, 40 << 20));
        assert_eq!(
            std::fs::read(restored.join("source/deep/small")).unwrap(),
            b"small"
        );
    }

    #[test]
    fn a_full_tape_is_an_error() {
        struct Short(usize);
        impl Write for Short {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0 = self
                    .0
                    .checked_sub(data.len())
                    .ok_or(ErrorKind::StorageFull)?;
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let lab = lab();
        for room in [100, 1 << 20, 30 << 20] {
            let error = write(&lab, Short(room)).map(drop).unwrap_err();
            assert!(
                error.to_string().contains("the tape is full"),
                "{room}: {error}"
            );
        }
    }

    #[test]
    fn the_list_grows_and_says_where_it_is_damaged() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new/tapes.jsonl");
        assert_eq!(catalog(&path).unwrap(), []);
        let entry = |file| Entry {
            time: "2026-12-26T10:00:00Z".into(),
            label: "a label".into(),
            file,
            device: "/dev/nst0".into(),
            repo_id: "00".into(),
            snapshot: "x".into(),
            made: "2026-12-26T09:00:00Z".into(),
            host: "laptop".into(),
            paths: vec![PathBuf::from("/home").into()],
            bytes: 1,
            b3: "00".into(),
            verified: true,
        };
        for file in 0..2 {
            remember(&path, &entry(file)).unwrap();
        }
        assert_eq!(catalog(&path).unwrap(), [entry(0), entry(1)]);
        let mut file = File::options().append(true).open(&path).unwrap();
        file.write_all(b"{\"time\"").unwrap();
        let error = catalog(&path).unwrap_err().to_string();
        assert!(error.contains("line 3"), "{error}");
    }

    #[test]
    fn labels_have_to_fit() {
        for label in [String::new(), "x".repeat(MAX_LABEL + 1), "a\nb".into()] {
            let options = Options {
                device: "/dev/null".into(),
                label: Some(label),
                overwrite: false,
                verify: true,
                catalog: None,
            };
            let error = Drive::open(options).map(drop).unwrap_err();
            assert!(error.to_string().contains("label"), "{error}");
        }
    }
}
