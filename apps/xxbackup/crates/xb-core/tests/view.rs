//! RES-6: what a mount shows is what a restore gives.

mod common;

use common::*;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use xb_core::dedup::MemoryIndex;
use xb_core::snapshots::list;
use xb_core::view::{Node, ROOT, View};
use xb_format::snapshot::{Config, EntryType};
use xb_store::{Backend, LocalStore};

struct Place {
    dir: tempfile::TempDir,
    index: MemoryIndex,
}

impl Place {
    fn new(config: Config) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("repo")).unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        let place = Self {
            dir,
            index: MemoryIndex::default(),
        };
        xb_format::snapshot::Repository::init(place.store(), config).unwrap();
        place
    }

    fn store(&self) -> Arc<dyn Backend> {
        Arc::new(LocalStore::open(self.dir.path().join("repo")).unwrap())
    }

    fn src(&self) -> PathBuf {
        self.dir.path().join("src")
    }

    fn backup(&mut self, time: &str, host: &str, tags: &[&str]) -> String {
        let repo = xb_format::snapshot::Repository::open(self.store()).unwrap();
        let mut spec = spec(&self.src());
        spec.time = time.into();
        spec.host = host.into();
        spec.tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
        let ran = run_spec(&repo, &spec, &mut self.index, None);
        ran.snapshot.snapshot_id.as_str().to_owned()
    }

    fn view(&self) -> View {
        let repo = xb_format::snapshot::Repository::open(self.store()).unwrap();
        let all = list(&repo, None).unwrap();
        View::new(repo, None, None, all).unwrap()
    }
}

fn names(view: &View, ino: u64) -> BTreeMap<PathBuf, Node> {
    let mut all = BTreeMap::new();
    let mut after = 0;
    loop {
        // A few at a time, as the kernel does.
        let mut count = 0;
        view.list(ino, after, &mut |entry| {
            after = entry.next;
            count += 1;
            let found = view_name(&entry.name);
            assert!(all.insert(found, entry.node).is_none());
            count < 3
        })
        .unwrap();
        if count < 3 {
            return all;
        }
    }
}

fn view_name(name: &OsStr) -> PathBuf {
    PathBuf::from(name)
}

fn walk(view: &View, path: &str) -> Node {
    let mut node = view.node(ROOT).unwrap().unwrap();
    for name in Path::new(path) {
        node = view
            .lookup(node.ino, name)
            .unwrap()
            .unwrap_or_else(|| panic!("no {}", Path::new(name).display()));
    }
    node
}

fn read(view: &View, node: &Node, step: usize) -> Vec<u8> {
    let opened = view.open(node.ino).unwrap();
    let mut data = Vec::new();
    loop {
        let more = view.read(&opened, data.len() as u64, step).unwrap();
        data.extend_from_slice(&more);
        if more.len() < step {
            return data;
        }
    }
}

fn compare(view: &View, node: &Node, disk: &Path) {
    let real = disk.symlink_metadata().unwrap();
    assert_eq!(
        u64::from(node.mode),
        u64::from(real.mode() & 0o7777),
        "{disk:?}"
    );
    assert_eq!((node.uid, node.gid), (real.uid(), real.gid()));
    assert_eq!(
        node.mtime_ns,
        real.mtime() * 1_000_000_000 + real.mtime_nsec(),
        "{disk:?}"
    );
    match node.kind {
        EntryType::File => {
            assert_eq!(node.size, real.len());
            assert_eq!(u64::from(node.links), real.nlink(), "{disk:?}");
            assert!(
                read(view, node, 100_003) == fs::read(disk).unwrap(),
                "{disk:?}"
            );
        }
        EntryType::Symlink => {
            assert_eq!(view.link(node.ino).unwrap(), fs::read_link(disk).unwrap());
            assert_eq!(node.size, real.len());
        }
        EntryType::Dir => {
            let mut found = names(view, node.ino);
            for entry in fs::read_dir(disk).unwrap() {
                let entry = entry.unwrap();
                let name = PathBuf::from(entry.file_name());
                let Some(child) = found.remove(&name) else {
                    let kind = entry.file_type().unwrap();
                    assert!(!kind.is_file() && !kind.is_dir(), "no {:?}", entry.path());
                    continue;
                };
                let looked = view.lookup(node.ino, name.as_os_str()).unwrap().unwrap();
                assert_eq!(child, looked);
                assert_eq!(child, view.node(child.ino).unwrap().unwrap());
                compare(view, &child, &entry.path());
            }
            assert!(found.is_empty(), "{:?}", found.keys());
        }
        _ => {}
    }
}

