//! Threads that write small files for an extraction (backlog SPD-3).
//!
//! Making a file, setting its time and closing it take longer than decoding what is in it, and the
//! system can do them for several files at once. The archive is still read by one thread, which also
//! decides everything about names. It waits for the writers before anything that could depend on a
//! file they have at hand: an entry with the same name, one below it, a hard link, and the end.

use super::Entry;
use super::extract::open_file;
use crate::downloaded::Mark;
use crate::error::Result;
use crate::job::names::NameRules;
use crate::manifest::ExtractionDigest;
use crate::{Error, ErrorKind};
use cap_std::fs::Dir;
use filetime::FileTime;
use std::collections::HashSet;
use std::ffi::OsString;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, JoinHandle};

/// Larger files are written as they are decoded.
pub(super) const LARGEST: u64 = 256 * 1024;
/// More threads than this wait for each other in the file system.
const MOST: usize = 4;
/// Files handed over and not yet begun, which bounds the memory and the open folders.
const QUEUE: usize = 32;
/// Names remembered before waiting, which bounds the memory.
const NAMES: usize = 8192;

pub(super) struct Job {
    pub folder: Arc<Dir>,
    pub leaf: OsString,
    /// Named in errors.
    pub member: PathBuf,
    pub mode: u32,
    pub time: Option<FileTime>,
    pub digest: Option<ExtractionDigest>,
    pub contents: Vec<u8>,
}

impl Job {
    pub(super) fn new(folder: Arc<Dir>, leaf: &Path, entry: &Entry, contents: Vec<u8>) -> Self {
        Self {
            folder,
            leaf: leaf.as_os_str().to_owned(),
            member: entry.path.clone(),
            mode: entry.mode & 0o777,
            time: entry.mtime,
            digest: None,
            contents,
        }
    }

    fn run(&self, mark: Option<&Mark>) -> Result<()> {
        if let Some(digest) = &self.digest {
            digest.verify_reader(&self.contents[..])?;
        }
        let mut file = open_file(&self.folder, Path::new(&self.leaf), false, self.mode)
            .map_err(|error| Error::from(error).context("Cannot open"))?;
        file.write_all(&self.contents)?;
        if let Some(mark) = mark {
            mark.put(&file)?;
        }
        // The umask has done its part, and nothing gives the file more than its mode.
        if let Some(time) = self.time {
            crate::times::set_file_handle_times(&file, None, Some(time))?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    unfinished: usize,
    error: Option<Error>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    idle: Condvar,
    /// Something failed, or the extraction is given up: leave the rest.
    stop: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Writers {
    shared: Arc<Shared>,
    jobs: Option<mpsc::SyncSender<Job>>,
    threads: Vec<JoinHandle<()>>,
    rules: NameRules,
    hasher: RandomState,
    /// Hashes of the paths that may still be unwritten.
    names: HashSet<u64>,
    /// The folder whose own path was last looked for among them.
    folder: PathBuf,
}

impl Writers {
    /// Writers for an extraction to the volume of `destination`, if more than one can be used.
    pub(super) fn new(destination: &Path) -> Option<Self> {
        let threads = crate::resources::threads().min(MOST);
        (threads > 1).then(|| Self {
            shared: Arc::default(),
            jobs: None,
            threads: Vec::with_capacity(threads),
            rules: NameRules::for_directory(destination),
            hasher: RandomState::new(),
            names: HashSet::new(),
            folder: PathBuf::new(),
        })
    }

    fn start(&mut self, mark: Option<&Mark>) -> io::Result<mpsc::SyncSender<Job>> {
        let (sender, jobs) = mpsc::sync_channel::<Job>(QUEUE);
        let jobs = Arc::new(Mutex::new(jobs));
        for _ in 0..self.threads.capacity() {
            let (shared, jobs, mark) = (self.shared.clone(), jobs.clone(), mark.cloned());
            let work = move || {
                loop {
                    let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok(job) = job else { return };
                    let result = if shared.stop.load(Ordering::Relaxed) {
                        Ok(())
                    } else {
                        // A panic must not leave the reader waiting.
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            job.run(mark.as_ref())
                        }))
                        .unwrap_or_else(|_| {
                            Err(io::Error::other("a thread that writes files failed").into())
                        })
                    };
                    let mut state = shared.state();
                    if let Err(error) = result {
                        shared.stop.store(true, Ordering::Relaxed);
                        state.error.get_or_insert(error.at_member(&job.member));
                    }
                    state.unfinished -= 1;
                    if state.unfinished == 0 {
                        shared.idle.notify_all();
                    }
                }
            };
            let thread = thread::Builder::new()
                .name("xc-write".to_owned())
                .spawn(work)?;
            self.threads.push(thread);
        }
        Ok(sender)
    }

    fn name(&self, path: &Path) -> u64 {
        self.hasher.hash_one(self.rules.key(path))
    }

    /// Hand over a new file, whose `path` was settled.
    pub(super) fn write(&mut self, path: &Path, job: Job, mark: Option<&Mark>) -> Result<()> {
        if self.shared.stop.load(Ordering::Relaxed) || self.names.len() >= NAMES {
            self.wait()?;
        }
        if self.jobs.is_none() {
            self.jobs = Some(self.start(mark)?);
        }
        self.names.insert(self.name(path));
        self.shared.state().unfinished += 1;
        let jobs = self.jobs.as_ref().expect("just started");
        if jobs.send(job).is_err() {
            return Err(Error::new(
                ErrorKind::Other,
                "the threads that write files stopped",
            ));
        }
        Ok(())
    }

    /// Wait if a file at hand is at `path` or above it.
    pub(super) fn settle(&mut self, path: &Path) -> Result<()> {
        if self.names.is_empty() {
            return Ok(());
        }
        let folder = crate::parent_of(path);
        let mut found = self.names.contains(&self.name(path));
        if !found && self.folder != folder {
            found = folder
                .ancestors()
                .any(|folder| self.names.contains(&self.name(folder)));
            folder.clone_into(&mut self.folder);
        }
        if found { self.wait() } else { Ok(()) }
    }

    /// Wait until every file is written.
    pub(super) fn wait(&mut self) -> Result<()> {
        self.names.clear();
        self.folder.clear();
        let mut state = self.shared.state();
        while state.unfinished > 0 {
            state = (self.shared.idle)
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.error.take().map_or(Ok(()), Err)
    }
}

impl Drop for Writers {
    /// Leave what is not begun, and return when no thread writes any more.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.jobs = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
