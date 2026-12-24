#![cfg(unix)]

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use xx_ops::{Job, JobProgress, OperationKind, Transfer, Trash, UndoHistory, pending_jobs};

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
        let jobs = root.path().join("jobs");
        let trash = Trash::new(&root.path().join("data"));
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        Self {
            _root: root,
            source,
            target,
            jobs,
            trash,
        }
    }

    fn transfer(&self, files: &[PathBuf], operation: Transfer) -> PathBuf {
        let mut job = Job::create(&self.jobs, files, &self.target, operation, quiet).unwrap();
        let report = job.run(quiet).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.completed, files.len());
        job.path().to_owned()
    }

    fn rename(&self, names: &[(&str, &str)]) {
        let mappings: Vec<_> = names
            .iter()
            .map(|(from, to)| (self.source.join(from), OsString::from(to)))
            .collect();
        let mut job = Job::rename(&self.jobs, &self.source, &mappings, quiet).unwrap();
        let report = job.run(quiet).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    fn history(&self) -> UndoHistory {
        UndoHistory::new(&self.jobs)
    }

    fn undo(&self) -> anyhow::Result<Option<usize>> {
        // Use a fresh reader each time so no in-memory state can account for success.
        self.history().undo(&self.trash)
    }
}

fn quiet(_: JobProgress) -> std::io::Result<()> {
    Ok(())
}

/// Create New ▸ Link to File or Folder… and Link to Location… (B11): published without
/// replacing anything, and undone like any new file.
#[test]
fn links_are_created_without_replacing_and_undo_like_new_files() {
    let f = Fixture::new();
    fs::write(f.source.join("real"), b"x").unwrap();
    let link = f
        .history()
        .make_link(&f.target, OsStr::new("shortcut"), &f.source.join("real"))
        .unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("real"));
    assert!(
        f.history()
            .make_link(&f.target, OsStr::new("shortcut"), Path::new("/elsewhere"))
            .is_err(),
        "an existing name is never replaced"
    );
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("real"));
    let desktop = f
        .history()
        .make_url_link(&f.target, OsStr::new("KDE"), "https://kde.org")
        .unwrap();
    assert_eq!(desktop.file_name().unwrap(), "KDE.desktop");
    let text = fs::read_to_string(&desktop).unwrap();
    assert!(text.contains("Type=Link\nURL=https://kde.org\n") && text.contains("Name=KDE\n"));
    assert!(
        f.history()
            .make_url_link(&f.target, OsStr::new("two\nlines"), "https://kde.org")
            .is_err()
    );
    assert_eq!(f.undo().unwrap(), Some(1));
    assert!(!desktop.exists());
    assert_eq!(f.undo().unwrap(), Some(1));
    assert!(
        fs::symlink_metadata(&link).is_err(),
        "the link went to Trash"
    );
    assert!(f.source.join("real").exists(), "its target is untouched");
}

/// V4: a broken link is pointed elsewhere as one step; Undo brings the old link back, Redo
/// repoints it again, and nothing but an unchanged link is repointed.
#[test]
fn a_link_is_repointed_as_one_step_that_undo_and_redo_take() {
    let f = Fixture::new();
    fs::write(f.source.join("new"), b"x").unwrap();
    let link = f.target.join("shortcut");
    std::os::unix::fs::symlink(f.source.join("gone"), &link).unwrap();
    f.history()
        .repoint_link(&f.trash, &link, &f.source.join("new"))
        .unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("new"));
    let last = f.history().last_operation().unwrap().unwrap();
    assert_eq!(last.kind, OperationKind::Link);
    assert_eq!(last.name, "shortcut");
    assert_eq!(f.undo().unwrap(), Some(2));
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("gone"));
    assert_eq!(f.history().redo(&f.trash).unwrap(), Some(2));
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("new"));
    let last = f.history().last_operation().unwrap().unwrap();
    assert_eq!(last.kind, OperationKind::Link, "still a link after Redo");
    assert!(f.source.join("new").exists(), "its target is untouched");
    // Not a link, or no target: nothing changes.
    let file = f.target.join("file");
    fs::write(&file, b"keep").unwrap();
    assert!(
        f.history()
            .repoint_link(&f.trash, &file, &f.source.join("new"))
            .is_err()
    );
    assert_eq!(fs::read(&file).unwrap(), b"keep");
    assert!(
        f.history()
            .repoint_link(&f.trash, &link, Path::new(""))
            .is_err()
    );
    assert_eq!(fs::read_link(&link).unwrap(), f.source.join("new"));
}

