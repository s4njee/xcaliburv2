mod common;

use common::{Ran, noise, run_spec, small_chunks, spec};
use std::fs;
use std::path::Path;
use xb_core::dedup::disk::DiskIndex;
use xb_core::dedup::{DedupIndex, Span};
use xb_format::snapshot::{PartRef, Repository};
use xb_store::LocalStore;

fn repo(dir: &Path) -> Repository<LocalStore> {
    common::open(dir, small_chunks())
}

fn run(repo: &Repository<LocalStore>, source: &Path, index: &mut DiskIndex, host: &str) -> Ran {
    let mut spec = spec(source);
    spec.host = host.into();
    run_spec(repo, &spec, index, None)
}

fn source(dir: &Path, name: &str, seed: u64) -> std::path::PathBuf {
    let src = dir.join(name);
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("shared.bin"), noise(1, 3 << 20)).unwrap();
    fs::write(src.join("sub/own.bin"), noise(seed, 2 << 20)).unwrap();
    fs::write(src.join("note.txt"), format!("note {seed}")).unwrap();
    src
}

#[test]
fn backups_dedup_through_the_disk_index_and_survive_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir.path().join("repo"));
    let src = source(dir.path(), "a", 10);
    let db = dir.path().join("index.db");

    let mut index = DiskIndex::open(&db).unwrap();
    let first = run(&repo, &src, &mut index, "h");
    assert!(first.counters.new_parts > 0);
    drop(index);

    let mut index = DiskIndex::open(&db).unwrap();
    let second = run(&repo, &src, &mut index, "h");
    assert_eq!(second.counters.new_parts, 0);
    assert_eq!(second.counters.new_bytes, 0);
}

#[test]
fn a_run_that_never_commits_leaves_no_trace() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    let part = PartRef {
        id: "ab".repeat(32),
        size: 10,
        idx_b3: "cd".repeat(32),
        idx_size: 5,
    };
    index.insert_part(&part).unwrap();
    index
        .insert_chunk(
            &"01".repeat(32),
            &part.id,
            Span {
                offset: 512,
                length: 99,
            },
        )
        .unwrap();
    assert_eq!(index.counts().unwrap().chunks, 1);
    drop(index);
    let index = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    assert_eq!(index.counts().unwrap().chunks, 0);
    assert_eq!(index.counts().unwrap().parts, 0);
}

#[test]
fn deleting_the_cache_and_rebuilding_gives_identical_results() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir.path().join("repo"));
    let a = source(dir.path(), "a", 10);
    let mut index = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    run(&repo, &a, &mut index, "h");
    // A second snapshot after moving and adding files, deduplicated in place.
    fs::rename(a.join("shared.bin"), a.join("sub/moved.bin")).unwrap();
    fs::write(a.join("new.bin"), noise(55, 1500 << 10)).unwrap();
    run(&repo, &a, &mut index, "h");
    let live = index.fingerprint().unwrap();
    let counts = index.counts().unwrap();
    drop(index);

    fs::remove_file(dir.path().join("index.db")).unwrap();
    let mut rebuilt = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    let report = rebuilt.sync(&repo).unwrap();
    assert_eq!(report.snapshots_added, 2);
    assert_eq!(rebuilt.fingerprint().unwrap(), live);
    assert_eq!(rebuilt.counts().unwrap(), counts);

    // Syncing again changes nothing and reads nothing new.
    let again = rebuilt.sync(&repo).unwrap();
    assert_eq!(again, Default::default());
    assert_eq!(rebuilt.fingerprint().unwrap(), live);

    // The rebuilt index deduplicates just like the live one did.
    let third = run(&repo, &a, &mut rebuilt, "h");
    assert_eq!(third.counters.new_parts, 0);
}

#[test]
fn hosts_with_separate_caches_merge_through_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir.path().join("repo"));
    let a = source(dir.path(), "host-a", 10);
    let b = source(dir.path(), "host-b", 20);
    let mut index_a = DiskIndex::open(&dir.path().join("a.db")).unwrap();
    let mut index_b = DiskIndex::open(&dir.path().join("b.db")).unwrap();
    // Both back up the same shared file before either knows of the other.
    run(&repo, &a, &mut index_a, "a");
    run(&repo, &b, &mut index_b, "b");
    assert_ne!(
        index_a.fingerprint().unwrap(),
        index_b.fingerprint().unwrap()
    );

    index_a.sync(&repo).unwrap();
    index_b.sync(&repo).unwrap();
    assert_eq!(
        index_a.fingerprint().unwrap(),
        index_b.fingerprint().unwrap()
    );

    // Either host now finds the other's data.
    let again = run(&repo, &b, &mut index_a, "a");
    assert_eq!(again.counters.new_chunks, 0);
    assert_eq!(again.counters.new_parts, 0);
}

