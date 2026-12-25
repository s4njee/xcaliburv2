//! RES-4: what comes back, what stays, and what never leaves the target.

mod common;

use common::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use xb_core::backup::Source;
use xb_core::dedup::MemoryIndex;
use xb_core::job::{Event, Reporter, Result, Silent};
use xb_core::restore::{Counters, Overwrite, RestoreOptions, restore, restore_entries};
use xb_format::RepositoryIdentity;
use xb_format::snapshot::{
    Archive, ByteName, Cold, Compression, Config, Entry, EntryType, Object, Repository, Snapshot,
    Speed, Store, Thaw,
};
use xb_store::LocalStore;

#[derive(Default)]
struct Log(Vec<String>);

impl Reporter for Log {
    fn report(&mut self, event: Event) -> Result<()> {
        if let Event::Warning(warning) = event {
            self.0.push(warning.message);
        }
        Ok(())
    }
    fn cancelled(&self) -> Result<()> {
        Ok(())
    }
}

type Repo = Repository<LocalStore>;

fn bring(
    repo: &Repo,
    snapshot: &Snapshot,
    target: &Path,
    options: &RestoreOptions,
) -> (Counters, Vec<String>) {
    let mut log = Log::default();
    let counters = restore(repo, snapshot, target, options, &mut log).unwrap();
    (counters, log.0)
}

/// Everything about a tree that a restore by this user should bring back.
fn state(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut links: BTreeMap<u64, PathBuf> = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        names.sort();
        for path in names {
            let rel = path.strip_prefix(root).unwrap().to_owned();
            let meta = path.symlink_metadata().unwrap();
            let mut text = format!("{:?} {:o}", meta.file_type(), meta.mode() & 0o7777);
            if !meta.is_symlink() {
                text += &format!(" {}.{:09}", meta.mtime(), meta.mtime_nsec());
                for name in xattrs(&path) {
                    let mut value = [0; 256];
                    let n = rustix::fs::lgetxattr(&path, &*name, &mut value).unwrap();
                    text += &format!(" {name}={:?}", &value[..n]);
                }
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_symlink() {
                text += &format!(" -> {:?}", fs::read_link(&path).unwrap());
            } else if meta.is_file() {
                text += &format!(
                    " {} {}",
                    meta.len(),
                    blake3::hash(&fs::read(&path).unwrap())
                );
                if meta.nlink() > 1 {
                    let first = links.entry(meta.ino()).or_insert(rel.clone());
                    text += &format!(" = {first:?}");
                }
            }
            out.insert(rel, text);
        }
    }
    out
}

fn xattrs(path: &Path) -> Vec<String> {
    let mut names = [0; 4096];
    let n = rustix::fs::llistxattr(path, &mut names).unwrap();
    names[..n]
        .split(|&byte| byte == 0)
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .filter(|name| name.contains("user."))
        .collect()
}

