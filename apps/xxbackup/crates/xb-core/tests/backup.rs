mod common;

use common::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use xb_core::dedup::{MemoryIndex, load_snapshot};
use xb_core::files_cache::{FilesCache, Mode};
use xb_format::RepositoryIdentity;
use xb_format::snapshot::{Config, Repository};
use xb_store::LocalStore;

#[test]
fn backup_stores_a_tree_that_reads_back_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let mut index = MemoryIndex::default();
    let report = run(&repo, &source, &mut index, None);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.counters.files, 6);
    assert!(report.counters.new_chunks > 10);
    // Duplicate content and the two identical symlinks are stored once.
    assert!(report.counters.reused_members >= 3);
    assert_matches_tree(&repo, &report.snapshot, &source);
}

#[test]
fn second_backup_writes_no_parts_even_from_a_rebuilt_index() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let first = run(&repo, &source, &mut MemoryIndex::default(), None);
    assert!(first.counters.new_parts > 0);

    let mut index = MemoryIndex::default();
    load_snapshot(&mut index, &repo, &first.snapshot).unwrap();
    let second = run(&repo, &source, &mut index, None);
    assert_eq!(second.counters.new_parts, 0);
    assert_eq!(second.counters.new_bytes, 0);
    assert_eq!(second.counters.new_chunks, 0);
    assert_matches_tree(&repo, &second.snapshot, &source);
}

#[test]
fn moving_a_large_file_writes_no_data() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let mut index = MemoryIndex::default();
    run(&repo, &source, &mut index, None);

    fs::create_dir(source.join("moved")).unwrap();
    fs::rename(
        source.join("media/big.bin"),
        source.join("moved/renamed.bin"),
    )
    .unwrap();
    fs::rename(source.join("media/mid.bin"), source.join("moved/mid2.bin")).unwrap();
    let report = run(&repo, &source, &mut index, None);
    assert_eq!(report.counters.new_chunks, 0);
    assert_eq!(report.counters.new_bytes, 0, "{:?}", report.counters);
    assert_eq!(report.counters.new_parts, 0);
    assert_matches_tree(&repo, &report.snapshot, &source);
}

#[test]
fn inserting_one_byte_rewrites_at_most_two_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    let mut data = noise(7, 8 << 20);
    fs::write(source.join("big"), &data).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let mut index = MemoryIndex::default();
    let first = run(&repo, &source, &mut index, None);
    assert!(first.counters.new_chunks > 20);

    data.insert(0, 0xAB);
    fs::write(source.join("big"), &data).unwrap();
    let second = run(&repo, &source, &mut index, None);
    assert!(
        (1..=2).contains(&second.counters.new_chunks),
        "{:?}",
        second.counters
    );
    assert!(second.counters.reused_chunks > 20);
    assert_matches_tree(&repo, &second.snapshot, &source);
}

#[test]
fn parts_roll_over_and_entries_point_at_the_right_part() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir_all(source.join("d")).unwrap();
    let mut config = small_chunks();
    config.chunking.min = 512 << 10;
    config.chunking.avg = 2 << 20;
    config.chunking.max = 8 << 20;
    config.chunking.threshold = 8 << 20;
    for i in 0..6 {
        fs::write(source.join(format!("d/f{i}")), noise(100 + i, 7 << 20)).unwrap();
        fs::write(source.join(format!("small{i}")), format!("small {i}")).unwrap();
    }
    let repo = open(&dir.path().join("repo"), config);
    let report = run(&repo, &source, &mut MemoryIndex::default(), None);
    assert!(report.counters.new_parts >= 3, "{:?}", report.counters);
    assert_eq!(
        report.snapshot.parts.len() as u64,
        report.counters.new_parts
    );
    assert_matches_tree(&repo, &report.snapshot, &source);
}

#[test]
fn encrypted_repository_uses_keyed_ids_and_still_deduplicates() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let mut config = Config::encrypted(TIME, xb_format::snapshot::Compression::Zstd).unwrap();
    config.chunking = small_chunks().chunking;
    config.part_target_size = 16 << 20;
    fs::create_dir(dir.path().join("repo")).unwrap();
    let repo = Repository::init_with_identity(
        LocalStore::open(dir.path().join("repo")).unwrap(),
        config,
        RepositoryIdentity::generate(),
    )
    .unwrap();
    let mut index = MemoryIndex::default();
    let first = run(&repo, &source, &mut index, None);
    assert_matches_tree(&repo, &first.snapshot, &source);
    let second = run(&repo, &source, &mut index, None);
    assert_eq!(second.counters.new_parts, 0);
    assert_matches_tree(&repo, &second.snapshot, &source);
}