/// A finished job's own Undo (B17) only undoes that job, never something done after it.
#[test]
fn undo_if_latest_refuses_when_something_newer_was_done() {
    let f = Fixture::new();
    fs::write(f.source.join("first"), b"1").unwrap();
    fs::write(f.source.join("second"), b"2").unwrap();
    let first = f.transfer(&[f.source.join("first")], Transfer::Move);
    let second = f.transfer(&[f.source.join("second")], Transfer::Move);
    let error = f.history().undo_if_latest(&f.trash, &first).unwrap_err();
    assert!(format!("{error:#}").contains("newer"), "{error:#}");
    assert!(
        f.target.join("first").exists() && f.target.join("second").exists(),
        "untouched"
    );
    assert_eq!(
        f.history().undo_if_latest(&f.trash, &second).unwrap(),
        Some(1)
    );
    assert!(f.source.join("second").exists() && !f.target.join("second").exists());
    // Now the first move is the latest again, and its own Undo works.
    assert_eq!(
        f.history().undo_if_latest(&f.trash, &first).unwrap(),
        Some(1)
    );
    assert!(f.source.join("first").exists());
    assert_eq!(f.history().undo_if_latest(&f.trash, &first).unwrap(), None);
}

#[test]
fn undo_copy_preserves_sources_and_moves_byte_safe_copies_to_trash() {
    let f = Fixture::new();
    let name = if cfg!(target_os = "macos") {
        OsStr::new("entry-日本語")
    } else {
        OsStr::from_bytes(b"entry-\xff")
    };
    let source = f.source.join("folder");
    fs::create_dir(&source).unwrap();
    fs::write(source.join(name), b"source").unwrap();
    f.transfer(std::slice::from_ref(&source), Transfer::Copy);
    assert_eq!(f.undo().unwrap(), Some(1));
    assert_eq!(fs::read(source.join(name)).unwrap(), b"source");
    assert!(!f.target.join("folder").exists());
    let trash = f.trash.entries().unwrap();
    assert_eq!(trash[0].original, Some(f.target.join("folder")));
    assert_eq!(fs::read(trash[0].path.join(name)).unwrap(), b"source");
    assert_eq!(f.undo().unwrap(), None);
}

#[test]
fn undo_refuses_changed_nested_files_even_when_mtime_was_preserved() {
    let f = Fixture::new();
    let dir = f.source.join("folder");
    fs::create_dir_all(dir.join("nested")).unwrap();
    fs::write(dir.join("nested/file"), b"copy").unwrap();
    f.transfer(&[dir], Transfer::Copy);
    let path = f.target.join("folder/nested/file");
    let modified = path.metadata().unwrap().modified().unwrap();
    fs::write(&path, b"edit").unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    let err = f.undo().unwrap_err();
    assert!(format!("{err:#}").contains("changed"));
    assert_eq!(fs::read(path).unwrap(), b"edit");
    assert!(f.trash.entries().unwrap().is_empty());
}

#[test]
fn batch_rename_and_consecutive_rename_are_undone_in_dependency_order() {
    let f = Fixture::new();
    fs::write(f.source.join("a"), b"original a").unwrap();
    fs::write(f.source.join("b"), b"original b").unwrap();
    f.rename(&[("a", "b"), ("b", "c")]);
    f.rename(&[("b", "d")]);
    assert_eq!(f.undo().unwrap(), Some(1));
    assert_eq!(f.undo().unwrap(), Some(2));
    assert_eq!(fs::read(f.source.join("a")).unwrap(), b"original a");
    assert_eq!(fs::read(f.source.join("b")).unwrap(), b"original b");
    assert!(!f.source.join("c").exists());
    assert!(!f.source.join("d").exists());
    assert_eq!(f.undo().unwrap(), None);
}

#[test]
fn cross_device_undo_move_remains_retryable_and_never_replaces() {
    if !std::path::Path::new("/dev/shm").is_dir() {
        return;
    }
    let mut f = Fixture::new();
    let outside = tempfile::tempdir_in("/dev/shm").unwrap();
    use std::os::unix::fs::MetadataExt;
    if f.source.metadata().unwrap().dev() == outside.path().metadata().unwrap().dev() {
        return;
    }
    f.target = outside.path().to_owned();
    let source = f.source.join("original");
    fs::write(&source, b"data").unwrap();
    f.transfer(std::slice::from_ref(&source), Transfer::Move);
    fs::write(&source, b"unrelated").unwrap();
    assert!(f.undo().is_err());
    assert_eq!(fs::read(&source).unwrap(), b"unrelated");
    assert_eq!(fs::read(f.target.join("original")).unwrap(), b"data");
    assert!(
        pending_jobs(&f.jobs).is_empty(),
        "Undo retries through its parent history"
    );
    fs::rename(&source, f.source.join("independent")).unwrap();
    assert_eq!(f.undo().unwrap(), Some(1));
    assert_eq!(fs::read(&source).unwrap(), b"data");
    assert_eq!(
        fs::read(f.source.join("independent")).unwrap(),
        b"unrelated"
    );
    assert!(!f.target.join("original").exists());
}

#[test]
fn undo_mkdir_and_trash_use_one_durable_stack() {
    let f = Fixture::new();
    let folder = f
        .history()
        .make_folder(&f.source, OsStr::new("created"))
        .unwrap();
    assert_eq!(
        f.history().trash(&f.trash, std::slice::from_ref(&folder)).0,
        1
    );
    assert!(!folder.exists());
    assert_eq!(f.undo().unwrap(), Some(1));
    assert!(folder.is_dir());
    assert_eq!(f.undo().unwrap(), Some(1));
    assert!(!folder.exists());
    assert_eq!(f.undo().unwrap(), None);
}

