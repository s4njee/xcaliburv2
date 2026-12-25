//! `--dedup` (FEAT-F22): of large files with the same contents, one is sent, and the receiver
//! makes the others from it, as a local copy is made: by sharing its storage where the disk can.
//!
//! The sender knows a file it sent by its size and by three samples of it. Before another like
//! it is sent, it asks whether the first is in place, and compares the two to the last byte. The
//! receiver never takes a path or a checksum from the sender: it copies what it wrote itself in
//! this run, if nothing has changed it since.

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Condvar, Mutex};

/// A file by its listing and its place there.
pub(super) type Id = (u32, u32);

const SAMPLE: usize = 4096;
const BUFFER: usize = 1 << 20;

/// What tells one file from another, or from itself once it was changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    time: (i64, i64),
}

impl Identity {
    pub(super) fn of(meta: &Metadata) -> Identity {
        Identity { dev: meta.dev(), ino: meta.ino(), size: meta.size(), time: (meta.mtime(), meta.mtime_nsec()) }
    }

    pub(super) fn at(path: &Path) -> io::Result<Identity> {
        path.symlink_metadata().map(|meta| Identity::of(&meta))
    }
}

/// Files that are the same have the same likeness; the reverse is only likely.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Likeness {
    size: u64,
    sample: [u64; 2],
}

fn likeness(path: &Path, size: u64) -> io::Result<Likeness> {
    let file = crate::scan::open_source(path)?;
    let mut digest = crate::ffi::Xxh3_128::new()?;
    let mut part = [0; SAMPLE];
    for at in [0, size / 2, size.saturating_sub(SAMPLE as u64)] {
        let want = (size - at).min(SAMPLE as u64) as usize;
        file.read_exact_at(&mut part[..want], at)?;
        digest.update(&part[..want])?;
    }
    Ok(Likeness { size, sample: digest.digest() })
}

/// Whether both files are `size` bytes long and the same.
fn same(a: &Path, b: &Path, size: u64) -> io::Result<bool> {
    let (a, b) = (crate::scan::open_source(a)?, crate::scan::open_source(b)?);
    let (first, second) = (a.metadata()?, b.metadata()?);
    if first.size() != size || second.size() != size {
        return Ok(false);
    }
    if (first.dev(), first.ino()) == (second.dev(), second.ino()) {
        return Ok(true);
    }
    let (mut left, mut right) = (vec![0; BUFFER], vec![0; BUFFER]);
    let mut at = 0;
    while at < size {
        let want = (size - at).min(BUFFER as u64) as usize;
        a.read_exact_at(&mut left[..want], at)?;
        b.read_exact_at(&mut right[..want], at)?;
        if left[..want] != right[..want] {
            return Ok(false);
        }
        at += want as u64;
    }
    Ok(true)
}

/// A file that this end has sent.
#[derive(Clone, Debug)]
pub(super) struct Earlier {
    pub(super) id: Id,
    path: PathBuf,
    identity: Identity,
}

impl Earlier {
    /// Whether the file at `path` is still what was sent, to the last byte.
    pub(super) fn is(&self, path: &Path) -> bool {
        // One that cannot be read says so when it is sent.
        same(&self.path, path, self.identity.size).unwrap_or(false)
            && Identity::at(&self.path).is_ok_and(|now| now == self.identity)
    }
}

enum Stage {
    Sending,
    Sent(Earlier),
}

#[derive(Default)]
struct Files {
    known: HashMap<Likeness, Stage>,
    replies: HashMap<Id, mpsc::Sender<bool>>,
    over: bool,
}

/// The sender's side.
#[derive(Default)]
pub(super) struct Sent {
    files: Mutex<Files>,
    changed: Condvar,
}

/// What to do with the next large file.
pub(super) enum Turn<'a> {
    /// Send it, and say so with [`Sending::sent`].
    First(Sending<'a>),
    /// It may be the same as this one.
    Like(Earlier),
    /// Send it; it is none of ours.
    Other,
}

