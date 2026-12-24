//! Redo (V15): the last undone operation, done again if nothing it touches has changed.
#![cfg(unix)]

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

use xx_ops::{Job, JobProgress, LastOperation, OperationKind, Transfer, Trash, UndoHistory};

struct Fixture {
    _root: tempfile::TempDir,
    source: PathBuf,
    target: PathBuf,
    jobs: PathBuf,
    trash: Trash,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        Self {
            source,
            target,
            jobs: root.path().join("jobs"),
            trash: Trash::new(&root.path().join("data")),
            _root: root,
        }
    }

    fn transfer(&self, files: &[PathBuf], operation: Transfer, into: &std::path::Path) {
        let mut job = Job::create(&self.jobs, files, into, operation, quiet).unwrap();
        let report = job.run(quiet).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.completed, files.len());
    }

    fn history(&self) -> UndoHistory {
        UndoHistory::new(&self.jobs)
    }

    fn undo(&self) -> Option<usize> {
        self.history().undo(&self.trash).unwrap()
    }

    fn redo(&self) -> anyhow::Result<Option<usize>> {
        self.history().redo(&self.trash)
    }
}

fn quiet(_: JobProgress) -> std::io::Result<()> {
    Ok(())
}

#[test]
fn a_copied_folder_comes_back_with_what_was_in_it_and_undoes_again() {
    let f = Fixture::new();
    let folder = f.source.join("folder");
    fs::create_dir_all(folder.join("inner")).unwrap();
    fs::write(folder.join("inner/file"), b"data").unwrap();
    f.transfer(std::slice::from_ref(&folder), Transfer::Copy, &f.target);
    let copy = f.target.join("folder");
    assert_eq!(
        f.history().redo_operation().unwrap(),
        None,
        "nothing undone yet"
    );
    assert_eq!(f.undo(), Some(1));
    assert!(!copy.exists());
    assert_eq!(
        f.history().redo_operation().unwrap(),
        Some(LastOperation {
            kind: OperationKind::Copy,
            count: 1,
            name: "folder".into(),
        })
    );
    assert_eq!(f.redo().unwrap(), Some(1));
    assert_eq!(fs::read(copy.join("inner/file")).unwrap(), b"data");
    assert!(
        f.trash.entries().unwrap().is_empty(),
        "taken from the Trash"
    );
    assert_eq!(f.redo().unwrap(), None, "one Redo");
    // Undone again, as a copy, contents and all.
    assert_eq!(
        f.history().last_operation().unwrap().map(|last| last.kind),
        Some(OperationKind::Copy)
    );
    assert_eq!(f.undo(), Some(1));
    assert!(!copy.exists());
    assert!(folder.join("inner/file").exists(), "the original stays");
    assert_eq!(f.redo().unwrap(), Some(1), "and redone again");
    assert!(copy.join("inner/file").exists());
}

#[test]
fn a_move_and_a_rename_are_done_again() {
    let f = Fixture::new();
    let file = f.source.join("notes.txt");
    fs::write(&file, b"notes").unwrap();
    f.transfer(std::slice::from_ref(&file), Transfer::Move, &f.target);
    assert_eq!(f.undo(), Some(1));
    assert!(file.exists());
    assert_eq!(f.redo().unwrap(), Some(1));
    assert!(!file.exists());
    assert_eq!(fs::read(f.target.join("notes.txt")).unwrap(), b"notes");
    assert_eq!(f.undo(), Some(1), "the redone move is undone like any move");
    assert!(file.exists());

    let mut job = Job::rename(
        &f.jobs,
        &f.source,
        &[(file.clone(), "renamed.txt".into())],
        quiet,
    )
    .unwrap();
    assert!(job.run(quiet).unwrap().errors.is_empty());
    // A job keeps its journal locked while it is open.
    drop(job);
    assert_eq!(f.undo(), Some(1));
    assert_eq!(
        f.history().redo_operation().unwrap().map(|last| last.kind),
        Some(OperationKind::Rename)
    );
    assert_eq!(f.redo().unwrap(), Some(1));
    assert!(f.source.join("renamed.txt").exists());
    assert!(!file.exists());
}

#[test]
fn new_folders_and_the_trash_are_redone() {
    let f = Fixture::new();
    let folder = f
        .history()
        .make_folder(&f.source, OsStr::new("created"))
        .unwrap();
    assert_eq!(f.undo(), Some(1));
    assert!(!folder.exists());
    assert_eq!(f.redo().unwrap(), Some(1));
    assert!(folder.is_dir());

    let one = f.source.join("one");
    let two = f.source.join("two");
    fs::write(&one, b"1").unwrap();
    fs::write(&two, b"2").unwrap();
    assert_eq!(
        f.history().trash(&f.trash, &[one.clone(), two.clone()]).0,
        2
    );
    assert_eq!(f.undo(), Some(2));
    assert!(one.exists() && two.exists());
    assert_eq!(f.redo().unwrap(), Some(2));
    assert!(!one.exists() && !two.exists());
    assert_eq!(f.trash.entries().unwrap().len(), 2);
    assert_eq!(f.undo(), Some(2), "back out of the Trash");
    assert_eq!(fs::read(&one).unwrap(), b"1");
}

