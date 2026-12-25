//! Folder conflicts resolved by merging (plan §6.5 "Merge for folders").

#![cfg(unix)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use xx_ops::{Job, JobProgress, Transfer};

fn quiet(_: JobProgress) -> io::Result<()> {
    Ok(())
}

fn tree(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let mut names: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for e in names {
            let rel = e.path().strip_prefix(base).unwrap().display().to_string();
            if e.file_type().unwrap().is_dir() {
                out.push(format!("{rel}/"));
                walk(base, &e.path(), out);
            } else {
                out.push(format!("{rel}={}", fs::read_to_string(e.path()).unwrap()));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

struct Fixture {
    _root: tempfile::TempDir,
    src: PathBuf,
    dst: PathBuf,
    jobs: PathBuf,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    let jobs = root.path().join("jobs");
    for d in [src.join("photos/2026"), dst.join("photos/2025")] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(src.join("photos/a.jpg"), "new a").unwrap();
    fs::write(src.join("photos/2026/b.jpg"), "b").unwrap();
    fs::write(src.join("photos/same.jpg"), "incoming").unwrap();
    fs::write(dst.join("photos/c.jpg"), "c").unwrap();
    fs::write(dst.join("photos/same.jpg"), "existing").unwrap();
    Fixture {
        _root: root,
        src,
        dst,
        jobs,
    }
}

/// Run a job, merge its single folder conflict, and run the child job. Returns the child's
/// outcome errors (the nested conflicts) and the emptied source folder, if any.
fn merge_once(f: &Fixture, op: Transfer) -> (usize, Option<PathBuf>) {
    let mut job = Job::create(&f.jobs, &[f.src.join("photos")], &f.dst, op, quiet).unwrap();
    let outcome = job.run(quiet).unwrap();
    assert_eq!(outcome.errors.len(), 1);
    let conflict = &outcome.errors[0];
    assert!(conflict.conflict);
    let request = job.merge(conflict.index).unwrap();
    assert_eq!(request.destination, f.dst.join("photos"));
    // The parent can finish now: the folder itself was skipped.
    let rest = job.run(quiet).unwrap();
    assert!(rest.errors.is_empty());
    assert_eq!(rest.skipped, 1);

    let mut child =
        Job::create(&f.jobs, &request.sources, &request.destination, op, quiet).unwrap();
    let outcome = child.run(quiet).unwrap();
    // same.jpg collides; the rest went in. Keep the existing one.
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].conflict);
    child.skip(outcome.errors[0].index).unwrap();
    assert!(child.run(quiet).unwrap().errors.is_empty());
    (outcome.completed, request.emptied_source)
}

#[test]
fn copy_merges_into_existing_folder() {
    let f = fixture();
    let (completed, emptied) = merge_once(&f, Transfer::Copy);
    assert_eq!(completed, 2, "a.jpg and 2026/ went in");
    assert_eq!(emptied, None);
    assert_eq!(
        tree(&f.dst),
        [
            "photos/",
            "photos/2025/",
            "photos/2026/",
            "photos/2026/b.jpg=b",
            "photos/a.jpg=new a",
            "photos/c.jpg=c",
            "photos/same.jpg=existing",
        ]
    );
    // Copy leaves the source alone.
    assert_eq!(tree(&f.src).len(), 5);
}

#[test]
fn move_merge_leaves_only_what_was_kept() {
    let f = fixture();
    let (_, emptied) = merge_once(&f, Transfer::Move);
    let emptied = emptied.expect("a move reports the folder to remove");
    assert_eq!(emptied, f.src.join("photos"));
    // The skipped conflict stays in the source, so the folder isn't empty and survives.
    assert_eq!(tree(&f.src), ["photos/", "photos/same.jpg=incoming"]);
    assert!(fs::remove_dir(&emptied).is_err());
    assert!(tree(&f.dst).contains(&"photos/a.jpg=new a".to_string()));
    assert!(tree(&f.dst).contains(&"photos/same.jpg=existing".to_string()));
}

#[test]
fn files_cannot_be_merged() {
    let f = fixture();
    fs::write(f.src.join("x.txt"), "1").unwrap();
    fs::write(f.dst.join("x.txt"), "2").unwrap();
    let mut job = Job::create(
        &f.jobs,
        &[f.src.join("x.txt")],
        &f.dst,
        Transfer::Copy,
        quiet,
    )
    .unwrap();
    let outcome = job.run(quiet).unwrap();
    assert!(job.merge(outcome.errors[0].index).is_err());
    // Refusing changed nothing: the conflict can still be skipped.
    job.skip(outcome.errors[0].index).unwrap();
    assert_eq!(fs::read_to_string(f.dst.join("x.txt")).unwrap(), "2");
}

/// V14: each conflict of one job answered its own way, with the job stopped after its first
/// replacement and picked up from its journal.
#[test]
fn mixed_answers_survive_an_interruption() {
    let f = fixture();
    for name in ["both", "keep", "new", "take"] {
        fs::write(f.src.join(name), "incoming").unwrap();
        if name != "new" {
            fs::write(f.dst.join(name), "existing").unwrap();
        }
    }
    let sources = ["both", "keep", "new", "photos", "take"].map(|name| f.src.join(name));
    let mut job = Job::create(&f.jobs, &sources, &f.dst, Transfer::Move, quiet).unwrap();
    let outcome = job.run(quiet).unwrap();
    assert_eq!((outcome.completed, outcome.errors.len()), (1, 4));
    let mut merged = None;
    for error in &outcome.errors {
        match error.source.file_name().unwrap().to_str().unwrap() {
            "both" => drop(job.keep_both(error.index).unwrap()),
            "keep" => job.skip(error.index).unwrap(),
            "photos" => merged = Some(job.merge(error.index).unwrap()),
            _ => {
                let details = error.conflict_details.unwrap();
                job.overwrite(details.overwrite.unwrap()).unwrap();
            }
        }
    }
    job.run(|event| match event {
        JobProgress::Published { .. } => Err(io::ErrorKind::Interrupted.into()),
        _ => Ok(()),
    })
    .unwrap_err();
    let journal = job.path().to_owned();
    drop(job);
    let outcome = Job::open(&journal).unwrap().run(quiet).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.skipped, 2, "the one kept and the merged folder");

    let read = |name: &str| fs::read_to_string(f.dst.join(name)).unwrap();
    assert_eq!(
        ["both", "both (2)", "keep", "new", "take"].map(read),
        ["existing", "incoming", "existing", "incoming", "incoming"]
    );
    // What wasn't taken is still where it was, the folder to merge included.
    let left: Vec<_> = tree(&f.src)
        .into_iter()
        .filter(|n| !n.contains('/'))
        .collect();
    assert_eq!(left, ["keep=incoming"]);
    assert_eq!(merged.unwrap().sources.len(), 3);
    assert!(f.src.join("photos/a.jpg").exists());
}