#[test]
fn files_cache_skips_unchanged_files_and_notices_changes() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let db = dir.path().join("files.db");
    let cache = FilesCache::open(&db, Mode::CtimeSizeInode).unwrap();
    // Entries touched within two seconds of the backup start are not cached.
    std::thread::sleep(Duration::from_millis(2100));
    let mut index = MemoryIndex::default();
    let first = run(&repo, &source, &mut index, Some(&cache));
    assert_eq!(first.counters.cache_unchanged, 0);

    // A new process: the index is rebuilt and the cache reopened.
    let mut index = MemoryIndex::default();
    load_snapshot(&mut index, &repo, &first.snapshot).unwrap();
    let cache = FilesCache::open(&db, Mode::CtimeSizeInode).unwrap();
    let second = run(&repo, &source, &mut index, Some(&cache));
    assert_eq!(second.counters.cache_unchanged, 6);
    assert_eq!(second.counters.new_parts, 0);
    assert_matches_tree(&repo, &second.snapshot, &source);

    // A rewrite is noticed, and the new content is stored and read back.
    fs::write(source.join("docs/a.txt"), b"alpha two").unwrap();
    let third = run(&repo, &source, &mut index, Some(&cache));
    assert_eq!(third.counters.cache_unchanged, 5);
    assert_matches_tree(&repo, &third.snapshot, &source);
}

#[test]
fn unreadable_and_special_files_become_warnings() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("ok"), b"fine").unwrap();
    let locked = source.join("locked");
    fs::write(&locked, b"secret").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let report = run(&repo, &source, &mut MemoryIndex::default(), None);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    let names: Vec<PathBuf> = repo
        .manifest(&report.snapshot)
        .unwrap()
        .into_iter()
        .map(|e| e.path.0)
        .collect();
    assert!(names.contains(&PathBuf::from("ok")));
    // Running as root reads the file anyway.
    if !names.contains(&PathBuf::from("locked")) {
        assert_eq!(report.warnings.len(), 1);
    }
}

fn listing(root: &Path) -> Vec<(PathBuf, Option<Vec<u8>>, Option<PathBuf>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for item in fs::read_dir(&dir).unwrap() {
            let path = item.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_owned();
            if path.is_symlink() {
                out.push((rel, None, Some(fs::read_link(&path).unwrap())));
            } else if path.is_dir() {
                stack.push(path);
                out.push((rel, None, None));
            } else {
                out.push((rel, Some(fs::read(&path).unwrap()), None));
            }
        }
    }
    out.sort();
    out
}

/// Restore a deduplicated snapshot, whose data lives in earlier parts, with
/// nothing but the kit and stock tools. Skipped where `b3sum` is missing.
#[test]
fn stock_tools_restore_a_deduplicated_snapshot() {
    use std::process::Command;
    if Command::new("b3sum").arg("--version").output().is_err() {
        eprintln!("b3sum is unavailable. Skipping the stock-tool restore.");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo_root = dir.path().join("repo");
    let repo = open(&repo_root, small_chunks());
    let mut index = MemoryIndex::default();
    run(&repo, &source, &mut index, None);
    fs::create_dir(source.join("moved")).unwrap();
    fs::rename(source.join("media/big.bin"), source.join("moved/big2.bin")).unwrap();
    fs::write(source.join("docs/new.txt"), b"added later").unwrap();
    let second = run(&repo, &source, &mut index, None);

    let kit = dir.path().join("kit");
    fs::create_dir(&kit).unwrap();
    tar::Archive::new(repo.restore_kit(&second.snapshot).unwrap())
        .unpack(&kit)
        .unwrap();
    let out = dir.path().join("restored");
    let result = Command::new("sh")
        .arg(kit.join("restore.sh"))
        .arg(&out)
        .current_dir(&repo_root)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(listing(&out), listing(&source));
}

/// With 30% of all calls failing, the repository is the same as without.
#[test]
fn a_backup_to_flaky_storage_is_complete() {
    use opendal::layers::{ChaosLayer, RetryLayer};
    use opendal::{Operator, services::Memory};
    use xb_store::RemoteStore;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    fs::write(source.join("large"), noise(77, 40 << 20)).unwrap();
    let wait = Duration::from_millis(1);
    let retry = RetryLayer::new()
        .with_min_delay(wait)
        .with_max_delay(wait)
        .with_max_times(40);
    let stored = |error: f64| {
        let operator = Operator::new(Memory::default())
            .unwrap()
            .layer(ChaosLayer::new(error));
        let store = RemoteStore::with_operator(operator)
            .unwrap()
            .with_retry(retry.clone());
        let repo = Repository::init(store, small_chunks()).unwrap();
        let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
        for part in &ran.snapshot.parts {
            repo.verify_part(part).unwrap();
        }
        let entries: Vec<_> = repo
            .manifest(&ran.snapshot)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.path, entry.size, entry.b3))
            .collect();
        assert!(entries.len() > 5);
        (entries, ran.counters.new_bytes, ran.counters.new_chunks)
    };
    assert!(stored(0.3) == stored(0.0));
}
