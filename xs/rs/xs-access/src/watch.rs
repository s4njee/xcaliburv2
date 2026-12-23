//! What changed in a root since a client last asked.
//!
//! The server keeps a fingerprint of every folder, and when it last changed. A client is told
//! which folders to list again, not what happened to which file: events that the system merges,
//! repeats or loses then cost at most a comparison. The record is kept on disk, so what
//! changed while the server was stopped is found when it starts, and told like any other change.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::watch;
use xs_wire::{DecodeError, Decoder, Encoder};

use crate::list::join;
use crate::{beneath, Changes, Code, Cursor, Entry, Kind, Result};

/// How long changes are gathered: a copied season is one change, not one for each file.
const GATHER: Duration = Duration::from_millis(700);
/// How often the record is saved while things change. What changed after that is told again after a
/// restart.
const SAVE: Duration = Duration::from_secs(30);
/// The most that the changed folders' names may take in one answer. With more, the client is told
/// to list everything.
const MOST_NAMES: usize = 1 << 20;
/// Added to the count when a record is read back, since changes after it was saved may have been told.
const UNSAVED: u64 = 1 << 20;
const FORMAT: &[u8] = b"xs-access folders 1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Folder {
    /// Another one is another folder under the same name.
    inode: u64,
    /// Of the names in it, and the files' sizes, times and inodes.
    content: u64,
    changed: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Record {
    /// Tells this record from one made anew, which knows nothing of the past.
    journal: u64,
    /// The last change.
    count: u64,
    folders: BTreeMap<Vec<u8>, Folder>,
}

/// What a folder holds: a fingerprint, and the folders in it with their inodes.
type Content = (u64, Vec<(Vec<u8>, u64)>);

fn look(root: &Path, folder: &[u8]) -> Result<Content> {
    let open = beneath::find(root, folder)?.folder()?;
    let mut names = beneath::read_folder(&open).map_err(|why| beneath::error(&why))?;
    names.sort();
    // The same in every run of a program, and only told apart by another version of Rust.
    #[allow(deprecated)]
    let mut content = std::hash::SipHasher::new();
    let mut below = Vec::new();
    for name in names {
        let path = join(folder, name.as_bytes());
        let follow = || beneath::find(root, &path);
        // Gone since the folder was read, most likely.
        let Ok(entry) = beneath::listed(&open, &name, name.as_bytes().to_vec(), follow) else { continue };
        let Entry { kind, linked, size, mtime, mtime_nanos, identity: (_, inode, ctime), .. } = entry;
        content.write_usize(name.as_bytes().len());
        content.write(name.as_bytes());
        content.write(&[kind as u8, linked.into()]);
        content.write_u64(inode);
        // A folder's own times say only that something in it changed, which it tells itself.
        if kind != Kind::Folder {
            content.write_u64(size);
            content.write_i64(mtime);
            content.write_u32(mtime_nanos);
            content.write_i64(ctime);
        } else if !linked {
            below.push((path, inode));
        }
    }
    Ok((content.finish(), below))
}

impl Record {
    fn new() -> Record {
        let journal = std::hash::RandomState::new().build_hasher().finish();
        Record { journal, count: 0, folders: BTreeMap::new() }
    }

    fn put(&self, root: &Path) -> Vec<u8> {
        let mut e = Encoder::new();
        e.str(FORMAT).str(root.as_os_str().as_bytes()).var(self.journal).var(self.count);
        for (path, folder) in &self.folders {
            e.str(path).var(folder.inode).var(folder.content).var(folder.changed);
        }
        e.into_bytes()
    }

    /// None if it is of another folder, or from another version.
    fn get(bytes: &[u8], root: &Path) -> std::result::Result<Option<Record>, DecodeError> {
        let mut d = Decoder::new(bytes);
        if d.str()? != FORMAT || d.str()? != root.as_os_str().as_bytes() {
            return Ok(None);
        }
        let mut record = Record { journal: d.var()?, count: d.var()?.saturating_add(UNSAVED), folders: BTreeMap::new() };
        while !d.is_empty() {
            let path = d.str()?.to_vec();
            record.folders.insert(path, Folder { inode: d.var()?, content: d.var()?, changed: d.var()? });
        }
        Ok(Some(record))
    }

