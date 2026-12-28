//! RES-2 and RES-3: the catalog of files gives what the manifests say.

mod common;

use common::*;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use xb_core::browse::*;
use xb_core::dedup::MemoryIndex;
use xb_core::repository::{Caches, Repository};
use xb_core::select::Patterns;
use xb_core::snapshots::{Summary, list};
use xb_format::snapshot::{Config, EntryType};
use xb_store::{Backend, LocalStore};

struct Place {
    dir: tempfile::TempDir,
    repo: Repository,
    caches: Caches,
    index: MemoryIndex,
    count: u32,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("repo")).unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir.path().join("repo")).unwrap());
        let repo =
            xb_format::snapshot::Repository::init(store, Config::plain(TIME).unwrap()).unwrap();
        let caches = Caches::new(Some(&dir.path().join("cache")), &repo.config().repo_id).unwrap();
        Self {
            dir,
            repo,
            caches,
            index: MemoryIndex::default(),
            count: 0,
        }
    }

    fn src(&self, name: &str) -> PathBuf {
        self.dir.path().join("src").join(name)
    }

    fn backup(&mut self, host: &str) -> String {
        self.count += 1;
        let mut spec = spec(&self.src(""));
        spec.time = format!("2026-07-25T00:{:02}:00Z", self.count);
        spec.host = host.into();
        let ran = run_spec(&self.repo, &spec, &mut self.index, None);
        ran.snapshot.snapshot_id.as_str().to_owned()
    }

    fn catalog(&self) -> (Catalog, Vec<Summary>) {
        let all = list(&self.repo, Some(&self.caches)).unwrap();
        let mut catalog = Catalog::open(Some(&self.caches)).unwrap();
        catalog
            .sync(&self.repo, &all, &all, &mut |_, _| ())
            .unwrap();
        (catalog, all)
    }

    /// What the manifest has: path, size and digest.
    fn manifest(&self, id: &str) -> Vec<(PathBuf, u64, Option<String>)> {
        let snapshot = self.repo.snapshot(&id.parse().unwrap()).unwrap().unwrap();
        let entries = self.repo.manifest(&snapshot).unwrap().into_iter();
        entries
            .map(|entry| {
                let file = matches!(entry.kind, EntryType::File | EntryType::Hardlink);
                let path = Path::new("/").join(entry.path.0);
                (path, entry.size, file.then_some(entry.b3))
            })
            .collect()
    }
}

fn listed(catalog: &Catalog, id: &str, path: &str, deep: bool) -> Vec<Node> {
    let mut nodes = Vec::new();
    catalog
        .list(id, Path::new(path), deep, &mut |node| {
            nodes.push(node);
            Ok(())
        })
        .unwrap();
    nodes
}

fn paths(nodes: &[Node]) -> Vec<&str> {
    nodes.iter().map(|n| n.path.0.to_str().unwrap()).collect()
}

fn assert_like_manifests(place: &Place, catalog: &Catalog, all: &[Summary]) {
    for snapshot in all {
        let nodes: Vec<_> = listed(catalog, &snapshot.id, "/", true)
            .into_iter()
            .map(|node| (node.path.0, node.size, node.b3.map(hex::encode)))
            .collect();
        assert_eq!(nodes, place.manifest(&snapshot.id));
    }
}

