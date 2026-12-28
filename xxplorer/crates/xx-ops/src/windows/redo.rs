//! Redo on Windows (V15): the operation Undo last took back, done again.
//!
//! An Undo that went through in one go notes what does each of its steps again, in `redo.json`
//! beside the journals. Redo looks at every step before it changes anything, and says what has
//! changed if something has. What it did is recorded for Undo like any other operation. There is
//! one Redo, of the last Undo, until something newer is done.

use std::ffi::OsStr;
use std::path::Path;
use std::time::SystemTime;
use std::{fs, io};

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use super::PinnedDir;
use super::edit::Past;
use super::rename::{Proof, decode, encode};
use super::transfer::{Job, look};
use super::trash::Trash;
use super::undo::{Inverse, UndoHistory, open, save};
use crate::Transfer;
use crate::report::{LastOperation, OperationKind};

const FILE: &str = "redo.json";
const VERSION: u8 = 1;

/// What does an undone operation again, in the order Undo went: the last item first.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Again {
    /// Each takes back what Undo did.
    Steps(Vec<Inverse>),
    Moves {
        target: PinnedDir,
        /// Its path as the caller had it.
        folder: String,
        /// Undo removed it with the items, so it is made again first.
        made_for_it: bool,
        items: Vec<Move>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Move {
    parent: PinnedDir,
    folder: String,
    name: String,
    proof: Proof,
    /// Its name in the target.
    to: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    version: u8,
    undone_at: SystemTime,
    kind: OperationKind,
    count: usize,
    name: String,
    again: Again,
}

pub(super) fn add_step(again: &mut Option<Again>, step: Option<Inverse>) {
    match (again.as_mut(), step) {
        (Some(Again::Steps(steps)), Some(step)) => steps.push(step),
        _ => *again = None,
    }
}

/// An item that is back in `parent` as `name`, and was called `to` where it had been moved.
pub(super) fn add_move(
    again: &mut Option<Again>,
    parent: &PinnedDir,
    folder: &str,
    name: &str,
    to: &OsStr,
) {
    let back = || -> anyhow::Result<Move> {
        let live = look(&parent.open()?, &decode(name)?)?.context("It is gone")?;
        Ok(Move {
            parent: parent.clone(),
            folder: folder.to_owned(),
            name: name.to_owned(),
            proof: Proof::capture(live)?,
            to: encode(to)?,
        })
    };
    match (again.as_mut(), back()) {
        (Some(Again::Moves { items, .. }), Ok(back)) => items.push(back),
        _ => *again = None,
    }
}

/// If this fails there is no Redo, and the Undo is no less done.
pub(super) fn note(directory: &Path, operation: LastOperation, again: Again) {
    let write = || -> anyhow::Result<()> {
        let pending = Pending {
            version: VERSION,
            undone_at: SystemTime::now(),
            kind: operation.kind,
            count: operation.count,
            name: encode(&operation.name)?,
            again,
        };
        save(&pending, &directory.join(FILE))
    };
    let _ = write();
}

pub(super) fn forget(directory: &Path) {
    let _ = fs::remove_file(directory.join(FILE));
}

pub(super) fn shown(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

pub(super) fn require_free(free: bool, name: &OsStr, folder: &Path) -> anyhow::Result<()> {
    ensure!(
        free,
        "Something named “{}” is now in “{}”",
        name.display(),
        shown(folder)
    );
    Ok(())
}

impl Again {
    fn len(&self) -> usize {
        match self {
            Self::Steps(steps) => steps.len(),
            Self::Moves { items, .. } => items.len(),
        }
    }

    /// Every step can be done: nothing has changed since the Undo.
    fn check(&self) -> anyhow::Result<()> {
        let (target, folder, made_for_it, items) = match self {
            Self::Steps(steps) => {
                // They are done from the last to the first.
                return (steps.iter().enumerate())
                    .try_for_each(|(index, step)| step.check(&steps[index + 1..]));
            }
            Self::Moves {
                target,
                folder,
                made_for_it,
                items,
            } => (target, folder, *made_for_it, items),
        };
        let there = if made_for_it {
            let folder = decode(folder)?;
            let (parent, name) = split(Path::new(&folder))?;
            let free = !parent.join(name).try_exists()?;
            require_free(free, name, parent)?;
            None
        } else {
            Some(open(target)?)
        };
        for item in items {
            let name = decode(&item.name)?;
            let live = look(&open(&item.parent)?, &name)?;
            ensure!(
                live.is_some_and(|live| Proof::capture(live).is_ok_and(|live| live == item.proof)),
                "“{}” was changed or moved since the Undo",
                name.display()
            );
            if let Some(there) = &there {
                let to = decode(&item.to)?;
                // A name that only changes its case is taken by the item itself.
                let free = look(there, &to)?
                    .is_none_or(|live| Proof::capture(live).is_ok_and(|live| live == item.proof));
                require_free(free, &to, &target.path)?;
            }
        }
        Ok(())
    }
}

fn split(path: &Path) -> anyhow::Result<(&Path, &OsStr)> {
    path.parent()
        .zip(path.file_name())
        .context("A whole drive can't be made again")
}

impl UndoHistory {
    /// The note, if Redo may still use it: nothing has been done since its Undo.
    fn undone(&self) -> anyhow::Result<Option<Pending>> {
        let path = self.directory().join(FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let pending: Pending = serde_json::from_slice(&bytes)
            .with_context(|| format!("Reading Redo from {}", path.display()))?;
        ensure!(pending.version == VERSION, "Unsupported Redo version");
        let newer = (self.newest_completion()?).is_some_and(|newest| newest > pending.undone_at);
        Ok((!newer).then_some(pending))
    }

    /// What [`Self::redo`] would do again, without changing anything.
    pub fn redo_operation(&self) -> anyhow::Result<Option<LastOperation>> {
        let _lock = self.lock()?;
        let Some(pending) = self.undone()? else {
            return Ok(None);
        };
        Ok(Some(LastOperation {
            kind: pending.kind,
            count: pending.count,
            name: decode(&pending.name)?,
        }))
    }

    /// Do again what the last Undo took back, if nothing has been done since and nothing it
    /// touches has changed; otherwise say what changed and change nothing. After an error halfway,
    /// Redo goes on with the rest. `None`: there is nothing to redo.
    pub fn redo(&self, trash: &Trash) -> anyhow::Result<Option<usize>> {
        let _lock = self.lock()?;
        let Some(mut pending) = self.undone()? else {
            return Ok(None);
        };
        pending.again.check()?;
        let done = match pending.again {
            Again::Moves {
                folder,
                made_for_it,
                items,
                ..
            } => {
                // From here its own journal tells what was done.
                forget(self.directory());
                return self.move_again(&folder, made_for_it, items).map(Some);
            }
            Again::Steps(ref mut steps) => {
                let mut inverses = Vec::new();
                let mut done = 0;
                let mut unrecorded = false;
                let result = loop {
                    let Some(step) = steps.last_mut() else {
                        break Ok(());
                    };
                    match step.undo(trash, true, &Past::default()) {
                        Ok(inverse) => {
                            unrecorded |= inverse.is_none();
                            inverses.extend(inverse);
                            steps.pop();
                            done += 1;
                        }
                        Err(error) => break Err(error),
                    }
                };
                let recorded = self.record(inverses, pending.kind, false);
                if let Err(error) = result {
                    // It can be in a folder of ours by now, which only this note knows.
                    pending.count = pending.again.len();
                    pending.undone_at = SystemTime::now();
                    save(&pending, &self.directory().join(FILE))?;
                    recorded.context("Redone in part, but recording Undo failed")?;
                    return Err(error).context(format!("{done} items redone before an error"));
                }
                forget(self.directory());
                recorded.context("Redone, but recording Undo failed")?;
                ensure!(!unrecorded, "Redone, but recording Undo failed");
                pending.count
            }
        };
        Ok(Some(done))
    }

    fn move_again(
        &self,
        folder: &str,
        made_for_it: bool,
        items: Vec<Move>,
    ) -> anyhow::Result<usize> {
        let folder = decode(folder)?;
        let folder = Path::new(&folder);
        if made_for_it {
            let (parent, name) = split(folder)?;
            self.make_folder_for_items(parent, name)?;
        }
        let mut sources = Vec::with_capacity(items.len());
        for item in items.iter().rev() {
            let name = decode(&item.name)?;
            let path = Path::new(&decode(&item.folder)?).join(&name);
            let to = decode(&item.to)?;
            sources.push((path, (to != name).then_some(to)));
        }
        let mut job = Job::create_named(
            self.directory(),
            sources,
            folder,
            Transfer::Move,
            false,
            |_| Ok(()),
        )?;
        let outcome = job.run(|_| Ok(()))?;
        if let Some(error) = outcome.errors.into_iter().next() {
            let context = format!("Moving again to {}", error.destination.display());
            // What was moved stays, with its Undo. The rest is still where it was.
            job.discard()?;
            return Err(error.error.context(context));
        }
        Ok(items.len())
    }
}
