//! A backup that did not finish, and the one after it (BAK-5).

mod common;

use common::*;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use xb_core::backup::{BackupSpec, Pace, backup};
use xb_core::dedup::disk::DiskIndex;
use xb_core::files_cache::{FilesCache, Mode};
use xb_core::job::{self, Error, ErrorKind, Event, Reporter, Silent};
use xb_core::scan::InterimScanner;
use xb_format::snapshot::{Compression, Config, Location, Object, Repository, Store};
use xb_format::{RepositoryIdentity, SecretString};
use xb_store::{Backend, LocalStore};

/// Fails once it has taken some parts.
struct Breaks {
    inner: LocalStore,
    left: AtomicUsize,
}

impl Store for Breaks {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.inner.open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        if key.contains(".tar") {
            self.left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                    left.checked_sub(1)
                })
                .map_err(|_| io::Error::other("the storage is gone"))?;
        }
        self.inner.put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.inner.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.inner.checkpoint_names()
    }
}

fn eager(source: &Path) -> BackupSpec {
    BackupSpec {
        pace: Pace {
            every: Duration::ZERO,
            share: 0,
            risk: 0,
        },
        ..spec(source)
    }
}

/// Files of every size, in about ten parts.
fn large_tree(source: &Path) {
    tree(source);
    for i in 0..60 {
        fs::write(source.join(format!("s{i:02}")), noise(i, 700 << 10)).unwrap();
    }
    fs::write(source.join("t-large"), noise(99, 70 << 20)).unwrap();
    fs::write(source.join("u-last"), noise(98, 3 << 20)).unwrap();
}

fn encrypted() -> Config {
    let mut config = Config::encrypted(TIME, Compression::Zstd).unwrap();
    config.chunking = small_chunks().chunking;
    config.part_target_size = 16 << 20;
    config
}

fn parts(dir: &Path) -> HashSet<String> {
    let all = LocalStore::open(dir).unwrap().list("parts/").unwrap();
    all.into_iter().filter(|key| key.contains(".tar")).collect()
}

/// Files this young would not go into the files cache.
fn age() {
    std::thread::sleep(Duration::from_millis(3100));
}

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    source: PathBuf,
    repo: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let source = root.join("src");
        large_tree(&source);
        Self {
            _dir: dir,
            source,
            repo: root.join("repo"),
            root,
        }
    }

    fn caches(&self) -> (DiskIndex, FilesCache) {
        (
            DiskIndex::open(&self.root.join("index.db")).unwrap(),
            FilesCache::open(&self.root.join("files.db"), Mode::default()).unwrap(),
        )
    }

    /// Back up until the storage has taken `count` parts.
    fn interrupted(&self, count: usize) {
        let repo = Repository::open(Breaks {
            inner: LocalStore::open(&self.repo).unwrap(),
            left: AtomicUsize::new(count),
        })
        .unwrap();
        let (mut index, files) = self.caches();
        index.sync(&repo).unwrap();
        let failed = backup(
            &repo,
            &eager(&self.source),
            &InterimScanner,
            Some(&files),
            &mut index,
            &mut Silent,
            &mut || Ok(()),
        );
        assert!(
            failed
                .unwrap_err()
                .to_string()
                .contains("the storage is gone")
        );
    }
}

/// Every checkpoint can be used by itself: its parts have all that its
/// entries need. Returns how many there are.
fn check_checkpoints<S: Store>(repo: &Repository<S>) -> usize {
    let ids = repo.checkpoints().unwrap();
    for id in &ids {
        let mut entries = Vec::new();
        let checkpoint = repo
            .read_checkpoint(id, |entry| {
                entries.push(entry);
                Ok(())
            })
            .unwrap();
        let mut members = HashSet::new();
        for part in &checkpoint.parts {
            for record in repo.part_records(part).unwrap() {
                members.insert((part.id.clone(), record.member.clone()));
                members.insert((String::new(), record.member));
            }
        }
        for entry in entries {
            match entry.loc {
                Location::Whole { part, member } => {
                    assert!(members.contains(&(part, member.0)));
                }
                Location::Chunks { chunks } => {
                    for id in chunks {
                        let name = Path::new(".xxb/c").join(id);
                        assert!(members.contains(&(String::new(), name)));
                    }
                }
            }
        }
    }
    ids.len()
}

