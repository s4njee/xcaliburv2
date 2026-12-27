//! WIN-R02. Jobs, the undo history and the download list that xxplorer 0.1.0 left behind must
//! still load. The samples in `fixtures/0.1.0` were written by that release: copy this file into
//! its source and run it there with `XXPLORER_WRITE_SAMPLES=1`. Never write them again with newer
//! code. Windows had no such release, and keeps other records.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use xx_ops::archive::{Action, ArchiveJob, Format, MacMetadata, pending_archives};
use xx_ops::downloads::{Check, DownloadOptions, DownloadQueue, DownloadState, NewDownload};
use xx_ops::{
    AttributeJob, EntryAttributes, Job, OperationKind, Transfer, Trash, UndoHistory,
    pending_attribute_jobs, pending_jobs,
};

/// Where the samples' files were. Nothing is there when they are read.
const ROOT: &str = "/private/tmp/xxplorer-samples";

fn quiet<T>(_: T) -> std::io::Result<()> {
    Ok(())
}

/// A folder with copies of the samples in `name`. `write` gets a folder for the files and one
/// for the records.
fn sample(name: &str, write: impl FnOnce(&Path, &Path)) -> (tempfile::TempDir, PathBuf) {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/0.1.0")
        .join(name);
    if std::env::var_os("XXPLORER_WRITE_SAMPLES").is_some() {
        let files = Path::new(ROOT).join(name);
        fs::create_dir_all(&files).unwrap();
        fs::create_dir_all(&samples).unwrap();
        write(&files, &samples);
        fs::remove_dir_all(files).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("records");
    fs::create_dir(&copy).unwrap();
    for record in fs::read_dir(&samples).unwrap() {
        let record = record.unwrap();
        fs::copy(record.path(), copy.join(record.file_name())).unwrap();
    }
    (dir, copy)
}

#[test]
fn a_move_that_was_interrupted() {
    let (_dir, jobs) = sample("move", |files, jobs| {
        let target = files.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(files.join("Résumé.txt"), "one").unwrap();
        fs::write(files.join("雪.txt"), "two").unwrap();
        let sources = [files.join("Résumé.txt"), files.join("雪.txt")];
        let mut job = Job::create(jobs, &sources, &target, Transfer::Move, quiet).unwrap();
        job.skip(1).unwrap();
    });
    let pending = pending_jobs(&jobs);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].items, 2);
    assert_eq!(pending[0].destination, Path::new(ROOT).join("move/target"));
    let job = Job::open(&pending[0].journal).unwrap();
    assert_eq!(job.operation(), Transfer::Move);
    assert_eq!(job.item_count(), 2);
    let source = Path::new(ROOT).join("move/Résumé.txt");
    assert_eq!(job.item_source(0), Some(source));
}

#[test]
fn a_change_of_permissions_that_was_interrupted() {
    let (_dir, jobs) = sample("permissions", |files, jobs| {
        fs::write(files.join("one"), "1").unwrap();
        fs::set_permissions(files, fs::Permissions::from_mode(0o755)).unwrap();
        let before = EntryAttributes::from(&fs::symlink_metadata(files).unwrap());
        let edit = before.permission_edit(0o711);
        AttributeJob::create(jobs, files, before, edit).unwrap();
    });
    let pending = pending_attribute_jobs(&jobs);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].root, Path::new(ROOT).join("permissions"));
    assert_eq!((pending[0].done, pending[0].items), (0, 2));
    AttributeJob::open(&pending[0].journal).unwrap();
}

#[test]
fn an_archive_that_was_interrupted() {
    let (_dir, jobs) = sample("archive", |files, jobs| {
        fs::write(files.join("note.txt"), "note").unwrap();
        let action = Action::Compress {
            sources: vec![files.join("note.txt")],
            format: Format::Zip,
            mac: MacMetadata::Leave,
        };
        ArchiveJob::create(jobs, &action, &files.join("Résumé.zip")).unwrap();
    });
    let pending = pending_archives(&jobs);
    assert_eq!(pending.len(), 1);
    let output = Path::new(ROOT).join("archive/Résumé.zip");
    assert_eq!(pending[0].output, output);
    let job = ArchiveJob::open(&pending[0].journal).unwrap();
    assert_eq!(job.output_path(), output);
}

/// The last thing done is what Undo offers.
fn last(jobs: &Path) -> (OperationKind, usize, String) {
    let last = UndoHistory::new(jobs).last_operation().unwrap().unwrap();
    (last.kind, last.count, last.name.into_string().unwrap())
}

#[test]
fn a_finished_copy_can_be_undone() {
    let (_dir, jobs) = sample("copied", |files, jobs| {
        let target = files.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(files.join("雪.txt"), "two").unwrap();
        let sources = [files.join("雪.txt")];
        let mut job = Job::create(jobs, &sources, &target, Transfer::Copy, quiet).unwrap();
        assert_eq!(job.run(quiet).unwrap().completed, 1);
    });
    assert_eq!(last(&jobs), (OperationKind::Copy, 1, "雪.txt".into()));
}

#[test]
fn a_finished_rename_can_be_undone() {
    let (_dir, jobs) = sample("renamed", |files, jobs| {
        fs::write(files.join("old.txt"), "two").unwrap();
        let names = [(files.join("old.txt"), "new.txt".into())];
        let mut job = Job::rename(jobs, files, &names, quiet).unwrap();
        assert_eq!(job.run(quiet).unwrap().completed, 1);
    });
    assert_eq!(last(&jobs), (OperationKind::Rename, 1, "old.txt".into()));
}

#[test]
fn trashed_items_can_be_undone() {
    let (_dir, jobs) = sample("trashed", |files, jobs| {
        let items = [files.join("one"), files.join("two")];
        for item in &items {
            fs::write(item, "x").unwrap();
        }
        let trash = Trash::new(&files.join("data"));
        let (done, errors) = UndoHistory::new(jobs).trash(&trash, &items);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(done, 2);
    });
    assert_eq!(last(&jobs), (OperationKind::Trash, 2, "one".into()));
}

#[test]
fn downloads() {
    let database = "downloads.sqlite";
    let url = "https://host.invalid/film.mkv?part=1";
    let (_dir, records) = sample("downloads", |_, records| {
        let queue =
            DownloadQueue::open(&records.join(database), DownloadOptions::default()).unwrap();
        queue
            .add(vec![NewDownload {
                url: url.parse().unwrap(),
                folder: "/samples/雪".into(),
                name: Some("Résumé.mkv".into()),
                paused: true,
                streams: Some(2),
                check: Some(Check::Beside),
            }])
            .unwrap();
        queue.close(Duration::from_secs(5));
    });
    let queue = DownloadQueue::open(&records.join(database), DownloadOptions::default()).unwrap();
    let rows = queue.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].url, url);
    assert_eq!(rows[0].path(), Path::new("/samples/雪/Résumé.mkv"));
    assert_eq!(rows[0].state, DownloadState::Paused);
    queue.close(Duration::from_secs(5));
}
