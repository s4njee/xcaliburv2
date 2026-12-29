//! T-CLOUD-01 (WIN-P06): files that a cloud provider keeps, as OneDrive does with many people's
//! Documents. Renaming, moving and deleting them downloads nothing. What goes to the Recycle Bin must be
//! here.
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
    let job = Job::create(&f.jobs, &sources, to, how, |_| Ok(())).map_err(|e| format!("{e:#}"))?;
    finish(job)
}

fn copies(f: &Fixture) -> Result {
    transfer(f, "here.txt", &f.out, Transfer::Copy)?;
    assert_eq!(fs::read(f.out.join("here.txt"))?, b"here");
    assert_eq!(f.cloud.downloads(), 1);
    // What isn't here is refused before anything is written. xxplorer downloads it first.
    for (name, inside) in [("away.txt", "away.txt"), ("Album", "Album/song.txt")] {
        let error = transfer(f, name, &f.out, Transfer::Copy)
            .unwrap_err()
            .to_string();
        assert!(error.contains("online only"), "{error}");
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

#[test]
fn tagging_online_only_cloud_files_does_not_download_them() -> Result {
    let f = &fixture()?;
    let want = ["Rechnung".to_owned(), "für Tee".to_owned()];
    for name in ["away.txt", "here.txt", "Album"] {
        let path = f.root.join(name);
        assert!(xx_core::tags::read(&path).is_empty());
        xx_core::tags::write(&path, &want).map_err(|error| format!("{name}: {error}"))?;
        assert_eq!(xx_core::tags::read(&path), want, "{name}");
    }
    let names = [(f.root.join("away.txt"), OsString::from("far.txt"))];
    finish(Job::rename(&f.jobs, &f.root, &names, |_| Ok(()))?)?;
    assert_eq!(xx_core::tags::read(&f.root.join("far.txt")), want);
    assert_eq!(f.cloud.downloads(), 1);
    assert!(online_only(&f.root.join("far.txt")));
    transfer(f, "far.txt", &f.root.join("Album"), Transfer::Move)?;
    assert_eq!(xx_core::tags::read(&f.root.join("Album/far.txt")), want);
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
    f.cloud.file("Album/second.txt", b"second")?;
    f.cloud.folder("Album/Live")?;
    f.cloud.file("Album/Live/third.txt", b"third")?;
    let here = f.cloud.folder("Here")?;
    fs::write(here.join("own.txt"), b"own")?;
    f.cloud.folder("Empty")?;
    // The bin would hold only their names. xxplorer downloads them first.
    let paths = ["away.txt", "Album"].map(|name| f.root.join(name));
    let removed = trash_items(&history, &bin, &paths, &JobControl::default(), &mut |_| {});
    assert_eq!((removed.items, removed.errors.len()), (0, 2));
    for (path, error) in paths.iter().zip(&removed.errors) {
        assert!(format!("{error:#}").contains("online only"), "{error:#}");
        assert!(path.exists());
    }
    assert_eq!(f.cloud.downloads(), 1);
    for name in [
        "away.txt",
        "Album/song.txt",
        "Album/second.txt",
        "Album/Live/third.txt",
    ] {
        fs::read(f.root.join(name))?;
    }
    for name in ["here.txt", "away.txt", "Empty", "Here", "Album"] {
        let path = f.root.join(name);
        let paths = [path.clone()];
        let removed = trash_items(&history, &bin, &paths, &JobControl::default(), &mut |_| {});
        if let Some(error) = removed.errors.first() {
            return Err(format!("{name}: {error:#?}").into());
        }
        assert!(!path.exists());
        assert_eq!(history.undo(&bin)?, Some(1), "{name}");
        assert!(path.exists());
    }
    for (name, contents) in [
        ("here.txt", "here"),
        ("away.txt", "away"),
        ("Here/own.txt", "own"),
        ("Album/song.txt", "song"),
        ("Album/second.txt", "second"),
        ("Album/Live/third.txt", "third"),
    ] {
        assert_eq!(fs::read_to_string(f.root.join(name))?, contents, "{name}");
    }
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
