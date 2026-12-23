//! The listing under load (MAC-T6): a folder is followed the way a pane follows it, while many
//! things change in it at once, and must then match the disk.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use xx_core::Entry;
use xx_core::fs::{ListOptions, list_dir, stat_changed};
use xx_core::listing::Listing;
use xx_watch::{Change, DirWatcher};

/// How long the listing may take to catch up after the last change.
const SETTLE: Duration = Duration::from_secs(30);

enum Update {
    Entry(PathBuf, Option<Box<Entry>>),
    Rescan(PathBuf),
}

/// What `xx-ui`'s pane does with a folder, without the window: watch it, list it, then apply
/// each change (`load` and `apply_updates` in `shell/mod.rs`).
struct Pane {
    dir: PathBuf,
    listing: Listing,
    updates: mpsc::Receiver<Vec<Update>>,
    watcher: DirWatcher,
    applied: usize,
    rescans: usize,
}

impl Pane {
    fn open(dir: &Path) -> Self {
        let (tx, updates) = mpsc::channel();
        let mut watcher = DirWatcher::new(move |changes| {
            let updates = changes
                .into_iter()
                .flat_map(|change| match change {
                    Change::Path(p) => (stat_changed(p).into_iter())
                        .map(|(p, e)| Update::Entry(p, e.map(Box::new)))
                        .collect(),
                    Change::Rescan(d) => vec![Update::Rescan(d)],
                })
                .collect();
            let _ = tx.send(updates);
        })
        .unwrap();
        watcher.set_dirs([dir]);
        let mut pane = Self {
            dir: dir.to_path_buf(),
            listing: Listing::default(),
            updates,
            watcher,
            applied: 0,
            rescans: 0,
        };
        pane.list();
        pane
    }

    fn list(&mut self) {
        assert!(self.watcher.flush(Duration::from_secs(10)));
        self.listing.clear();
        self.listing
            .add_batch(list_dir(&self.dir, &everything()).unwrap());
    }

    fn apply(&mut self, updates: Vec<Update>) {
        let mut changes = Vec::new();
        for update in updates {
            match update {
                Update::Rescan(dir) => {
                    assert_eq!(dir, self.dir);
                    self.rescans += 1;
                    self.list();
                    return;
                }
                Update::Entry(path, entry) => changes.push((path, entry.map(|e| *e))),
            }
        }
        self.applied += changes.len();
        self.listing.apply(&self.dir, changes, |_, _| {});
    }

    /// Apply what comes until the listing is what the disk has.
    fn settle(&mut self, what: &str) {
        let start = Instant::now();
        loop {
            while let Ok(updates) = self.updates.recv_timeout(Duration::from_millis(200)) {
                self.apply(updates);
            }
            let (have, disk) = (shape(self.listing.entries()), on_disk(&self.dir));
            if have == disk {
                eprintln!(
                    "{what}: {} items, {} changes applied, {} listed again, settled in {:?}",
                    disk.len(),
                    self.applied,
                    self.rescans,
                    start.elapsed()
                );
                assert_eq!(
                    self.listing.len(),
                    disk.len(),
                    "{what}: an item is listed twice"
                );
                return;
            }
            if start.elapsed() > SETTLE {
                let extra: Vec<_> = have
                    .iter()
                    .filter(|(k, v)| disk.get(*k) != Some(v))
                    .take(5)
                    .collect();
                let missing: Vec<_> = disk
                    .iter()
                    .filter(|(k, v)| have.get(*k) != Some(v))
                    .take(5)
                    .collect();
                panic!(
                    "{what}: the listing has {} items and the disk {}. Wrong in the listing: {extra:?}. Missing: {missing:?}",
                    have.len(),
                    disk.len()
                );
            }
        }
    }
}

type Shape = BTreeMap<OsString, (u64, Option<SystemTime>)>;

fn shape(entries: &[Entry]) -> Shape {
    entries
        .iter()
        .map(|e| (e.path.file_name().unwrap().to_owned(), (e.size, e.modified)))
        .collect()
}

fn on_disk(dir: &Path) -> Shape {
    shape(&list_dir(dir, &everything()).unwrap())
}

fn everything() -> ListOptions {
    ListOptions {
        show_hidden: true,
        ..Default::default()
    }
}

