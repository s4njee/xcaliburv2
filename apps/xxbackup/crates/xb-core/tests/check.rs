//! `check` names each kind of damage.

mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xb_core::check::{Report, Subset, check};
use xb_core::dedup::MemoryIndex;
use xb_core::job::Silent;
use xb_core::repository::{Repository, open as open_repository};
use xb_format::snapshot::{Config, Snapshot};
use xb_store::{Backend, LocalStore};

fn made(root: &Path) -> (Repository, Vec<Snapshot>) {
    let source = root.join("src");
    tree(&source);
    fs::create_dir(root.join("repo")).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(root.join("repo")).unwrap());
    let mut config = Config::plain(TIME).unwrap();
    config.chunking = small_chunks().chunking;
    config.part_target_size = 16 << 20;
    let repo: Repository = xb_format::snapshot::Repository::init(store, config).unwrap();
    let mut index = MemoryIndex::default();
    let first = run(&repo, &source, &mut index, None).snapshot;
    fs::write(source.join("new"), noise(77, 2 << 20)).unwrap();
    let second = run(&repo, &source, &mut index, None).snapshot;
    (repo, vec![first, second])
}

fn look(repo: &Repository, read: bool) -> Report {
    check(repo, read.then_some(None), &mut Silent).unwrap()
}

#[test]
fn a_good_repository_has_no_problems() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _) = made(dir.path());
    let report = look(&repo, true);
    assert_eq!(report.problems, Vec::<String>::new());
    assert_eq!(report.snapshots, 2);
    assert!(report.parts >= 2);
    assert_eq!(report.read, report.parts);
    assert_eq!((report.unused_parts, report.incomplete), (0, 0));
    assert!(report.result().is_ok());

    // The shares together are everything, once.
    let share = |number| {
        let subset = Subset::Share { number, of: 3 };
        check(&repo, Some(Some(subset)), &mut Silent).unwrap().read
    };
    assert_eq!(share(1) + share(2) + share(3), report.parts);
    let subset = "1%".parse().unwrap();
    assert_eq!(
        check(&repo, Some(Some(subset)), &mut Silent).unwrap().read,
        1
    );
    for wrong in ["", "0/3", "4/3", "0%", "101%", "x%", "3"] {
        assert!(wrong.parse::<Subset>().is_err(), "{wrong}");
    }
}

#[test]
fn every_kind_of_damage_is_named() {
    /// Change an object, which is read-only.
    fn change(path: &Path, edit: impl FnOnce(&mut Vec<u8>)) {
        let mut bytes = fs::read(path).unwrap();
        edit(&mut bytes);
        fs::remove_file(path).unwrap();
        fs::write(path, bytes).unwrap();
    }
    type Damage = fn(&Path, &Path, &Path);
    // What is done, whether it takes reading the data to see it, and what the report says.
    let table: [(&str, Damage, bool, &str); 7] = [
        (
            "a flipped bit in a part",
            |part, _, _| {
                change(part, |b| {
                    let n = b.len() / 2;
                    b[n] ^= 1
                })
            },
            true,
            "parts/",
        ),
        (
            "a short part",
            |part, _, _| change(part, |b| b.truncate(b.len() - 1)),
            false,
            "parts/",
        ),
        (
            "a missing part",
            |part, _, _| fs::remove_file(part).unwrap(),
            false,
            "missing",
        ),
        (
            "a missing index",
            |_, index, _| fs::remove_file(index).unwrap(),
            false,
            "missing",
        ),
        (
            "a changed index",
            |_, index, _| {
                change(index, |b| {
                    let n = b.len() / 2;
                    b[n] ^= 1
                })
            },
            false,
            "parts/",
        ),
        (
            "a changed manifest",
            |_, _, snapshot| {
                let name = fs::read_dir(snapshot)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|path| path.to_str().unwrap().contains("manifest"))
                    .unwrap();
                change(&name, |b| {
                    let n = b.len() / 2;
                    b[n] ^= 1
                });
            },
            false,
            "manifest",
        ),
        (
            "a changed snapshot.json",
            |_, _, snapshot| {
                change(&snapshot.join("snapshot.json"), |b| b.truncate(b.len() / 2));
            },
            false,
            "snapshot ",
        ),
    ];
    for (name, damage, needs_data, says) in table {
        let dir = tempfile::tempdir().unwrap();
        let (_, snapshots) = made(dir.path());
        let root = dir.path().join("repo");
        let last = &snapshots[1];
        let part = last
            .parts
            .iter()
            .find(|part| !snapshots[0].parts.contains(part))
            .unwrap();
        let place = |key: String| -> PathBuf { root.join(key) };
        damage(
            &place(part.tar_key().unwrap()),
            &place(part.index_key().unwrap()),
            &root.join("snapshots").join(last.snapshot_id.as_str()),
        );
        let repo = open_repository(&root, xb_core::repository::Limits::default(), &mut |_| {
            Ok(None)
        })
        .unwrap();
        let quick = look(&repo, false);
        assert_eq!(
            quick.problems.is_empty(),
            needs_data,
            "{name}: {:?}",
            quick.problems
        );
        let full = look(&repo, true);
        assert!(
            full.problems.iter().any(|p| p.contains(says)),
            "{name}: {:?}",
            full.problems
        );
        assert!(full.result().is_err());
        // The other snapshot is fine, and nothing says otherwise.
        let first = snapshots[0].snapshot_id.as_str();
        assert!(
            !full.problems.iter().any(|p| p.contains(first)),
            "{name}: {:?}",
            full.problems
        );
    }
}

#[test]
fn storage_is_checked_without_the_key() {
    use xb_core::check::storage;
    use xb_format::RepositoryIdentity;
    use xb_format::snapshot::Compression;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let place = dir.path().join("repo");
    fs::create_dir(&place).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(&place).unwrap());
    let config = Config::encrypted(TIME, Compression::Auto).unwrap();
    let key = RepositoryIdentity::generate();
    let repo: Repository =
        xb_format::snapshot::Repository::init_with_identity(Arc::clone(&store), config, key)
            .unwrap();
    let mut index = MemoryIndex::default();
    let snapshot = run(&repo, &source, &mut index, None).snapshot;
    drop(repo);

    let look = || storage(&*store, None, &mut Silent).unwrap();
    let report = look();
    assert_eq!(report.problems, Vec::<String>::new());
    assert_eq!((report.snapshots, report.read), (1, report.parts));
    assert!(report.read_bytes > 0);

    let list = place
        .join("snapshots")
        .join(snapshot.snapshot_id.as_str())
        .join("parts.b3");
    let text = fs::read_to_string(&list).unwrap();
    let part = place.join(text.lines().next().unwrap().split_once("  ").unwrap().1);
    let good = fs::read(&part).unwrap();
    let mut bad = good.clone();
    bad[good.len() / 2] ^= 1;
    let put = |path: &Path, bytes: &[u8]| {
        let _ = fs::remove_file(path);
        fs::write(path, bytes).unwrap();
    };
    put(&part, &bad);
    assert!(look().problems[0].contains("does not have its checksum"));
    fs::remove_file(&part).unwrap();
    assert!(look().problems[0].contains("missing"));
    put(&part, &good);
    // A list that leads out of the repository is not followed.
    let digest = "0".repeat(64);
    put(
        &list,
        format!("{digest}  parts/../../{digest}\n").as_bytes(),
    );
    let problems = look().problems;
    assert!(problems[0].contains("a line is damaged"), "{problems:?}");
}
