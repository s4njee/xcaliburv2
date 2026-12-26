//! What the targets share: a repository in memory with one real snapshot.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};
use xb_core::backup::{BackupSpec, Pace, Source, backup};
use xb_core::dedup::MemoryIndex;
use xb_core::job::Silent;
use xb_core::repository::Repository;
use xb_core::scan::{DiskScanner, ScanOptions};
use xb_format::snapshot::{Config, Object, Snapshot, Store};
use xb_store::{Backend, Capabilities, ObjectStat};

/// Decoded bytes read from one input: small inputs can hold very large runs.
pub const MOST: u64 = 4 << 20;
const TIME: &str = "2026-01-01T00:00:00Z";

type Objects = BTreeMap<String, Arc<[u8]>>;

/// A repository that forgets all.
#[derive(Default)]
pub struct Memory(pub Mutex<Objects>);

impl Store for Memory {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        let data = self.0.lock().unwrap().get(key).cloned();
        Ok(Box::new(Cursor::new(data.ok_or(ErrorKind::NotFound)?)))
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        let mut bytes = Vec::new();
        data.read_to_end(&mut bytes)?;
        let mut objects = self.0.lock().unwrap();
        if objects.contains_key(key) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        objects.insert(key.into(), bytes.into());
        Ok(())
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        let mut names: Vec<_> = self
            .list("snapshots/")?
            .iter()
            .filter_map(|key| {
                key.split('/')
                    .nth(1)
                    .filter(|_| key.matches('/').count() > 1)
            })
            .map(str::to_owned)
            .collect();
        names.dedup();
        Ok(names)
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        let keys = self.list("snapshots/")?;
        let names = keys.iter().filter(|key| key.matches('/').count() == 1);
        Ok(names
            .map(|key| key["snapshots/".len()..].to_owned())
            .collect())
    }
}

impl Backend for Memory {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            atomic_create: true,
            range_read: true,
            object_lock: false,
            storage_classes: false,
        }
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let objects = self.0.lock().unwrap();
        let keys = objects.keys().filter(|key| key.starts_with(prefix));
        Ok(keys.cloned().collect())
    }
    fn delete(&self, key: &str) -> io::Result<()> {
        let removed = self.0.lock().unwrap().remove(key);
        removed.map(drop).ok_or(ErrorKind::NotFound.into())
    }
    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        let object = self.open(key)?;
        drop(object);
        let size = self.0.lock().unwrap()[key].len() as u64;
        Ok(ObjectStat {
            size,
            modified: SystemTime::UNIX_EPOCH,
        })
    }
}

