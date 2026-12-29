//! Changing a few bytes of files people keep, such as a song's tags, on Windows (V10, WIN-T04).
//!
//! As on the other systems, a private copy is changed and then takes the file's place in one step,
//! and the bytes that differ are kept beside the Undo journal. The file has a new identity after
//! that, so [`Past`] tells older steps which file is theirs now.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Seek;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use xx_winapi::directory::rename::RenameStamp;

use super::conversion::{Running, is_running};
use super::rename::{Proof, decode, encode};
use super::transfer::look;
use super::undo::{Batch, Inverse, UndoHistory, is_batch, staged};
use super::{Dir, PinnedDir};
use crate::patch::{Patch, hash};
use crate::report::OperationKind;

/// Several files changed as one Undo step, which can be undone once this is dropped.
pub struct EditBatch {
    running: Running,
    batch: Batch,
}

/// On disk before the new file gets its name.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edited {
    pub(super) parent: PinnedDir,
    pub(super) name: String,
    original: Proof,
    /// The file that Undo put back.
    restored: Option<Proof>,
    /// The old bytes' file, beside the journal.
    kept: String,
    patch: Patch,
}

/// What older steps need to know of the Undos since.
#[derive(Default)]
pub(super) struct Past {
    directory: PathBuf,
    /// A file before it was changed, and the one that Undo put in its place.
    restored: Vec<(Proof, Proof)>,
}

impl Past {
    pub(super) fn read(directory: &Path) -> anyhow::Result<Self> {
        let mut restored = Vec::new();
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if is_batch(&path) && !is_running(&path) {
                restored.extend(Batch::load(&path)?.edits().filter_map(Edited::put_back));
            }
        }
        Ok(Self {
            directory: directory.to_owned(),
            restored,
        })
    }

    pub(super) fn add(&mut self, edited: &Edited) {
        self.restored.extend(edited.put_back());
    }

    /// The file `proof` is of, as it is now, if nothing but edits and their Undo changed it.
    pub(super) fn resolve(&self, proof: Proof) -> Proof {
        self.follow(proof, |old, proof| old == proof)
    }

    /// The same, whatever else was changed in it.
    pub(super) fn resolve_item(&self, proof: Proof) -> Proof {
        self.follow(proof, Proof::same_item)
    }

    fn follow(&self, mut proof: Proof, is: impl Fn(Proof, Proof) -> bool) -> Proof {
        for _ in 0..self.restored.len() {
            let Some((_, next)) = self.restored.iter().find(|(old, _)| is(*old, proof)) else {
                break;
            };
            proof = *next;
        }
        proof
    }
}

impl UndoHistory {
    pub fn begin_edit(&self) -> anyhow::Result<EditBatch> {
        self.begin_edit_as(OperationKind::Edit)
    }

    pub(super) fn begin_edit_as(&self, kind: OperationKind) -> anyhow::Result<EditBatch> {
        Ok(EditBatch {
            running: Running::begin(self)?,
            batch: Batch::new(kind, false, Vec::new()),
        })
    }
}

impl EditBatch {
    /// The Undo step, once at least one file has changed.
    pub fn journal(&self) -> Option<&Path> {
        (!self.batch.is_empty()).then_some(self.running.path.as_path())
    }

