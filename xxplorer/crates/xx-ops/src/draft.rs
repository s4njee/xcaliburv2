//! Applying a draft (LAB-1): its steps, in order, each through the operation it would have
//! been without the draft, so each is checked, journalled and undoable as it always is.
//!
//! Before each step the draft is rewritten against the disk ([`Draft::applied`]) and saved, so
//! an Apply that stops (an error, a crash, a changed item) leaves exactly the steps still to do.
//! Every real item is checked to be the one that was drafted, by device and inode, right before
//! its step: a file put in its place since then stops the Apply there.

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use xx_core::draft::{Draft, Key, Step};

use crate::journal::Job;
use crate::report::JobProgress;
use crate::{Trash, UndoHistory};

/// How far an Apply got.
#[derive(Debug)]
pub struct Applied {
    /// Steps done (and gone from the draft).
    pub done: usize,
    /// Why it stopped before the end; the draft then holds what is left.
    pub error: Option<anyhow::Error>,
}

/// Apply `draft`'s steps, in order. `save` is told of the draft after each step, `stop` is
/// asked before each.
pub fn apply(
    draft: &mut Draft,
    job_dir: &Path,
    history: &UndoHistory,
    trash: &Trash,
    mut save: impl FnMut(&Draft),
    mut stop: impl FnMut(usize, usize) -> bool,
) -> Applied {
    let total = draft.steps().len();
    let mut done = 0;
    while let Some(step) = draft.steps().first().cloned() {
        if stop(done, total) {
            break;
        }
        if let Err(error) = apply_step(&step, draft, job_dir, history, trash) {
            return Applied {
                done,
                error: Some(error),
            };
        }
        draft.applied(1);
        save(draft);
        done += 1;
    }
    Applied { done, error: None }
}

fn apply_step(
    step: &Step,
    draft: &Draft,
    job_dir: &Path,
    history: &UndoHistory,
    trash: &Trash,
) -> anyhow::Result<()> {
    match step {
        Step::NewFolder { parent, name, .. } => {
            history.make_folder(real(parent)?, name)?;
        }
        Step::Put { item, parent, name } => {
            let path = real(item)?;
            same_item(draft, path)?;
            let mut job = Job::rename(
                job_dir,
                real(parent)?,
                &[(path.into(), name.clone())],
                quiet,
            )?;
            let outcome = job.run(quiet)?;
            if let Some(error) = outcome.errors.into_iter().next() {
                // Nothing of it happened: the draft keeps the step.
                let _ = job.discard();
                return Err(error.error);
            }
        }
        Step::Trash { item } => {
            let path = real(item)?;
            same_item(draft, path)?;
            let (_, errors) = history.trash(trash, &[path.to_path_buf()]);
            if let Some(error) = errors.into_iter().next() {
                return Err(error);
            }
        }
    }
    Ok(())
}

fn quiet(_: JobProgress) -> std::io::Result<()> {
    Ok(())
}

/// The path of an item that is on disk now; a folder the draft made is, once its own step ran.
fn real(key: &Key) -> anyhow::Result<&Path> {
    match key {
        Key::Real(path) => Ok(path),
        Key::New(_) => bail!("A new folder was used before it was made"),
    }
}

