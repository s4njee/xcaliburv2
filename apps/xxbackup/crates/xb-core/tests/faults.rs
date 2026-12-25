//! QA-3: storage that fails, crashes and answers late. Whatever happens, each
//! committed snapshot stays whole, and the repository can be used again.
//!
//! `XXB_CRASH_RUNS` sets the number of runs and `XXB_CRASH_SEED` the first seed.

mod common;

use common::*;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Bound;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};
use xb_core::backup::{BackupSpec, Pace, backup};
use xb_core::check::check;
use xb_core::dedup::disk::DiskIndex;
use xb_core::job::{Result, Silent};
use xb_core::ledger;
use xb_core::lock::{Lease, Mode};
use xb_core::prune::{MaxUnused, PruneOptions, prune};
use xb_core::repository::Repository;
use xb_core::scan::InterimScanner;
use xb_core::snapshots::list;
use xb_format::snapshot::{Compression, Config, EntryType, Object, Store};
use xb_format::{RepositoryIdentity, SecretString};
use xb_store::{Backend, Capabilities, ObjectStat};

/// Repositories live this many runs.
const LIFE: u64 = 25;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^ (x >> 31)
    }
    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// What the storage has, which outlives every crash.
#[derive(Default)]
struct Disk {
    objects: BTreeMap<String, (Arc<Vec<u8>>, SystemTime)>,
    /// How far the clock is ahead.
    ahead: Duration,
}

/// What goes wrong during one run.
#[derive(Clone, Debug, Default)]
struct Faults {
    /// Requests until nothing answers any more.
    crash: Option<u64>,
    /// The only request that fails.
    once: Option<u64>,
    /// How many of a hundred objects cannot be deleted.
    locked: u64,
    /// How many of a hundred requests fail.
    flaky: u64,
    /// Bytes until the storage is full.
    space: Option<u64>,
    /// Lists do not have what is newer than this many requests.
    late: u64,
    /// The longest wait in microseconds, which changes the order of requests.
    delay: u64,
}

struct Faulty {
    disk: Arc<Mutex<Disk>>,
    faults: Faults,
    state: Mutex<State>,
}

struct State {
    random: Random,
    requests: u64,
    stored: u64,
    /// The request that made each object of this run.
    born: BTreeMap<String, u64>,
}

enum Fate {
    Works,
    Fails,
    /// It works, but the answer is lost.
    Unknown,
}

fn gone() -> io::Error {
    io::Error::new(ErrorKind::ConnectionReset, "the storage is gone")
}

impl Faulty {
    fn new(disk: &Arc<Mutex<Disk>>, faults: Faults, seed: u64) -> Arc<Self> {
        Arc::new(Self {
            disk: Arc::clone(disk),
            faults,
            state: Mutex::new(State {
                random: Random(seed),
                requests: 0,
                stored: 0,
                born: BTreeMap::new(),
            }),
        })
    }

    fn fate(&self) -> Fate {
        let mut state = self.state.lock().unwrap();
        state.requests += 1;
        let wait = match self.faults.delay {
            0 => 0,
            delay => state.random.below(delay),
        };
        let last = self.faults.crash.map(|at| state.requests.cmp(&at));
        let lost = state.random.chance(50);
        let fate = match last {
            Some(std::cmp::Ordering::Greater) => Fate::Fails,
            Some(std::cmp::Ordering::Equal) if lost => Fate::Unknown,
            Some(std::cmp::Ordering::Equal) => Fate::Fails,
            _ if self.faults.once == Some(state.requests)
                || state.random.chance(self.faults.flaky) =>
            {
                if lost {
                    Fate::Unknown
                } else {
                    Fate::Fails
                }
            }
            _ => Fate::Works,
        };
        drop(state);
        if wait > 0 {
            thread::sleep(Duration::from_micros(wait));
        }
        fate
    }

    fn change<T>(&self, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        match self.fate() {
            Fate::Works => work(),
            Fate::Fails => Err(gone()),
            Fate::Unknown => work().and(Err(gone())),
        }
    }

