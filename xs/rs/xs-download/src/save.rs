//! Saves a download's progress on a thread of its own, so that no stream waits for the disk.
//! What has gathered while one save ran goes into the next one together.
use std::collections::BTreeMap;
use std::io;
use std::sync::{Condvar, Mutex, MutexGuard};

use crate::stage::{PrefixHash, Range, Stage};

pub(crate) struct Saver<'a> {
    stage: &'a Stage,
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    /// The pieces, if they changed since they were last saved.
    layout: Option<Vec<(u64, u64)>>,
    /// The newest unsaved prefix of each piece, by its id.
    ranges: BTreeMap<usize, Range>,
    /// No stream runs any more.
    over: bool,
    failed: Option<io::Error>,
}

impl Waiting {
    /// Why saving failed, for every stream that asks.
    fn check(&self) -> io::Result<()> {
        match &self.failed {
            None => Ok(()),
            Some(e) => {
                Err(e.raw_os_error().map_or_else(|| io::Error::new(e.kind(), e.to_string()), io::Error::from_raw_os_error))
            }
        }
    }
}

impl<'a> Saver<'a> {
    pub fn new(stage: &'a Stage) -> Self {
        Self { stage, waiting: Mutex::default(), changed: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn put(&self, add: impl FnOnce(&mut Waiting)) -> io::Result<()> {
        let mut waiting = self.lock();
        waiting.check()?;
        add(&mut waiting);
        self.changed.notify_all();
        Ok(())
    }

    /// The pieces as they are now.
    pub fn layout(&self, pieces: &[(u64, u64)]) -> io::Result<()> {
        self.put(|waiting| waiting.layout = Some(pieces.to_vec()))
    }

    /// The first `pos` bytes of a piece are written, and `sum` is their hash.
    pub fn range(&self, id: usize, first: u64, pos: u64, sum: &PrefixHash) -> io::Result<()> {
        let range = Range { first, pos, hash: sum.digest() };
        self.put(|waiting| _ = waiting.ranges.insert(id, range))
    }

    /// Saves until [`finish`](Self::finish), and then what is left.
    pub fn run(&self) {
        let mut waiting = self.lock();
        loop {
            let (layout, ranges) = (waiting.layout.take(), std::mem::take(&mut waiting.ranges));
            if layout.is_none() && ranges.is_empty() {
                if waiting.over {
                    return;
                }
                waiting = self.changed.wait(waiting).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            drop(waiting);
            let saved = self.stage.save(layout.as_deref(), &ranges);
            waiting = self.lock();
            if let Err(e) = saved {
                waiting.failed = Some(e);
                return;
            }
        }
    }

    /// No stream runs any more: [`run`](Self::run) ends once everything is saved.
    pub fn finish(&self) {
        self.lock().over = true;
        self.changed.notify_all();
    }

    /// Whether everything was saved, once [`run`](Self::run) has ended.
    pub fn result(&self) -> io::Result<()> {
        self.lock().check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::resume_prefix;
    use std::os::unix::fs::FileExt;

    fn sum(bytes: &[u8]) -> PrefixHash {
        let mut sum = PrefixHash::new();
        sum.update(bytes);
        sum
    }

    #[test]
    fn everything_handed_over_before_the_end_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let stage = Stage::open(&dir.path().join("file")).unwrap();
        stage.prepare("key", 20, true).unwrap();
        stage.payload.write_all_at(b"0123456789", 0).unwrap();
        let saver = Saver::new(&stage);
        saver.range(0, 0, 4, &sum(b"0123")).unwrap();
        saver.range(0, 0, 8, &sum(b"01234567")).unwrap();
        saver.range(2, 8, 2, &sum(b"89")).unwrap();
        saver.layout(&[(0, 8), (10, 10), (8, 2)]).unwrap();
        saver.finish();
        saver.run();
        saver.result().unwrap();
        assert_eq!(resume_prefix(&stage, 0, 0, 8).unwrap().0, 8);
        assert_eq!(resume_prefix(&stage, 2, 8, 2).unwrap().0, 2);
        assert_eq!(stage.layout(20).unwrap(), [(0, 8), (10, 10), (8, 2)]);
    }

    #[test]
    fn a_failed_save_stops_every_stream() {
        let dir = tempfile::tempdir().unwrap();
        let stage = Stage::open(&dir.path().join("file")).unwrap();
        let saver = Saver::new(&stage);
        saver.range(0, 0, 1, &sum(b"0")).unwrap();
        std::fs::remove_dir_all(&stage.dir).unwrap();
        // It ends without waiting for the streams.
        saver.run();
        for _ in 0..2 {
            assert_eq!(saver.layout(&[(0, 1)]).unwrap_err().kind(), io::ErrorKind::NotFound);
        }
        assert!(saver.result().is_err());
    }
}
