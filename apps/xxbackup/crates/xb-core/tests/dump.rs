//! RES-5: what a dump reads, and what it says when content is damaged.

mod common;

use common::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use xb_core::dedup::MemoryIndex;
use xb_core::dump::{Archive, dump, save};
use xb_core::job::Silent;
use xb_core::restore::RestoreOptions;
use xb_format::snapshot::{Location, Repository, Snapshot};
use xb_store::LocalStore;

struct Place {
    dir: tempfile::TempDir,
    repo: Repository<LocalStore>,
    snapshot: Snapshot,
}

fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    // Enough for several parts.
    fs::write(source.join("media/more.bin"), noise(3, 40 << 20)).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let snapshot = run(&repo, &source, &mut MemoryIndex::default(), None).snapshot;
    Place {
        dir,
        repo,
        snapshot,
    }
}

impl Place {
    fn dump(&self, path: &str, archive: Option<Archive>) -> (Vec<u8>, Result<(), String>) {
        let mut out = Vec::new();
        let path = Path::new(path);
        let result = dump(
            &self.repo,
            &self.snapshot,
            path,
            archive,
            &mut out,
            &mut Silent,
        );
        (out, result.map_err(|error| error.to_string()))
    }

    fn keep_only(&self, parts: &BTreeSet<String>) -> usize {
        let mut removed = 0;
        for part in &self.snapshot.parts {
            if !parts.contains(&part.id) {
                let key = part.tar_key_for(self.repo.config()).unwrap();
                fs::remove_file(self.dir.path().join("repo").join(key)).unwrap();
                removed += 1;
            }
        }
        removed
    }
}

#[test]
fn a_small_file_needs_only_its_own_part() {
    let place = place();
    let entries = place.repo.manifest(&place.snapshot).unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry.path.0 == Path::new("docs/deep/b.txt"))
        .unwrap();
    let Location::Whole { part, .. } = &entry.loc else {
        panic!("a small file is whole");
    };
    assert!(place.keep_only(&[part.clone()].into()) > 0);
    let (out, result) = place.dump("/docs/deep/b.txt", None);
    assert_eq!((out.as_slice(), result), (&b"beta"[..], Ok(())));
    assert!(place.dump("/", None).1.is_err());
}

#[test]
fn damaged_content_is_an_error_and_never_zeros() {
    let place = place();
    let whole = place.dump("/", None).0;
    let part = place.snapshot.parts.iter().max_by_key(|part| part.size);
    let key = part.unwrap().tar_key_for(place.repo.config()).unwrap();
    let file = place.dir.path().join("repo").join(key);
    let mut bytes = fs::read(&file).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::remove_file(&file).unwrap();
    fs::write(&file, bytes).unwrap();
    let (out, result) = place.dump("/", None);
    assert!(result.is_err());
    // It ends early, so that tar sees it too.
    assert!(out.len() < whole.len());
    let big = fs::read(place.dir.path().join("src/media/big.bin")).unwrap();
    let (out, result) = place.dump("/media/big.bin", None);
    assert!(big.starts_with(&out) && (result.is_err() || out == big));
}

#[test]
fn a_tar_has_every_entry_once_and_in_order() {
    let place = place();
    let (out, result) = place.dump("/docs", Some(Archive::Tar));
    result.unwrap();
    let mut archive = tar::Archive::new(out.as_slice());
    let names: Vec<_> = archive
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().path().unwrap().display().to_string())
        .collect();
    let names: Vec<_> = names
        .iter()
        .map(|name| name.trim_end_matches('/'))
        .collect();
    assert_eq!(
        names,
        ["a.txt", "copy-of-a.txt", "deep", "deep/b.txt", "link2"]
    );
}

#[test]
fn some_of_a_folder_is_saved_as_an_archive() {
    let place = place();
    let target = place.dir.path().join("some.tar");
    let options = |only: &[&str]| RestoreOptions {
        path: Some("/docs".into()),
        only: only.iter().map(|path| (*path).into()).collect(),
        ..RestoreOptions::default()
    };
    let save = |only: &[&str], archive| {
        let options = options(only);
        let to = target.as_path();
        let saved = save(
            &place.repo,
            &place.snapshot,
            &options,
            archive,
            to,
            &mut Silent,
        );
        saved.map_err(|error| error.to_string())
    };
    save(&["/docs/deep"], Some(Archive::Tar)).unwrap();
    let mut names = Vec::new();
    for entry in tar::Archive::new(fs::File::open(&target).unwrap())
        .entries()
        .unwrap()
    {
        names.push(entry.unwrap().path().unwrap().into_owned());
    }
    assert!(names.contains(&"deep/b.txt".into()), "{names:?}");
    assert!(
        names.iter().all(|name| name.starts_with("deep")),
        "{names:?}"
    );
    // What is there stays, and nothing half done is left behind.
    let before = fs::read(&target).unwrap();
    let error = save(&["/docs/deep"], Some(Archive::Tar)).unwrap_err();
    assert!(error.contains("exists already"), "{error}");
    assert_eq!(fs::read(&target).unwrap(), before);
    fs::remove_file(&target).unwrap();
    let count = || fs::read_dir(place.dir.path()).unwrap().count();
    let files = count();
    assert!(save(&["/docs/nothing"], Some(Archive::Tar)).is_err());
    assert_eq!(count(), files);
}