/// Files come, go, come back and change at random, on two hosts, and
/// snapshots go. The catalog that saw it all says what a new one says.
#[test]
fn the_catalog_agrees_with_the_manifests() {
    let mut place = Place::new();
    let mut random = noise(7, 4000).into_iter().map(usize::from);
    let names = ["a", "a-b", "a.d/x", "a.d/y", "b/c/d", "b/c0", "b", "z"];
    for round in 0..24 {
        for _ in 0..3 {
            let path = place.src(names[random.next().unwrap() % names.len()]);
            match random.next().unwrap() % 3 {
                0 if path.is_dir() => fs::remove_dir_all(&path).unwrap(),
                0 if path.exists() => fs::remove_file(&path).unwrap(),
                _ => {
                    // Another entry may be in the way, which is fine.
                    let _ = fs::create_dir_all(path.parent().unwrap());
                    let _ = fs::write(&path, noise(random.next().unwrap() as u64, 20));
                }
            }
        }
        let host = ["one", "two"][random.next().unwrap() % 2];
        place.backup(host);
        if round % 3 == 0 {
            let (catalog, all) = place.catalog();
            assert_like_manifests(&place, &catalog, &all);
        }
        if round % 5 == 4 {
            let (_, all) = place.catalog();
            let gone = &all[random.next().unwrap() % all.len()].id;
            fs::remove_dir_all(place.dir.path().join("repo/snapshots").join(gone)).unwrap();
        }
    }
    let (catalog, all) = place.catalog();
    assert_like_manifests(&place, &catalog, &all);

    // Every version is found, with all the snapshots that have it.
    let query = Query::default();
    let mut found = BTreeMap::new();
    catalog
        .find(&all, &query, &mut |hit| {
            for id in hit.snapshots {
                let b3 = hit.node.b3.map(hex::encode);
                let entry = (hit.node.path.0.clone(), hit.node.size, b3);
                found.entry(id).or_insert_with(Vec::new).push(entry);
            }
            Ok(())
        })
        .unwrap();
    for snapshot in &all {
        let mut entries = found.remove(&snapshot.id).unwrap_or_default();
        entries.sort_by(|a, b| a.0.as_os_str().cmp(b.0.as_os_str()));
        assert_eq!(entries, place.manifest(&snapshot.id));
    }

    // A broken catalog is made again, and none is needed.
    drop(catalog);
    fs::write(place.caches.directory().join("files.db"), vec![7; 9000]).unwrap();
    let (catalog, all) = place.catalog();
    assert_like_manifests(&place, &catalog, &all);
    let mut catalog = Catalog::open(None).unwrap();
    catalog
        .sync(&place.repo, &all, &all[..1], &mut |_, _| ())
        .unwrap();
    assert_like_manifests(&place, &catalog, &all[..1]);
}

#[test]
fn a_directory_lists_what_is_in_it() {
    let mut place = Place::new();
    for name in ["a/x", "a/deep/y", "a-b", "a.txt", "a0"] {
        fs::create_dir_all(place.src(name).parent().unwrap()).unwrap();
        fs::write(place.src(name), name).unwrap();
    }
    let id = place.backup("one");
    let (catalog, _) = place.catalog();
    let at = |path, deep| {
        let nodes = listed(&catalog, &id, path, deep);
        paths(&nodes).join(" ")
    };
    assert_eq!(at("/", false), "/a /a-b /a.txt /a0");
    assert_eq!(at("/a", false), "/a/deep /a/x");
    assert_eq!(at("a//", true), "/a/deep /a/deep/y /a/x");
    assert_eq!(at("/a.txt", false), "/a.txt");
    assert!(
        catalog
            .list(&id, Path::new("/none"), false, &mut |_| Ok(()))
            .is_err()
    );
}

