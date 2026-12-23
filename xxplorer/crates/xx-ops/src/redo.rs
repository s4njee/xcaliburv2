//! Redo (V15): the operation Undo last took back, done again.
//!
//! When an Undo finishes it notes what it did, step by step, in `redo.json` beside the
//! journals: what it put in the Trash (undoing a copy, a new item, a compress or an extract),
//! what it brought back from the Trash (undoing Move to Trash), and what it moved back
//! (undoing a move or a rename). Redo does those steps the other way: it brings the first back
//! from the Trash, puts the second back in it, and moves the third again.
//!
//! Redo checks every step before it changes anything: each Trash item is still there, each item
//! is as Undo left it, and each name it would take is free. If one isn't, it says which and
//! changes nothing. What it redoes is recorded for Undo like any other operation, so Undo takes
//! it back again.
//!
//! There is one Redo: of the last Undo, and only while nothing newer has been done. A newer
//! operation, or another Undo, ends it.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::Trash;
use crate::trash::Trashed;
use crate::tree::{Bytes, Counts, Dir, Kind, PinnedDir, Stamp, component};
use crate::undo::{EntryRef, Inverse, LastOperation, OperationKind, UndoHistory};

const FILE: &str = "redo.json";

/// One thing an Undo did, to be done the other way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Step {
    /// Undo put this in the Trash: bring it back as `name` in `to`.
    Restore {
        stored: Bytes,
        identity: Stamp,
        to: PinnedDir,
        name: Bytes,
    },
    /// Undo brought this back from the Trash: put it there again.
    Trash { entry: EntryRef },
    /// Undo moved this back: move it again, to `name` in `to`.
    Move {
        from: EntryRef,
        to: PinnedDir,
        name: Bytes,
        counts: Counts,
    },
}

/// What an Undo did, as it does it.
#[derive(Default)]
pub(crate) struct Collector {
    steps: Vec<Step>,
    refused: Option<String>,
    folder: Option<(PinnedDir, Bytes)>,
}

impl Collector {
    pub fn trashed(&mut self, trashed: Option<Trashed>, to: &PinnedDir, name: &OsStr) {
        // Already gone before the Undo: there is nothing to bring back.
        if let Some(trashed) = trashed {
            self.steps.push(Step::Restore {
                stored: Bytes(trashed.path),
                identity: trashed.identity,
                to: to.clone(),
                name: Bytes(name.into()),
            });
        }
    }

    pub fn restored(&mut self, entry: EntryRef) {
        self.steps.push(Step::Trash { entry });
    }

    pub fn moved_back(&mut self, from: EntryRef, to: &PinnedDir, name: &OsStr, counts: Counts) {
        self.steps.push(Step::Move {
            from,
            to: to.clone(),
            name: Bytes(name.into()),
            counts,
        });
    }

    /// Undo took away the folder a move had been made into (New Folder with Selection).
    pub fn folder_removed(&mut self, parent: PinnedDir, name: &OsStr) {
        self.folder = Some((parent, Bytes(name.into())));
    }

    /// This Undo can't be done again, and why, in words for people.
    pub fn refuse(&mut self, why: &str) {
        self.refused.get_or_insert_with(|| why.to_owned());
    }

    /// An Undo that was started before and finished now knows only part of what it did.
    pub fn resumed(&mut self) {
        self.refuse("its Undo was interrupted and finished later");
    }