/// This process's directory below the one `fuzz.sh` made.
pub fn work() -> PathBuf {
    let base = std::env::var_os("XXB_FUZZ_WORK").expect("run this through fuzz.sh");
    let dir = PathBuf::from(base).join(std::process::id().to_string());
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn config() -> Config {
    let mut config = Config::plain(TIME).unwrap();
    // The starting inputs come from another process.
    config.repo_id = "0123456789abcdef0123456789abcdef".into();
    config.chunking.min = 64 << 10;
    config.chunking.avg = 256 << 10;
    config.chunking.max = 1 << 20;
    config.chunking.threshold = 1 << 20;
    config.part_target_size = 16 << 20;
    config
}

pub fn spec(source: &Path) -> BackupSpec {
    BackupSpec {
        sources: vec![Source {
            disk: source.to_owned(),
            tree: PathBuf::new(),
            from: None,
        }],
        time: TIME.into(),
        host: "host".into(),
        user: "user".into(),
        tags: vec!["tag".into()],
        description: String::new(),
        parent: None,
        program: "fuzz".into(),
        scan: ScanOptions::default(),
        numeric_ids: true,
        read_special: false,
        standalone: false,
        dry_run: false,
        pace: Pace {
            every: Duration::ZERO,
            share: 0,
            risk: 0,
        },
    }
}

pub struct Base {
    pub objects: Objects,
    pub snapshot: Snapshot,
}

pub fn repository(objects: Objects) -> (Arc<Memory>, Repository) {
    let memory = Arc::new(Memory(Mutex::new(objects)));
    let repo = Repository::open(Arc::clone(&memory) as Arc<dyn Backend>).unwrap();
    (memory, repo)
}

/// A snapshot of files of every kind.
pub static BASE: LazyLock<Base> = LazyLock::new(|| {
    let source = work().join("base");
    fs::create_dir_all(source.join("dir")).unwrap();
    fs::write(source.join("a"), "some text\n".repeat(50)).unwrap();
    fs::write(source.join("dir/empty"), "").unwrap();
    fs::write(source.join("dir").join("long-".repeat(30)), "long").unwrap();
    let mut x = 1u64;
    let noise = (0..1_200_000).map(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    });
    fs::write(source.join("large"), noise.collect::<Vec<_>>()).unwrap();
    fs::hard_link(source.join("a"), source.join("hard")).unwrap();
    symlink("../a", source.join("dir/link")).unwrap();
    for path in ["a", "dir/empty", "large", "dir", ""] {
        let file = fs::File::open(source.join(path)).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
    }
    let memory = Arc::new(Memory::default());
    let store = Arc::clone(&memory) as Arc<dyn Backend>;
    let repo = Repository::init(store, config()).unwrap();
    let mut index = MemoryIndex::default();
    let report = backup(
        &repo,
        &spec(&source),
        &DiskScanner,
        None,
        &mut index,
        &mut Silent,
        &mut || Ok(()),
    )
    .unwrap();
    let objects = memory.0.lock().unwrap().clone();
    Base {
        objects,
        snapshot: report.snapshot.unwrap(),
    }
});

/// Restored directories may have modes that keep us from removing what is in them.
fn unlock(dir: &Path) {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            unlock(&entry.path());
        }
    }
}

/// Everything beside the directory that a target may write to.
pub struct Fence {
    root: PathBuf,
    pub inside: PathBuf,
}

impl Fence {
    pub fn new() -> Self {
        let root = work().join("fence");
        if root.exists() {
            unlock(&root);
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("beside")).unwrap();
        fs::write(root.join("beside/file"), "beside").unwrap();
        fs::create_dir(root.join("inside")).unwrap();
        Self {
            inside: root.join("inside"),
            root,
        }
    }

    pub fn check(&self) {
        let names = |path: &Path| {
            let entries = fs::read_dir(path).unwrap();
            let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
            names.sort();
            names
        };
        assert_eq!(names(&self.root), ["beside", "inside"]);
        assert_eq!(names(&self.root.join("beside")), ["file"]);
        assert_eq!(fs::read(self.root.join("beside/file")).unwrap(), b"beside");
    }
}

/// Waits, when dropped, until the threads that a target started are gone. `std::thread::scope` returns when
/// their work is done, before the system has ended them. LeakSanitizer finds what a live thread holds by the
/// thread's number, and after about four million threads Linux gives numbers out again: it then looks at an
/// older thread and calls the new one's memory a leak. (xs/rs/xs-engine/src/fuzz.rs does the same.)
pub struct ThreadsEnd(usize);

fn threads() -> usize {
    // The kernel's own count: a list of /proc/self/task can miss threads while others end. LeakSanitizer does
    // not run on a Mac, which has no such file.
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let count = status.lines().find_map(|line| line.strip_prefix("Threads:"));
    count.map_or(0, |count| count.trim().parse().unwrap())
}

impl ThreadsEnd {
    pub fn new() -> Self {
        Self(threads())
    }
}

impl Drop for ThreadsEnd {
    fn drop(&mut self) {
        let start = std::time::Instant::now();
        while threads() > self.0 && start.elapsed() < std::time::Duration::from_secs(1) {
            std::thread::yield_now();
        }
    }
}