fn full_tree(root: &Path) {
    tree(root);
    fs::hard_link(root.join("docs/a.txt"), root.join("media/hard")).unwrap();
    fs::hard_link(root.join("media/big.bin"), root.join("zz-big-link")).unwrap();
    let mut sparse = fs::File::create(root.join("sparse")).unwrap();
    sparse.set_len(700 << 10).unwrap();
    sparse.seek(SeekFrom::Start(256 << 10)).unwrap();
    sparse.write_all(&[5; 5000]).unwrap();
    let mut large = fs::File::create(root.join("sparse-large")).unwrap();
    large.set_len(20 << 20).unwrap();
    large.seek(SeekFrom::Start(10 << 20)).unwrap();
    large.write_all(&noise(9, 100_000)).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(root.join("pipe"))
        .status();
    assert!(made.unwrap().success());
    rustix::fs::setxattr(
        root.join("docs/deep"),
        "user.note",
        b"on a folder",
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
    rustix::fs::setxattr(
        root.join("empty"),
        "user.note",
        b"on a file",
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
    fs::set_permissions(root.join("empty"), fs::Permissions::from_mode(0o400)).unwrap();
    let old =
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::new(1_000_000_000, 123_456_789);
    for path in ["docs/a.txt", "docs/deep", "media/big.bin", "empty"] {
        fs::File::open(root.join(path))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    fs::set_permissions(root.join("docs/deep"), fs::Permissions::from_mode(0o555)).unwrap();
}

/// Let the temporary directory be removed.
fn unlock(root: &Path) {
    let _ = fs::set_permissions(root.join("docs/deep"), fs::Permissions::from_mode(0o755));
}

fn sealed(dir: &Path) -> Repo {
    let mut config = Config::encrypted(TIME, Compression::Auto).unwrap();
    config.chunking = small_chunks().chunking;
    config.part_target_size = 16 << 20;
    fs::create_dir(dir).unwrap();
    let store = LocalStore::open(dir).unwrap();
    Repository::init_with_identity(store, config, RepositoryIdentity::generate()).unwrap()
}

#[test]
fn a_tree_comes_back_with_everything() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    full_tree(&source);
    for (name, repo) in [
        ("plain", open(&dir.path().join("plain"), small_chunks())),
        ("sealed", sealed(&dir.path().join("sealed"))),
    ] {
        let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
        assert!(ran.warnings.is_empty(), "{:?}", ran.warnings);
        let target = dir.path().join(format!("out-{name}"));
        let options = RestoreOptions {
            verify: true,
            ..RestoreOptions::default()
        };
        let (counters, log) = bring(&repo, &ran.snapshot, &target, &options);
        assert!(log.is_empty(), "{log:?}");
        assert_eq!(counters.failed, 0);
        assert_eq!(counters.verified, counters.files);
        assert_eq!(state(&target), state(&source));
        assert!(
            target
                .join("pipe")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_fifo()
        );
        for file in ["sparse", "sparse-large"] {
            let blocks = |root: &Path| fs::metadata(root.join(file)).unwrap().blocks();
            assert!(blocks(&target) <= blocks(&source) + 64, "{file}");
        }
        unlock(&target);
    }
    unlock(&source);
}

#[test]
fn a_part_of_a_snapshot_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    full_tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let mut n = 0;
    let mut paths = |options: RestoreOptions| {
        n += 1;
        let target = dir.path().join(format!("out{n}"));
        let (counters, log) = bring(&repo, &ran.snapshot, &target, &options);
        assert_eq!((counters.failed, &log), (0, &vec![]));
        let found: Vec<_> = state(&target)
            .into_keys()
            .map(|path| path.to_str().unwrap().to_owned())
            .collect();
        unlock(&target);
        found
    };
    let path = |path: &str| RestoreOptions {
        path: Some(path.into()),
        ..RestoreOptions::default()
    };
    assert_eq!(
        paths(path("/docs")),
        ["a.txt", "copy-of-a.txt", "deep", "deep/b.txt", "link2"]
    );
    assert_eq!(paths(path("docs/deep/")), ["b.txt"]);
    assert_eq!(paths(path("media/big.bin")), ["big.bin"]);
    // The other name of a hard link has the content when the first is not there.
    assert_eq!(paths(path("media/hard")), ["hard"]);
    assert_eq!(fs::read(dir.path().join("out4/hard")).unwrap(), b"alpha");
    assert_eq!(
        paths(RestoreOptions {
            include: vec!["b.txt".into(), "/media/mid.bin".into()],
            ..RestoreOptions::default()
        }),
        [
            "docs",
            "docs/deep",
            "docs/deep/b.txt",
            "media",
            "media/mid.bin"
        ]
    );
    assert_eq!(
        paths(RestoreOptions {
            exclude: vec![
                "*.bin".into(),
                "docs".into(),
                "sparse*".into(),
                "zz*".into()
            ],
            ..RestoreOptions::default()
        }),
        ["empty", "link", "media", "media/hard", "pipe"]
    );
    let missing = restore(
        &repo,
        &ran.snapshot,
        &dir.path().join("none"),
        &path("nothing/here"),
        &mut Log::default(),
    );
    assert!(missing.is_err());
    assert!(!dir.path().join("none").exists());
    unlock(&source);
}

#[test]
fn files_that_are_there_stay_unless_asked() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let target = dir.path().join("out");
    let options = |overwrite| RestoreOptions {
        overwrite,
        ..RestoreOptions::default()
    };
    bring(&repo, &ran.snapshot, &target, &options(Overwrite::Never));
    let total = 6 + 2;

    // The same again changes nothing.
    let before = fs::metadata(target.join("media/big.bin")).unwrap().ino();
    let (counters, _) = bring(
        &repo,
        &ran.snapshot,
        &target,
        &options(Overwrite::IfChanged),
    );
    assert_eq!(counters.kept, total);
    assert_eq!(
        before,
        fs::metadata(target.join("media/big.bin")).unwrap().ino()
    );

    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::write(target.join("docs/a.txt"), b"edited").unwrap();
    fs::File::open(target.join("docs/a.txt"))
        .unwrap()
        .set_modified(newer)
        .unwrap();
    // What an interrupted restore leaves behind.
    fs::write(target.join("media/big.bin"), b"half").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(5);
    fs::File::open(target.join("media/big.bin"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    fs::remove_file(target.join("empty")).unwrap();
    let text = |path: &str| fs::read(target.join(path)).unwrap();

    let (counters, _) = bring(&repo, &ran.snapshot, &target, &options(Overwrite::Never));
    assert_eq!(counters.kept, total - 1);
    assert_eq!(text("empty"), b"");
    assert_eq!(text("media/big.bin"), b"half");

    bring(&repo, &ran.snapshot, &target, &options(Overwrite::IfNewer));
    assert_eq!(text("docs/a.txt"), b"edited");
    assert_eq!(text("media/big.bin").len(), 6 << 20);

    let (counters, _) = bring(
        &repo,
        &ran.snapshot,
        &target,
        &options(Overwrite::IfChanged),
    );
    assert_eq!(text("docs/a.txt"), b"alpha");
    assert_eq!(counters.kept, total - 1);

    fs::write(target.join("docs/a.txt"), b"wrong").unwrap();
    let mtime = fs::metadata(source.join("docs/a.txt"))
        .unwrap()
        .modified()
        .unwrap();
    fs::File::open(target.join("docs/a.txt"))
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    // Same size and time, so only a check of the content can tell.
    let (counters, log) = bring(
        &repo,
        &ran.snapshot,
        &target,
        &RestoreOptions {
            verify: true,
            ..options(Overwrite::IfChanged)
        },
    );
    assert_eq!((counters.failed, log.len()), (1, 1));
    assert!(log[0].contains("differs"), "{log:?}");
    bring(&repo, &ran.snapshot, &target, &options(Overwrite::Always));
    assert_eq!(state(&target), state(&source));
}

#[test]
fn delete_cleans_only_what_the_backup_covered() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    tree(&source);
    fs::write(root.join("beside"), b"not in the backup").unwrap();
    let repo = open(&root.join("repo"), small_chunks());
    let mut spec = spec(&source);
    spec.sources = vec![Source::absolute(&source).unwrap()];
    let ran = run_spec(&repo, &spec, &mut MemoryIndex::default(), None);

    let target = root.join("out");
    bring(&repo, &ran.snapshot, &target, &RestoreOptions::default());
    let inside = target.join(source.strip_prefix("/").unwrap());
    assert_eq!(state(&inside), state(&source));
    let above = inside.parent().unwrap();
    fs::write(above.join("neighbour"), b"keep").unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("precious"), b"keep").unwrap();
    fs::create_dir_all(inside.join("extra/deep")).unwrap();
    fs::write(inside.join("extra/deep/file"), b"x").unwrap();
    symlink(&outside, inside.join("docs/way-out")).unwrap();
    fs::write(inside.join("docs/extra.log"), b"x").unwrap();

    let delete = |dry_run, exclude: &[&str]| RestoreOptions {
        delete: true,
        dry_run,
        exclude: exclude.iter().map(|&line| line.into()).collect(),
        ..RestoreOptions::default()
    };
    let before = state(&target);
    let (counters, _) = bring(&repo, &ran.snapshot, &target, &delete(true, &[]));
    assert_eq!(counters.deleted, 3);
    assert_eq!(state(&target), before);
    let (counters, log) = bring(&repo, &ran.snapshot, &target, &delete(false, &["*.log"]));
    let removed = log.iter().filter(|line| line.contains("removed")).count();
    assert_eq!((counters.deleted, removed), (2, 2), "{log:?}");
    assert!(inside.join("docs/extra.log").exists());
    bring(&repo, &ran.snapshot, &target, &delete(false, &[]));
    // Times of folders are those of the backup again.
    assert_eq!(state(&inside), state(&source));
    assert!(above.join("neighbour").exists());
    assert!(outside.join("precious").exists());
}