    /// Note it beside the journals, for Redo. Replaces any earlier note: only the last Undo
    /// can be redone.
    pub fn write(self, directory: &Path, operation: LastOperation) -> anyhow::Result<()> {
        let pending = Pending {
            undone_at: SystemTime::now(),
            kind: operation.kind,
            count: operation.count,
            name: Bytes(operation.name.into()),
            steps: self.steps,
            refused: self.refused,
            folder: self.folder,
        };
        let mut file = tempfile::Builder::new()
            .prefix(".redo-")
            .tempfile_in(directory)?;
        serde_json::to_writer(&mut file, &pending)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(directory.join(FILE))?;
        File::open(directory)?.sync_all()?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Pending {
    undone_at: SystemTime,
    kind: OperationKind,
    count: usize,
    name: Bytes,
    steps: Vec<Step>,
    #[serde(default)]
    refused: Option<String>,
    /// A move into a folder made for it: Undo removed the emptied folder, so Redo makes it
    /// again first.
    #[serde(default)]
    folder: Option<(PinnedDir, Bytes)>,
}

impl Pending {
    fn operation(&self) -> LastOperation {
        LastOperation {
            kind: self.kind,
            count: self.count,
            name: self.name.0.clone().into_os_string(),
        }
    }
}

/// Forget the note: an Undo that couldn't finish leaves nothing to redo.
pub(crate) fn forget(directory: &Path) {
    let _ = fs::remove_file(directory.join(FILE));
}

/// The note, if Redo may still use it: nothing has been done since its Undo.
fn load(directory: &Path) -> anyhow::Result<Option<Pending>> {
    let path = directory.join(FILE);
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let pending: Pending = serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("Reading Redo from {}", path.display()))?;
    if UndoHistory::newest_completion(directory)?.is_some_and(|newest| newest > pending.undone_at) {
        return Ok(None);
    }
    Ok(Some(pending))
}

impl UndoHistory {
    /// What [`Self::redo`] would do again, without changing anything.
    pub fn redo_operation(&self) -> anyhow::Result<Option<LastOperation>> {
        let (_lock, directory) = self.locked()?;
        Ok(load(directory)?.map(|pending| pending.operation()))
    }

