//! FMT-8: snapshots for tar alone, and tars that become snapshots.

mod common;

use common::*;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, ErrorKind, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};
use xb_core::backup::{BackupSpec, Report, Warning, export, import_tar};
use xb_core::dedup::MemoryIndex;
use xb_core::job::{Error, Silent};
use xb_core::restore::{RestoreOptions, restore};
use xb_format::snapshot::{Compression, Config, Repository, Snapshot};
use xb_store::LocalStore;

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        Self { _dir: dir, root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

/// Several parts, with everything that is hard to get right across them.
fn mixed_tree(source: &Path) {
    tree(source);
    let write = |name: &str, data: &[u8]| fs::write(source.join(name), data).unwrap();
    fs::create_dir_all(source.join("locked/in")).unwrap();
    fs::create_dir(source.join("a")).unwrap();
    fs::create_dir(source.join("z")).unwrap();
    write("a/first", &noise(50, 700 << 10));
    write("locked/in/file", b"kept in");
    for i in 0..30 {
        write(&format!("s{i:02}"), &noise(i + 100, 900 << 10));
    }
    // Larger than a part, and with less in it than it says.
    write("t-large", &noise(99, 40 << 20));
    let mut sparse = File::create(source.join("t-sparse")).unwrap();
    sparse.seek(SeekFrom::Start(30 << 20)).unwrap();
    sparse.write_all(&noise(3, 64 << 10)).unwrap();
    sparse.set_len(60 << 20).unwrap();
    // The names of one file are far from each other.
    fs::hard_link(source.join("a/first"), source.join("m-link")).unwrap();
    fs::hard_link(source.join("a/first"), source.join("z/last")).unwrap();
    fs::hard_link(source.join("t-large"), source.join("z/large")).unwrap();
    symlink("nowhere", source.join("z/broken")).unwrap();
    let mode = |name: &str, mode| {
        fs::set_permissions(source.join(name), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode("a/first", 0o640);
    mode("s01", 0o4755);
    let mut all = Vec::new();
    walk(source, &mut |path| all.push(path.to_owned()));
    // What is in a directory comes after it.
    for (i, path) in all.iter().enumerate().rev() {
        if !path.is_symlink() {
            let time = UNIX_EPOCH + Duration::new(1_600_000_000 + i as u64, 123_456_000);
            File::open(path).unwrap().set_modified(time).unwrap();
        }
    }
    mode("locked/in", 0o555);
    mode("locked", 0o500);
}

fn walk(dir: &Path, found: &mut dyn FnMut(&Path)) {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        found(&path);
        if path.is_dir() && !path.is_symlink() {
            walk(&path, found);
        }
    }
}

/// Mode, time, content and the first name with the same inode.
type Seen = (u32, Option<i128>, String, PathBuf);

fn look(root: &Path) -> BTreeMap<PathBuf, Seen> {
    let mut all = BTreeMap::new();
    let mut inodes = BTreeMap::new();
    walk(root, &mut |path| {
        let meta = path.symlink_metadata().unwrap();
        let name = path.strip_prefix(root).unwrap().to_owned();
        let link = meta.is_symlink();
        let content = if link {
            fs::read_link(path).unwrap().display().to_string()
        } else if meta.is_dir() {
            "directory".into()
        } else {
            blake3::hash(&fs::read(path).unwrap()).to_string()
        };
        let time = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
        // Not every tar sets the time and mode of a symlink.
        let time = (!link).then_some(time);
        let mode = if link { 0 } else { meta.mode() & 0o7777 };
        let first = inodes.entry(meta.ino()).or_insert_with(|| name.clone());
        all.insert(name, (mode, time, content, first.clone()));
    });
    all
}

fn unlock(root: &Path) {
    walk(root, &mut |path| {
        if path.is_dir() && !path.is_symlink() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    });
}

/// Unpack with tar and nothing else.
fn untar(repo: &Path, snapshot: &Snapshot, target: &Path) {
    fs::create_dir(target).unwrap();
    for part in &snapshot.parts {
        let file = repo
            .join("parts")
            .join(&part.id[..2])
            .join(format!("{}.tar", part.id));
        let out = Command::new("tar")
            .arg("-xpf")
            .arg(&file)
            .arg("-C")
            .arg(target)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        fs::remove_file(target.join(".xxb/part.json")).unwrap();
        fs::remove_dir(target.join(".xxb")).unwrap();
    }
}

fn restored(repo: &Repository<LocalStore>, snapshot: &Snapshot, target: &Path) {
    let done = restore(
        repo,
        snapshot,
        target,
        &RestoreOptions::default(),
        &mut Silent,
    )
    .unwrap();
    assert_eq!(done.failed, 0);
}

#[track_caller]
fn same(one: &Path, other: &Path) {
    let (one, other) = (look(one), look(other));
    assert!(one.keys().eq(other.keys()));
    for (path, seen) in one {
        assert_eq!(seen, other[&path], "{}", path.display());
    }
}

#[test]
fn tar_alone_restores_a_standalone_snapshot() {
    let place = Place::new();
    let source = place.path("source");
    mixed_tree(&source);
    let repo = open(&place.path("repo"), small_chunks());
    let mut index = MemoryIndex::default();
    // What is there already must not be used.
    let shared = run(&repo, &source, &mut index, None).snapshot;
    let alone = BackupSpec {
        standalone: true,
        time: "2026-12-24T01:00:00Z".into(),
        ..spec(&source)
    };
    let ran = run_spec(&repo, &alone, &mut index, None);
    assert_eq!(ran.warnings, []);
    let snapshot = ran.snapshot;
    assert!(snapshot.standalone && !shared.standalone);
    assert!(snapshot.parts.len() > 3, "{}", snapshot.parts.len());
    assert!(snapshot.parts.iter().any(|part| part.size > 40 << 20));
    untar(&place.path("repo"), &snapshot, &place.path("tar"));
    same(&source, &place.path("tar"));
    let lists = place.path("repo/snapshots");
    let list = lists.join(snapshot.snapshot_id.as_str()).join("files.b3");
    let checked = Command::new("b3sum")
        .args(["--quiet", "--check"])
        .arg(list)
        .current_dir(place.path("tar"))
        .output();
    match checked {
        // Not every computer has it. CI does.
        Err(error) if error.kind() == ErrorKind::NotFound && std::env::var_os("CI").is_none() => {
            eprintln!("b3sum is not installed, so the list of files was not checked with it");
        }
        checked => {
            let checked = checked.unwrap();
            assert!(checked.status.success(), "{checked:?}");
        }
    }
    // And of course xxbackup reads it too.
    restored(&repo, &snapshot, &place.path("own"));
    same(&source, &place.path("own"));

    // One name of a file is enough to restore it.
    let options = RestoreOptions {
        path: Some("z".into()),
        ..RestoreOptions::default()
    };
    let target = place.path("one");
    let done = restore(&repo, &snapshot, &target, &options, &mut Silent).unwrap();
    assert_eq!(done.failed, 0);
    assert_eq!(fs::read(target.join("last")).unwrap(), noise(50, 700 << 10));
    // The next backup can use what is small.
    let next = BackupSpec {
        time: "2026-12-24T02:00:00Z".into(),
        ..spec(&source)
    };
    let mut fresh = MemoryIndex::default();
    xb_core::dedup::load_snapshot(&mut fresh, &repo, &snapshot).unwrap();
    let next = run_spec(&repo, &next, &mut fresh, None);
    assert!(next.counters.reused_members > 30, "{:?}", next.counters);
    restored(&repo, &next.snapshot, &place.path("next"));
    same(&source, &place.path("next"));
    for path in ["source", "tar", "own", "next"] {
        unlock(&place.path(path));
    }
}

#[test]
fn an_export_is_a_standalone_snapshot() {
    let place = Place::new();
    let source = place.path("source");
    mixed_tree(&source);
    let mut config = Config::encrypted(TIME, Compression::Zstd).unwrap();
    config.chunking = small_chunks().chunking;
    let from_dir = place.path("from");
    fs::create_dir(&from_dir).unwrap();
    let from = Repository::init_with_identity(
        LocalStore::open(&from_dir).unwrap(),
        config,
        xb_format::RepositoryIdentity::generate(),
    )
    .unwrap();
    let first = run(&from, &source, &mut MemoryIndex::default(), None).snapshot;
    let to = open(&place.path("to"), small_chunks());
    let alone = BackupSpec {
        standalone: true,
        ..spec(&source)
    };
    let copy = |from: &Repository<LocalStore>, snapshot: &Snapshot, to: &Repository<LocalStore>| {
        let mut index = MemoryIndex::default();
        export(
            from,
            snapshot,
            to,
            &alone,
            &mut index,
            &mut Silent,
            &mut || Ok(()),
        )
        .unwrap()
        .snapshot
        .unwrap()
    };
    let second = copy(&from, &first, &to);
    assert!(second.standalone);
    assert_eq!(second.stats, first.stats);
    untar(&place.path("to"), &second, &place.path("tar"));
    same(&source, &place.path("tar"));
    // From a standalone one, whose large files are in one piece.
    let again = open(&place.path("again"), small_chunks());
    let third = copy(&to, &second, &again);
    assert_eq!(
        again.manifest(&third).unwrap().len(),
        to.manifest(&second).unwrap().len()
    );
    untar(&place.path("again"), &third, &place.path("tar2"));
    same(&source, &place.path("tar2"));
    for path in ["source", "tar", "tar2"] {
        unlock(&place.path(path));
    }
}

fn import(repo: &Repository<LocalStore>, tar: Vec<u8>) -> Result<Report, Error> {
    import_tar(
        repo,
        &spec(Path::new("/")),
        Box::new(Cursor::new(tar)),
        &mut MemoryIndex::default(),
        &mut Silent,
        &mut || Ok(()),
    )
}

#[test]
fn a_tar_becomes_a_snapshot() {
    let place = Place::new();
    let source = place.path("source");
    mixed_tree(&source);
    let made = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .args(["--format=pax", "-cf", "-", "-C"])
        .arg(&source)
        .arg(".")
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let repo = open(&place.path("repo"), small_chunks());
    let report = import(&repo, made.stdout.clone()).unwrap();
    assert_eq!(report.warnings, []);
    let snapshot = report.snapshot.unwrap();
    restored(&repo, &snapshot, &place.path("out"));
    same(&source, &place.path("out"));

    // One that breaks off gives no snapshot, wherever that is.
    let len = made.stdout.len();
    for cut in [0, 300, 512, 1 << 20, len / 512 * 256 + 100, len / 2] {
        let error = import(&repo, made.stdout[..cut].to_vec()).unwrap_err();
        assert!(!error.to_string().is_empty());
    }
    assert_eq!(repo.snapshots().unwrap().len(), 1);
    for path in ["source", "out"] {
        unlock(&place.path(path));
    }
}

#[test]
fn an_unusual_tar_is_put_in_order() {
    let mut tar = tar::Builder::new(Vec::new());
    let header = |kind, size| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(0o600);
        header.set_mtime(1_600_000_000);
        header
    };
    use tar::EntryType::{Link, Regular, Symlink};
    let mut file = |name: &str, data: &str| {
        let mut header = header(Regular, data.len() as u64);
        tar.append_data(&mut header, name, data.as_bytes()).unwrap();
    };
    file("z/deep/file", "content");
    file("twice", "old");
    file("twice", "the new one");
    let mut link = |kind, name: &str, target: &str| {
        let mut header = header(kind, 0);
        tar.append_link(&mut header, name, target).unwrap();
    };
    link(Link, "a/link", "z/deep/file");
    link(Link, "b/link", "a/link");
    link(Link, "lost", "not/there");
    link(Symlink, "soft", "twice");
    link(Link, "soft-too", "soft");
    let place = Place::new();
    let repo = open(&place.path("repo"), small_chunks());
    let report = import(&repo, tar.into_inner().unwrap()).unwrap();
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(
        matches!(&report.warnings[0], Warning::Unreadable { path, .. } if path == Path::new("lost"))
    );
    let out = place.path("out");
    restored(&repo, &report.snapshot.unwrap(), &out);
    let seen = look(&out);
    let names: Vec<_> = seen.keys().map(|path| path.to_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "a",
            "a/link",
            "b",
            "b/link",
            "soft",
            "soft-too",
            "twice",
            "z",
            "z/deep",
            "z/deep/file"
        ]
    );
    assert_eq!(fs::read(out.join("twice")).unwrap(), b"the new one");
    assert_eq!(fs::read(out.join("b/link")).unwrap(), b"content");
    assert_eq!(seen[Path::new("b/link")].3, Path::new("a/link"));
    assert_eq!(seen[Path::new("z/deep/file")].3, Path::new("a/link"));
    assert_eq!(
        fs::read_link(out.join("soft-too")).unwrap(),
        Path::new("twice")
    );

    // Which of two contents a link means is lost.
    let mut tar = tar::Builder::new(Vec::new());
    for data in ["old", "new"] {
        let mut header = header(Regular, 3);
        tar.append_data(&mut header, "file", data.as_bytes())
            .unwrap();
    }
    tar.append_link(&mut header(Link, 0), "link", "file")
        .unwrap();
    let error = import(&repo, tar.into_inner().unwrap()).unwrap_err();
    assert!(error.to_string().contains("more than once"), "{error}");
}