#[test]
fn sync_forgets_parts_that_no_snapshot_lists() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir.path().join("repo"));
    let a = source(dir.path(), "a", 10);
    let mut index = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    run(&repo, &a, &mut index, "h");
    let after_first = index.fingerprint().unwrap();
    fs::write(a.join("extra.bin"), noise(77, 2 << 20)).unwrap();
    let second = run(&repo, &a, &mut index, "h");
    assert_ne!(index.fingerprint().unwrap(), after_first);
    // Sync records both snapshots as seen, so removing one is noticed.
    index.sync(&repo).unwrap();

    fs::remove_dir_all(
        dir.path()
            .join("repo/snapshots")
            .join(second.snapshot.snapshot_id.as_str()),
    )
    .unwrap();
    let report = index.sync(&repo).unwrap();
    assert_eq!(report.snapshots_removed, 1);
    assert!(report.parts_removed >= 1);
    assert_eq!(index.fingerprint().unwrap(), after_first);
}

#[test]
fn a_damaged_cache_file_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("index.db");
    fs::write(
        &db,
        b"definitely not a database, but long enough to look like one",
    )
    .unwrap();
    let index = DiskIndex::open(&db).unwrap();
    assert_eq!(index.counts().unwrap().chunks, 0);
}

/// 5M chunks within the §8.1 memory budget. Run with `--ignored --nocapture`.
#[test]
#[ignore = "slow; reports memory and rates"]
fn five_million_chunks_stay_within_the_memory_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = DiskIndex::open(&dir.path().join("index.db")).unwrap();
    let part = PartRef {
        id: "ab".repeat(32),
        size: 10,
        idx_b3: "cd".repeat(32),
        idx_size: 5,
    };
    index.insert_part(&part).unwrap();
    // Peak resident set, in MiB. macOS reports bytes, Linux KiB.
    let rss = || -> u64 {
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: usage is a valid, writable rusage.
        let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        assert_eq!(rc, 0);
        let max = usage.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            max >> 20
        } else {
            max >> 10
        }
    };
    const N: u64 = 5_000_000;
    let id = |i: u64| blake3::hash(&i.to_le_bytes()).to_hex().to_string();
    let start = std::time::Instant::now();
    for i in 0..N {
        index
            .insert_chunk(
                &id(i),
                &part.id,
                Span {
                    offset: i * 4096,
                    length: 2 << 20,
                },
            )
            .unwrap();
        if i % 1_000_000 == 999_999 {
            index.commit().unwrap();
            eprintln!("{} chunks: {} MiB RSS", i + 1, rss());
        }
    }
    eprintln!("insert {N}: {:?}, {} MiB RSS", start.elapsed(), rss());
    let start = std::time::Instant::now();
    for i in (0..N).step_by(5) {
        assert!(index.chunk(&id(i)).unwrap().is_some());
    }
    for i in N..N + 200_000 {
        assert!(index.chunk(&id(i)).unwrap().is_none());
    }
    eprintln!("1.2M lookups: {:?}, {} MiB RSS", start.elapsed(), rss());
    assert!(rss() < 512);
}

/// Two backups of one computer into one repository. The second to write
/// works in memory, and the next one finds what both added.
#[test]
fn a_second_writer_does_not_wait_for_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir.path().join("repo"));
    let path = dir.path().join("index.db");
    let sources = ["a", "b", "c"].map(|name| {
        let source = dir.path().join(name);
        fs::create_dir(&source).unwrap();
        fs::write(source.join("large"), noise(name.len() as u64 + 40, 3 << 20)).unwrap();
        fs::write(source.join(name), name).unwrap();
        source
    });
    let mut index = DiskIndex::open(&path).unwrap();
    index.sync(&repo).unwrap();
    let base = run(&repo, &sources[0], &mut index, "one");

    // This one stays in the middle of its writes.
    let mut first = DiskIndex::open(&path).unwrap();
    first.sync(&repo).unwrap();
    let part = PartRef {
        id: "ab".repeat(32),
        ..base.snapshot.parts[0].clone()
    };
    first.insert_part(&part).unwrap();

    let started = std::time::Instant::now();
    let mut second = DiskIndex::open(&path).unwrap();
    second.sync(&repo).unwrap();
    assert!(second.part(&part.id).unwrap().is_none());
    let ran = run(&repo, &sources[1], &mut second, "one");
    assert!(started.elapsed().as_secs() < 20);
    assert_eq!(ran.counters.new_chunks, 0, "the base is known");
    // Its own additions are known to it within the run and later.
    let again = run(&repo, &sources[1], &mut second, "one");
    assert_eq!(again.counters.new_parts, 0);

    drop(first);
    let mut next = DiskIndex::open(&path).unwrap();
    next.sync(&repo).unwrap();
    let last = run(&repo, &sources[1], &mut next, "one");
    assert_eq!(last.counters.new_parts, 0);
    assert!(next.part(&part.id).unwrap().is_none());
}