/// The emptied folder of a merged move is removed; Undo makes it again, also after an earlier
/// Undo stopped right after making it, and never puts anything into another folder there.
#[test]
fn undo_puts_moved_items_back_into_a_folder_made_again() {
    for there in ["nothing", "an empty folder", "someone's folder"] {
        let f = fixture();
        let photos = f.src.join("photos");
        let sources = ["a.jpg", "2026"].map(|name| photos.join(name));
        fs::remove_file(photos.join("same.jpg")).unwrap();
        let into = f.dst.join("photos");
        let mut job = Job::create(&f.jobs, &sources, &into, Transfer::Move, quiet).unwrap();
        assert!(job.run(quiet).unwrap().errors.is_empty());
        assert_eq!(job.item_source(0).as_deref(), Some(sources[0].as_path()));
        drop(job);
        // Made while the old folder is still there: Linux gives a new folder the number of one
        // that has just gone, which would make it the same folder to Undo.
        let someones = f._root.path().join("someone's");
        fs::create_dir_all(someones.join("photos")).unwrap();
        fs::remove_dir(&photos).unwrap();
        fs::remove_dir(&f.src).unwrap();
        let history = xx_ops::UndoHistory::new(f.jobs.clone());
        let trash = xx_ops::Trash::new(&f._root.path().join("data"));
        match there {
            "an empty folder" => fs::create_dir_all(&photos).unwrap(),
            "someone's folder" => {
                fs::rename(&someones, &f.src).unwrap();
                fs::write(photos.join("mine"), "mine").unwrap();
                assert!(history.undo(&trash).is_err());
                assert_eq!(tree(&f.src), ["photos/", "photos/mine=mine"]);
                assert!(into.join("a.jpg").exists() && into.join("2026/b.jpg").exists());
                continue;
            }
            _ => {}
        }
        assert_eq!(history.undo(&trash).unwrap(), Some(2), "{there}");
        assert_eq!(
            tree(&f.src),
            [
                "photos/",
                "photos/2026/",
                "photos/2026/b.jpg=b",
                "photos/a.jpg=new a"
            ]
        );
        assert_eq!(history.undo(&trash).unwrap(), None);
    }
}