#[test]
fn a_scripted_change_set_gives_the_right_differences() {
    let mut place = Place::new();
    for name in [
        "same",
        "grows",
        "renamed",
        "gone/file",
        "mode",
        "becomes-dir",
    ] {
        fs::create_dir_all(place.src(name).parent().unwrap()).unwrap();
        fs::write(place.src(name), name).unwrap();
    }
    symlink("same", place.src("link")).unwrap();
    let old = place.backup("one");
    fs::write(place.src("grows"), "it is longer now").unwrap();
    fs::rename(place.src("renamed"), place.src("another")).unwrap();
    fs::remove_dir_all(place.src("gone")).unwrap();
    fs::set_permissions(place.src("mode"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(place.src("becomes-dir")).unwrap();
    fs::create_dir(place.src("becomes-dir")).unwrap();
    fs::write(place.src("becomes-dir/new"), "new").unwrap();
    fs::remove_file(place.src("link")).unwrap();
    symlink("grows", place.src("link")).unwrap();
    // Another chain, which makes no difference.
    let new = place.backup("two");
    let (catalog, _) = place.catalog();
    let between = |old: &str, new: &str, path: &str| {
        let mut all = Vec::new();
        catalog
            .diff(old, new, Path::new(path), &mut |difference| {
                let path = difference.path().to_str().unwrap().to_owned();
                all.push((path, difference.change));
                Ok(())
            })
            .unwrap();
        all
    };
    use Change::*;
    let expected = [
        ("/another", Added),
        ("/becomes-dir", Type),
        ("/becomes-dir/new", Added),
        ("/gone", Removed),
        ("/gone/file", Removed),
        ("/grows", Content),
        ("/link", Content),
        ("/mode", Metadata),
        ("/renamed", Removed),
    ]
    .map(|(path, change)| (path.to_owned(), change));
    assert_eq!(between(&old, &new, "/"), expected);
    assert_eq!(between(&old, &new, "/gone"), expected[3..5]);
    assert_eq!(between(&old, &old, "/"), []);
    let back = between(&new, &old, "/");
    assert_eq!(back[0], ("/another".to_owned(), Removed));
}

#[test]
fn queries_combine_name_type_size_and_time() {
    let mut place = Place::new();
    for (name, size) in [("a.odt", 10), ("dir.odt/b.txt", 2000), ("C.ODT", 30)] {
        fs::create_dir_all(place.src(name).parent().unwrap()).unwrap();
        fs::write(place.src(name), vec![1; size]).unwrap();
    }
    place.backup("one");
    let (catalog, all) = place.catalog();
    let found = |query: Query| {
        let mut nodes = Vec::new();
        catalog
            .find(&all, &query, &mut |hit| {
                nodes.push(hit.node);
                Ok(())
            })
            .unwrap();
        paths(&nodes).join(" ")
    };
    let named = |pattern, ignore_case| Query {
        patterns: Patterns::new([(pattern, ignore_case)]).unwrap(),
        ..Query::default()
    };
    // What is in a directory that matches does not match by that.
    assert_eq!(found(named("*.odt", false)), "/a.odt /dir.odt");
    assert_eq!(found(named("*.odt", true)), "/C.ODT /a.odt /dir.odt");
    assert_eq!(found(named("re:b.txt$", false)), "/dir.odt/b.txt");
    let files = Query {
        kind: Some(EntryType::File),
        ..named("*.odt", true)
    };
    assert_eq!(found(files), "/C.ODT /a.odt");
    let sizes = Query {
        min_size: Some(11),
        max_size: Some(2000),
        ..Query::default()
    };
    assert_eq!(found(sizes), "/C.ODT /dir.odt/b.txt");
    let old = Query {
        older: Some(0),
        ..Query::default()
    };
    assert_eq!(found(old), "");
    let digest = Query {
        b3: Some(*blake3::hash(&[1; 10]).as_bytes()),
        newer: Some(0),
        ..Query::default()
    };
    assert_eq!(found(digest), "/a.odt");
}

#[test]
fn a_search_has_each_file_once() {
    let mut place = Place::new();
    let write = |place: &Place, name: &str, text: &str| {
        fs::create_dir_all(place.src(name).parent().unwrap()).unwrap();
        fs::write(place.src(name), text).unwrap();
    };
    write(&place, "notes/Report.txt", "1");
    write(&place, "report (1).txt", "same");
    place.backup("here");
    write(&place, "notes/Report.txt", "22");
    place.backup("here");
    fs::remove_file(place.src("notes/Report.txt")).unwrap();
    place.backup("here");
    let (catalog, all) = place.catalog();
    let found = |text: &str, limit| {
        let query = Query::words(text).unwrap();
        let (hits, more) = catalog.search(&all, &query, limit).unwrap();
        let hits = hits.iter().map(|hit| {
            let path = hit.node.path.0.to_str().unwrap();
            format!("{path} {} {}", hit.versions, hit.snapshots)
        });
        (hits.collect::<Vec<_>>().join(", "), more)
    };
    let (notes, other) = ("/notes/Report.txt 2 2", "/report (1).txt 1 3");
    let both = format!("{notes}, {other}");
    assert_eq!(found("report", 9), (both.clone(), false));
    assert_eq!(found("REP*.txt", 2), (both, false));
    assert_eq!(found("report", 1), (notes.into(), true));
    // What is in a folder does not have its name.
    assert_eq!(found("notes", 9).0, "/notes 1 3");
    assert_eq!(found("notes/rep", 9).0, notes);
    assert_eq!(found("(1).", 9).0, other);
    let digest = blake3::hash(b"same").to_hex();
    assert_eq!(found(&digest, 9).0, other);
    let query = Query::words("notes/").unwrap();
    let (hits, _) = catalog.search(&all, &query, 9).unwrap();
    // As it was at last.
    assert_eq!((hits[0].node.size, &hits[0].newest.id), (2, &all[1].id));
}
