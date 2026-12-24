//! Shared by the tests that make backups.
#![allow(dead_code)]

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use xb_core::backup::{BackupSpec, Counters, Pace, Source, Warning, backup};
use xb_core::dedup::DedupIndex;
use xb_core::files_cache::FilesCache;
use xb_core::job::Silent;
use xb_core::scan::{InterimScanner, ScanOptions};
use xb_format::snapshot::{Config, Entry, EntryType, Location, Repository, Snapshot, Store};
use xb_store::LocalStore;

pub const TIME: &str = "2026-12-24T00:00:00Z";

pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

pub fn small_chunks() -> Config {
    let mut config = Config::plain(TIME).unwrap();
    config.chunking.min = 64 << 10;
    config.chunking.avg = 256 << 10;
    config.chunking.max = 1 << 20;
    config.chunking.threshold = 1 << 20;
    config.part_target_size = 16 << 20;
    config
}

pub fn open(dir: &Path, config: Config) -> Repository<LocalStore> {
    fs::create_dir_all(dir).unwrap();
    Repository::init(LocalStore::open(dir).unwrap(), config).unwrap()
}

/// The contents of `source`, at the top of the snapshot.
pub fn spec(source: &Path) -> BackupSpec {
    BackupSpec {
        sources: vec![Source {
            disk: source.to_owned(),
            tree: PathBuf::new(),
            from: None,
        }],
        time: TIME.into(),
        host: "test".into(),
        user: "tester".into(),
        tags: vec![],
        description: String::new(),
        parent: None,
        program: "tests".into(),
        scan: ScanOptions {
            threads: 3,
            ..ScanOptions::default()
        },
        numeric_ids: false,
        read_special: false,
        standalone: false,
        dry_run: false,
        pace: Pace::default(),
    }
}

pub struct Ran {
    pub snapshot: Snapshot,
    pub counters: Counters,
    pub warnings: Vec<Warning>,
}

pub fn run_spec<S: Store + Sync>(
    repo: &Repository<S>,
    spec: &BackupSpec,
    index: &mut dyn DedupIndex,
    cache: Option<&FilesCache>,
) -> Ran {
    let report = backup(
        repo,
        spec,
        &InterimScanner,
        cache,
        index,
        &mut Silent,
        &mut || Ok(()),
    )
    .unwrap();
    Ran {
        snapshot: report.snapshot.unwrap(),
        counters: report.counters,
        warnings: report.warnings,
    }
}

pub fn run<S: Store + Sync>(
    repo: &Repository<S>,
    source: &Path,
    index: &mut dyn DedupIndex,
    cache: Option<&FilesCache>,
) -> Ran {
    run_spec(repo, &spec(source), index, cache)
}

/// Rebuild a file's bytes using only the parts the snapshot lists.
pub fn content(repo: &Repository<LocalStore>, snapshot: &Snapshot, entry: &Entry) -> Vec<u8> {
    let mut out = Vec::new();
    match &entry.loc {
        Location::Whole { part, member } => {
            let part = snapshot.parts.iter().find(|p| &p.id == part).unwrap();
            let mut reader = repo.part_reader(part).unwrap();
            let row = reader
                .records()
                .iter()
                .find(|r| r.member == member.0)
                .unwrap()
                .clone();
            reader
                .read_at(row.header_offset, u64::MAX, &mut out)
                .unwrap();
        }
        Location::Chunks { chunks } => {
            for id in chunks {
                let name = Path::new(".xxb/c").join(id);
                let found = snapshot.parts.iter().find_map(|part| {
                    let reader = repo.part_reader(part).unwrap();
                    let row = reader.records().iter().find(|r| r.member == name)?.clone();
                    Some((reader, row))
                });
                let (mut reader, row) = found.expect("chunk is in a listed part");
                reader
                    .read_at(row.header_offset, u64::MAX, &mut out)
                    .unwrap();
            }
        }
    }
    out
}

/// Every manifest entry matches the tree on disk, and nothing is missing.
pub fn assert_matches_tree(repo: &Repository<LocalStore>, snapshot: &Snapshot, source: &Path) {
    let entries = repo.manifest(snapshot).unwrap();
    let mut seen = HashSet::new();
    for entry in &entries {
        let path = source.join(&entry.path.0);
        seen.insert(entry.path.0.clone());
        match entry.kind {
            EntryType::File => {
                assert_eq!(content(repo, snapshot, entry), fs::read(&path).unwrap());
            }
            EntryType::Dir => assert!(path.is_dir()),
            EntryType::Symlink => {
                assert_eq!(
                    entry.target.as_ref().unwrap().0,
                    fs::read_link(&path).unwrap()
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    let mut on_disk = HashSet::new();
    let mut stack = vec![source.to_owned()];
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(&dir).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() && !path.is_symlink() {
                stack.push(path.clone());
            }
            on_disk.insert(path.strip_prefix(source).unwrap().to_owned());
        }
    }
    assert_eq!(seen, on_disk);
}

pub fn tree(source: &Path) {
    fs::create_dir_all(source.join("docs/deep")).unwrap();
    fs::create_dir_all(source.join("media")).unwrap();
    fs::write(source.join("docs/a.txt"), b"alpha").unwrap();
    fs::write(source.join("docs/copy-of-a.txt"), b"alpha").unwrap();
    fs::write(source.join("docs/deep/b.txt"), b"beta").unwrap();
    fs::write(source.join("empty"), b"").unwrap();
    fs::write(source.join("media/big.bin"), noise(1, 6 << 20)).unwrap();
    fs::write(source.join("media/mid.bin"), noise(2, 900 << 10)).unwrap();
    symlink("docs/a.txt", source.join("link")).unwrap();
    symlink("docs/a.txt", source.join("docs/link2")).unwrap();
}