#[test]
fn undo_trash_refuses_an_occupied_or_recreated_original_folder() {
    let f = Fixture::new();
    let dir = f.source.join("container");
    fs::create_dir(&dir).unwrap();
    let original = dir.join("item");
    fs::write(&original, b"data").unwrap();
    assert_eq!(
        f.history()
            .trash(&f.trash, std::slice::from_ref(&original))
            .0,
        1
    );
    fs::write(&original, b"unrelated").unwrap();
    assert!(f.undo().is_err());
    assert_eq!(fs::read(&original).unwrap(), b"unrelated");
    fs::rename(&dir, f.source.join("renamed")).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(f.undo().is_err());
    assert!(!original.exists());
    assert_eq!(
        fs::read(&f.trash.entries().unwrap()[0].path).unwrap(),
        b"data"
    );
}

#[test]
fn undo_of_created_folder_never_removes_new_contents() {
    let f = Fixture::new();
    let folder = f
        .history()
        .make_folder(&f.source, OsStr::new("folder"))
        .unwrap();
    let user_file = folder.join("independent");
    fs::write(&user_file, b"protect").unwrap();
    assert!(f.undo().is_err());
    assert_eq!(fs::read(user_file).unwrap(), b"protect");
    assert!(f.trash.entries().unwrap().is_empty());
}

#[test]
fn overwrite_does_not_create_an_inverse() {
    let f = Fixture::new();
    let source = f.source.join("item");
    fs::write(&source, b"new").unwrap();
    fs::write(f.target.join("item"), b"old").unwrap();
    let mut job = Job::create(&f.jobs, &[source], &f.target, Transfer::Copy, quiet).unwrap();
    let report = job.run(quiet).unwrap();
    job.overwrite(
        report.errors[0]
            .conflict_details
            .unwrap()
            .overwrite
            .unwrap(),
    )
    .unwrap();
    assert_eq!(job.run(quiet).unwrap().completed, 1);
    drop(job);
    assert_eq!(f.undo().unwrap(), None);
    assert_eq!(fs::read(f.target.join("item")).unwrap(), b"new");
}

#[test]
fn the_last_operation_is_the_one_undo_takes_back() {
    let f = Fixture::new();
    let history = UndoHistory::new(&f.jobs);
    let last = || {
        let last = history.last_operation().unwrap()?;
        Some((last.kind, last.count, last.name))
    };
    assert_eq!(last(), None);
    let (one, two) = (
        f.source.join("one"),
        f.source.join(OsStr::from_bytes(b"two\xff")),
    );
    fs::write(&one, b"1").unwrap();
    // A Mac's disk refuses names that aren't UTF-8.
    let two = if fs::write(&two, b"2").is_ok() {
        two
    } else {
        fs::write(f.source.join("two"), b"2").unwrap();
        f.source.join("two")
    };

    f.transfer(&[two.clone(), one.clone()], Transfer::Copy);
    let name = two.file_name().unwrap().to_owned();
    let copied = Some((OperationKind::Copy, 2, name));
    assert_eq!(last(), copied);
    f.rename(&[("one", "uno")]);
    assert_eq!(last(), Some((OperationKind::Rename, 1, "one".into())));
    history.make_folder(&f.source, OsStr::new("new")).unwrap();
    assert_eq!(last(), Some((OperationKind::Create, 1, "new".into())));
    let (trashed, errors) = history.trash(&f.trash, &[f.source.join("uno")]);
    assert_eq!((trashed, errors.len()), (1, 0));
    assert_eq!(last(), Some((OperationKind::Trash, 1, "uno".into())));

    // Asking changed nothing, and each Undo moves on to the one before it.
    for kind in [
        OperationKind::Trash,
        OperationKind::Create,
        OperationKind::Rename,
    ] {
        assert_eq!(last().unwrap().0, kind);
        assert_eq!(history.undo(&f.trash).unwrap(), Some(1));
    }
    assert_eq!(last(), copied);
    assert_eq!(history.undo(&f.trash).unwrap(), Some(2));
    assert_eq!(last(), None);
}

#[test]
fn a_running_job_is_never_the_last_operation() {
    let f = Fixture::new();
    let history = UndoHistory::new(&f.jobs);
    fs::write(f.source.join("done"), b"1").unwrap();
    fs::write(f.source.join("running"), b"2").unwrap();
    f.transfer(&[f.source.join("done")], Transfer::Copy);
    let files = [f.source.join("running")];
    let job = Job::create(&f.jobs, &files, &f.target, Transfer::Move, quiet).unwrap();
    assert_eq!(history.last_operation().unwrap().unwrap().name, "done");
    drop(job);
    // Interrupted before it did anything: still nothing to take back.
    assert_eq!(history.last_operation().unwrap().unwrap().name, "done");
}
