//! Exclusive locks on job journals and the Undo lock.
//!
//! A held `flock` is how a journal says "this job is running": recovery, Retry and Undo skip a
//! journal they can't lock. But a `flock` belongs to the open file, and a child process forked
//! by any thread (the thumbnailer helper, a launched app, a terminal) holds copies of all our
//! descriptors from `fork` until its `exec` closes them. A journal this process has just let go
//! of can therefore look locked for a moment, and taking that as "running" makes recovery miss
//! a job, Retry fail with EAGAIN, or Undo pick an older operation as the latest.
//!
//! So a lock that looks held is retried for up to [`SETTLE`] before the answer is "running
//! elsewhere", and journals this process holds are registered, so asking about one of our own
//! running jobs is answered at once instead of waiting.

use std::collections::HashSet;
use std::fs::File;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock, fstat};
use rustix::io::Errno;

/// How long a held lock may take to come free before it counts as held. A fork-to-exec window
/// is far shorter, even on a loaded machine; a job running in another process holds its lock
/// for as long as it runs.
pub(crate) const SETTLE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(2);

/// Journals this process holds, by device and inode.
static HELD: Mutex<Option<HashSet<(u64, u64)>>> = Mutex::new(None);

fn held(key: (u64, u64)) -> bool {
    HELD.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|set| set.contains(&key))
}

/// The exclusive lock on a journal, registered for this process until dropped.
///
/// Declare it before the journal's `File` in a struct: fields drop in order, so the journal is
/// unregistered before its descriptor closes. The other order would leave a moment where the
/// file is free but still registered, and an open in that moment would wrongly see it running.
#[derive(Debug)]
pub(crate) struct JournalLock {
    key: (u64, u64),
}

impl JournalLock {
    /// Lock `file` exclusively. `Errno::WOULDBLOCK` means the job is running: in this process
    /// (answered at once) or in another one (after [`SETTLE`]).
    pub(crate) fn acquire(file: &File) -> Result<Self, Errno> {
        let stat = fstat(file)?;
        #[cfg(target_os = "linux")]
        let device = stat.st_dev;
        #[cfg(target_os = "macos")]
        let device = u64::from(stat.st_dev as u32);
        let key = (device, stat.st_ino);
        let deadline = Instant::now() + SETTLE;
        loop {
            if held(key) {
                return Err(Errno::WOULDBLOCK);
            }
            match flock(file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => break,
                Err(Errno::WOULDBLOCK) if Instant::now() < deadline => std::thread::sleep(POLL),
                Err(error) => return Err(error),
            }
        }
        HELD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashSet::new)
            .insert(key);
        Ok(Self { key })
    }
}

impl Drop for JournalLock {
    fn drop(&mut self) {
        if let Some(set) = HELD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
        {
            set.remove(&self.key);
        }
    }
}

/// Lock `file` exclusively, allowing [`SETTLE`] for a lock held only by a forked child. For
/// locks that aren't journals (Undo's), so nothing is registered.
pub(crate) fn lock_settled(file: &File) -> Result<(), Errno> {
    let deadline = Instant::now() + SETTLE;
    loop {
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK) if Instant::now() < deadline => std::thread::sleep(POLL),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_held_here_is_reported_at_once_and_free_after_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.jsonl");
        let first = File::create(&path).unwrap();
        let lock = JournalLock::acquire(&first).unwrap();
        let second = File::open(&path).unwrap();
        let started = Instant::now();
        assert_eq!(
            JournalLock::acquire(&second).unwrap_err(),
            Errno::WOULDBLOCK
        );
        assert!(
            started.elapsed() < SETTLE / 2,
            "our own running job is answered without waiting"
        );
        drop(lock);
        drop(first);
        JournalLock::acquire(&second).unwrap();
    }

    #[test]
    fn a_lock_held_by_another_open_file_counts_as_held_after_settling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.jsonl");
        let other = File::create(&path).unwrap();
        // Held through a descriptor that isn't registered: another process, as far as this
        // module can tell.
        flock(&other, FlockOperation::NonBlockingLockExclusive).unwrap();
        let mine = File::open(&path).unwrap();
        let started = Instant::now();
        assert_eq!(lock_settled(&mine).unwrap_err(), Errno::WOULDBLOCK);
        assert!(started.elapsed() >= SETTLE);
    }
}