#[test]
fn delete_cleans_the_top_of_the_target_and_spares_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    tree(&source);
    let target = root.join("out");
    let kept = target.join("backups/repo");
    let repo = open(&kept, small_chunks());
    let mut spec = spec(&source);
    spec.sources = vec![Source::absolute(&source).unwrap()];
    let ran = run_spec(&repo, &spec, &mut MemoryIndex::default(), None);
    let options = |path: &Path, dry_run| RestoreOptions {
        path: Some(path.into()),
        overwrite: Overwrite::Always,
        delete: true,
        dry_run,
        repository: Some(kept.clone()),
        ..RestoreOptions::default()
    };
    fs::write(target.join("extra"), b"x").unwrap();

    let (counters, log) = bring(&repo, &ran.snapshot, &target, &options(&source, true));
    assert_eq!(counters.deleted, 1, "{log:?}");
    let has = |line: &str| log.iter().any(|other| other.starts_with(line));
    assert!(has("extra: would be removed"), "{log:?}");
    assert!(has("backups: stays"), "{log:?}");
    assert!(target.join("extra").exists());

    bring(&repo, &ran.snapshot, &target, &options(&source, false));
    assert!(!target.join("extra").exists());
    assert_eq!(
        bring(
            &repo,
            &ran.snapshot,
            &root.join("again"),
            &options(&source, false)
        )
        .0
        .failed,
        0
    );

    // Above the source nothing is known to be extra, nor for a single file.
    fs::write(target.join("extra"), b"x").unwrap();
    bring(&repo, &ran.snapshot, &target, &options(&root, false));
    assert!(target.join("extra").exists());
    let file = fs::read_dir(&source)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_file())
        .unwrap();
    bring(&repo, &ran.snapshot, &target, &options(&file, false));
    assert!(target.join("extra").exists());
}