    /// Let `change` edit a copy of `path`, then put the copy in its place. Nothing happens to
    /// the file if `change` fails or leaves everything as it was, which returns `false`.
    /// `keep_date` leaves the modification date as it was.
    pub fn edit(
        &mut self,
        path: &Path,
        keep_date: bool,
        change: impl FnOnce(&mut File) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        ensure!(
            !xx_core::cloud::online_only(path),
            "It is online only. Download it first"
        );
        let dir = Dir::open_to_change(path.parent().context("Missing parent folder")?)?;
        let name = path.file_name().context("Missing file name")?;
        let original = look(&dir, name)?.context("It is no longer there")?;
        require_changeable(path, &dir, name, original)?;
        staged(&dir, |stage, item| {
            let mut file = copy_in(&dir, name, original, stage, item)?;
            change(&mut file)?;
            let mut old = dir.0.read_file(name)?;
            let date = if keep_date {
                Some(old.metadata()?.modified()?)
            } else {
                None
            };
            ensure!(
                look(&dir, name)? == Some(original),
                "It changed meanwhile. It was left as it is"
            );
            let Some(patch) = Patch::between(&mut old, &mut file)? else {
                return Ok(false);
            };
            file.sync_all()?;

            // What Undo needs reaches the disk before the file changes.
            let kept =
                (self.running.path).with_extension(format!("{}.old-bytes", self.batch.len()));
            let edited = Edited {
                parent: dir.pin()?,
                name: encode(name)?,
                original: Proof::capture(original)?,
                restored: None,
                kept: encode(kept.file_name().context("Missing Undo folder")?)?,
                patch,
            };
            if let Err(error) = patch.keep(&mut old, &mut file, &kept) {
                let _ = fs::remove_file(&kept);
                return Err(error).context("Keeping the old contents for Undo");
            }
            drop((old, file));
            self.batch.push(Inverse::Edited(edited));
            let result = self.save().and_then(|()| {
                crash(Point::BeforeSwap)?;
                swap(&dir, name, original, stage, item, date)?;
                crash(Point::AfterSwap)
            });
            if let Err(error) = result {
                if !crashed(&error) && look(&dir, name).is_ok_and(|now| now == Some(original)) {
                    self.batch.drop_last();
                    if self.save().is_ok() {
                        let _ = fs::remove_file(&kept);
                    }
                }
                return Err(error);
            }
            Ok(true)
        })
    }

    /// Something else this step does next, on disk before it is done.
    pub(super) fn add(&mut self, inverse: Inverse) -> anyhow::Result<()> {
        self.batch.push(inverse);
        self.save().inspect_err(|_| self.batch.drop_last())
    }

    /// It wasn't done after all.
    pub(super) fn take_out_last(&mut self) {
        self.batch.drop_last();
        let _ = self.save();
    }

    fn save(&mut self) -> anyhow::Result<()> {
        self.batch.completed_at = SystemTime::now();
        self.batch.save(&self.running.path)
    }
}

impl Drop for EditBatch {
    /// A batch that changed nothing leaves nothing behind.
    fn drop(&mut self) {
        if self.batch.is_empty() {
            let _ = fs::remove_file(&self.running.path);
        }
    }
}

impl Edited {
    fn put_back(&self) -> Option<(Proof, Proof)> {
        self.restored.map(|restored| (self.original, restored))
    }

    /// Put the old contents back. The contents tell whether it is still the file that was
    /// changed. Its rules and attributes stay as they are now.
    pub(super) fn undo(&mut self, past: &Past) -> anyhow::Result<()> {
        let name = decode(&self.name)?;
        let shown = self.parent.path.join(&name);
        let changed = || format!("“{}” changed since. It was left as it is", shown.display());
        let dir = self.parent.open()?;
        let current = look(&dir, &name)?.with_context(changed)?;
        ensure!(is_regular(current), changed());
        let mut new = dir.0.read_file(&name).with_context(changed)?;
        let now = hash(&mut new)?;
        if now == self.patch.old {
            // The program died before the new file got its name, or Undo died before saying so.
            self.restored = Some(Proof::capture(current)?);
            return Ok(());
        }
        ensure!(now == self.patch.new, changed());
        require_changeable(&shown, &dir, &name, current)?;
        let modified = self
            .original
            .modified_time()
            .context("Its date is unknown")?;
        staged(&dir, |stage, item| {
            let mut file = copy_in(&dir, &name, current, stage, item)?;
            let mut kept =
                File::open(self.kept_in(past)?).context("The old contents are missing")?;
            file.set_len(0)?;
            file.rewind()?;
            self.patch.rebuild(&mut new, &mut kept, &mut file)?;
            ensure!(
                hash(&mut file)? == self.patch.old,
                "The old contents couldn't be put together. Nothing was changed"
            );
            file.sync_all()?;
            drop((new, file));
            swap(&dir, &name, current, stage, item, Some(modified))?;
            crash(Point::AfterSwap)
        })?;
        let back = look(&dir, &name)?.context("It changed right after it was put back")?;
        self.restored = Some(Proof::capture(back)?);
        Ok(())
    }