    fn forget(&mut self, folder: &[u8]) {
        let inside = [folder, b"/"].concat();
        let below: Vec<_> = self.folders.range(inside.clone()..).map(|(path, _)| path.clone()).take_while(|path| path.starts_with(&inside)).collect();
        for path in below.iter().map(Vec::as_slice).chain([folder]) {
            self.folders.remove(path);
        }
    }

    /// Note what `folder` holds now, as change number `now`. Returns the folders in it to look at
    /// next, with their inodes: all of them if `deep`, else those that are new.
    fn note(&mut self, folder: &[u8], inode: u64, (content, below): Content, deep: bool, now: u64) -> Vec<(Vec<u8>, u64)> {
        let old = self.folders.get(folder).copied();
        if old.is_none_or(|old| old.content != content) {
            self.folders.insert(folder.to_vec(), Folder { inode, content, changed: now });
            let start = if folder.is_empty() { Vec::new() } else { [folder, b"/"].concat() };
            let there: BTreeSet<_> = below.iter().map(|(path, _)| path.as_slice()).collect();
            let known = self.folders.range(start.clone()..).map(|(path, _)| path).take_while(|path| path.starts_with(&start));
            let direct = known.filter(|path| !path.is_empty() && !path[start.len()..].contains(&b'/'));
            let gone: Vec<_> = direct.filter(|path| !there.contains(path.as_slice())).cloned().collect();
            gone.iter().for_each(|path| self.forget(path));
        } else if let Some(old) = self.folders.get_mut(folder) {
            old.inode = inode;
        }
        let new = |path: &Vec<u8>, inode: u64| self.folders.get(path).is_none_or(|known| known.inode != inode);
        below.into_iter().filter(|(path, inode)| deep || new(path, *inode)).collect()
    }

    fn since(&self, cursor: Option<Cursor>) -> Changes {
        let now = Cursor { journal: self.journal, count: self.count };
        let everything = Changes { everything: true, folders: Vec::new(), cursor: now };
        let Some(cursor) = cursor.filter(|cursor| cursor.journal == self.journal && cursor.count <= self.count) else { return everything };
        let mut names = 0;
        let mut folders = Vec::new();
        for (path, _) in self.folders.iter().filter(|(_, folder)| folder.changed > cursor.count) {
            names += path.len() + 10;
            if names > MOST_NAMES {
                return everything;
            }
            folders.push(path.clone());
        }
        Changes { everything: false, folders, cursor: now }
    }
}

struct Inner {
    /// With no link in its path, as events name it.
    root: PathBuf,
    saved: PathBuf,
    record: Mutex<Record>,
    /// The record's count, once the root was looked through.
    count: watch::Sender<Option<u64>>,
}

/// A root that is watched for as long as this is kept.
pub(crate) struct Watched {
    inner: Arc<Inner>,
    /// Dropping it ends the events, and with them the thread that takes them.
    _watcher: notify::RecommendedWatcher,
}

/// A drive of another computer, whose own changes the system does not report.
fn is_remote(path: &Path) -> bool {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut found = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: a NUL-terminated path and room for the answer, read only on success.
    let found = unsafe {
        if libc::statfs(name.as_ptr(), found.as_mut_ptr()) != 0 {
            return false;
        }
        found.assume_init()
    };
    #[cfg(target_os = "macos")]
    return found.f_flags & libc::MNT_LOCAL as u32 == 0;
    // NFS, SMB, CIFS, SMB2, 9P, Ceph, and FUSE, which sshfs and rclone use.
    #[cfg(not(target_os = "macos"))]
    [0x6969, 0x517b, 0xff53_4d42, 0xfe53_4d42, 0x0102_1997, 0x00c3_6400, 0x6573_5546].contains(&(found.f_type as u32))
}

