//! RET-2: prune deletes what is of no use, and never anything else.

mod common;

use common::*;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use xb_core::backup::{BackupSpec, Pace, backup};
use xb_core::check::{check, check_signed};
use xb_core::dedup::disk::DiskIndex;
use xb_core::engine::{self, Access, BackupOptions};
use xb_core::job::{ErrorKind, Request, Result, Silent, Status};
use xb_core::ledger::{self, Ledger};
use xb_core::lock::{Lease, Mode};
use xb_core::prune::{MaxUnused, PruneOptions, Report, prune};
use xb_core::repository::Repository;
use xb_core::scan::InterimScanner;
use xb_core::snapshots::list;
use xb_format::snapshot::{Compression, Config, EntryType, Object, Snapshot, SnapshotId, Store};
use xb_format::{RepositoryIdentity, SecretString, SigningKey, TrustedKeys};
use xb_store::{Backend, Capabilities, LocalStore, ObjectStat};

const NOW: PruneOptions = PruneOptions {
    max_unused: MaxUnused::Unlimited,
    grace: 0,
};
const TIGHT: PruneOptions = PruneOptions {
    max_unused: MaxUnused::Share(100_000),
    grace: 0,
};

/// A store that breaks after some changes, or protects its parts.
struct Fragile {
    inner: LocalStore,
    left: AtomicUsize,
    protected: AtomicBool,
    extended: Mutex<Vec<String>>,
}

impl Fragile {
    fn change(&self, key: &str) -> io::Result<()> {
        if key.starts_with("locks/") {
            return Ok(());
        }
        self.left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .map(drop)
            .map_err(|_| io::Error::other("the storage is gone"))
    }
}

impl Store for Fragile {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.inner.open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        self.change(key)?;
        self.inner.put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.inner.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.inner.checkpoint_names()
    }
}

impl Backend for Fragile {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> io::Result<()> {
        if self.protected.load(Ordering::SeqCst) && key.starts_with("parts/") {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.change(key)?;
        self.inner.delete(key)
    }
    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        self.inner.stat(key)
    }
    fn extend_lock(&self, key: &str) -> io::Result<bool> {
        self.extended.lock().unwrap().push(key.to_owned());
        Ok(true)
    }
    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        self.inner.clean(before)
    }
}

fn identity(key: &str) -> RepositoryIdentity {
    RepositoryIdentity::from_key(&SecretString::from(key.trim())).unwrap()
}

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    /// The key of this test's repository.
    key: Option<String>,
}

impl Place {
    fn new(encrypted: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        fs::create_dir(root.join("repo")).unwrap();
        let store: Arc<dyn Backend> = Arc::new(LocalStore::open(root.join("repo")).unwrap());
        let key = encrypted.then(|| {
            let mut key = Vec::new();
            RepositoryIdentity::generate().write_key(&mut key).unwrap();
            String::from_utf8(key).unwrap()
        });
        match &key {
            Some(key) => {
                let mut config = Config::encrypted(TIME, Compression::Zstd).unwrap();
                config.chunking = small_chunks().chunking;
                config.part_target_size = 16 << 20;
                Repository::init_with_identity(store, config, identity(key)).unwrap();
            }
            None => drop(Repository::init(store, small_chunks()).unwrap()),
        }
        Self {
            _dir: dir,
            root,
            key,
        }
    }

    fn with(&self, store: Arc<dyn Backend>) -> Repository {
        match &self.key {
            Some(key) => Repository::open_with_identity(store, identity(key)),
            None => Repository::open(store),
        }
        .unwrap()
    }

    fn repo(&self) -> Repository {
        self.with(Arc::new(LocalStore::open(self.root.join("repo")).unwrap()))
    }

    fn fragile(&self, left: usize) -> (Repository, Arc<Fragile>) {
        let store = Arc::new(Fragile {
            inner: LocalStore::open(self.root.join("repo")).unwrap(),
            left: AtomicUsize::new(left),
            protected: AtomicBool::new(false),
            extended: Mutex::default(),
        });
        (self.with(Arc::clone(&store) as _), store)
    }

