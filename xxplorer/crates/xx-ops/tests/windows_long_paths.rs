//! Paths longer than the 260 letters most Windows programs stop at (WIN-P01).
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

use xx_ops::archive::{
    self, Action, ArchiveJob, Format, MacMetadata, Placement, Progress, ReadOptions,
};
use xx_ops::{Job, JobControl, NoTrash, Transfer, Trash, UndoHistory, without_trash};

type Result<T = ()> = anyhow::Result<T>;

/// A folder below `folder` whose path has more than 400 letters.
fn deep(folder: &Path) -> Result<PathBuf> {
    let deep = (0..4).fold(folder.to_owned(), |at, level| {
        at.join(format!("{level} {}", "lång ".repeat(20).trim_end()))
    });
    fs::create_dir_all(&deep)?;
    assert!(deep.as_os_str().len() > 400);
    Ok(deep)
}

/// `Album` in `folder`, short itself and with a file far below.
fn album(folder: &Path) -> Result<PathBuf> {
    let album = folder.join("Album");
    fs::write(deep(&album)?.join("photo.jpg"), b"far below")?;
    Ok(album)
}

fn whole(album: &Path) -> Result {
    assert_eq!(fs::read(deep(album)?.join("photo.jpg"))?, b"far below");
    Ok(())
}

fn transfer(jobs: &Path, source: &Path, to: &Path, operation: Transfer) -> Result {
    let mut job = Job::create(jobs, &[source.to_owned()], to, operation, |_| Ok(()))?;
    let outcome = job.run(|_| Ok(()))?;
    match outcome.errors.first() {
        Some(error) => anyhow::bail!("{:#}", error.error),
        None => Ok(()),
    }
}

#[test]
fn copies_and_moves_go_far_down_and_come_back() -> Result {
    copy_and_move(tempfile::tempdir()?.path())
}

fn copy_and_move(f: &Path) -> Result {
    // On this computer, as the app has them.
    let own = tempfile::tempdir()?;
    let jobs = own.path().join("jobs");
    let to = deep(&f.join("to"))?;
    let album = album(f)?;
    let (history, trash) = (UndoHistory::new(&jobs), Trash::system(f));

    transfer(&jobs, &album, &to, Transfer::Copy)?;
    whole(&to.join("Album"))?;
    fs::remove_dir_all(to.join("Album"))?;

    transfer(&jobs, &album, &to, Transfer::Move)?;
    whole(&to.join("Album"))?;
    assert!(!album.exists());
    history.undo(&trash)?;
    whole(&album)?;
    assert_eq!(fs::read_dir(&to)?.count(), 0);

    let folder = deep(&album)?;
    let names = [(folder.join("photo.jpg"), "renamed.jpg".into())];
    let outcome = Job::rename(&jobs, &folder, &names, |_| Ok(()))?.run(|_| Ok(()))?;
    assert!(outcome.errors.is_empty());
    assert!(deep(&album)?.join("renamed.jpg").exists());
    Ok(())
}

#[test]
fn the_recycle_bin_takes_what_is_long_only_inside() -> Result {
    let f = tempfile::tempdir()?;
    let trash = Trash::system(f.path());
    let folder = album(f.path())?;
    assert!(without_trash(std::slice::from_ref(&folder)).is_empty());
    trash.put(&folder)?;
    assert!(!folder.exists());
    let entries = trash.entries()?;
    let entry = (entries.iter())
        .find(|entry| {
            // The folder for temporary files may be given by its short name.
            let of = |path: &Path| {
                path.parent()
                    .and_then(Path::file_name)
                    .map(ToOwned::to_owned)
            };
            (entry.original.as_ref()).is_some_and(|at| of(at) == of(&folder))
        })
        .context("it isn't in the bin")?;
    trash.restore(entry)?;
    whole(&folder)
}

#[test]
fn what_is_too_long_for_the_recycle_bin_is_offered_for_deleting() -> Result {
    let f = tempfile::tempdir()?;
    let trash = Trash::system(f.path());
    let file = deep(f.path())?.join("photo.jpg");
    fs::write(&file, b"kept until the answer")?;
    // As long as Explorer takes, but not with our folder in between.
    let letters = 250 - f.path().as_os_str().len() - 1;
    let nearly = f.path().join("n".repeat(letters));
    fs::write(&nearly, b"kept until the answer")?;
    let short = f.path().join("short.txt");
    fs::write(&short, b"recycled")?;
    let long = [file.clone(), nearly.clone()];
    // Whatever comes first, each is told apart.
    for paths in [
        [&file, &nearly, &short],
        [&nearly, &short, &file],
        [&short, &file, &nearly],
    ] {
        let mut without = without_trash(&paths.map(Clone::clone));
        without.sort();
        let mut expected = long.clone();
        expected.sort();
        assert_eq!(without, expected);
    }
    for path in &long {
        let error = trash.put(path).unwrap_err();
        assert!(error.is::<NoTrash>(), "{error:#}");
        assert_eq!(fs::read(path)?, b"kept until the answer");
        xx_ops::ErasePlan::prepare(path)?.run()?;
        assert!(!path.exists());
    }
    trash.put(&short)?;
    assert!(!short.exists());
    Ok(())
}

#[test]
fn archives_are_made_and_extracted_far_down() -> Result {
    make_and_extract(tempfile::tempdir()?.path())
}

fn make_and_extract(f: &Path) -> Result {
    // On this computer, as the app has them.
    let own = tempfile::tempdir()?;
    let jobs = own.path().join("jobs");
    let to = deep(&f.join("to"))?;
    let quiet = |_: Progress| Ok(());
    let run = |action: Action, out: &Path| -> Result<PathBuf> {
        let mut job = ArchiveJob::create(&jobs, &action, out)?;
        job.run_with(&ReadOptions::default(), &JobControl::default(), quiet)?;
        Ok(job.output_path())
    };
    for (format, name) in [
        (Format::Zip, "Album.zip"),
        (Format::TarZstd, "Album.tar.zst"),
    ] {
        let archive = to.join(name);
        let action = Action::Compress {
            sources: vec![album(f)?],
            format,
            mac: MacMetadata::Leave,
        };
        run(action, &archive).context("compressing")?;
        assert_eq!(
            archive::list(&archive, &JobControl::default())?
                .iter()
                .filter(|entry| entry.path.ends_with("photo.jpg"))
                .count(),
            1
        );
        let out = to.join(format!("from {name}"));
        let action = Action::Extract {
            source: archive,
            placement: Placement::Smart,
            only: Vec::new(),
        };
        let made = run(action, &out).context("extracting")?;
        let inside = made.join("Album");
        whole(if inside.exists() { &inside } else { &made })?;
    }
    Ok(())
}

/// Needs a folder on a network share, in `XXPLORER_TEST_SHARE`.
#[test]
#[ignore]
fn far_down_on_a_share() -> Result {
    let share = std::env::var_os("XXPLORER_TEST_SHARE").context("no share")?;
    let f = tempfile::tempdir_in(share)?;
    assert!(f.path().as_os_str().to_string_lossy().starts_with(r"\\"));
    copy_and_move(f.path()).context("copying")?;
    make_and_extract(f.path()).context("archives")
}