impl Watched {
    /// Watch `root`, and keep the record of it at `saved`. The first look goes on after this returns.
    pub(crate) fn start(root: &Path, saved: PathBuf, say: impl Fn(String) + Send + 'static) -> std::result::Result<Watched, String> {
        let root = root.canonicalize().map_err(|why| why.to_string())?;
        if is_remote(&root) {
            return Err("it is on another computer, whose changes are not reported here".into());
        }
        let (sender, events) = std::sync::mpsc::channel();
        // Links are not followed: what they lead to outside is not offered, and inside it is watched itself.
        let settings = notify::Config::default().with_follow_symlinks(false);
        let mut watcher = notify::RecommendedWatcher::new(sender, settings).map_err(|why| why.to_string())?;
        // Before the first look, so that nothing falls between them.
        watcher.watch(&root, RecursiveMode::Recursive).map_err(|why| match why.kind {
            notify::ErrorKind::MaxFilesWatch => "it has more folders than Linux may watch: raise fs.inotify.max_user_watches".into(),
            _ => why.to_string(),
        })?;
        let record = std::fs::read(&saved).ok().and_then(|bytes| Record::get(&bytes, &root).ok().flatten());
        let inner = Arc::new(Inner { root, saved, record: Mutex::new(record.unwrap_or_else(Record::new)), count: watch::Sender::new(None) });
        let for_thread = inner.clone();
        std::thread::Builder::new().name("watch".into()).spawn(move || for_thread.run(&events, &say)).map_err(|why| why.to_string())?;
        Ok(Watched { inner, _watcher: watcher })
    }

    /// What changed since `cursor`, once something has; with no cursor, or one that says nothing
    /// here, at once. None when the watch has ended.
    pub(crate) async fn next(&self, cursor: Option<Cursor>) -> Option<Changes> {
        let mut count = self.inner.count.subscribe();
        loop {
            count.wait_for(Option::is_some).await.ok()?;
            count.mark_unchanged();
            let changes = self.inner.record.lock().unwrap().since(cursor);
            if changes.everything || !changes.folders.is_empty() {
                return Some(changes);
            }
            count.changed().await.ok()?;
        }
    }
}

/// Folders to look at. `deep` means every folder in them too.
#[derive(Default)]
struct Batch {
    folders: BTreeSet<Vec<u8>>,
    everything: bool,
}