    fn read<T>(&self, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        match self.fate() {
            Fate::Works => work(),
            _ => Err(gone()),
        }
    }
}

/// Can break in the middle.
struct Reading {
    data: Cursor<Arc<Bytes>>,
    until: u64,
}

struct Bytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Read for Reading {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let at = self.data.position();
        if at >= self.until {
            return Err(gone());
        }
        let limit = usize::try_from(self.until - at).unwrap_or(usize::MAX);
        let limit = limit.min(buffer.len());
        let data: &[u8] = (**self.data.get_ref()).as_ref();
        let rest = data.get(at as usize..).unwrap_or_default();
        let n = rest.len().min(limit);
        buffer[..n].copy_from_slice(&rest[..n]);
        self.data.set_position(at + n as u64);
        Ok(n)
    }
}

impl Seek for Reading {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let len = (**self.data.get_ref()).as_ref().len() as u64;
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => len.checked_add_signed(by),
            SeekFrom::Current(by) => self.data.position().checked_add_signed(by),
        };
        let at = at.ok_or_else(|| io::Error::from(ErrorKind::InvalidInput))?;
        self.data.set_position(at);
        Ok(at)
    }
}

impl Store for Faulty {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.read(|| {
            let data = match self.disk.lock().unwrap().objects.get(key) {
                Some((data, _)) => Arc::clone(data),
                None => return Err(ErrorKind::NotFound.into()),
            };
            let mut state = self.state.lock().unwrap();
            let until = if state.random.chance(self.faults.flaky) {
                state.random.below(data.len() as u64 + 1)
            } else {
                u64::MAX
            };
            Ok(Box::new(Reading {
                data: Cursor::new(Arc::new(Bytes(data))),
                until,
            }) as _)
        })
    }

    fn put_once(&self, key: &str, input: &mut dyn Read) -> io::Result<()> {
        let mut data = Vec::new();
        input.read_to_end(&mut data)?;
        // What did not arrive as a whole is never an object.
        self.change(|| {
            let mut state = self.state.lock().unwrap();
            state.stored += data.len() as u64;
            if self.faults.space.is_some_and(|space| state.stored > space) {
                return Err(ErrorKind::StorageFull.into());
            }
            let mut disk = self.disk.lock().unwrap();
            if disk.objects.contains_key(key) {
                return Err(ErrorKind::AlreadyExists.into());
            }
            let time = SystemTime::now() + disk.ahead;
            disk.objects.insert(key.into(), (Arc::new(data), time));
            let request = state.requests;
            state.born.insert(key.into(), request);
            Ok(())
        })
    }

    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        let mut names: Vec<_> = self
            .list("snapshots/")?
            .iter()
            .filter_map(|key| key["snapshots/".len()..].split_once('/'))
            .map(|(name, _)| name.to_owned())
            .collect();
        names.dedup();
        Ok(names)
    }

    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        let keys = self.list("snapshots/")?;
        let names = keys.iter().map(|key| &key["snapshots/".len()..]);
        Ok(names
            .filter(|name| !name.contains('/'))
            .map(str::to_owned)
            .collect())
    }
}

impl Backend for Faulty {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            object_lock: false,
            storage_classes: false,
        }
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.read(|| {
            let state = self.state.lock().unwrap();
            let disk = self.disk.lock().unwrap();
            let from = (Bound::Included(prefix), Bound::Unbounded);
            let keys = disk.objects.range::<str, _>(from).map(|(key, _)| key);
            Ok(keys
                .take_while(|key| key.starts_with(prefix))
                .filter(|key| {
                    let age = state
                        .born
                        .get(*key)
                        .map_or(u64::MAX, |born| state.requests - born);
                    // No lock works without a list that has it.
                    age > self.faults.late || key.starts_with("locks/")
                })
                .cloned()
                .collect())
        })
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        let hash = blake3::hash(key.as_bytes()).as_bytes()[0];
        if u64::from(hash) * 100 / 256 < self.faults.locked {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.change(|| {
            let removed = self.disk.lock().unwrap().objects.remove(key);
            removed.map(drop).ok_or(ErrorKind::NotFound.into())
        })
    }

    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        self.read(|| {
            let disk = self.disk.lock().unwrap();
            let (data, modified) = disk
                .objects
                .get(key)
                .ok_or(io::Error::from(ErrorKind::NotFound))?;
            Ok(ObjectStat {
                size: data.len() as u64,
                modified: *modified,
            })
        })
    }
}

