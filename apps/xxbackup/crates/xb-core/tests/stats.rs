//! RET-6 and BAK-11: the numbers are those that brute force finds.

mod common;

use common::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use xb_core::dedup::MemoryIndex;
use xb_core::dedup::disk::DiskIndex;
use xb_core::repository::Repository;
use xb_core::snapshots::list;
use xb_core::stats::{Totals, stats};
use xb_format::snapshot::EntryType;
use xb_store::{Backend, LocalStore};

fn repo(dir: &Path) -> Repository {
    fs::create_dir(dir).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir).unwrap());
    xb_format::snapshot::Repository::init(store, small_chunks()).unwrap()
}

/// The sizes of the objects of parts on disk.
fn stored(dir: &Path) -> u64 {
    let mut bytes = 0;
    let mut stack = vec![dir.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                bytes += entry.metadata().unwrap().len();
            }
        }
    }
    bytes
}

#[test]
fn statistics_match_brute_force() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    let place = dir.path().join("repo");
    tree(&source);
    fs::hard_link(source.join("media/mid.bin"), source.join("again")).unwrap();
    let repo = repo(&place);
    let mut index = MemoryIndex::default();
    let parts = place.join("parts");
    let mut sizes = Vec::new();
    for (minute, host) in ["one", "one", "two"].into_iter().enumerate() {
        let mut spec = spec(&source);
        spec.time = format!("2026-07-25T00:0{minute}:00Z");
        spec.host = host.into();
        run_spec(&repo, &spec, &mut index, None);
        sizes.push(stored(&parts));
        fs::write(source.join("new"), noise(90 + minute as u64, 700 << 10)).unwrap();
    }
    let snapshots = list(&repo, None).unwrap();
    let found = stats(&repo, &snapshots, &|_, _| ()).unwrap();

    let mut restored = Vec::new();
    let mut content = BTreeMap::new();
    for summary in &snapshots {
        let snapshot = repo
            .snapshot(&summary.id.parse().unwrap())
            .unwrap()
            .unwrap();
        let entries = repo.manifest(&snapshot).unwrap();
        let sizes = entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryType::File | EntryType::Hardlink));
        restored.push(sizes.map(|entry| entry.size).sum::<u64>());
        for part in &snapshot.parts {
            for record in repo.part_records(part).unwrap() {
                content.insert((part.id.clone(), record.member), record.length);
            }
        }
    }
    let expected = Totals {
        snapshots: 3,
        restore_bytes: restored.iter().sum(),
        content_bytes: content.values().sum(),
        stored_bytes: *sizes.last().unwrap(),
        parts: found.total.parts,
    };
    assert_eq!(found.total, expected);
    assert!(found.total.deduplication().unwrap() > 2.0);
    let grown: Vec<_> = found.history.iter().map(|at| at.stored_bytes).collect();
    assert_eq!(grown, sizes);
    assert_eq!(found.hosts["one"].snapshots, 2);
    assert_eq!(found.hosts["one"].stored_bytes, sizes[1]);
    assert_eq!(found.hosts["two"].restore_bytes, restored[2]);
    let none = stats(&repo, &[], &|_, _| ()).unwrap();
    assert_eq!(none.total.compression(), None);
}

#[test]
fn an_estimate_is_what_the_backup_then_does() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = repo(&dir.path().join("repo"));
    let index = || DiskIndex::open(&dir.path().join("index.db")).unwrap();
    for round in 0..3 {
        let mut estimate = spec(&source);
        estimate.time = format!("2026-07-25T00:0{round}:00Z");
        let real = estimate.clone();
        estimate.dry_run = true;
        let mut known = index();
        known.sync(&repo).unwrap();
        let guessed = xb_core::backup::backup(
            &repo,
            &estimate,
            &xb_core::scan::InterimScanner,
            None,
            &mut known,
            &mut xb_core::job::Silent,
            &mut || Ok(()),
        )
        .unwrap()
        .counters;
        drop(known);
        let mut known = index();
        known.sync(&repo).unwrap();
        let done = run_spec(&repo, &real, &mut known, None).counters;
        assert_eq!(guessed.new_bytes, done.new_bytes, "round {round}");
        assert_eq!(guessed.logical_bytes, done.logical_bytes);
        assert_eq!(guessed.read_bytes, done.read_bytes);
        assert_eq!(guessed.files, done.files);
        assert!(done.new_bytes > 0);
        // Small and large files change, and one gets a copy.
        let mut big = fs::read(source.join("media/big.bin")).unwrap();
        big[3 << 20] ^= 0xff;
        fs::write(source.join("media/big.bin"), &big).unwrap();
        fs::write(source.join(format!("copy{round}")), &big).unwrap();
        fs::write(source.join("docs/a.txt"), noise(round, 5000)).unwrap();
    }
}