#[test]
fn the_next_backup_goes_on_where_one_stopped() {
    let place = Place::new();
    let repo = open(&place.repo, small_chunks());
    age();
    let mut before = HashSet::new();
    // The second stops as well, and adds to what the first did.
    for count in [4, 3] {
        place.interrupted(count);
        let now = parts(&place.repo);
        assert_eq!(now.len(), before.len() + count);
        before = now;
        assert!(repo.snapshots().unwrap().is_empty());
    }
    assert!(check_checkpoints(&repo) >= 2);

    let (mut index, files) = place.caches();
    let report = index.sync(&repo).unwrap();
    assert!(report.checkpoints_added >= 1);
    let ran = run_spec(&repo, &eager(&place.source), &mut index, Some(&files));
    assert_matches_tree(&repo, &ran.snapshot, &place.source);
    assert!(ran.counters.cache_unchanged >= 20, "{:?}", ran.counters);
    let reused = ran.snapshot.parts.iter().filter(|part| {
        let key = part.tar_key().unwrap();
        before.contains(&key)
    });
    // Those that were on their way when it stopped can be missing.
    assert!(reused.count() >= 3);

    // Checkpoints of the past change nothing for later backups.
    assert_eq!(index.sync(&repo).unwrap(), Default::default());
    let again = run_spec(&repo, &spec(&place.source), &mut index, Some(&files));
    assert_eq!(again.counters.new_parts, 0);
}

#[test]
fn a_lost_cache_means_reading_again_but_not_storing_again() {
    let place = Place::new();
    let repo = open(&place.repo, small_chunks());
    place.interrupted(5);
    let mut index = DiskIndex::in_memory().unwrap();
    assert_eq!(index.sync(&repo).unwrap().checkpoints_added, 1);
    let ran = run(&repo, &place.source, &mut index, None);
    assert_matches_tree(&repo, &ran.snapshot, &place.source);
    assert_eq!(ran.counters.cache_unchanged, 0);
    let total = ran.snapshot.parts.len() as u64;
    assert!(ran.counters.new_parts <= total - 2, "{:?}", ran.counters);
}

#[test]
fn a_damaged_checkpoint_gives_way_to_the_one_before() {
    let place = Place::new();
    let repo = open(&place.repo, small_chunks());
    place.interrupted(6);
    let ids = repo.checkpoints().unwrap();
    assert!(ids.len() >= 2 && ids[0].sequence > ids[1].sequence);
    let file = |i: usize| {
        place
            .repo
            .join(format!("snapshots/{}.checkpoint.zst", ids[i]))
    };
    let bytes = fs::read(file(0)).unwrap();
    fs::write(file(0), &bytes[..bytes.len() / 2]).unwrap();
    let mut index = DiskIndex::in_memory().unwrap();
    assert_eq!(index.sync(&repo).unwrap().checkpoints_added, 1);
    let second = repo.read_checkpoint(&ids[1], |_| Ok(())).unwrap();
    assert_eq!(index.counts().unwrap().parts, second.parts.len() as u64);

    // A part that is gone does not stand in the way either.
    let gone = place.repo.join(second.parts[0].tar_key().unwrap());
    fs::remove_file(gone).unwrap();
    let mut index = DiskIndex::in_memory().unwrap();
    index.sync(&repo).unwrap();
    assert_eq!(index.counts().unwrap().parts, second.parts.len() as u64 - 1);
    let ran = run(&repo, &place.source, &mut index, None);
    assert_matches_tree(&repo, &ran.snapshot, &place.source);

    for i in 0..ids.len() {
        fs::write(file(i), "nothing").unwrap();
    }
    let mut index = DiskIndex::in_memory().unwrap();
    assert_eq!(index.sync(&repo).unwrap().checkpoints_added, 0);
}

#[test]
fn checkpoints_follow_the_schema() {
    let place = Place::new();
    fs::create_dir(&place.repo).unwrap();
    let store = || LocalStore::open(&place.repo).unwrap();
    for age in [false, true] {
        let _ = fs::remove_dir_all(&place.repo);
        fs::create_dir(&place.repo).unwrap();
        let repo = if age {
            Repository::init_with_identity(store(), encrypted(), RepositoryIdentity::generate())
                .unwrap()
        } else {
            Repository::init(store(), small_chunks()).unwrap()
        };
        let mut index = DiskIndex::in_memory().unwrap();
        run_spec(&repo, &eager(&place.source), &mut index, None);
        assert!(check_checkpoints(&repo) >= 3);
        let names = store().checkpoint_names().unwrap();
        let end = if age {
            ".checkpoint.zst.age"
        } else {
            ".checkpoint.zst"
        };
        assert!(names.iter().all(|name| name.ends_with(end)), "{names:?}");
        if !age {
            let bytes = fs::read(place.repo.join("snapshots").join(&names[0])).unwrap();
            let text = zstd::decode_all(bytes.as_slice()).unwrap();
            assert!(text.ends_with(b"]}\n"));
            let record: serde_json::Value = serde_json::from_slice(&text).unwrap();
            let schema: serde_json::Value =
                serde_json::from_str(include_str!("../../../docs/schema/checkpoint.schema.json"))
                    .unwrap();
            let mut required: Vec<_> = schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|field| field.as_str().unwrap())
                .collect();
            required.sort_unstable();
            let mut found: Vec<_> = record.as_object().unwrap().keys().collect();
            found.sort_unstable();
            assert_eq!(found, required);
        }
    }
}

