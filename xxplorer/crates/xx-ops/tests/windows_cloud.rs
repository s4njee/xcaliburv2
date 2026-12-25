//! T-CLOUD-01 (WIN-P06): files that a cloud provider keeps, as OneDrive does with many people's
//! Documents. Renaming, moving and deleting them downloads nothing.
#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use xx_core::cloud::online_only;
use xx_ops::{Job, JobControl, Transfer, Trash, UndoHistory, erase_items, trash_items};
use xx_winapi::test_cloud::Cloud;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    // The connection ends before the folder goes.
    cloud: Cloud,
    root: PathBuf,
    out: PathBuf,
    jobs: PathBuf,
    _dir: tempfile::TempDir,
}

/// `away.txt` and `Album/song.txt` are online only, and `here.txt` was downloaded.
fn fixture() -> Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let [root, out, jobs] = ["cloud", "out", "jobs"].map(|name| dir.path().join(name));
    fs::create_dir(&root)?;
    fs::create_dir(&out)?;
    let cloud = Cloud::new(&root)?;
    let away = cloud.file("away.txt", b"away")?;
    let album = cloud.folder("Album")?;
    let song = cloud.file("Album/song.txt", b"song")?;
    let here = cloud.file("here.txt", b"here")?;
    assert_eq!(fs::read(&here)?, b"here");
    assert_eq!(cloud.downloads(), 1, "reading a file downloads it");
    assert!(online_only(&away) && online_only(&song));
    assert!(!online_only(&here) && !online_only(&album));
    Ok(Fixture {
        cloud,
        root,
        out,
        jobs,
        _dir: dir,
    })
}

fn finish(mut job: Job) -> Result {
    let outcome = job.run(|_| Ok(()))?;
    match outcome.errors.first() {
        Some(error) => Err(format!("{:#}", error.error).into()),
        None => Ok(()),
    }
}

fn transfer(f: &Fixture, name: &str, to: &Path, how: Transfer) -> Result {
    let sources = [f.root.join(name)];
    finish(Job::create(&f.jobs, &sources, to, how, |_| Ok(()))?)
}

fn copies(f: &Fixture) -> Result {
    transfer(f, "here.txt", &f.out, Transfer::Copy)?;
    assert_eq!(fs::read(f.out.join("here.txt"))?, b"here");
    assert_eq!(f.cloud.downloads(), 1);
    // What isn't here is refused before anything is written. xxplorer downloads it first.
    for (name, inside) in [("away.txt", "away.txt"), ("Album", "Album/song.txt")] {
        let error = transfer(f, name, &f.out, Transfer::Copy).unwrap_err();
        assert!(error.to_string().contains("online only"), "{error}");
        assert!(!f.out.join(name).exists());
        fs::read(f.root.join(inside))?;
        transfer(f, name, &f.out, Transfer::Copy)?;
    }
    assert_eq!(fs::read(f.out.join("away.txt"))?, b"away");
    assert_eq!(fs::read(f.out.join("Album/song.txt"))?, b"song");
    assert_eq!(f.cloud.downloads(), 3);
    Ok(())
}

fn copies_into(f: &Fixture) -> Result {
    let file = f.out.join("new.txt");
    fs::write(&file, b"new")?;
    for to in [f.root.clone(), f.root.join("Album")] {
        let sources = [file.clone()];
        finish(Job::create(&f.jobs, &sources, &to, Transfer::Copy, |_| {
            Ok(())
        })?)?;
        assert_eq!(fs::read(to.join("new.txt"))?, b"new");
    }
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn moves_inside(f: &Fixture) -> Result {
    transfer(f, "away.txt", &f.root.join("Album"), Transfer::Move)?;
    assert!(online_only(&f.root.join("Album/away.txt")));
    assert!(!f.root.join("away.txt").exists());
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn moves_out(f: &Fixture) -> Result {
    transfer(f, "here.txt", &f.out, Transfer::Move)?;
    assert_eq!(fs::read(f.out.join("here.txt"))?, b"here");
    transfer(f, "away.txt", &f.out, Transfer::Move)?;
    assert_eq!(fs::read(f.out.join("away.txt"))?, b"away");
    assert!(!f.root.join("away.txt").exists());
    Ok(())
}

fn renames(f: &Fixture) -> Result {
    for (from, to) in [("away.txt", "far.txt"), ("Album", "Songs")] {
        let names = [(f.root.join(from), OsString::from(to))];
        finish(Job::rename(&f.jobs, &f.root, &names, |_| Ok(()))?)?;
        assert!(f.root.join(to).exists() && !f.root.join(from).exists());
    }
    assert!(online_only(&f.root.join("far.txt")));
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

fn makes_folders(f: &Fixture) -> Result {
    let history = UndoHistory::new(&f.jobs);
    for parent in [f.root.clone(), f.root.join("Album")] {
        let made = history.make_folder(&parent, "New folder".as_ref())?;
        assert!(made.is_dir());
    }
    Ok(())
}

fn recycles(f: &Fixture) -> Result {
    let history = UndoHistory::new(&f.jobs);
    let bin = Trash::system(Path::new(""));
    let paths = ["here.txt", "away.txt", "Album"].map(|name| f.root.join(name));
    let control = JobControl::default();
    let removed = trash_items(&history, &bin, &paths, &control, &mut |_| {});
    if let Some(error) = removed.errors.first() {
        return Err(format!("{error:#?}").into());
    }
    assert_eq!(removed.items, 3);
    assert!(paths.iter().all(|path| !path.exists()));
    println!("downloads for the Recycle Bin: {}", f.cloud.downloads() - 1);
    assert_eq!(history.undo(&bin)?, Some(3));
    assert_eq!(fs::read(&paths[0])?, b"here");
    assert_eq!(fs::read(&paths[1])?, b"away");
    assert_eq!(fs::read(paths[2].join("song.txt"))?, b"song");
    Ok(())
}

fn deletes(f: &Fixture) -> Result {
    let paths = ["here.txt", "away.txt", "Album"].map(|name| f.root.join(name));
    let removed = erase_items(&paths, false, &JobControl::default(), &mut |_| {});
    if let Some(error) = removed.errors.first() {
        return Err(format!("{error:#?}").into());
    }
    assert!(paths.iter().all(|path| !path.exists()));
    assert_eq!(f.cloud.downloads(), 1);
    Ok(())
}

#[test]
fn cloud_files_are_handled_like_others() {
    type Step = fn(&Fixture) -> Result;
    let steps: [(&str, Step); 8] = [
        ("copies", copies),
        ("copies into", copies_into),
        ("moves inside", moves_inside),
        ("moves out", moves_out),
        ("renames", renames),
        ("makes folders", makes_folders),
        ("recycles", recycles),
        ("deletes", deletes),
    ];
    // Each in a folder of its own, and all of them even if one fails.
    let mut failed = Vec::new();
    for (name, step) in steps {
        let run = || {
            fixture()
                .and_then(|f| step(&f))
                .map_err(|e| format!("{e:?}"))
        };
        match std::panic::catch_unwind(run) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failed.push(format!("{name}: {error}")),
            Err(_) => failed.push(format!("{name}: see above")),
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
