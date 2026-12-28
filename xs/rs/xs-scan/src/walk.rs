//! The walk: a pool of threads that read directories, and the caller's thread that takes the batches.
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};

use crate::dir;
use crate::{Batch, Entry, Failure, Kind, Options, Symlinks};

/// Batches that wait for the caller.
const WAITING: usize = 64;

/// A directory to read.
struct Task {
    path: PathBuf,
    /// Reached through a symlink, so it is opened through it as well.
    followed: bool,
    /// The directories it is in. Only kept when symlinks are followed.
    above: Option<Arc<Above>>,
}

struct Above {
    id: (u64, u64),
    above: Option<Arc<Above>>,
}

#[derive(Default)]
struct Tasks {
    /// The newest is taken first, so that a wide tree does not pile up here.
    waiting: Vec<Task>,
    /// Waiting or being read. None left: the walk is over.
    open: usize,
    stopped: bool,
}

#[derive(Default)]
struct Queue {
    tasks: Mutex<Tasks>,
    changed: Condvar,
}

/// A directory being read. Dropping it says that this is done, also when a filter panics.
struct Taken<'a>(&'a Queue);

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let mut tasks = self.0.tasks.lock().unwrap_or_else(|e| e.into_inner());
        tasks.open -= 1;
        if tasks.open == 0 {
            self.0.changed.notify_all();
        }
    }
}

impl Queue {
    fn add(&self, new: Vec<Task>) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.open += new.len();
        // Reversed, so that the first by name is taken first.
        tasks.waiting.extend(new.into_iter().rev());
        drop(tasks);
        self.changed.notify_all();
    }

    fn take(&self) -> Option<(Task, Taken<'_>)> {
        let mut tasks = self.tasks.lock().unwrap();
        loop {
            if tasks.stopped {
                return None;
            }
            if let Some(task) = tasks.waiting.pop() {
                return Some((task, Taken(self)));
            }
            if tasks.open == 0 {
                return None;
            }
            tasks = self.changed.wait(tasks).unwrap();
        }
    }

    fn stop(&self) {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        self.changed.notify_all();
    }
}

/// Stops the threads when the caller's function returns early or panics.
struct StopAtEnd<'a>(&'a Queue);

impl Drop for StopAtEnd<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// A tree to walk.
#[derive(Debug)]
pub struct Scan {
    path: PathBuf,
    root: Entry,
    options: Options,
}

impl Scan {
    /// Look at the root. An error: it is not there or cannot be described.
    pub fn new(root: impl AsRef<Path>, options: Options) -> io::Result<Scan> {
        let path = root.as_ref().to_owned();
        let root = dir::describe_path(&path, options.symlinks)?;
        Ok(Scan { path, root, options })
    }

    /// The root itself, which is in no batch.
    pub fn root(&self) -> &Entry {
        &self.root
    }

    /// Walk the tree and hand each directory to `sink`, on this thread. `Break` ends the walk; it then
    /// returns `Break` as well. A root that is not a directory has no batches.
    pub fn run(self, mut sink: impl FnMut(Batch) -> ControlFlow<()>) -> ControlFlow<()> {
        if self.root.kind != Kind::Directory {
            return ControlFlow::Continue(());
        }
        let threads = match self.options.threads {
            0 => std::thread::available_parallelism().map_or(4, usize::from),
            n => n,
        };
        let queue = Queue::default();
        queue.add(vec![Task { path: self.path.clone(), followed: self.root.followed, above: None }]);
        let (to_caller, batches) = mpsc::sync_channel::<Batch>(WAITING);
        std::thread::scope(|scope| {
            // Dropped in the opposite order: first the receiver, which frees threads waiting to hand
            // over a batch, but both before the scope waits for the threads.
            let _stop = StopAtEnd(&queue);
            let batches = batches;
            for _ in 0..threads {
                let (queue, to_caller, scan) = (&queue, to_caller.clone(), &self);
                scope.spawn(move || {
                    while let Some((task, _taken)) = queue.take() {
                        let (batch, found) = scan.read(task);
                        // The batch goes first: a directory's own comes after the one that names it.
                        if to_caller.send(batch).is_err() {
                            return;
                        }
                        if !found.is_empty() {
                            queue.add(found);
                        }
                    }
                });
            }
            drop(to_caller);
            for batch in &batches {
                sink(batch)?;
            }
            ControlFlow::Continue(())
        })
    }

    /// Read one directory: its batch, and the directories in it that are to be walked.
    fn read(&self, task: Task) -> (Batch, Vec<Task>) {
        let mut batch = Batch { directory: task.path, entries: Vec::new(), failures: Vec::new() };
        let mut found = Vec::new();
        let path = &batch.directory;
        let mut failures = Vec::new();
        let filter = self.options.filter.as_deref();
        match dir::open(path, task.followed) {
            // Something is mounted here that was not when its parent was read: opening can do that.
            Ok((_, id)) if self.options.one_file_system && id.0 != self.root.device => {}
            Ok((_, id)) if leads_back(&task.above, id) => {
                failures.push(Failure { path: path.clone(), error: io::Error::from_raw_os_error(libc::ELOOP) });
            }
            Ok((dir, id)) => {
                batch.entries = dir::read(&dir, path, self.options.symlinks, filter, &mut failures);
                let above =
                    (self.options.symlinks == Symlinks::Follow).then(|| Arc::new(Above { id, above: task.above.clone() }));
                for entry in &batch.entries {
                    if entry.kind == Kind::Directory
                        && !(self.options.one_file_system && entry.device != self.root.device)
                        && filter.is_none_or(|f| f.enter(path, entry))
                    {
                        let path = path.join(&entry.name);
                        found.push(Task { path, followed: entry.followed, above: above.clone() });
                    }
                }
            }
            Err(error) => failures.push(Failure { path: path.clone(), error }),
        }
        batch.failures = failures;
        (batch, found)
    }
}

fn leads_back(mut above: &Option<Arc<Above>>, id: (u64, u64)) -> bool {
    while let Some(dir) = above {
        if dir.id == id {
            return true;
        }
        above = &dir.above;
    }
    false
}