impl Inner {
    fn run(&self, events: &Receiver<notify::Result<Event>>, say: &impl Fn(String)) {
        self.look_at(Batch { everything: true, ..Batch::default() }, say);
        let count = self.record.lock().unwrap().count;
        self.count.send_replace(Some(count));
        self.save(say);
        let mut unsaved: Option<Instant> = None;
        loop {
            let left = unsaved.map_or(Duration::MAX, |since| SAVE.saturating_sub(since.elapsed()));
            let first = match unsaved {
                Some(_) => events.recv_timeout(left),
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let mut batch = Batch::default();
            match first {
                Ok(event) => self.take(event, &mut batch),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return if unsaved.is_some() { self.save(say) },
            }
            if batch.everything || !batch.folders.is_empty() {
                let end = Instant::now() + GATHER;
                while let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now())) {
                    self.take(event, &mut batch);
                }
                if self.look_at(batch, say) {
                    unsaved.get_or_insert_with(Instant::now);
                    let count = self.record.lock().unwrap().count;
                    self.count.send_replace(Some(count));
                }
            }
            if unsaved.is_some_and(|since| since.elapsed() >= SAVE) {
                self.save(say);
                unsaved = None;
            }
        }
    }

    /// Note which folders an event is about.
    fn take(&self, event: notify::Result<Event>, batch: &mut Batch) {
        let event = match event {
            // Reading a file is an event too, and the server reads.
            Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
            Ok(event) if !event.need_rescan() => event,
            // Some were lost.
            _ => return batch.everything = true,
        };
        for path in &event.paths {
            // The folder it is in, or the nearest above that is still there. Events may spell a
            // name with other capitals than the disk does.
            let mut above = path.ancestors().skip(usize::from(*path != self.root));
            let Some(folder) = above.find_map(|folder| folder.canonicalize().ok()) else { continue };
            if let Ok(inside) = folder.strip_prefix(&self.root) {
                batch.folders.insert(inside.as_os_str().as_bytes().to_vec());
            }
        }
    }

    /// Look at the folders in `batch` again. True if one had changed.
    fn look_at(&self, batch: Batch, say: &impl Fn(String)) -> bool {
        let now = self.record.lock().unwrap().count + 1;
        let deep = batch.everything;
        let folders = if deep { [Vec::new()].into() } else { batch.folders };
        let inode = |folder: &[u8]| self.record.lock().unwrap().folders.get(folder).map(|known| known.inode);
        // One that is not known yet is found through the folder it is in, which has an event too.
        let known = folders.into_iter().filter_map(|folder| inode(&folder).or(deep.then_some(0)).map(|inode| (folder, inode, deep)));
        let mut left: Vec<_> = known.collect();
        while let Some((folder, inode, deep)) = left.pop() {
            let content = match look(&self.root, &folder) {
                Ok(content) => content,
                // Nothing in it can be listed, which is what a client would be told.
                Err(error) if error.code == Code::Denied => (0, Vec::new()),
                // A drive that is not there now says nothing about what is on it.
                Err(error) if folder.is_empty() => {
                    say(format!("{}: {error}", self.root.display()));
                    continue;
                }
                Err(error) if error.is_refusal() => {
                    self.record.lock().unwrap().forget(&folder);
                    continue;
                }
                Err(error) => {
                    say(format!("{}: {error}", self.root.join(std::ffi::OsStr::from_bytes(&folder)).display()));
                    continue;
                }
            };
            let below = self.record.lock().unwrap().note(&folder, inode, content, deep, now);
            // A new folder may take the name of one whose folders are known: all of it is looked at.
            left.extend(below.into_iter().map(|(path, inode)| (path, inode, true)));
        }
        let mut record = self.record.lock().unwrap();
        let changed = record.folders.values().any(|folder| folder.changed == now);
        if changed {
            record.count = now;
        }
        changed
    }

    fn save(&self, say: &impl Fn(String)) {
        let bytes = self.record.lock().unwrap().put(&self.root);
        let written = || {
            if let Some(folder) = self.saved.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let new = self.saved.with_extension("new");
            let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&new)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&new, &self.saved)
        };
        if let Err(why) = written() {
            say(format!("cannot keep the record of changes at {}: {why}", self.saved.display()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(changes: &Changes) -> Vec<&str> {
        assert!(!changes.everything);
        changes.folders.iter().map(|path| std::str::from_utf8(path).unwrap()).collect()
    }

    #[test]
    fn a_record_tells_what_changed_since() {
        let mut record = Record::new();
        let below = |paths: &[(&str, u64)]| paths.iter().map(|(path, inode)| (path.as_bytes().to_vec(), *inode)).collect::<Vec<_>>();
        assert_eq!(record.note(b"", 0, (1, below(&[("a", 5), ("ab", 6)])), true, 1).len(), 2);
        record.note(b"a", 5, (2, below(&[("a/b", 7)])), true, 1);
        record.note(b"a/b", 7, (3, vec![]), true, 1);
        record.note(b"ab", 6, (4, vec![]), true, 1);
        record.count = 1;
        let start = record.since(None);
        assert!(start.everything);
        assert_eq!(paths(&record.since(Some(start.cursor))), [""; 0]);

        // Nothing new in a folder is no change. Another folder under a known name is looked at.
        assert!(record.note(b"a", 5, (2, below(&[("a/b", 7)])), false, 2).is_empty());
        assert_eq!(record.note(b"a", 5, (9, below(&[("a/b", 8)])), false, 2), below(&[("a/b", 8)]));
        record.count = 2;
        assert_eq!(paths(&record.since(Some(start.cursor))), ["a"]);
        // One that is gone goes with all that was in it, and its neighbour stays.
        record.note(b"", 0, (5, below(&[("ab", 6)])), false, 3);
        record.count = 3;
        assert_eq!(record.folders.keys().map(|path| path.as_slice()).collect::<Vec<_>>(), [&b""[..], b"ab"]);

        // Read back, it counts on from where no client can be.
        let root = Path::new("/tv");
        let again = Record::get(&record.put(root), root).unwrap().unwrap();
        assert!(again.journal == record.journal && again.folders == record.folders && again.count > record.count);
        assert!(Record::get(&record.put(root), Path::new("/films")).unwrap().is_none());
        assert!(again.since(Some(Cursor { journal: 1, count: 1 })).everything);
        assert!(record.since(Some(Cursor { count: 9, ..start.cursor })).everything);
    }
}