#[test]
fn a_dry_run_names_what_it_would_replace() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("old"), b"new content").unwrap();
    fs::write(source.join("new"), b"x").unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let target = dir.path().join("out");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("old"), b"old").unwrap();
    for (overwrite, count) in [(Overwrite::Never, 0), (Overwrite::Always, 1)] {
        let options = RestoreOptions {
            dry_run: true,
            overwrite,
            ..RestoreOptions::default()
        };
        let (_, log) = bring(&repo, &ran.snapshot, &target, &options);
        assert_eq!(log.len(), count, "{log:?}");
        assert!(log.iter().all(|line| line == "old: would be replaced"));
    }
    assert_eq!(fs::read(target.join("old")).unwrap(), b"old");
}

#[test]
fn a_dry_run_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let target = dir.path().join("out");
    let options = RestoreOptions {
        dry_run: true,
        ..RestoreOptions::default()
    };
    let (counters, _) = bring(&repo, &ran.snapshot, &target, &options);
    assert_eq!(counters.files, 6);
    assert!(!target.exists());
}

#[test]
fn damaged_content_never_stays_and_the_rest_comes_back() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir(&source).unwrap();
    for i in 0..5 {
        fs::write(source.join(format!("small{i}")), noise(i, 200_000)).unwrap();
    }
    fs::write(source.join("big"), noise(50, 4 << 20)).unwrap();
    let root = dir.path().join("repo");
    let repo = open(&root, small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    let part = &ran.snapshot.parts[0];
    let path = root.join(part.tar_key().unwrap());
    let mut bytes = fs::read(&path).unwrap();
    let hit = noise(3, 200_000);
    let at = bytes
        .windows(64)
        .position(|window| window == &hit[..64])
        .unwrap();
    bytes[at + 10_000] ^= 1;
    let hit = &noise(50, 4 << 20)[2 << 20..][..64];
    let at = bytes.windows(64).position(|window| window == hit).unwrap();
    bytes[at] ^= 1;
    fs::remove_file(&path).unwrap();
    fs::write(&path, bytes).unwrap();
    let target = dir.path().join("out");
    let (counters, log) = bring(&repo, &ran.snapshot, &target, &RestoreOptions::default());
    assert_eq!(counters.failed, 2, "{log:?}");
    let left: BTreeSet<_> = state(&target).into_keys().collect();
    let expected = ["small0", "small1", "small2", "small4"].map(PathBuf::from);
    assert_eq!(left, expected.into());
}