#[test]
fn a_move_into_a_new_folder_makes_the_folder_again() {
    let f = Fixture::new();
    let file = f.source.join("photo.jpg");
    fs::write(&file, b"jpeg").unwrap();
    let folder = f
        .history()
        .make_folder_for_items(&f.source, OsStr::new("New Folder With Items"))
        .unwrap();
    f.transfer(std::slice::from_ref(&file), Transfer::Move, &folder);
    assert_eq!(f.undo(), Some(1));
    assert!(file.exists());
    assert!(!folder.exists(), "the emptied folder went with it");
    assert_eq!(f.redo().unwrap(), Some(1));
    assert_eq!(fs::read(folder.join("photo.jpg")).unwrap(), b"jpeg");
    assert!(!file.exists());
    assert_eq!(f.undo(), Some(1));
    assert!(file.exists());
    assert!(!folder.exists(), "and goes again with the next Undo");
}

#[test]
fn a_changed_item_is_named_and_nothing_is_changed() {
    let f = Fixture::new();
    // The name a copy would come back to is taken.
    let file = f.source.join("report");
    fs::write(&file, b"report").unwrap();
    f.transfer(std::slice::from_ref(&file), Transfer::Copy, &f.target);
    assert_eq!(f.undo(), Some(1));
    fs::write(f.target.join("report"), b"someone else's").unwrap();
    let said = format!("{:#}", f.redo().unwrap_err());
    assert!(
        said.contains("Something named “report” is now in “target”"),
        "{said}"
    );
    assert_eq!(
        fs::read(f.target.join("report")).unwrap(),
        b"someone else's"
    );
    assert_eq!(
        f.trash.entries().unwrap().len(),
        1,
        "the copy stays in the Trash"
    );

    // An item brought back from the Trash was edited.
    let kept = f.source.join("kept");
    fs::write(&kept, b"kept").unwrap();
    assert_eq!(
        f.history().trash(&f.trash, std::slice::from_ref(&kept)).0,
        1
    );
    assert_eq!(f.undo(), Some(1));
    fs::write(&kept, b"edited since").unwrap();
    let said = format!("{:#}", f.redo().unwrap_err());
    assert!(
        said.contains("“kept” was changed or moved since the Undo"),
        "{said}"
    );
    assert_eq!(fs::read(&kept).unwrap(), b"edited since");

    // A moved-back item was moved away again.
    let moved = f.source.join("moved");
    fs::write(&moved, b"m").unwrap();
    f.transfer(std::slice::from_ref(&moved), Transfer::Move, &f.target);
    assert_eq!(f.undo(), Some(1));
    fs::rename(&moved, f.source.join("elsewhere")).unwrap();
    let said = format!("{:#}", f.redo().unwrap_err());
    assert!(
        said.contains("“moved” was changed or moved since the Undo"),
        "{said}"
    );
    assert!(!f.target.join("moved").exists());
}

#[test]
fn a_copy_emptied_from_the_trash_is_not_redone() {
    let f = Fixture::new();
    let file = f.source.join("draft");
    fs::write(&file, b"draft").unwrap();
    f.transfer(std::slice::from_ref(&file), Transfer::Copy, &f.target);
    assert_eq!(f.undo(), Some(1));
    for entry in f.trash.entries().unwrap() {
        f.trash.delete(&entry).unwrap();
    }
    let said = format!("{:#}", f.redo().unwrap_err());
    assert!(said.contains("“draft” is no longer in the Trash"), "{said}");
    assert!(!f.target.join("draft").exists());
}

#[test]
fn anything_done_after_the_undo_ends_redo() {
    let f = Fixture::new();
    let file = f.source.join("a");
    fs::write(&file, b"a").unwrap();
    f.transfer(std::slice::from_ref(&file), Transfer::Copy, &f.target);
    assert_eq!(f.undo(), Some(1));
    f.history()
        .make_folder(&f.source, OsStr::new("newer"))
        .unwrap();
    assert_eq!(f.history().redo_operation().unwrap(), None);
    assert_eq!(f.redo().unwrap(), None);
    assert!(!f.target.join("a").exists());
}

#[test]
fn only_the_last_undo_is_redone() {
    let f = Fixture::new();
    let first = f
        .history()
        .make_folder(&f.source, OsStr::new("first"))
        .unwrap();
    let second = f
        .history()
        .make_folder(&f.source, OsStr::new("second"))
        .unwrap();
    assert_eq!(f.undo(), Some(1));
    assert_eq!(f.undo(), Some(1));
    assert!(!first.exists() && !second.exists());
    assert_eq!(f.redo().unwrap(), Some(1));
    assert!(first.exists(), "the last undone");
    assert!(!second.exists());
    assert_eq!(f.redo().unwrap(), None);
}
