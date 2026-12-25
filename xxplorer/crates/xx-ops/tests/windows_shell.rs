//! What the shell calls on Windows: the Recycle Bin as a folder, deleting for good, renaming
//! and drafts.
#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use xx_ops::{ErasePlan, Job, JobControl, Trash, UndoHistory, erase_items, trash_items};

fn bin() -> Trash {
    Trash::system(Path::new(""))
}

/// What is in the Recycle Bin from `folder`.
fn from(folder: &Path) -> Vec<xx_ops::TrashEntry> {
    let mut entries = bin().entries().unwrap();
    entries.retain(|entry| {
        (entry.original.as_ref())
            .is_some_and(|at| at.parent().and_then(Path::file_name) == folder.file_name())
    });
    entries
}

#[test]
fn recycled_items_are_listed_put_back_and_deleted_one_by_one() {
    let folder = tempfile::tempdir().unwrap();
    let paths: Vec<PathBuf> = (["one.txt", "two.txt"].iter())
        .map(|name| folder.path().join(name))
        .collect();
    for path in &paths {
        fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
    }
    assert!(xx_ops::without_trash(&paths).is_empty());
    let jobs = tempfile::tempdir().unwrap();
    let history = UndoHistory::new(jobs.path());
    let mut told = Vec::new();
    let removed = trash_items(
        &history,
        &bin(),
        &paths,
        &JobControl::default(),
        &mut |at| told.push(at.items),
    );
    assert_eq!((removed.items, removed.errors.len()), (2, 0), "{removed:?}");
    assert_eq!(told, [0, 1]);

    let listed = from(folder.path());
    assert_eq!(listed.len(), 2);
    for entry in &listed {
        assert!(entry.path.exists(), "{entry:?}");
        assert_eq!(entry.deletion_date.len(), 19, "{entry:?}");
        let name = entry.original.as_ref().unwrap().file_name().unwrap();
        assert_eq!(fs::read(&entry.path).unwrap(), name.as_encoded_bytes());
    }
    let find = |name: &str| {
        let is = |path: &PathBuf| path.file_name().unwrap() == name;
        (listed.iter()).find(|entry| entry.original.as_ref().is_some_and(is))
    };
    bin().restore(find("one.txt").unwrap()).unwrap();
    assert_eq!(fs::read(&paths[0]).unwrap(), b"one.txt");
    bin().delete(find("two.txt").unwrap()).unwrap();
    assert!(from(folder.path()).is_empty());
    assert!(!paths[1].exists());
}

#[test]
fn an_item_is_never_put_back_over_another() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("file.txt");
    fs::write(&path, b"old").unwrap();
    bin().put(&path).unwrap();
    fs::write(&path, b"new").unwrap();
    let listed = from(folder.path());
    bin().restore(&listed[0]).unwrap_err();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    bin().delete(&from(folder.path())[0]).unwrap();
}

#[test]
fn read_only_files_are_counted_and_deleted_only_when_agreed() {
    let folder = tempfile::tempdir().unwrap();
    let inner = folder.path().join("Folder");
    fs::create_dir(&inner).unwrap();
    let kept = inner.join("kept.txt");
    fs::write(&kept, b"kept").unwrap();
    let mut permissions = fs::metadata(&kept).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&kept, permissions).unwrap();

    let plan = ErasePlan::prepare(&inner).unwrap();
    assert_eq!(plan.locked(), 1);
    plan.run().unwrap_err();
    assert_eq!(fs::read(&kept).unwrap(), b"kept");

    let mut entries = 0;
    let erase = |unlock, entries: &mut u64| {
        erase_items(
            std::slice::from_ref(&inner),
            unlock,
            &JobControl::default(),
            &mut |at| *entries = at.entries,
        )
    };
    let refused = erase(false, &mut entries);
    assert_eq!((refused.items, refused.errors.len()), (0, 1));
    let removed = erase(true, &mut entries);
    assert_eq!((removed.items, removed.errors.len()), (1, 0), "{removed:?}");
    assert!(!inner.exists());
}

#[test]
fn an_item_that_was_replaced_since_the_question_is_not_deleted() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("file.txt");
    fs::write(&path, b"asked about").unwrap();
    let plan = ErasePlan::prepare(&path).unwrap();
    fs::rename(&path, folder.path().join("aside.txt")).unwrap();
    fs::write(&path, b"another").unwrap();
    plan.run().unwrap_err();
    assert_eq!(fs::read(&path).unwrap(), b"another");
}

#[test]
fn a_rename_job_never_replaces_anything() {
    let folder = tempfile::tempdir().unwrap();
    let jobs = tempfile::tempdir().unwrap();
    let path = folder.path().join("old.txt");
    fs::write(&path, b"mine").unwrap();
    fs::write(folder.path().join("taken.txt"), b"theirs").unwrap();
    let rename = |name: &str| {
        let mapping = [(path.clone(), OsString::from(name))];
        let mut job = Job::rename(jobs.path(), folder.path(), &mapping, |_| Ok(())).unwrap();
        let errors = job.run(|_| Ok(())).unwrap().errors.len();
        if errors > 0 {
            job.discard().unwrap();
        }
        errors
    };
    assert_eq!(rename("taken.txt"), 1);
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert_eq!(
        fs::read(folder.path().join("taken.txt")).unwrap(),
        b"theirs"
    );
    assert_eq!(rename("new.txt"), 0);
    assert_eq!(fs::read(folder.path().join("new.txt")).unwrap(), b"mine");
}

#[test]
fn only_the_case_of_a_name_can_change() {
    let folder = tempfile::tempdir().unwrap();
    let jobs = tempfile::tempdir().unwrap();
    let path = folder.path().join("photo.JPG");
    fs::write(&path, b"mine").unwrap();
    let mapping = [(path, OsString::from("Photo.jpg"))];
    let mut job = Job::rename(jobs.path(), folder.path(), &mapping, |_| Ok(())).unwrap();
    let errors = job.run(|_| Ok(())).unwrap().errors;
    assert!(errors.is_empty(), "{errors:?}");
    let names: Vec<_> = (fs::read_dir(folder.path()).unwrap())
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["Photo.jpg"]);
}