#[test]
fn symlinks_in_the_target_lead_nowhere() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    for overwrite in [
        Overwrite::Never,
        Overwrite::IfChanged,
        Overwrite::IfNewer,
        Overwrite::Always,
    ] {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.txt"), b"mine").unwrap();
        let target = tempfile::tempdir().unwrap();
        symlink(outside.path(), target.path().join("docs")).unwrap();
        symlink(outside.path().join("a.txt"), target.path().join("empty")).unwrap();
        let options = RestoreOptions {
            overwrite,
            delete: true,
            ..RestoreOptions::default()
        };
        bring(&repo, &ran.snapshot, target.path(), &options);
        let names: Vec<_> = fs::read_dir(outside.path()).unwrap().collect();
        assert_eq!(names.len(), 1, "{overwrite:?}");
        assert_eq!(fs::read(outside.path().join("a.txt")).unwrap(), b"mine");
    }
}

/// Much of `/etc` is made of these, such as the services that are turned on.
#[test]
fn links_that_lead_out_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    fs::create_dir_all(source.join("wants")).unwrap();
    symlink("/usr/lib/a.service", source.join("wants/a.service")).unwrap();
    symlink("../../../up", source.join("wants/up")).unwrap();
    symlink("/dev/null", source.join("masked")).unwrap();
    let repo = open(&dir.path().join("repo"), small_chunks());
    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
    for overwrite in [
        Overwrite::Never,
        Overwrite::IfChanged,
        Overwrite::IfNewer,
        Overwrite::Always,
    ] {
        let options = RestoreOptions {
            overwrite,
            ..RestoreOptions::default()
        };
        let target = tempfile::tempdir().unwrap();
        let (counters, log) = bring(&repo, &ran.snapshot, target.path(), &options);
        assert_eq!(counters.failed, 0, "{log:?}");
        assert_eq!(state(target.path()), state(&source), "{overwrite:?}");
        // Again, over a link that leads elsewhere.
        fs::remove_file(target.path().join("masked")).unwrap();
        symlink("/mine", target.path().join("masked")).unwrap();
        bring(&repo, &ran.snapshot, target.path(), &options);
        let masked = fs::read_link(target.path().join("masked")).unwrap();
        let stays = match overwrite {
            Overwrite::Never => true,
            Overwrite::IfNewer => masked == Path::new("/mine"),
            _ => false,
        };
        let wanted = if stays { "/mine" } else { "/dev/null" };
        assert_eq!(masked, Path::new(wanted), "{overwrite:?}");
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 2);
    }
}