#[test]
fn a_view_has_what_was_backed_up() {
    let mut place = Place::new(small_chunks());
    tree(&place.src());
    fs::write(place.src().join("chunked"), noise(7, 5 << 20)).unwrap();
    fs::write(place.src().join("empty"), "").unwrap();
    fs::hard_link(place.src().join("chunked"), place.src().join("zz-link")).unwrap();
    let id = place.backup("2026-07-25T00:00:00Z", "a", &[]);
    let view = place.view();
    let top = walk(&view, &format!("snapshots/{id}"));
    for entry in fs::read_dir(place.src()).unwrap() {
        let entry = entry.unwrap();
        if let Some(node) = view.lookup(top.ino, &entry.file_name()).unwrap() {
            compare(&view, &node, &entry.path());
        }
    }
    let first = walk(&view, &format!("snapshots/{id}/chunked"));
    let second = walk(&view, &format!("snapshots/{id}/zz-link"));
    assert_eq!(first, second);

    // From any place, and past the end.
    let data = noise(7, 5 << 20);
    let opened = view.open(first.ino).unwrap();
    for (at, len) in [
        (0, 1),
        (123_456, 1 << 20),
        (5 << 20, 10),
        ((5 << 20) - 3, 10),
        (9 << 20, 1),
    ] {
        let end = (at + len).min(data.len());
        let expected = &data[at.min(end)..end];
        assert!(
            view.read(&opened, at as u64, len).unwrap() == expected,
            "{at} {len}"
        );
    }
    assert!(
        view.lookup(top.ino, OsStr::new("no such name"))
            .unwrap()
            .is_none()
    );
    assert!(view.open(top.ino).is_err());
    assert!(view.node(12345).unwrap().is_none());

    // Many at the same time.
    std::thread::scope(|scope| {
        for step in [4096, 70_000, 131_072, 1 << 20] {
            let (view, first, data) = (&view, &first, &data);
            scope.spawn(move || assert!(read(view, first, step) == *data));
        }
    });
}

#[test]
fn hosts_tags_and_versions_lead_to_snapshots() {
    let mut place = Place::new(Config::plain(TIME).unwrap());
    let src = place.src();
    fs::create_dir_all(src.join("etc/a")).unwrap();
    fs::write(src.join("etc/a-b"), "between").unwrap();
    fs::write(src.join("etc/a/file"), "in a").unwrap();
    fs::write(src.join("etc/a0"), "after").unwrap();
    fs::write(src.join("etc/conf.txt"), "one").unwrap();
    let first = place.backup("2026-07-25T00:00:00Z", "a", &["x/y"]);
    let same = place.backup("2026-07-25T01:00:00Z", "a", &[]);
    fs::write(src.join("etc/conf.txt"), "two, longer").unwrap();
    fs::remove_file(src.join("etc/a0")).unwrap();
    let changed = place.backup("2026-07-25T02:00:00Z", "a", &[]);
    fs::write(src.join("etc/conf.txt"), "one").unwrap();
    fs::remove_dir_all(src.join("etc/a")).unwrap();
    fs::write(src.join("etc/a"), "a file now").unwrap();
    let last = place.backup("2026-07-25T03:00:00Z", "..", &[]);

    let view = place.view();
    let keys = |path: &str| -> Vec<String> {
        let names = names(&view, walk(&view, path).ino);
        let text = |name: PathBuf| name.into_os_string().into_string().unwrap();
        names.into_keys().map(text).collect()
    };
    assert_eq!(
        keys(""),
        ["hosts", "latest", "snapshots", "tags", "versions"]
    );
    let mut all = vec![first.clone(), same.clone(), changed.clone(), last.clone()];
    all.sort();
    assert_eq!(keys("snapshots"), all);
    assert_eq!(keys("hosts"), ["%2E%2E", "a"]);
    assert_eq!(keys("tags"), ["x%2Fy"]);
    let link = |path: &str| view.link(walk(&view, path).ino).unwrap();
    assert_eq!(link("latest"), Path::new("snapshots").join(&last));
    assert_eq!(
        link("hosts/a/2026-07-25T01:00:00Z"),
        Path::new("../../snapshots").join(&same)
    );
    assert_eq!(
        link("hosts/a/latest"),
        Path::new("../../snapshots").join(&changed)
    );

    assert_eq!(keys("versions"), ["etc"]);
    assert_eq!(keys("versions/etc"), ["a", "a-b", "a0", "conf.txt"]);
    // What came back is the version it was before.
    assert_eq!(
        keys("versions/etc/conf.txt"),
        ["2026-07-25T00:00:00Z.txt", "2026-07-25T02:00:00Z.txt"]
    );
    let to = link("versions/etc/conf.txt/2026-07-25T02:00:00Z.txt");
    assert_eq!(
        to,
        Path::new("../../../snapshots")
            .join(&changed)
            .join("etc/conf.txt")
    );
    // Once a directory and once a file.
    assert_eq!(keys("versions/etc/a"), ["2026-07-25T03:00:00Z", "file"]);
    assert_eq!(keys("versions/etc/a/file"), ["2026-07-25T00:00:00Z"]);
    let there = walk(&view, "versions/etc");
    assert!(
        view.lookup(there.ino, OsStr::new("none"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_large_directory_opens_at_once() {
    let mut place = Place::new(Config::plain(TIME).unwrap());
    let dir = place.src().join("many");
    fs::create_dir(&dir).unwrap();
    let count = 20_000;
    for i in 0..count {
        fs::write(dir.join(format!("file-{i:06}")), "").unwrap();
    }
    let id = place.backup("2026-07-25T00:00:00Z", "a", &[]);
    let view = place.view();
    let started = Instant::now();
    let node = walk(&view, &format!("snapshots/{id}/many"));
    let mut found = 0;
    view.list(node.ino, 0, &mut |_| {
        found += 1;
        true
    })
    .unwrap();
    assert_eq!(found, count);
    println!("{count} entries in {:?}", started.elapsed());
}