    fn source(&self) -> PathBuf {
        self.root.join("src")
    }

    fn index(&self, repo: &Repository) -> DiskIndex {
        let mut index = DiskIndex::open(&self.root.join("index.db")).unwrap();
        let known: HashSet<String> = ids(repo).into_iter().collect();
        index.sync_where(repo, |id| known.contains(id)).unwrap();
        index
    }

    fn backup(&self, day: u32, parent: Option<&Snapshot>) -> Snapshot {
        self.backup_to(self.repo(), day, parent)
    }

    fn backup_to(&self, repo: Repository, day: u32, parent: Option<&Snapshot>) -> Snapshot {
        let spec = BackupSpec {
            time: format!("2026-12-{day:02}T00:00:00Z"),
            parent: parent.map(|parent| parent.snapshot_id.clone()),
            ..spec(&self.source())
        };
        run_spec(&repo, &spec, &mut self.index(&repo), None).snapshot
    }

    fn objects(&self) -> Vec<String> {
        let mut all = self.repo().store().list("").unwrap();
        all.retain(|key| !key.starts_with("locks/"));
        all
    }

    fn restore_point(&self) -> PathBuf {
        let copy = self.root.join("saved");
        copy_tree(&self.root.join("repo"), &copy);
        copy
    }

    fn go_back(&self, copy: &Path) {
        fs::remove_dir_all(self.root.join("repo")).unwrap();
        copy_tree(copy, &self.root.join("repo"));
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn lease(repo: &Repository) -> Lease {
    Lease::acquire(
        Arc::clone(repo.store()),
        &repo.config().repo_id,
        "test",
        Mode::Exclusive,
        Duration::ZERO,
        &mut || Ok(()),
    )
    .unwrap()
}

fn run_prune(repo: &Repository, options: PruneOptions) -> Result<Report> {
    prune(repo, options, false, &mut Silent, &lease(repo))
}

fn forget(repo: &Repository, snapshots: &[&Snapshot]) {
    let ids: Vec<SnapshotId> = snapshots.iter().map(|s| s.snapshot_id.clone()).collect();
    let now = lease(repo).timestamp().unwrap();
    ledger::forget(repo, &ids, now).unwrap();
}

fn ids(repo: &Repository) -> Vec<String> {
    let listed = list(repo, None).unwrap();
    listed.into_iter().map(|snapshot| snapshot.id).collect()
}

/// Paths and digests by the time of the snapshot, with every byte read.
type Contents = BTreeMap<String, Vec<(PathBuf, String, u64)>>;

fn contents(repo: &Repository) -> Contents {
    let report = check(repo, Some(None), &mut Silent).unwrap();
    assert_eq!(report.problems, Vec::<String>::new());
    let mut all = Contents::new();
    for id in ids(repo) {
        let snapshot = repo.snapshot(&id.parse().unwrap()).unwrap().unwrap();
        let entries = repo.manifest(&snapshot).unwrap().into_iter();
        let entries: Vec<_> = entries.map(|e| (e.path.0, e.b3, e.size)).collect();
        // Until prune has retired the old one there can be two of a kind.
        if let Some(known) = all.insert(snapshot.time.clone(), entries.clone()) {
            assert_eq!(known, entries);
        }
    }
    all
}

/// Files of 700 KiB, of which one in three changes each day, and a large one.
fn write_day(source: &Path, day: u64) {
    fs::create_dir_all(source.join(".xxb")).unwrap();
    for i in 0..24u64 {
        let version = (day + i % 3) / 3;
        fs::write(
            source.join(format!("f{i:02}")),
            noise(i * 100 + version, 700 << 10),
        )
        .unwrap();
    }
    fs::write(source.join(".xxb/reserved"), noise(day, 5000)).unwrap();
    let mut large = noise(7, 5 << 20);
    let at = (day as usize * (1 << 20)) % (4 << 20);
    large[at..at + (1 << 19)].copy_from_slice(&noise(day + 50, 1 << 19));
    fs::write(source.join("large"), large).unwrap();
}

fn days(place: &Place, count: u32) -> Vec<Snapshot> {
    let mut all: Vec<Snapshot> = Vec::new();
    for day in 1..=count {
        write_day(&place.source(), day.into());
        all.push(place.backup(day, all.last()));
    }
    all
}

#[test]
fn what_is_of_no_use_goes_after_the_grace_period() {
    let place = Place::new(false);
    let repo = place.repo();
    write_day(&place.source(), 1);
    let first = place.backup(1, None);
    fs::remove_dir_all(place.source()).unwrap();
    write_day(&place.source(), 40);
    fs::write(place.source().join("large"), noise(999, 5 << 20)).unwrap();
    let second = place.backup(2, None);
    let expected = contents(&repo);
    assert_eq!(
        run_prune(&repo, PruneOptions::default())
            .unwrap()
            .waiting_parts,
        0
    );
    let before = place.objects();
    forget(&repo, &[&first]);

    let options = PruneOptions {
        max_unused: MaxUnused::Unlimited,
        ..PruneOptions::default()
    };
    let dry = prune(&repo, options, true, &mut Silent, &lease(&repo)).unwrap();
    assert_eq!(place.objects().len(), before.len() + 1);
    let marked = run_prune(&repo, options).unwrap();
    assert_eq!(
        marked,
        Report {
            dry_run: false,
            waiting_until: marked.waiting_until.clone(),
            ..dry
        }
    );
    assert!(marked.waiting_parts > 0 && marked.waiting_until.is_some());
    assert_eq!((marked.deleted_snapshots, marked.deleted_parts), (0, 0));
    // All is there, and all is marked, so nothing changes any more.
    let after = place.objects();
    assert_eq!(after.len(), before.len() + 2);
    run_prune(&repo, options).unwrap();
    assert_eq!(place.objects(), after);

    let dry = prune(&repo, NOW, true, &mut Silent, &lease(&repo)).unwrap();
    assert_eq!(place.objects(), after);
    let done = run_prune(&repo, NOW).unwrap();
    assert_eq!(
        Report {
            dry_run: true,
            ..done.clone()
        },
        dry
    );
    assert_eq!(done.deleted_snapshots, 1);
    assert_eq!(done.deleted_parts, marked.waiting_parts);
    assert_eq!(done.deleted_bytes, marked.waiting_bytes);
    assert_eq!((done.waiting_parts, done.waiting_until), (0, None));

    // Exactly what the second snapshot needs is left.
    let mut needed: Vec<String> = second
        .parts
        .iter()
        .flat_map(|part| [part.tar_key().unwrap(), part.index_key().unwrap()])
        .collect();
    let directory = format!("snapshots/{}/", second.snapshot_id.as_str());
    for name in [
        "files.b3",
        "manifest.jsonl.zst",
        "parts.b3",
        "restore-kit.tar",
        "snapshot.json",
    ] {
        needed.push(format!("{directory}{name}"));
    }
    for name in ["RECOVERY.md", "XXBACKUP-FORMAT.md", "config.json"] {
        needed.push(name.into());
    }
    needed.sort();
    assert_eq!(place.objects(), needed);
    assert_eq!(repo.store().snapshot_names().unwrap().len(), 1);
    let left = contents(&repo);
    assert_eq!(left.len(), 1);
    assert_eq!(
        left["2026-12-02T00:00:00Z"],
        expected["2026-12-02T00:00:00Z"]
    );
}

#[test]
fn a_part_that_is_used_again_stays() {
    let place = Place::new(false);
    let repo = place.repo();
    write_day(&place.source(), 1);
    let first = place.backup(1, None);
    forget(&repo, &[&first]);
    let marked = run_prune(&repo, PruneOptions { grace: 1, ..NOW }).unwrap();
    assert_eq!(marked.waiting_parts, first.parts.len() as u64);
    // This computer had not seen that the snapshot was forgotten.
    let mut index = DiskIndex::in_memory().unwrap();
    index.sync(&repo).unwrap();
    let again = BackupSpec {
        time: "2026-12-02T00:00:00Z".into(),
        ..spec(&place.source())
    };
    let second = run_spec(&repo, &again, &mut index, None).snapshot;
    assert_eq!(second.parts, first.parts);
    let expected = contents(&repo);
    std::thread::sleep(Duration::from_millis(2100));
    let done = run_prune(&repo, NOW).unwrap();
    assert_eq!((done.deleted_snapshots, done.deleted_parts), (1, 0));
    assert_eq!(contents(&repo), expected);
    assert_eq!(Ledger::names(&repo).unwrap().len(), 0);
}

#[test]
fn wasteful_parts_are_packed_again() {
    for encrypted in [false, true] {
        let place = Place::new(encrypted);
        let repo = place.repo();
        let all = days(&place, 6);
        let mut expected = contents(&repo);
        forget(&repo, &[&all[0], &all[1], &all[3]]);
        for day in [1, 2, 4] {
            expected.remove(&format!("2026-12-{day:02}T00:00:00Z"));
        }
        let old = ids(&repo);
        let loose = run_prune(&repo, NOW).unwrap();
        assert_eq!(loose.repacked_parts, 0);
        let tight = run_prune(&repo, TIGHT).unwrap();
        assert!(tight.repacked_parts > 0, "{tight:?}");
        assert!(tight.bytes < loose.bytes, "{tight:?} {loose:?}");
        assert_eq!(contents(&repo), expected);

        // The snapshots have new IDs and follow each other as before.
        let new: Vec<_> = ids(&repo)
            .iter()
            .map(|id| repo.snapshot(&id.parse().unwrap()).unwrap().unwrap())
            .collect();
        assert_eq!(new.len(), 3);
        assert!(
            new.iter()
                .any(|s| !old.contains(&s.snapshot_id.as_str().to_owned()))
        );
        assert_eq!(new[2].parent.as_ref(), Some(&new[1].snapshot_id));

        // Little enough is left, so another run has nothing to do.
        let before = place.objects();
        let again = run_prune(&repo, TIGHT).unwrap();
        assert_eq!((again.repacked_parts, again.deleted_parts), (0, 0));
        assert_eq!(place.objects(), before);
        assert_eq!(check(&repo, None, &mut Silent).unwrap().unused_parts, 0);

        // The next backup finds the content where it is now.
        let next = place.backup(7, new.last());
        assert!(next.parts.iter().any(|part| new[2].parts.contains(part)));
    }
}

#[test]
fn max_unused_is_kept() {
    let place = Place::new(false);
    let repo = place.repo();
    let all = days(&place, 5);
    forget(&repo, &[&all[0], &all[2], &all[3]]);
    run_prune(&repo, NOW).unwrap();
    let saved = place.restore_point();
    let mut last = u64::MAX;
    for share in [900_000, 300_000, 100_000, 0] {
        place.go_back(&saved);
        let repo = place.repo();
        let options = PruneOptions {
            max_unused: MaxUnused::Share(share),
            grace: 0,
        };
        let report = run_prune(&repo, options).unwrap();
        assert!(report.bytes <= last);
        last = report.bytes;
        // What the snapshots need, against what is there.
        let mut needed: BTreeMap<String, u64> = BTreeMap::new();
        for id in ids(&repo) {
            let snapshot = repo.snapshot(&id.parse().unwrap()).unwrap().unwrap();
            for entry in repo.manifest(&snapshot).unwrap() {
                needed.insert(entry.b3, entry.size);
            }
        }
        let needed: u64 = needed.values().sum();
        // `large` has chunks in common, so this is a little too much.
        let unused = report.bytes.saturating_sub(needed) as f64 / report.bytes as f64;
        assert!(unused <= f64::from(share) / 1e6 + 0.01, "{share}: {unused}");
    }
}

#[test]
fn an_interrupted_prune_loses_nothing_and_can_go_on() {
    let place = Place::new(false);
    let all = days(&place, 4);
    let repo = place.repo();
    forget(&repo, &[&all[0], &all[1]]);
    let expected = contents(&repo);
    let saved = place.restore_point();
    let mut steps = 0;
    loop {
        let repo = place.repo();
        let (broken, _) = place.fragile(steps);
        let result = run_prune(&broken, TIGHT);
        assert_eq!(contents(&repo), expected, "after {steps} changes");
        if let Err(error) = &result {
            assert!(error.to_string().contains("the storage is gone"), "{error}");
            run_prune(&repo, TIGHT).unwrap();
        }
        assert_eq!(contents(&repo), expected, "after {steps} changes");
        assert_eq!(ids(&repo).len(), 2, "after {steps} changes");
        let report = check(&repo, None, &mut Silent).unwrap();
        assert_eq!((report.unused_parts, report.incomplete), (0, 0));
        assert_eq!(Ledger::names(&repo).unwrap().len(), 0);
        if result.is_ok() {
            break;
        }
        place.go_back(&saved);
        steps += 1;
    }
    println!("{steps} changes");
    assert!(steps > 20);
}

#[test]
fn an_interrupted_backup_keeps_its_parts() {
    let place = Place::new(true);
    write_day(&place.source(), 1);
    let (broken, store) = place.fragile(usize::MAX);
    let spec = BackupSpec {
        pace: Pace {
            every: Duration::ZERO,
            share: 0,
            risk: 0,
        },
        ..spec(&place.source())
    };
    let count = AtomicUsize::new(0);
    let mut index = place.index(&broken);
    // The commit needs the lock, and that is gone.
    let failed = backup(
        &broken,
        &spec,
        &InterimScanner,
        None,
        &mut index,
        &mut Silent,
        &mut || {
            count.fetch_add(1, Ordering::Relaxed);
            Err(xb_core::job::Error::invalid_request("stopped"))
        },
    );
    assert!(failed.is_err());
    drop((index, store));
    let repo = place.repo();
    let before = repo.store().list("parts/").unwrap();
    let checkpoints = repo.checkpoints().unwrap();
    assert!(!before.is_empty() && !checkpoints.is_empty());
    run_prune(&repo, NOW).unwrap();
    // Only the latest checkpoint is of use.
    assert_eq!(repo.checkpoints().unwrap(), checkpoints[..1]);
    let kept = repo.store().list("parts/").unwrap();
    let next = place.backup(2, None);
    let used = next
        .parts
        .iter()
        .filter(|part| kept.contains(&part.tar_key_for(repo.config()).unwrap()))
        .count();
    assert!(used > 0);
    contents(&repo);

    // After a week nobody will go on with it.
    let old = SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
    let key = repo.checkpoint_key(&checkpoints[0]);
    let file = fs::File::options()
        .write(true)
        .open(place.root.join("repo").join(key))
        .unwrap();
    file.set_modified(old).unwrap();
    run_prune(&repo, NOW).unwrap();
    assert!(repo.checkpoints().unwrap().is_empty());
    let left = repo.store().list("parts/").unwrap();
    assert_eq!(left.len(), next.parts.len() * 2);
    contents(&repo);
}

#[test]
fn doubt_stops_the_deletion() {
    let place = Place::new(false);
    let only = place.source().join("only-once");
    fs::create_dir(place.source()).unwrap();
    fs::write(&only, noise(999, 40 << 20)).unwrap();
    let mut all = days(&place, 1);
    fs::remove_file(only).unwrap();
    all.push(place.backup(2, None));
    let repo = place.repo();
    forget(&repo, &[&all[0]]);
    let commit = place
        .root
        .join("repo")
        .join(repo.commit_key(&all[1].snapshot_id));
    let good = fs::read(&commit).unwrap();
    fs::write(&commit, b"{}").unwrap();
    let before = place.objects();
    let error = run_prune(&repo, NOW).unwrap_err();
    assert!(matches!(error.kind(), ErrorKind::Corrupt { .. }));
    assert_eq!(place.objects(), before);
    fs::write(&commit, good).unwrap();

    // Storage that protects its objects can give them up later.
    let (protected, store) = place.fragile(usize::MAX);
    store.protected.store(true, Ordering::SeqCst);
    let kept = run_prune(&protected, NOW).unwrap();
    assert!(kept.deferred > 0 && kept.deleted_parts == 0);
    assert_eq!(kept.deleted_snapshots, 1);
    store.protected.store(false, Ordering::SeqCst);
    let done = run_prune(&protected, NOW).unwrap();
    assert_eq!(done.deferred, 0);
    assert!(done.deleted_parts > 0);
    contents(&repo);
}

#[test]
fn locks_are_extended_for_what_is_in_use() {
    let place = Place::new(false);
    let only = place.source().join("only-once");
    fs::create_dir(place.source()).unwrap();
    fs::write(&only, noise(999, 40 << 20)).unwrap();
    let mut all = days(&place, 1);
    fs::remove_file(only).unwrap();
    all.push(place.backup(2, None));
    let repo = place.repo();
    forget(&repo, &[&all[0]]);
    let old = all[0].snapshot_id.as_str();
    let config = place.root.join("repo/config.json");
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    json["object_lock"] = serde_json::json!({"mode": "governance", "days": 30});
    fs::write(&config, serde_json::to_vec(&json).unwrap()).unwrap();

    let (locked, store) = place.fragile(usize::MAX);
    store.protected.store(true, Ordering::SeqCst);
    let report = run_prune(&locked, NOW).unwrap();
    assert!(report.deferred > 0);
    let mut extended = store.extended.lock().unwrap().clone();
    assert_eq!(report.extended, extended.len() as u64);
    extended.sort_unstable();
    let used: HashSet<String> = all[1]
        .parts
        .iter()
        .flat_map(|part| [part.tar_key().unwrap(), part.index_key().unwrap()])
        .collect();
    let (parts, rest): (Vec<_>, Vec<_>) = extended
        .into_iter()
        .partition(|key| key.starts_with("parts/"));
    assert_eq!(parts.into_iter().collect::<HashSet<_>>(), used);
    assert!(rest.contains(&"config.json".to_owned()));
    assert!(!rest.iter().any(|key| key.contains(old)));
}

#[test]
fn old_records_and_temporary_files_go() {
    let place = Place::new(false);
    days(&place, 1);
    let repo = place.repo();
    drop(lease(&repo));
    let root = place.root.join("repo");
    let locks = repo.store().list("locks/").unwrap();
    assert_eq!(locks.len(), 2);
    let pending = root.join("parts/.pending-0123");
    fs::write(&pending, b"half").unwrap();
    let recent = root.join("parts/.pending-4567");
    fs::write(&recent, b"half").unwrap();
    fs::create_dir(root.join("snapshots/20261201T000000Z-0123456789abcdef")).unwrap();
    let old = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
    for path in [root.join(&locks[0]), root.join(&locks[1]), pending.clone()] {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(old).unwrap();
    }
    run_prune(&repo, NOW).unwrap();
    let left = repo.store().list("locks/").unwrap();
    assert!(locks.iter().all(|key| !left.contains(key)));
    assert!(!pending.exists() && recent.exists());
    assert_eq!(repo.store().snapshot_names().unwrap().len(), 1);
}

/// Backups, forgets and prunes at the same time, as jobs that wait for each
/// other. Whatever a backup says it saved can be read in the end.
#[test]
fn concurrent_backups_and_prunes_lose_nothing() {
    const WRITERS: u64 = 3;
    const ROUNDS: u64 = 7;
    let place = Place::new(false);
    let path = place.root.join("repo");
    let access = |name: &str| Access {
        cache: Some(place.root.join(name)),
        retry_lock: Duration::from_secs(120),
        ..Access::default()
    };
    let running = AtomicUsize::new(WRITERS as usize);
    // By host and time: the names of the files and their digests.
    let saved = Mutex::new(BTreeMap::new());
    let done = |request, access| {
        let result = engine::start(request, access).unwrap().wait();
        assert_eq!(result.status, Status::Succeeded, "{result:?}");
        result
    };
    std::thread::scope(|scope| {
        for writer in 0..WRITERS {
            let (path, access, running) = (&path, &access, &running);
            let (done, place, saved) = (&done, &place, &saved);
            scope.spawn(move || {
                let source = place.root.join(format!("src{writer}"));
                fs::create_dir(&source).unwrap();
                let mut x = writer + 1;
                for round in 0..ROUNDS {
                    // Prune needs a moment without any backup.
                    std::thread::sleep(Duration::from_millis((x >> 50) % 1500));
                    // Some content is that of other writers and rounds.
                    let time = format!("2026-12-{:02}T00:00:00Z", round + 1);
                    let host = format!("h{writer}");
                    let mut digests = BTreeMap::new();
                    for i in 0..8 {
                        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                        let data = noise((x >> 40) % 24, 600 << 10);
                        let name = format!("f{i}");
                        fs::write(source.join(&name), &data).unwrap();
                        digests.insert(name, blake3::hash(&data).to_string());
                    }
                    let request = Request::Backup {
                        repo: path.clone().into(),
                        sources: vec![source.clone().into()],
                        dry_run: false,
                        options: Box::new(BackupOptions {
                            host: Some(host.clone()),
                            time: Some(time.clone()),
                            ..BackupOptions::default()
                        }),
                    };
                    done(request, access(&format!("cache{writer}")));
                    if round % 2 == 0 && round + 1 < ROUNDS {
                        let repo = place.repo();
                        let lease = access("none").lock_shared(&repo).unwrap();
                        // It may have a new ID by now.
                        let mine = list(&repo, None).unwrap().into_iter();
                        let mine: Vec<_> = mine
                            .filter(|s| s.host == host && s.time == time)
                            .map(|s| s.id.parse().unwrap())
                            .collect();
                        assert!(!mine.is_empty());
                        ledger::forget(&repo, &mine, lease.timestamp().unwrap()).unwrap();
                    } else {
                        saved.lock().unwrap().insert((host, time), digests);
                    }
                }
                running.fetch_sub(1, Ordering::SeqCst);
            });
        }
        scope.spawn(|| {
            let mut runs = 0;
            while running.load(Ordering::SeqCst) > 0 {
                let request = Request::Prune {
                    repo: path.clone().into(),
                    dry_run: false,
                    options: TIGHT,
                };
                done(request, access("pruner"));
                runs += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            println!("{runs} prunes");
            assert!(runs > 0);
        });
    });
    let repo = place.repo();
    run_prune(&repo, TIGHT).unwrap();
    let report = check(&repo, Some(None), &mut Silent).unwrap();
    assert_eq!(report.problems, Vec::<String>::new());
    assert_eq!((report.unused_parts, report.incomplete), (0, 0));
    let mut found = BTreeMap::new();
    for snapshot in list(&repo, None).unwrap() {
        let id = snapshot.id.parse().unwrap();
        let entries = repo.manifest(&repo.snapshot(&id).unwrap().unwrap());
        let files = entries.unwrap().into_iter().filter_map(|entry| {
            let name = entry.path.0.file_name()?.to_str()?.to_owned();
            (entry.kind == EntryType::File).then_some((name, entry.b3))
        });
        let files: BTreeMap<_, _> = files.collect();
        assert!(
            found
                .insert((snapshot.host, snapshot.time), files)
                .is_none()
        );
    }
    assert_eq!(found, saved.into_inner().unwrap());
}

/// Whoever prunes does not have the keys of the computers that signed.
#[test]
fn signed_snapshots_are_not_written_again() {
    let place = Place::new(true);
    let key = SigningKey::generate().unwrap();
    let secret = key.secret_text().unwrap();
    let trusted = TrustedKeys::parse(&key.public_text("host").unwrap()).unwrap();
    let mut all: Vec<Snapshot> = Vec::new();
    for day in 1..=6 {
        write_day(&place.source(), day.into());
        let mut repo = place.repo();
        repo.sign_with(SigningKey::parse(&secret).unwrap());
        all.push(place.backup_to(repo, day, all.last()));
    }
    let repo = place.repo();
    forget(&repo, &[&all[0], &all[1], &all[3]]);
    let report = run_prune(&repo, TIGHT).unwrap();
    assert_eq!((report.deleted_snapshots, report.repacked_parts), (3, 0));
    assert_eq!(ids(&repo).len(), 3);
    let checked = check_signed(&repo, Some(None), Some(&trusted), &mut Silent).unwrap();
    assert_eq!(checked.problems, Vec::<String>::new());
}