mod hostile {
    use super::*;
    use proptest::prelude::*;

    fn name() -> impl Strategy<Value = PathBuf> {
        let piece = prop_oneof![
            4 => Just("a"),
            4 => Just("b"),
            2 => Just(".."),
            1 => Just("."),
            1 => Just("/"),
            1 => Just(""),
            1 => Just("OUTSIDE"),
        ];
        proptest::collection::vec(piece, 1..5).prop_map(|pieces| {
            let mut text = pieces.join("/");
            if text.is_empty() {
                text.push('/');
            }
            text.into()
        })
    }

    fn kind() -> impl Strategy<Value = EntryType> {
        prop_oneof![
            3 => Just(EntryType::File),
            2 => Just(EntryType::Dir),
            4 => Just(EntryType::Symlink),
            2 => Just(EntryType::Hardlink),
            1 => Just(EntryType::Fifo),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

        /// The manifest reader refuses such entries. This is the wall behind it.
        #[test]
        fn manifests_cannot_write_outside_the_target(
            rows in proptest::collection::vec((name(), kind(), name(), any::<bool>()), 1..12),
            overwrite in prop_oneof![Just(Overwrite::Never), Just(Overwrite::Always)],
            delete in any::<bool>(),
        ) {
            thread_local! {
                static BASE: (tempfile::TempDir, Repo, Snapshot, Entry) = {
                    let dir = tempfile::tempdir().unwrap();
                    let source = dir.path().join("src");
                    fs::create_dir(&source).unwrap();
                    fs::write(source.join("file"), b"hostile").unwrap();
                    let repo = open(&dir.path().join("repo"), small_chunks());
                    let ran = run(&repo, &source, &mut MemoryIndex::default(), None);
                    let entry = repo.manifest(&ran.snapshot).unwrap().remove(0);
                    (dir, repo, ran.snapshot, entry)
                };
            }
            BASE.with(|(_, repo, snapshot, template)| {
                let arena = tempfile::tempdir().unwrap();
                let outside = arena.path().join("outside");
                fs::create_dir(&outside).unwrap();
                fs::write(outside.join("a"), b"mine").unwrap();
                let place = |path: &Path| -> PathBuf {
                    let text = path.to_str().unwrap();
                    text.replace("OUTSIDE", outside.to_str().unwrap()).into()
                };
                let entries: Vec<Entry> = rows.iter().map(|(path, kind, target, grouped)| {
                    let mut entry = template.clone();
                    entry.path = ByteName(place(path));
                    entry.kind = *kind;
                    if *kind == EntryType::Dir {
                        // So that the temporary directory can be removed.
                        entry.mode = 0o755;
                    }
                    if !matches!(kind, EntryType::File | EntryType::Hardlink) {
                        entry.size = 0;
                    }
                    if matches!(kind, EntryType::Symlink | EntryType::Hardlink) {
                        entry.target = Some(ByteName(place(target)));
                    }
                    if *grouped && entry.is_regular() {
                        entry.group = Some(1);
                    }
                    entry
                }).collect();
                let target = arena.path().join("target");
                let options = RestoreOptions { overwrite, delete, ..RestoreOptions::default() };
                let _ = restore_entries(repo, snapshot, &entries, &target, &options, &mut Log::default());
                let around: BTreeSet<_> = fs::read_dir(arena.path()).unwrap()
                    .map(|entry| entry.unwrap().file_name()).collect();
                assert!(around.is_subset(&["outside", "target"].map(Into::into).into()), "{around:?}");
                assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
                let mine = outside.join("a").symlink_metadata().unwrap();
                assert_eq!((mine.nlink(), mine.len()), (1, 4));
            });
        }
    }
}

/// Writes down what is read.
struct Watched(LocalStore, Mutex<BTreeSet<String>>);

impl Store for Watched {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.1.lock().unwrap().insert(key.to_owned());
        self.0.open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        self.0.put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.0.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.0.checkpoint_names()
    }
}