/// A file being sent, which others like it wait for.
pub(super) struct Sending<'a> {
    all: &'a Sent,
    likeness: Likeness,
    sent: Option<Earlier>,
}

impl Sending<'_> {
    /// Its last record is on the way. `listed` is its time in the listing: a file that changed
    /// meanwhile is not one to make others from.
    pub(super) fn sent(mut self, id: Id, path: &Path, listed: (i64, i64)) {
        let identity = Identity::at(path).ok().filter(|now| now.time == listed && now.size == self.likeness.size);
        self.sent = identity.map(|identity| Earlier { id, path: path.to_owned(), identity });
    }
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        let mut files = self.all.files.lock().unwrap();
        match self.sent.take() {
            Some(sent) => files.known.insert(self.likeness, Stage::Sent(sent)),
            None => files.known.remove(&self.likeness),
        };
        drop(files);
        self.all.changed.notify_all();
    }
}

impl Sent {
    /// Look at a file that is next to be sent. While one like it is on its way this waits, so
    /// the caller must have nothing left that the other's sender needs.
    pub(super) fn turn(&self, path: &Path, size: u64) -> Turn<'_> {
        let Ok(likeness) = likeness(path, size) else { return Turn::Other };
        let mut files = self.files.lock().unwrap();
        loop {
            match files.known.get(&likeness) {
                _ if files.over => return Turn::Other,
                Some(Stage::Sent(earlier)) => return Turn::Like(earlier.clone()),
                Some(Stage::Sending) => files = self.changed.wait(files).unwrap(),
                None => {
                    files.known.insert(likeness, Stage::Sending);
                    return Turn::First(Sending { all: self, likeness, sent: None });
                }
            }
        }
    }

    /// The receiver does not have `earlier`: the next one like it takes its place.
    pub(super) fn forget(&self, earlier: &Earlier) {
        self.files.lock().unwrap().known.retain(|_, stage| !matches!(stage, Stage::Sent(sent) if sent.id == earlier.id));
    }

    pub(super) fn asks(&self, id: Id) -> mpsc::Receiver<bool> {
        let (reply, wait) = mpsc::channel();
        let mut files = self.files.lock().unwrap();
        // Dropped at once when the transfer is over, which ends the wait.
        if !files.over {
            files.replies.insert(id, reply);
        }
        wait
    }

    /// The receiver's answer. False if nothing was asked.
    pub(super) fn answered(&self, id: Id, there: bool) -> bool {
        let reply = self.files.lock().unwrap().replies.remove(&id);
        reply.map(|reply| reply.send(there)).is_some()
    }

    /// Nothing more is sent or answered: let everyone go.
    pub(super) fn stop(&self) {
        let mut files = self.files.lock().unwrap();
        files.over = true;
        files.replies.clear();
        drop(files);
        self.changed.notify_all();
    }
}

/// A file that this end has put in place.
pub(super) type InPlace = (PathBuf, Identity);

#[derive(Default)]
struct Written {
    /// Large files that are done; none for one that failed.
    done: HashMap<Id, Option<InPlace>>,
    /// Who waits for a file that is still to be finished.
    waiting: HashMap<Id, Vec<Id>>,
    asked: HashSet<Id>,
    /// What each file that was asked about is made from.
    agreed: HashMap<Id, InPlace>,
}

/// The receiver's side.
#[derive(Default)]
pub(super) struct Placed(Mutex<Written>);

impl Placed {
    /// The sender would have `file` made from `from`. The answer, once it is known; none if this
    /// was asked before.
    pub(super) fn ask(&self, file: Id, from: Id) -> Option<Option<bool>> {
        let written = &mut *self.0.lock().unwrap();
        if !written.asked.insert(file) {
            return None;
        }
        let Some(done) = written.done.get(&from) else {
            written.waiting.entry(from).or_default().push(file);
            return Some(None);
        };
        if let Some(done) = done {
            written.agreed.insert(file, done.clone());
        }
        Some(Some(done.is_some()))
    }

