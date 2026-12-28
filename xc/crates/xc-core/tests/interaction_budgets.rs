//! How long a person waits for an archive that is browsed (SEC-3): to its first entries, to the
//! whole folder tree, for one folder, for a preview, and for a cancel. A change that makes one of
//! them slow fails here. Memory for each entry is in `index_memory.rs`, and cancelling other jobs in
//! `cancel_latency.rs`.
//!
//! The limits are for builds with optimization, and three times as long without. A miss is tried
//! again, since a busy machine can keep any program waiting; after five the limit grows only by how
//! crowded the machine is measured to be. The tests run one at a time, so that they don't measure
//! each other.

#[path = "support/crowding.rs"]
mod crowding;
#[path = "support/zip.rs"]
mod zip;

use crowding::crowding;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use xc_core::browse::{ArchiveIndex, EntryId, IndexCache, ListOptions, OpenOptions, SortBy};
use xc_core::job::Engine;

const PREVIEW: usize = 64 * 1024;

/// Held by the test that runs. nextest also keeps other files' tests away (xc/nextest.toml).
fn alone() -> MutexGuard<'static, ()> {
    static RUNNING: Mutex<()> = Mutex::new(());
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run `work` until it takes no longer than `limit` milliseconds, five times at most.
fn within<T>(what: &str, limit: f64, mut work: impl FnMut() -> T) -> T {
    let limit = limit * if cfg!(debug_assertions) { 3.0 } else { 1.0 };
    let mut best = f64::INFINITY;
    let mut tries = 0;
    let crowding = loop {
        tries += 1;
        let started = Instant::now();
        let result = work();
        best = best.min(started.elapsed().as_secs_f64() * 1000.0);
        let crowding = match tries {
            _ if best <= limit => 1.0,
            5 => crowding(),
            _ => continue,
        };
        println!("{what}: {best:.2} ms of {limit}");
        if best <= limit * crowding {
            return result;
        }
        break crowding;
    };
    panic!(
        "{what} took {best:.2} ms, and may take {limit}, \
         with the machine {crowding:.1} times slowed by others"
    );
}

struct Limits {
    entries: usize,
    /// Indexing the archive for the first time, and with that its first entries.
    index: f64,
    /// Opening it again.
    cached: f64,
    tree: f64,
}

/// A ZIP with folders of 1,000 files, and one with contents at its end.
fn write_zip(path: &Path, count: usize) {
    let mut members: Vec<_> = (1..count)
        .map(|n| zip::Member::file(&format!("dir{:04}/file{n:07}.txt", n / 1000), b""))
        .collect();
    let mut last = zip::Member::file("preview.txt", &b"some text\n".repeat(20_000));
    last.method = 8;
    members.push(last);
    std::fs::write(path, zip::build(&members, b"", b"")).unwrap();
}

fn browse(limits: Limits) {
    let _alone = alone();
    let Limits { entries, .. } = limits;
    let what = |step: &str| format!("{step} of {entries} entries");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.zip");
    write_zip(&path, entries);

    let index = within(&what("the first entries"), limits.index, || {
        let index = ArchiveIndex::open(&path).unwrap();
        assert!(index.entries().take(50).count() == 50.min(entries));
        index
    });
    assert_eq!(index.len(), entries);

    let options = OpenOptions::new().cache(IndexCache::new(dir.path().join("cache")));
    ArchiveIndex::open_with(&path, &options).unwrap();
    within(&what("a second opening"), limits.cached, || {
        assert!(
            ArchiveIndex::open_with(&path, &options)
                .unwrap()
                .is_cached()
        );
    });

    // The first call builds the tree, so each try needs an index of its own.
    let mut fresh: Vec<_> = (0..5).map(|_| ArchiveIndex::open(&path).unwrap()).collect();
    within(&what("the folder tree"), limits.tree, || {
        let index = fresh.pop().unwrap();
        assert!(!index.tree().is_empty());
        index
    });

    let tree = index.tree();
    let folder = tree.lookup("dir0000").unwrap();
    for (sort, name) in [(SortBy::Name, "name"), (SortBy::Size, "size")] {
        let page = ListOptions::new().sort(sort, false).page(0, 100);
        let page = within(&what(&format!("a folder by {name}")), 10.0, || {
            tree.list(folder, &page)
        });
        assert_eq!(page.nodes.len(), 100.min(entries - 1));
    }

    let preview = EntryId(entries as u32 - 1);
    within(&what("a preview"), 20.0, || {
        let mut start = vec![0; PREVIEW];
        index.read(preview).unwrap().read_exact(&mut start).unwrap();
        assert!(start.starts_with(b"some text\n"));
    });
}

#[test]
fn a_small_archive_opens_at_once() {
    browse(Limits {
        entries: 100,
        index: 10.0,
        cached: 10.0,
        tree: 5.0,
    });
}

#[test]
fn an_archive_of_100_000_entries_is_quick_to_browse() {
    browse(Limits {
        entries: 100_000,
        index: 100.0,
        cached: 50.0,
        tree: 200.0,
    });
}

#[test]
fn an_archive_of_a_million_entries_can_be_browsed() {
    browse(Limits {
        entries: 1_000_000,
        index: 1000.0,
        cached: 300.0,
        tree: 2000.0,
    });
}

/// Whatever phase the opening is in when the user closes the window.
#[test]
fn an_opening_stops_when_it_is_cancelled() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("many.tar.gz");
    let mut tar = tar::Builder::new(Vec::new());
    for n in 0..200_000 {
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o644);
        let name = format!("dir{:03}/file{n}", n / 1000);
        tar.append_data(&mut header, name, std::io::empty())
            .unwrap();
    }
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&tar.into_inner().unwrap()).unwrap();
    std::fs::write(&path, gzip.finish().unwrap()).unwrap();
    for wait in [0, 5, 50] {
        for left in (0..5).rev() {
            let opening = Engine::new().open(&path, OpenOptions::new()).unwrap();
            std::thread::sleep(Duration::from_millis(wait));
            opening.cancel();
            let cancelled = Instant::now();
            // It can have ended before.
            let _ = opening.wait();
            let took = cancelled.elapsed();
            if took <= Duration::from_millis(250) {
                break;
            }
            assert!(left > 0, "stopped {took:?} after the cancel at {wait} ms");
        }
    }
}