/// RES-7: every object takes a round trip to storage.
#[test]
fn one_file_needs_few_objects() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("src");
    fs::create_dir(&src).unwrap();
    for n in 0..40 {
        fs::write(src.join(format!("f{n}")), noise(n, 1_000_000)).unwrap();
    }
    fs::create_dir(temp.path().join("repo")).unwrap();
    let store = LocalStore::open(temp.path().join("repo")).unwrap();
    let store = Watched(store, Mutex::default());
    let repo = Repository::init(store, small_chunks()).unwrap();
    let ran = run(&repo, &src, &mut MemoryIndex::default(), None);
    assert!(ran.snapshot.parts.len() > 2);
    repo.store().1.lock().unwrap().clear();

    let target = temp.path().join("out");
    let options = RestoreOptions {
        path: Some(PathBuf::from("f7").into()),
        ..RestoreOptions::default()
    };
    restore(&repo, &ran.snapshot, &target, &options, &mut Log::default()).unwrap();
    assert_eq!(fs::read(target.join("f7")).unwrap(), noise(7, 1_000_000));
    // The manifest, and one part with its index. Not files.b3, which can be
    // larger than all of these.
    let read = repo.store().1.lock().unwrap();
    assert_eq!(read.len(), 3, "{read:?}");
    assert!(read.iter().any(|key| key.contains("manifest")), "{read:?}");
}

/// STO-8: a store whose parts are cold until some looks after somebody asked.
struct Chilled {
    store: LocalStore,
    /// The parts that were asked for, and the looks left until they are there.
    asked: Mutex<BTreeMap<String, u32>>,
}

impl Store for Chilled {
    fn open(&self, key: &str) -> io::Result<Box<dyn Object>> {
        if self.cold(key)?.is_some() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.store.open(key)
    }
    fn put_once(&self, key: &str, data: &mut dyn Read) -> io::Result<()> {
        self.store.put_once(key, data)
    }
    fn snapshot_names(&self) -> io::Result<Vec<String>> {
        self.store.snapshot_names()
    }
    fn checkpoint_names(&self) -> io::Result<Vec<String>> {
        self.store.checkpoint_names()
    }
    fn may_be_cold(&self) -> bool {
        true
    }
    fn cold(&self, key: &str) -> io::Result<Option<Cold>> {
        if !key.contains(".tar") {
            return Ok(None);
        }
        let mut all = self.asked.lock().unwrap();
        let looks = all.get_mut(key);
        let asked = looks.is_some();
        if let Some(looks) = looks {
            if *looks == 0 {
                return Ok(None);
            }
            *looks -= 1;
        }
        let archive = Archive::Deep;
        Ok(Some(Cold { archive, asked }))
    }
    fn thaw(&self, key: &str, _: Thaw) -> io::Result<()> {
        let before = self.asked.lock().unwrap().insert(key.to_owned(), 2);
        assert_eq!(before, None, "{key} was asked for twice");
        Ok(())
    }
}