    /// Whether an answer waits for `file`.
    pub(super) fn waited(&self, file: Id) -> bool {
        self.0.lock().unwrap().waiting.contains_key(&file)
    }

    /// `file` is at `path`, or failed. Who waited for it, and what they are told.
    pub(super) fn done(&self, file: Id, path: Option<&Path>) -> (Vec<Id>, bool) {
        let place = path.and_then(|path| Some((path.to_owned(), Identity::at(path).ok()?)));
        let written = &mut *self.0.lock().unwrap();
        let waited = written.waiting.remove(&file).unwrap_or_default();
        if let Some(place) = &place {
            written.agreed.extend(waited.iter().map(|&id| (id, place.clone())));
        }
        let there = place.is_some();
        written.done.insert(file, place);
        (waited, there)
    }

    /// What `file`, of `size` bytes, is made from, if that was agreed.
    pub(super) fn source(&self, file: Id, size: u64) -> Option<InPlace> {
        self.0.lock().unwrap().agreed.remove(&file).filter(|(_, identity)| identity.size == size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_that_are_the_same_are_taken_for_each_other() {
        let root = tempfile::tempdir().unwrap();
        let file = |name: &str, change: Option<usize>| {
            let mut data = vec![7u8; 3 << 20];
            if let Some(at) = change {
                data[at] = 8;
            }
            std::fs::write(root.path().join(name), data).unwrap();
            root.path().join(name)
        };
        let (a, b, c) = (file("a", None), file("b", None), file("c", Some(1_000_000)));
        let size = 3 << 20;
        let sent = Sent::default();
        let Turn::First(first) = sent.turn(&a, size) else { panic!("the first of its kind") };
        std::thread::scope(|scope| {
            // It waits for the first, which is on its way.
            let second =
                scope.spawn(|| matches!(sent.turn(&b, size), Turn::Like(earlier) if earlier.id == (1, 2) && earlier.is(&b)));
            std::thread::sleep(std::time::Duration::from_millis(20));
            let time = Identity::at(&a).unwrap().time;
            first.sent((1, 2), &a, time);
            assert!(second.join().unwrap());
        });
        // Alike in what is sampled only.
        assert!(matches!(sent.turn(&c, size), Turn::Like(earlier) if !earlier.is(&c)));
        // Changed since it was sent.
        let Turn::Like(earlier) = sent.turn(&b, size) else { panic!("known") };
        std::fs::File::open(&a).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        assert!(!earlier.is(&b));
        sent.forget(&earlier);
        let Turn::First(again) = sent.turn(&b, size) else { panic!("forgotten") };
        drop(again);
        assert!(matches!(sent.turn(&b, size), Turn::First(_)), "one that failed is not waited for");
        sent.stop();
        assert!(matches!(sent.turn(&b, size), Turn::Other));
        assert!(sent.asks((1, 1)).recv().is_err());
    }

    #[test]
    fn a_receiver_answers_once_it_knows() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a");
        std::fs::write(&path, "abc").unwrap();
        let placed = Placed::default();
        assert_eq!(placed.ask((1, 1), (0, 0)), Some(None));
        assert_eq!(placed.ask((1, 1), (0, 0)), None);
        assert_eq!(placed.done((0, 0), Some(&path)), (vec![(1, 1)], true));
        assert_eq!(placed.ask((1, 2), (0, 0)), Some(Some(true)));
        assert_eq!(placed.done((0, 1), None), (vec![], false));
        assert_eq!(placed.ask((1, 3), (0, 1)), Some(Some(false)));
        assert!(placed.source((1, 1), 3).is_some() && placed.source((1, 1), 3).is_none());
        assert!(placed.source((1, 2), 4).is_none() && placed.source((1, 3), 3).is_none());
    }
}
