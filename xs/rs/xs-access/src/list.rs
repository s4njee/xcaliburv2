//! A listing of a whole tree, walked by several threads: a NAS's disks answer several folders at
//! once sooner than one after another.

use std::path::Path;
use std::sync::{Condvar, Mutex};

use tokio::sync::mpsc::Sender;

use crate::beneath;
use crate::{Entry, Error, Kind, Result};

const WALKERS: usize = 8;
/// Entries in one frame.
const BATCH: usize = 256;

pub(crate) enum Part {
    Entries(Vec<Entry>),
    /// A folder, and why its content is missing.
    Unreadable(Vec<u8>, Error),
}

#[derive(Default)]
struct Left {
    folders: Vec<Vec<u8>>,
    /// Folders being read, which may still add some.
    busy: usize,
    stopped: bool,
}

struct Walk<'a> {
    root: &'a Path,
    /// What was asked for, which the entries' paths leave out.
    top: &'a [u8],
    recursive: bool,
    to: Sender<Part>,
    left: Mutex<Left>,
    more: Condvar,
}

pub(crate) fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    if folder.is_empty() {
        name.to_vec()
    } else {
        [folder, b"/", name].concat()
    }
}

/// List `top` in `root` to `to`, until its receiver is gone. An error is about `top` itself.
pub(crate) fn list(root: &Path, top: &[u8], recursive: bool, to: Sender<Part>) -> Result<()> {
    beneath::find(root, top)?.folder()?;
    let left = Mutex::new(Left { folders: vec![Vec::new()], ..Left::default() });
    let walk = Walk { root, top, recursive, to, left, more: Condvar::new() };
    std::thread::scope(|scope| {
        for _ in 1..if recursive { WALKERS } else { 1 } {
            scope.spawn(|| walk.work());
        }
        walk.work();
    });
    Ok(())
}

impl Walk<'_> {
    fn work(&self) {
        loop {
            let mut left = self.left.lock().unwrap();
            let folder = loop {
                if left.stopped {
                    return;
                }
                if let Some(folder) = left.folders.pop() {
                    left.busy += 1;
                    break folder;
                }
                if left.busy == 0 {
                    return;
                }
                left = self.more.wait(left).unwrap();
            };
            drop(left);
            let read = self.read(&folder);
            let mut left = self.left.lock().unwrap();
            left.busy -= 1;
            match read {
                Some(below) => left.folders.extend(below),
                None => left.stopped = true,
            }
            self.more.notify_all();
        }
    }

    /// Send what is in `folder`, and return the folders in it to read next; none once nobody listens.
    fn read(&self, folder: &[u8]) -> Option<Vec<Vec<u8>>> {
        let whole = join(self.top, folder);
        // Found from the root each time: a folder that has become a link meanwhile cannot lead out.
        let open = beneath::find(self.root, &whole).and_then(|found| found.folder());
        let names = open.and_then(|open| match beneath::read_folder(&open) {
            Ok(names) => Ok((open, names)),
            Err(why) => Err(beneath::error(&why)),
        });
        let (open, names) = match names {
            Ok(found) => found,
            Err(why) => return self.to.blocking_send(Part::Unreadable(folder.to_vec(), why)).ok().map(|()| Vec::new()),
        };
        let mut below = Vec::new();
        for names in names.chunks(BATCH) {
            let mut batch = Vec::with_capacity(names.len());
            for name in names {
                let follow = || beneath::find(self.root, &join(&whole, name.as_bytes()));
                // Gone since the folder was read, most likely.
                let Ok(entry) = beneath::listed(&open, name, join(folder, name.as_bytes()), follow) else { continue };
                if self.recursive && entry.kind == Kind::Folder && !entry.linked {
                    below.push(entry.path.clone());
                }
                batch.push(entry);
            }
            self.to.blocking_send(Part::Entries(batch)).ok()?;
        }
        Some(below)
    }
}