#[test]
fn a_restore_asks_only_for_the_cold_parts_that_it_needs() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("src");
    fs::create_dir(&src).unwrap();
    for n in 0..40 {
        fs::write(src.join(format!("f{n}")), noise(n, 1_000_000)).unwrap();
    }
    fs::create_dir(temp.path().join("repo")).unwrap();
    let store = Chilled {
        store: LocalStore::open(temp.path().join("repo")).unwrap(),
        asked: Mutex::default(),
    };
    let repo = Repository::init(store, small_chunks()).unwrap();
    let ran = run(&repo, &src, &mut MemoryIndex::default(), None);
    assert!(ran.snapshot.parts.len() > 2);
    let asked = || repo.store().asked.lock().unwrap().len();

    let target = temp.path().join("out");
    let with = |thaw| RestoreOptions {
        path: Some(PathBuf::from("f7").into()),
        thaw,
        thaw_every: Some(Duration::from_millis(1)),
        ..RestoreOptions::default()
    };
    let try_with = |thaw| {
        let mut log = Log::default();
        restore(&repo, &ran.snapshot, &target, &with(thaw), &mut log).map(|_| log)
    };
    // Without a word about it nothing is asked for, and nothing is written.
    let error = try_with(None).err().unwrap().to_string();
    assert!(error.contains("1 of the 1 parts"), "{error}");
    assert!(error.contains("up to 48 hours"), "{error}");
    let speed = |speed| Some(Thaw { speed, days: 1 });
    let error = try_with(speed(Speed::Expedited)).err().unwrap();
    assert!(error.to_string().contains("no expedited"), "{error}");
    assert_eq!(asked(), 0);
    assert!(!target.join("f7").exists());

    try_with(speed(Speed::Standard)).unwrap();
    assert_eq!(fs::read(target.join("f7")).unwrap(), noise(7, 1_000_000));
    assert_eq!(asked(), 1);
}

#[test]
fn only_what_was_chosen_is_restored_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = root.join("src");
    fs::create_dir_all(source.join("one/deep")).unwrap();
    fs::create_dir_all(source.join("two")).unwrap();
    // Not a name in UTF-8 where the file system takes it.
    let odd = std::ffi::OsStr::from_bytes(b"one/deep/\xff*?[");
    let odd = match fs::write(source.join(odd), b"odd") {
        Ok(()) => odd,
        Err(_) => std::ffi::OsStr::new("one/deep/*?["),
    };
    for name in [
        "one/file".as_ref(),
        odd,
        "two/file".as_ref(),
        "file".as_ref(),
    ] {
        fs::write(source.join(name), b"backed up").unwrap();
    }
    let repo = open(&root.join("repo"), small_chunks());
    let mut spec = spec(&source);
    spec.sources = vec![Source::absolute(&source).unwrap()];
    let ran = run_spec(&repo, &spec, &mut MemoryIndex::default(), None);

    fs::write(source.join("one/file"), b"changed").unwrap();
    fs::write(source.join("two/file"), b"changed").unwrap();
    fs::remove_file(source.join(odd)).unwrap();
    fs::write(source.join("one/extra"), b"").unwrap();
    fs::write(source.join("two/extra"), b"").unwrap();
    fs::write(source.join("extra"), b"").unwrap();
    let options = |only: &str, dry_run| RestoreOptions {
        path: Some(source.as_path().into()),
        only: vec![source.join(only).into()],
        overwrite: Overwrite::IfChanged,
        delete: true,
        dry_run,
        measure: true,
        ..RestoreOptions::default()
    };
    let before = state(&source);
    let (counters, log) = bring(&repo, &ran.snapshot, &source, &options("one", true));
    assert_eq!(state(&source), before);
    // `one`, `one/deep`, `one/file` and the odd one.
    let found = (counters.entries, counters.folders, counters.replaced);
    assert_eq!((found, counters.deleted), ((4, 2, 1), 1), "{log:?}");
    assert_eq!((counters.parts > 0, counters.fetch > 0), (true, true));

    let (real, _) = bring(&repo, &ran.snapshot, &source, &options("one", false));
    assert_eq!((real.entries, real.deleted, real.failed), (4, 1, 0));
    assert_eq!(fs::read(source.join("one/file")).unwrap(), b"backed up");
    assert!(source.join(odd).exists());
    assert!(!source.join("one/extra").exists());
    assert_eq!(fs::read(source.join("two/file")).unwrap(), b"changed");
    assert!(source.join("two/extra").exists() && source.join("extra").exists());

    // `on` is the start of a name, not a folder above it.
    let options = options("on", true);
    let result = restore(&repo, &ran.snapshot, &source, &options, &mut Silent);
    assert!(result.unwrap_err().to_string().contains("chosen"));
}
