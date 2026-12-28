//! What a conversion replaces or recycles can be undone, on Windows. The tests use the runner's
//! own Recycle Bin, and put everything back or leave it there.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use xx_ops::windows::{Dir, trash::Trash};
use xx_ops::{ItemId, TrashSnapshot, UndoHistory};

struct Place {
    _temp: tempfile::TempDir,
    folder: PathBuf,
    history: UndoHistory,
}

impl Place {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = xx_core::paths::canonicalize(temp.path()).unwrap();
        let folder = root.join("work");
        fs::create_dir_all(folder.join(".xxpart-test")).unwrap();
        Self {
            history: UndoHistory::new(root.join("jobs")),
            folder,
            _temp: temp,
        }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.folder.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn dirs(&self) -> (Dir, Dir) {
        let folder = Dir::open_absolute(&self.folder).unwrap();
        let stage = folder.open_dir(OsStr::new(".xxpart-test")).unwrap();
        (folder, stage)
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

const ENCODED: &str = "encoded.webp";

#[test]
fn a_replaced_file_and_the_recycled_source_come_back_in_one_step() {
    let place = Place::new();
    let old = place.write("photo.webp", "old");
    let source = place.write("photo.png", "source");
    place.write(".xxpart-test\\encoded.webp", "new");
    let (folder, stage) = place.dirs();
    assert!(
        TrashSnapshot::overwrite(&place.folder.join("none"), &folder)
            .unwrap()
            .is_none()
    );
    let target = TrashSnapshot::overwrite(&old, &folder).unwrap().unwrap();
    assert_eq!(target.id(), ItemId::of(&old).unwrap());
    assert_ne!(target.id(), ItemId::of(&source).unwrap());
    let originals = [TrashSnapshot::file(&source).unwrap()];

    let mut undo = place.history.begin_conversion(Trash).unwrap();
    assert!(undo.journal().is_none());
    undo.replace(&stage, OsStr::new(ENCODED), &folder, &target)
        .unwrap();
    assert_eq!(read(&old), "new");
    undo.trash_originals(&originals).unwrap();
    assert!(!source.exists());
    let journal = undo.journal().unwrap().to_owned();
    // Undo leaves it alone while it runs.
    assert_eq!(place.history.undo(&Trash).unwrap(), None);
    drop(undo);
    let undone = place.history.undo_if_latest(&Trash, &journal);
    assert_eq!(undone.unwrap(), Some(3));
    assert_eq!((read(&old), read(&source)), ("old".into(), "source".into()));
    assert_eq!(place.history.undo(&Trash).unwrap(), None);
    // And again.
    assert_eq!(place.history.redo(&Trash).unwrap(), Some(3));
    assert_eq!(read(&old), "new");
    assert!(!source.exists());
}

#[test]
fn a_file_that_changed_is_not_replaced_and_a_failed_step_puts_it_back() {
    let place = Place::new();
    let old = place.write("clip.webp", "old");
    let staged = place.write(".xxpart-test\\encoded.webp", "new");
    let (folder, stage) = place.dirs();
    let target = TrashSnapshot::overwrite(&old, &folder).unwrap().unwrap();
    let mut undo = place.history.begin_conversion(Trash).unwrap();
    // Somebody writes to the new file, so that it can't be published.
    let writer = fs::File::options().write(true).open(&staged).unwrap();
    let error = undo
        .replace(&stage, OsStr::new(ENCODED), &folder, &target)
        .unwrap_err();
    assert!(error.to_string().contains("was restored"), "{error:#}");
    assert_eq!(read(&old), "old");
    assert!(undo.journal().is_none());
    drop(writer);

    fs::write(&old, "edited").unwrap();
    undo.replace(&stage, OsStr::new(ENCODED), &folder, &target)
        .unwrap_err();
    assert_eq!((read(&old), read(&staged)), ("edited".into(), "new".into()));
    drop(undo);
    assert_eq!(place.history.undo(&Trash).unwrap(), None);
}
