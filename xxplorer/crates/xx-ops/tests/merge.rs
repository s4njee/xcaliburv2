//! Folder conflicts resolved by merging (plan §6.5 "Merge for folders").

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