    /// Do again what the last Undo took back, if nothing has been done since and nothing it
    /// touches has changed; otherwise say what changed and change nothing. `None`: there is
    /// nothing to redo.
    pub fn redo(&self, trash: &Trash) -> anyhow::Result<Option<usize>> {
        let (_lock, directory) = self.locked()?;
        let Some(pending) = load(directory)? else {
            return Ok(None);
        };
        if let Some(why) = &pending.refused {
            bail!("It can't be redone: {why}");
        }
        check(&pending, trash)?;
        let count = redo(directory, self, &pending, trash)?;
        forget(directory);
        Ok(Some(count))
    }
}

fn shown(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// Every step can be done: nothing has changed since the Undo.
fn check(pending: &Pending, trash: &Trash) -> anyhow::Result<()> {
    let free = |to: &PinnedDir, name: &Bytes| -> anyhow::Result<()> {
        let folder = to
            .open()
            .with_context(|| format!("“{}” was moved or removed", shown(&to.path.0)))?;
        ensure!(
            folder.stamp(component(&name.0)?)?.is_none(),
            "Something named “{}” is now in “{}”",
            name.0.display(),
            shown(&to.path.0)
        );
        Ok(())
    };
    let made_again = pending
        .folder
        .as_ref()
        .map(|(parent, name)| parent.path.0.join(&name.0));
    if let Some((parent, name)) = &pending.folder {
        free(parent, name)?;
    }
    // Names the Redo itself frees first, by putting what has them in the Trash (a repointed
    // link: the old link goes, then the new one comes back under its name).
    let freed: Vec<(&Path, &Path)> = (pending.steps.iter())
        .filter_map(|step| match step {
            Step::Trash { entry } => Some((entry.parent.path.0.as_path(), entry.name.0.as_path())),
            _ => None,
        })
        .collect();
    for step in &pending.steps {
        match step {
            Step::Restore {
                stored,
                identity,
                to,
                name,
            } => {
                ensure!(
                    trash.holds_recorded(&stored.0, *identity, &to.path.0.join(&name.0))?,
                    "“{}” is no longer in the Trash",
                    name.0.display()
                );
                if !freed.contains(&(to.path.0.as_path(), name.0.as_path())) {
                    free(to, name)?;
                }
            }
            Step::Trash { entry } => entry.require_current().map_err(|_| {
                anyhow::anyhow!(
                    "“{}” was changed or moved since the Undo",
                    entry.name.0.display()
                )
            })?,
            Step::Move { from, to, name, .. } => {
                from.require_current().map_err(|_| {
                    anyhow::anyhow!(
                        "“{}” was changed or moved since the Undo",
                        from.name.0.display()
                    )
                })?;
                if made_again.as_deref() != Some(to.path.0.as_path()) {
                    free(to, name)?;
                }
            }
        }
    }
    Ok(())
}

/// An item to move again: where it is, the name it takes, its size.
type Moved = (EntryRef, Bytes, Counts);

fn redo(
    directory: &Path,
    history: &UndoHistory,
    pending: &Pending,
    trash: &Trash,
) -> anyhow::Result<usize> {
    // The folder of New Folder with Selection, made again, and recorded as it was.
    let folder = match &pending.folder {
        Some((parent, name)) => {
            let made = history.make_folder_for_items(&parent.path.0, component(&name.0)?)?;
            Some((parent.path.0.join(&name.0), PinnedDir::resolve(&made)?))
        }
        None => None,
    };
    let mut inverses = Vec::new();
    // By destination: each is one move job.
    let mut moves: BTreeMap<PathBuf, (PinnedDir, Vec<Moved>)> = BTreeMap::new();
    let mut failure: Option<anyhow::Error> = None;
    // In the order the operation did them: Undo went backwards.
    for step in pending.steps.iter().rev() {
        let done = match step {
            Step::Restore {
                stored,
                identity,
                to,
                name,
            } => (|| -> anyhow::Result<()> {
                let name = component(&name.0)?;
                let stamp = trash.restore_recorded(&stored.0, *identity, to, name)?;
                let entry = EntryRef::new(to.clone(), name, stamp);
                let children = contents(&to.open()?, name, stamp)?;
                inverses.push(Inverse::Restored {
                    entry,
                    kind: pending.kind,
                    children,
                });
                Ok(())
            })(),
            Step::Trash { entry } => (|| -> anyhow::Result<()> {
                let name = component(&entry.name.0)?;
                let trashed =
                    trash.put_checked(&entry.parent, name, entry.stamp, |_, _, _| Ok(()))?;
                inverses.push(Inverse::Trashed {
                    original: entry.clone(),
                    stored: Bytes(trashed.path),
                    identity: trashed.identity,
                });
                Ok(())
            })(),
            Step::Move {
                from,
                to,
                name,
                counts,
            } => {
                let to = match &folder {
                    Some((was, made)) if *was == to.path.0 => made.clone(),
                    _ => to.clone(),
                };
                moves
                    .entry(to.path.0.clone())
                    .or_insert_with(|| (to, Vec::new()))
                    .1
                    .push((from.clone(), name.clone(), *counts));
                Ok(())
            }
        };
        if let Err(error) = done {
            failure = Some(error);
            break;
        }
    }
    let mut count = inverses.len();
    history
        .record_inverses(inverses, pending.kind)
        .context("Redone, but recording Undo failed")?;
    if let Some(error) = failure {
        return Err(error).context(format!("{count} items redone before an error"));
    }
    for (_, (to, items)) in moves {
        count += crate::journal::redo_moves(directory, to, items)?;
    }
    Ok(count)
}

/// What is inside a restored folder, by path below it, so Undo can tell it is as it was.
fn contents(parent: &Dir, name: &OsStr, stamp: Stamp) -> anyhow::Result<Vec<(Bytes, Stamp)>> {
    fn walk(folder: &Dir, relative: &Path, into: &mut Vec<(Bytes, Stamp)>) -> anyhow::Result<()> {
        for name in folder.items()? {
            let Some(stamp) = folder.stamp(&name)? else {
                continue;
            };
            let path = relative.join(&name);
            into.push((Bytes(path.clone()), stamp));
            if stamp.kind == Kind::Directory {
                walk(&folder.open(&name)?, &path, into)?;
            }
        }
        Ok(())
    }
    let mut into = Vec::new();
    if stamp.kind == Kind::Directory {
        walk(&parent.open(name)?, Path::new(""), &mut into)?;
    }
    Ok(into)
}