    /// The kept bytes are of no more use once Undo is recorded.
    pub(super) fn forget(&self, past: &Past) {
        if let Ok(kept) = self.kept_in(past) {
            let _ = fs::remove_file(kept);
        }
    }

    fn kept_in(&self, past: &Past) -> anyhow::Result<PathBuf> {
        let name: OsString = decode(&self.kept)?;
        ensure!(
            Path::new(&name).file_name() == Some(&name),
            "The Undo journal is damaged"
        );
        Ok(past.directory.join(name))
    }
}

fn is_regular(stamp: RenameStamp) -> bool {
    !stamp.stamp.directory && stamp.reparse_tag.is_none()
}

fn require_changeable(
    path: &Path,
    dir: &Dir,
    name: &OsStr,
    stamp: RenameStamp,
) -> anyhow::Result<()> {
    ensure!(is_regular(stamp), "It isn't a regular file");
    ensure!(!stamp.stamp.is_read_only_file(), "It is read-only");
    ensure!(
        dir.0.has_one_name(name)?,
        "It has other hard links, which would keep the old contents"
    );
    // Whoever may change the folder could replace the file, but not write to it. A server decides
    // that itself, when the file's rules are copied.
    ensure!(
        xx_winapi::volumes::is_remote(path) || xx_winapi::refusal::rights(path)?.change,
        "Its permissions don't let you change it"
    );
    Ok(())
}

/// A copy of `name` in the stage, with everything it has: dates, attributes, streams, owner and
/// permissions.
fn copy_in(
    dir: &Dir,
    name: &OsStr,
    expected: RenameStamp,
    stage: &Dir,
    item: &OsStr,
) -> anyhow::Result<File> {
    let copy = stage.copy_regular_from(dir, name, expected.stamp, item, |_| Ok(()))?;
    use xx_winapi::directory::copy::MetadataDifference::NamedStream;
    if let Some(NamedStream(lost)) =
        (copy.differences.iter()).find(|lost| matches!(lost, NamedStream(_)))
    {
        bail!("“{}” in it would be lost", lost.display());
    }
    let file = stage.0.edit_staged(item)?;
    (stage.0.take_rules_from(item, &dir.0, name))
        .context("Its owner and permissions can't be kept")?;
    Ok(file)
}

fn swap(
    dir: &Dir,
    name: &OsStr,
    expected: RenameStamp,
    stage: &Dir,
    item: &OsStr,
    modified: Option<SystemTime>,
) -> anyhow::Result<()> {
    if let Some(modified) = modified {
        stage.0.date_staged(item, modified)?;
    }
    let ready = stage.open_entry(item)?.stamp()?;
    (dir.0)
        .replace_from(&stage.0, item, ready, name, expected.stamp)
        .context("It couldn't be replaced, and was left as it is")?;
    dir.flush_namespace()?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Point {
    BeforeSwap,
    AfterSwap,
}

#[cfg(test)]
thread_local! {
    static CRASH: std::cell::Cell<Option<Point>> = const { std::cell::Cell::new(None) };
}

/// Stop as if the program had died here, in tests.
fn crash(_point: Point) -> anyhow::Result<()> {
    #[cfg(test)]
    if CRASH.get() == Some(_point) {
        CRASH.set(None);
        return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
    }
    Ok(())
}

fn crashed(error: &anyhow::Error) -> bool {
    cfg!(test)
        && (error.downcast_ref::<std::io::Error>())
            .is_some_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
}

#[cfg(test)]
mod tests;