/// Paths of files with digests and sizes.
type Tree = BTreeMap<PathBuf, (String, u64)>;

fn identity(key: &str) -> RepositoryIdentity {
    RepositoryIdentity::from_key(&SecretString::from(key.trim())).unwrap()
}

struct World {
    dir: tempfile::TempDir,
    disk: Arc<Mutex<Disk>>,
    key: Option<String>,
    random: Random,
    /// What each backup had, by its time. False if nobody knows whether the
    /// snapshot is there.
    known: BTreeMap<String, (Tree, bool)>,
    number: u32,
    /// Seeds and lengths of the files, as they were at each backup.
    past: Vec<BTreeMap<String, (u64, usize)>>,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut random = Random(seed);
        let disk = Arc::default();
        let store: Arc<dyn Backend> = Faulty::new(&disk, Faults::default(), 0);
        let key = random.chance(30).then(|| {
            let mut key = Vec::new();
            RepositoryIdentity::generate().write_key(&mut key).unwrap();
            String::from_utf8(key).unwrap()
        });
        let mut config = match &key {
            Some(_) => Config::encrypted(TIME, Compression::Zstd).unwrap(),
            None => Config::plain(TIME).unwrap(),
        };
        let small = small_chunks();
        config.chunking = small.chunking;
        config.part_target_size = 16 << 20;
        match &key {
            Some(key) => {
                drop(Repository::init_with_identity(store, config, identity(key)).unwrap());
            }
            None => drop(Repository::init(store, config).unwrap()),
        }
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
            disk,
            key,
            random,
            known: BTreeMap::new(),
            number: 0,
            past: Vec::new(),
        };
        fs::create_dir(world.source()).unwrap();
        world
    }

    fn source(&self) -> PathBuf {
        self.dir.path().join("src")
    }

    fn open(&self, store: Arc<dyn Backend>) -> io::Result<Repository> {
        match &self.key {
            Some(key) => Repository::open_with_identity(store, identity(key)),
            None => Repository::open(store),
        }
    }

    fn calm(&self) -> Repository {
        self.open(Faulty::new(&self.disk, Faults::default(), 0))
            .unwrap()
    }

    fn faults(&mut self) -> Faults {
        let random = &mut self.random;
        let mut faults = Faults {
            delay: if random.chance(30) { 300 } else { 0 },
            late: if random.chance(20) {
                random.below(40)
            } else {
                0
            },
            ..Faults::default()
        };
        match random.below(10) {
            0..4 => faults.crash = Some(1 + random.below(60)),
            4..7 => faults.once = Some(1 + random.below(60)),
            7 => faults.flaky = 1 + random.below(8),
            8 => faults.space = Some(random.below(3 << 20)),
            _ => {}
        }
        if random.chance(20) {
            faults.locked = 10 + random.below(60);
        }
        faults
    }

    fn write_source(&mut self) -> Tree {
        let source = self.source();
        let mut files = self.past.last().cloned().unwrap_or_default();
        if !self.past.is_empty() && self.random.chance(40) {
            // Parts that wait to be deleted are of use again.
            let one = self.random.below(self.past.len() as u64);
            files = self.past[one as usize].clone();
        } else {
            for _ in 0..3 {
                let name = format!("f{}", self.random.below(12));
                let len = self.random.below(5) as usize * 30_000 + 1;
                files.insert(name, (self.random.below(40), len));
            }
            if self.random.chance(50) {
                let large = (self.random.below(4) + 100, 2 << 20);
                files.insert("large".into(), large);
            }
        }
        fs::remove_dir_all(&source).unwrap();
        fs::create_dir(&source).unwrap();
        for (name, (seed, len)) in &files {
            let path = source.join(name);
            fs::write(&path, noise(*seed, *len)).unwrap();
            // The same files make the same parts.
            let file = fs::File::open(&path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + DAY).unwrap();
        }
        let directory = fs::File::open(&source).unwrap();
        directory
            .set_modified(SystemTime::UNIX_EPOCH + DAY)
            .unwrap();
        self.past.push(files);
        let files = fs::read_dir(source).unwrap().map(|entry| {
            let path = entry.unwrap().path();
            let data = fs::read(&path).unwrap();
            let digest = blake3::hash(&data).to_string();
            let name = PathBuf::from(path.file_name().unwrap());
            (name, (digest, data.len() as u64))
        });
        files.collect()
    }

    fn lease(repo: &Repository, mode: Mode) -> Result<Lease> {
        Lease::acquire(
            Arc::clone(repo.store()),
            &repo.config().repo_id,
            "test",
            mode,
            Duration::ZERO,
            &mut || Ok(()),
        )
    }

    fn back_up(&mut self, store: Arc<dyn Backend>) -> Result<()> {
        let tree = self.write_source();
        self.number += 1;
        let time = format!(
            "2026-01-01T{:02}:{:02}:00Z",
            self.number / 60,
            self.number % 60
        );
        // Until it says that it is done it can be there or not.
        self.known.insert(time.clone(), (tree, false));
        let eager = self.random.chance(50);
        let pace = Pace {
            every: Duration::ZERO,
            share: 0,
            risk: 0,
        };
        let spec = BackupSpec {
            time: time.clone(),
            pace: if eager { pace } else { Pace::default() },
            ..spec(&self.source())
        };
        let repo = self.open(store)?;
        let lease = Self::lease(&repo, Mode::Shared)?;
        let ids: HashSet<_> = list(&repo, None)?.into_iter().map(|s| s.id).collect();
        let mut index = DiskIndex::open(&self.dir.path().join("index.db"))?;
        index.sync_where(&repo, |id| ids.contains(id))?;
        backup(
            &repo,
            &spec,
            &InterimScanner,
            None,
            &mut index,
            &mut Silent,
            &mut || lease.check(),
        )?;
        self.known.get_mut(&time).unwrap().1 = true;
        Ok(())
    }

    fn forget(&mut self, store: Arc<dyn Backend>) -> Result<()> {
        let repo = self.open(store)?;
        let lease = Self::lease(&repo, Mode::Exclusive)?;
        let all = list(&repo, None)?;
        if all.is_empty() {
            return Ok(());
        }
        let one = &all[self.random.below(all.len() as u64) as usize];
        self.known.get_mut(&one.time).unwrap().1 = false;
        // After a crash of prune there can be two of a kind.
        let twins = all.iter().filter(|other| other.time == one.time);
        let ids: Vec<_> = twins.map(|one| one.id.parse().unwrap()).collect();
        ledger::forget(&repo, &ids, lease.timestamp()?)?;
        self.known.remove(&one.time);
        Ok(())
    }

    fn prune(&mut self, store: Arc<dyn Backend>, grace: u64) -> Result<()> {
        let repo = self.open(store)?;
        let max_unused = if self.random.chance(50) {
            MaxUnused::Unlimited
        } else {
            MaxUnused::Share(100_000)
        };
        let options = PruneOptions { max_unused, grace };
        let lease = Self::lease(&repo, Mode::Exclusive)?;
        prune(&repo, options, false, &mut Silent, &lease).map(drop)
    }

    /// Every snapshot that has to be there is whole.
    fn verify(&mut self) {
        let repo = self.calm();
        let report = check(&repo, Some(None), &mut Silent).unwrap();
        assert_eq!(report.problems, Vec::<String>::new());
        let mut found = HashSet::new();
        for summary in list(&repo, None).unwrap() {
            let snapshot = repo.snapshot(&summary.id.parse().unwrap()).unwrap();
            let entries = repo.manifest(&snapshot.unwrap()).unwrap().into_iter();
            let tree: Tree = entries
                .filter(|entry| entry.kind == EntryType::File)
                .map(|entry| (entry.path.0, (entry.b3, entry.size)))
                .collect();
            let (expected, _) = self
                .known
                .get(&summary.time)
                .unwrap_or_else(|| panic!("{} came back", summary.time));
            assert_eq!(tree, *expected, "{}", summary.time);
            found.insert(summary.time);
        }
        // Now it is known.
        for (time, (_, there)) in &mut self.known {
            assert!(found.contains(time) || !*there, "{time} is lost");
            *there = found.contains(time);
        }
        self.known.retain(|_, (_, there)| *there);
    }

    fn later(&self, time: Duration) {
        self.disk.lock().unwrap().ahead += time;
    }

    fn run(&mut self, tally: &Tally) {
        let faults = self.faults();
        let seed = self.random.next();
        let late = faults.late > 0;
        let store = Faulty::new(&self.disk, faults, seed);
        let result = match self.random.below(10) {
            0..5 => self.back_up(store),
            5 | 6 => self.forget(store),
            _ => {
                // The time between marking and deleting is there for lists
                // that are late, among others.
                let grace = if late || self.random.chance(50) {
                    DAY.as_secs()
                } else {
                    0
                };
                self.prune(store, grace)
            }
        };
        let count = if result.is_ok() {
            &tally.done
        } else {
            &tally.failed
        };
        count.fetch_add(1, Ordering::Relaxed);
        self.verify();
        // The lock of a crashed process runs out.
        let days = u32::from(self.random.chance(30));
        self.later(DAY * days + DAY / 24);
    }

    /// Without faults all works again, and nothing of no use stays.
    fn recover(&mut self) {
        let calm = || Faulty::new(&self.disk, Faults::default(), 0) as Arc<dyn Backend>;
        let (first, second) = (calm(), calm());
        let store = calm();
        self.back_up(store).unwrap();
        for store in [first, second] {
            self.prune(store, 0).unwrap();
            self.later(DAY / 24);
        }
        self.verify();
        assert!(!self.known.is_empty());
        let repo = self.calm();
        let mut used = HashSet::new();
        for summary in list(&repo, None).unwrap() {
            let snapshot = repo.snapshot(&summary.id.parse().unwrap()).unwrap();
            for part in snapshot.unwrap().parts {
                used.insert(part.id);
            }
        }
        for key in repo.store().list("parts/").unwrap() {
            let id = key.rsplit('/').next().unwrap().split('.').next().unwrap();
            assert!(used.contains(id), "{key} is of no use");
        }
    }
}

#[derive(Default)]
struct Tally {
    done: AtomicU64,
    failed: AtomicU64,
}

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |text| text.parse().unwrap())
}

#[test]
fn no_fault_damages_a_snapshot() {
    let worlds = number("XXB_CRASH_RUNS", 100).div_ceil(LIFE);
    let first = number("XXB_CRASH_SEED", 1);
    let next = AtomicU64::new(0);
    let tally = Tally::default();
    let threads = thread::available_parallelism()
        .map_or(2, |n| n.get())
        .min(6);
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    if number >= worlds {
                        return;
                    }
                    let seed = first + number;
                    let _told = Told(seed);
                    let mut world = World::new(seed);
                    for _ in 0..LIFE {
                        world.run(&tally);
                    }
                    world.recover();
                }
            });
        }
    });
    let (done, failed) = (tally.done.into_inner(), tally.failed.into_inner());
    println!("{done} runs went well and {failed} failed, in {worlds} repositories");
    assert!(done > worlds && failed > worlds);
}

/// Names the seed of a failure.
struct Told(u64);

impl Drop for Told {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("XXB_CRASH_SEED={} XXB_CRASH_RUNS={LIFE}", self.0);
        }
    }
}