fn write(dir: &Path, name: &str, size: usize) {
    std::fs::write(dir.join(name), vec![b'x'; size]).unwrap();
}

#[test]
fn quick_create_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let mut pane = Pane::open(dir.path());
    for i in 0..5000 {
        let name = format!("{i}.tmp");
        write(dir.path(), &name, i % 7);
        if i % 10 != 0 {
            std::fs::remove_file(dir.path().join(&name)).unwrap();
        }
        if i % 30 == 0 {
            // Made, deleted and made again.
            std::fs::remove_file(dir.path().join(&name)).unwrap();
            write(dir.path(), &name, 100);
        }
    }
    pane.settle("create and delete");
}

#[test]
fn renames() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    for i in 0..2000 {
        write(dir.path(), &format!("file {i}"), i);
    }
    let mut pane = Pane::open(dir.path());
    for i in 0..2000 {
        let from = at(&format!("file {i}"));
        match i % 5 {
            // Saved as editors do: a new file takes the old one's name.
            0 => {
                write(dir.path(), "saving", i + 1);
                std::fs::rename(at("saving"), &from).unwrap();
            }
            // Through several names.
            1 => {
                std::fs::rename(&from, at("a")).unwrap();
                std::fs::rename(at("a"), at("b")).unwrap();
                std::fs::rename(at("b"), at(&format!("moved {i}"))).unwrap();
            }
            // Only the case, which is the same file to most Mac disks.
            2 => std::fs::rename(&from, at(&format!("FILE {i}"))).unwrap(),
            // An accent, which a Mac may spell differently.
            3 => std::fs::rename(&from, at(&format!("caf\u{e9} {i}"))).unwrap(),
            // Two files trade names.
            _ => {
                let other = at(&format!("file {}", i - 4));
                std::fs::rename(&from, at("swap")).unwrap();
                std::fs::rename(&other, &from).unwrap();
                std::fs::rename(at("swap"), &other).unwrap();
            }
        }
    }
    pane.settle("renames");
}

#[test]
fn fifty_thousand_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut pane = Pane::open(dir.path());
    let changes: usize = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|t| {
                let dir = dir.path();
                scope.spawn(move || {
                    let mut changes = 0;
                    for i in 0..5500 {
                        let name = format!("{t}-{i}");
                        write(dir, &name, 1);
                        changes += 1;
                        if i % 2 == 0 {
                            write(dir, &name, i % 100);
                            changes += 1;
                        }
                        if i % 3 == 0 {
                            std::fs::rename(dir.join(&name), dir.join(format!("{name} new")))
                                .unwrap();
                            changes += 1;
                        } else {
                            std::fs::remove_file(dir.join(&name)).unwrap();
                            changes += 1;
                        }
                    }
                    changes
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).sum()
    });
    assert!(changes >= 50_000, "{changes}");
    pane.settle("50,000 changes");
}

/// One at a time, so that nothing makes the whole folder be listed again.
#[test]
fn renames_only_the_case_or_the_accents_differ_in() {
    for (from, to) in [
        ("notes", "Notes"),
        ("caf\u{e9}", "CAF\u{c9}"),
        ("caf\u{e9}", "cafe\u{301}"),
        ("cafe\u{301}", "caf\u{e9}"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), from, 1);
        let mut pane = Pane::open(dir.path());
        std::fs::rename(dir.path().join(from), dir.path().join(to)).unwrap();
        pane.settle(&format!("{from:?} to {to:?}"));
        write(dir.path(), to, 2);
        pane.settle(&format!("{to:?} written"));
        assert_eq!(pane.rescans, 0);
    }
}

/// Changes made while the folder is being opened: the watch is added on another thread, so the
/// folder may be read before it is in place.
#[test]
fn changes_while_opening() {
    for round in 0..40 {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..50 {
            write(dir.path(), &format!("old {i}"), 1);
        }
        let mut pane = std::thread::scope(|scope| {
            scope.spawn(|| {
                for i in 0..50 {
                    write(dir.path(), &format!("new {i}"), 1);
                    std::fs::remove_file(dir.path().join(format!("old {i}"))).unwrap();
                    std::thread::sleep(Duration::from_micros(round * 10));
                }
            });
            Pane::open(dir.path())
        });
        pane.settle("while opening");
    }
}