/// `path` is the item that was drafted, not something put in its place since.
fn same_item(draft: &Draft, path: &Path) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("“{name}” is gone"))?;
    if let Some((dev, ino)) = draft.id_of(path) {
        ensure!(
            (meta.dev(), meta.ino()) == (dev, ino),
            "“{name}” was replaced since it was drafted"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::fs;
    use std::path::PathBuf;

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        jobs: PathBuf,
        history: UndoHistory,
        trash: Trash,
    }

    fn fixture() -> Fixture {
        let temp = crate::test_tempdir();
        let root = temp.path().to_path_buf();
        for dir in ["inbox", "photos", "jobs", "data"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        for file in ["inbox/a.jpg", "inbox/b.jpg", "inbox/notes.txt"] {
            fs::write(root.join(file), file).unwrap();
        }
        Fixture {
            jobs: root.join("jobs"),
            history: UndoHistory::new(root.join("jobs")),
            trash: Trash::new(&root.join("data")),
            _temp: temp,
            root,
        }
    }

    fn run(f: &Fixture, draft: &mut Draft) -> (Applied, Vec<usize>) {
        let mut saved = Vec::new();
        let applied = apply(
            draft,
            &f.jobs,
            &f.history,
            &f.trash,
            |d| saved.push(d.steps().len()),
            |_, _| false,
        );
        (applied, saved)
    }

    #[test]
    fn apply_does_what_the_draft_showed() {
        let f = fixture();
        let (inbox, photos) = (f.root.join("inbox"), f.root.join("photos"));
        let mut draft = Draft::default();
        let trip = draft.new_folder(&inbox, OsStr::new("Trip")).unwrap();
        draft
            .move_into(&[inbox.join("a.jpg"), inbox.join("b.jpg")], &trip)
            .unwrap();
        draft
            .rename(&trip.join("a.jpg"), OsStr::new("sunset.jpg"))
            .unwrap();
        draft
            .move_into(std::slice::from_ref(&trip), &photos)
            .unwrap();
        draft.trash(&[inbox.join("notes.txt")]).unwrap();
        assert!(inbox.join("a.jpg").exists(), "a draft changes nothing");

        let (applied, saved) = run(&f, &mut draft);
        assert!(applied.error.is_none(), "{:?}", applied.error);
        assert_eq!(applied.done, 6);
        assert_eq!(saved, [5, 4, 3, 2, 1, 0], "saved after every step");
        assert!(draft.is_empty());
        let names = |dir: &Path| {
            let mut names: Vec<_> = fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        assert!(names(&inbox).is_empty());
        assert_eq!(names(&photos.join("Trip")), ["b.jpg", "sunset.jpg"]);
        assert_eq!(
            fs::read(photos.join("Trip/sunset.jpg")).unwrap(),
            b"inbox/a.jpg"
        );
        // Undo takes back the last step: each step is its own operation (LAB-1 finding).
        f.history.undo(&f.trash).unwrap();
        assert!(inbox.join("notes.txt").exists());
        assert!(photos.join("Trip").exists());
    }

    #[test]
    fn a_replaced_item_stops_the_apply_and_keeps_what_is_left() {
        let f = fixture();
        let inbox = f.root.join("inbox");
        let mut draft = Draft::default();
        draft
            .rename(&inbox.join("a.jpg"), OsStr::new("first.jpg"))
            .unwrap();
        draft
            .rename(&inbox.join("b.jpg"), OsStr::new("second.jpg"))
            .unwrap();
        draft.trash(&[inbox.join("notes.txt")]).unwrap();
        // Someone puts another b.jpg in its place.
        fs::rename(inbox.join("b.jpg"), f.root.join("b-old.jpg")).unwrap();
        fs::write(inbox.join("b.jpg"), "new").unwrap();

        let (applied, _) = run(&f, &mut draft);
        assert_eq!(applied.done, 1);
        let error = format!("{:#}", applied.error.unwrap());
        assert!(error.contains("replaced"), "{error}");
        assert!(inbox.join("first.jpg").exists());
        assert!(inbox.join("b.jpg").exists() && inbox.join("notes.txt").exists());
        assert_eq!(draft.steps().len(), 2, "what is left stays in the draft");
    }

    #[test]
    fn a_name_taken_since_stops_without_overwriting() {
        let f = fixture();
        let (inbox, photos) = (f.root.join("inbox"), f.root.join("photos"));
        let mut draft = Draft::default();
        draft.move_into(&[inbox.join("a.jpg")], &photos).unwrap();
        fs::write(photos.join("a.jpg"), "already here").unwrap();

        let (applied, _) = run(&f, &mut draft);
        assert_eq!(applied.done, 0);
        assert!(applied.error.is_some());
        assert_eq!(fs::read(photos.join("a.jpg")).unwrap(), b"already here");
        assert!(inbox.join("a.jpg").exists());
        assert_eq!(draft.steps().len(), 1);
    }

    #[test]
    fn an_apply_that_stopped_carries_on_from_the_saved_draft() {
        let f = fixture();
        let inbox = f.root.join("inbox");
        let mut draft = Draft::default();
        let keep = draft.new_folder(&inbox, OsStr::new("Keep")).unwrap();
        draft.move_into(&[inbox.join("a.jpg")], &keep).unwrap();
        draft.trash(&[inbox.join("b.jpg")]).unwrap();
        let mut saved = String::new();
        let applied = apply(
            &mut draft,
            &f.jobs,
            &f.history,
            &f.trash,
            |d| saved = d.to_json(),
            |done, _| done == 2,
        );
        assert_eq!((applied.done, applied.error.is_none()), (2, true));
        // Read back as after a restart.
        let mut draft = Draft::from_json(&saved).unwrap();
        assert_eq!(draft.steps().len(), 1);
        let (applied, _) = run(&f, &mut draft);
        assert_eq!(applied.done, 1);
        assert!(keep.join("a.jpg").exists() && !inbox.join("b.jpg").exists());
    }
}