struct Stop {
    parts: PathBuf,
}

impl Reporter for Stop {
    fn report(&mut self, _: Event) -> job::Result<()> {
        Ok(())
    }
    fn cancelled(&self) -> job::Result<()> {
        if parts(&self.parts).len() >= 5 {
            return Err(Error::new(ErrorKind::Cancelled, "stopped"));
        }
        Ok(())
    }
}

#[test]
fn a_cancelled_backup_leaves_a_checkpoint() {
    let place = Place::new();
    let repo = open(&place.repo, small_chunks());
    let mut index = DiskIndex::in_memory().unwrap();
    // Only the end can make one, however slow the computer is.
    let mut spec = spec(&place.source);
    spec.pace.every = Duration::from_secs(3600);
    let error = backup(
        &repo,
        &spec,
        &InterimScanner,
        None,
        &mut index,
        &mut Stop {
            parts: place.repo.clone(),
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(*error.kind(), ErrorKind::Cancelled);
    assert_eq!(check_checkpoints(&repo), 1);
}

const CHILD: &str = "XXB_TEST_KILLED_BACKUP";

/// Every encryption of a part is another object, so a part that is stored
/// again counts.
fn keyed(root: &Path) -> Repository<LocalStore> {
    let key = fs::read_to_string(root.join("key")).unwrap();
    let identity = RepositoryIdentity::from_key(&SecretString::from(key)).unwrap();
    let store = LocalStore::open(root.join("repo")).unwrap();
    Repository::open_with_identity(store, identity).unwrap()
}

/// Not a test by itself: the next one starts and kills it.
#[test]
fn killed_child() {
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let repo = keyed(&root);
    let mut index = DiskIndex::open(&root.join("index.db")).unwrap();
    let files = FilesCache::open(&root.join("files.db"), Mode::default()).unwrap();
    index.sync(&repo).unwrap();
    run_spec(&repo, &eager(&root.join("src")), &mut index, Some(&files));
}

#[test]
fn a_backup_killed_at_any_point_can_go_on() {
    let place = Place::new();
    fs::create_dir(&place.repo).unwrap();
    let identity = RepositoryIdentity::generate();
    identity
        .write_key(fs::File::create(place.root.join("key")).unwrap())
        .unwrap();
    Repository::init_with_identity(
        LocalStore::open(&place.repo).unwrap(),
        encrypted(),
        identity,
    )
    .unwrap();
    let repo = keyed(&place.root);
    let full = {
        let dir = place.root.join("full");
        let repo = open(&dir, small_chunks());
        run(
            &repo,
            &place.source,
            &mut DiskIndex::in_memory().unwrap(),
            None,
        );
        parts(&dir).len()
    };
    age();
    let mut kills = 0;
    for step in 0u64.. {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "killed_child"])
            .env(CHILD, &place.root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Let it do a little more each time, so that this ends.
        std::thread::sleep(Duration::from_millis(60 + step * 120));
        child.kill().unwrap();
        if child.wait().unwrap().success() {
            break;
        }
        kills += 1;
        let checkpoints = check_checkpoints(&repo);
        println!(
            "killed with {} parts and {checkpoints} checkpoints",
            parts(&place.repo).len()
        );
    }
    let (mut index, files) = place.caches();
    index.sync(&repo).unwrap();
    let ran = run_spec(&repo, &eager(&place.source), &mut index, Some(&files));
    assert_eq!(ran.counters.new_parts, 0);
    assert_matches_tree(&repo, &ran.snapshot, &place.source);
    // Lost with each kill are at most the parts on their way (4) and one that
    // no checkpoint lists yet.
    let stored = parts(&place.repo).len();
    println!("{kills} kills, {stored} parts stored where {full} are needed");
    assert!(stored <= full + kills * 5);
}
