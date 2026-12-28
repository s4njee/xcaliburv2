use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;
use crate::disk_image::Detach;
use crate::quirks::*;
use crate::tree::{Kind, Stamp};
use crate::{Job, JobOutcome, JobProgress, Transfer, Trash, UndoHistory, pending_jobs};

fn quiet(_: JobProgress) -> io::Result<()> {
    Ok(())
}

/// Run a system tool, the independent check on what the module reads and writes.
fn tool(program: &str, args: &[&str], path: &Path) {
    let output = Command::new(program).args(args).arg(path).output().unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?} {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn with<T>(on: u32, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            set(0);
        }
    }
    let _reset = Reset;
    set(on);
    f()
}

fn open(path: &Path) -> File {
    let parent = path.parent().unwrap().canonicalize().unwrap();
    Dir::open_absolute(&parent)
        .unwrap()
        .open_metadata(path.file_name().unwrap())
        .unwrap()
}

fn locked(path: &Path) -> bool {
    open(path).metadata().unwrap().st_flags() & LOCKS != 0
}

/// Everything a copy must keep, for each item beneath `root`.
#[derive(Debug, PartialEq)]
struct Kept {
    mode: u32,
    created: (i64, i64),
    modified: (i64, i64),
    flags: u32,
    /// The item's own rules.
    rules: Vec<Rule>,
    attributes: BTreeMap<String, String>,
}

fn kept(root: &Path) -> BTreeMap<PathBuf, Kept> {
    fn visit(root: &Path, path: &Path, all: &mut BTreeMap<PathBuf, Kept>) {
        let file = open(path);
        let meta = file.metadata().unwrap();
        let attributes = Command::new("xattr")
            .arg("-lsx")
            .arg(path)
            .output()
            .unwrap();
        all.insert(
            path.strip_prefix(root).unwrap().to_owned(),
            Kept {
                mode: meta.mode(),
                created: (meta.st_birthtime(), meta.st_birthtime_nsec()),
                modified: (meta.mtime(), meta.mtime_nsec()),
                flags: meta.st_flags() & KEPT,
                rules: rules(&file, false),
                attributes: attributes_in(&String::from_utf8(attributes.stdout).unwrap()),
            },
        );
        if meta.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                visit(root, &entry.unwrap().path(), all);
            }
        }
    }
    let mut all = BTreeMap::new();
    visit(root, root, &mut all);
    all
}

/// Each attribute `xattr -lx` printed with its bytes, but not the one macOS adds by itself.
fn attributes_in(listing: &str) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    let mut name = String::new();
    for line in listing.lines() {
        // Rows of bytes start with their offset: 00000010  6B 65 …
        let offset = line.split(' ').next().unwrap_or_default();
        if offset.len() == 8 && offset.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            all.entry(name.clone())
                .or_insert_with(String::new)
                .push_str(line);
        } else if let Some(header) = line.strip_suffix(':') {
            name = header.to_owned();
            all.insert(name.clone(), String::new());
        }
    }
    all.remove("com.apple.provenance");
    all
}

fn rules(file: &File, inherited: bool) -> Vec<Rule> {
    Acl::read(file)
        .unwrap()
        .entries()
        .into_iter()
        .filter(|entry| entry.inherited() == inherited)
        .map(|entry| entry.rule().unwrap())
        .collect()
}

struct Fixture {
    root: tempfile::TempDir,
    src: PathBuf,
    dst: PathBuf,
    jobs: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Locked items would outlive the temporary folder.
        // chflags takes links or whole trees, not both.
        let root = self.root.path();
        let unlock = ["-flags", "+uchg", "-exec", "chflags", "-h", "0", "{}", "+"];
        let _ = Command::new("find").arg(root).args(unlock).output();
        let _ = Command::new("chmod").args(["-R", "-N"]).arg(root).output();
    }
}

impl Fixture {
    fn new() -> Self {
        let root = crate::test_tempdir();
        let at = |name| root.path().join(name);
        fs::create_dir(at("source")).unwrap();
        fs::create_dir(at("target")).unwrap();
        Self {
            src: at("source"),
            dst: at("target"),
            jobs: at("jobs"),
            root,
        }
    }

    /// What this test put in the Trash. The Trash of every mounted disk is listed, and other
    /// tests have disks mounted meanwhile.
    fn trashed(&self, trash: &Trash) -> Vec<crate::TrashEntry> {
        let mut entries = trash.entries().unwrap();
        entries.retain(|entry| entry.path.starts_with(self.root.path()));
        entries
    }

    /// A folder with one of everything, which is itself hidden, locked and undeletable.
    fn tree(&self) -> PathBuf {
        let tree = self.src.join("tree");
        let inner = tree.join("inner");
        fs::create_dir_all(&inner).unwrap();
        for name in ["plain", "locked", "hidden", "denied", "inner/deep"] {
            fs::write(tree.join(name), name).unwrap();
        }
        symlink("nowhere", tree.join("link")).unwrap();
        tool("xattr", &["-w", "user.note", "kept"], &tree.join("plain"));
        tool("xattr", &["-w", "user.note", "kept"], &inner);
        fs::set_permissions(tree.join("plain"), fs::Permissions::from_mode(0o444)).unwrap();
        tool(
            "chmod",
            &["+a", "user:_www allow read"],
            &tree.join("plain"),
        );
        tool(
            "chmod",
            &["+a", "everyone deny delete"],
            &tree.join("denied"),
        );
        tool(
            "chmod",
            &["+a", "everyone deny writeattr,writesecurity"],
            &tree.join("denied"),
        );
        tool(
            "chmod",
            &["+a", "everyone deny delete,add_file,delete_child"],
            &inner,
        );
        for path in [&tree.join("plain"), &inner.join("deep"), &inner, &tree] {
            age(path);
        }
        tool("chflags", &["hidden"], &tree.join("hidden"));
        tool("chflags", &["uchg"], &tree.join("locked"));
        tool("chflags", &["-h", "uchg"], &tree.join("link"));
        tool("chflags", &["uchg,hidden"], &inner);
        tree
    }

    fn seal(&self, path: &Path) {
        tool(
            "chmod",
            &["+a", "everyone deny delete,add_subdirectory"],
            path,
        );
        tool("chflags", &["uchg,hidden"], path);
    }

    fn job(&self, source: &Path, operation: Transfer) -> Job {
        Job::create(
            &self.jobs,
            &[source.to_owned()],
            &self.dst,
            operation,
            quiet,
        )
        .unwrap()
    }

    fn resume(&self) -> JobOutcome {
        let pending = pending_jobs(&self.jobs);
        assert_eq!(pending.len(), 1);
        Job::open(&pending[0].journal).unwrap().run(quiet).unwrap()
    }

    fn assert_no_stage(&self) {
        for dir in [&self.src, &self.dst] {
            for entry in fs::read_dir(dir).unwrap() {
                let name = entry.unwrap().file_name();
                assert!(!name.as_bytes().starts_with(b".xxpart-"), "{name:?}");
            }
        }
    }
}

/// A creation date in 2001 and a modification date in 2002.
fn age(path: &Path) {
    let file = open(path);
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_MODTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // SAFETY: each call passes the one timespec its attribute takes.
    unsafe {
        for (attribute, tv_sec) in [
            (libc::ATTR_CMN_MODTIME, 1_020_000_000),
            (libc::ATTR_CMN_CRTIME, 1_000_000_000),
        ] {
            let mut time = libc::timespec { tv_sec, tv_nsec: 0 };
            list.commonattr = attribute;
            check(libc::fsetattrlist(
                file.as_raw_fd(),
                ptr::from_mut(&mut list).cast(),
                ptr::from_mut(&mut time).cast(),
                size_of::<libc::timespec>(),
                0,
            ))
            .unwrap();
        }
    }
}

fn clean(outcome: &JobOutcome) {
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.metadata_dropped, [""; 0]);
    assert!(!outcome.permissions_dropped);
}

#[test]
fn a_copy_keeps_dates_access_lists_and_flags() {
    let f = Fixture::new();
    let tree = f.tree();
    f.seal(&tree);
    let before = kept(&tree);
    assert_eq!(before[Path::new("plain")].created.0, 1_000_000_000);
    assert_eq!(before[Path::new("")].rules.len(), 1);
    clean(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
    let copied = f.dst.join("tree");
    assert_eq!(kept(&copied), before);
    assert_eq!(kept(&tree), before);
    f.assert_no_stage();
    for name in ["plain", "locked", "hidden", "denied", "inner/deep"] {
        assert!(shares_data(&tree.join(name), &copied.join(name)), "{name}");
    }
}

#[test]
fn a_copy_without_clones_keeps_the_same() {
    let f = Fixture::new();
    let tree = f.tree();
    f.seal(&tree);
    let before = kept(&tree);
    with(NO_CLONE, || {
        clean(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
    });
    let copied = f.dst.join("tree");
    assert_eq!(kept(&copied), before);
    assert!(!shares_data(&tree.join("plain"), &copied.join("plain")));
    f.assert_no_stage();
}

#[test]
fn a_clone_is_its_own_file() {
    let f = Fixture::new();
    let source = f.src.join("data");
    fs::write(&source, vec![7; 3 * 1024 * 1024]).unwrap();
    let mut reported = 0;
    let outcome = f
        .job(&source, Transfer::Copy)
        .run(|progress| {
            if let JobProgress::Copying { bytes, .. } = progress {
                reported = bytes;
            }
            Ok(())
        })
        .unwrap();
    clean(&outcome);
    assert_eq!(reported, 3 * 1024 * 1024, "progress still reaches the end");
    let copy = f.dst.join("data");
    assert!(shares_data(&source, &copy));
    fs::write(&copy, "changed").unwrap();
    assert_eq!(fs::read(&source).unwrap(), vec![7; 3 * 1024 * 1024]);
}

#[test]
fn a_clone_interrupted_while_still_locked_is_made_again_or_removed() {
    for discard in [false, true] {
        let f = Fixture::new();
        let source = f.tree().join("locked");
        let mut job = f.job(&source, Transfer::Copy);
        with(CRASH_AFTER_CLONE, || job.run(quiet).unwrap_err());
        drop(job);
        if discard {
            let pending = pending_jobs(&f.jobs);
            Job::open(&pending[0].journal).unwrap().discard().unwrap();
            assert!(!f.dst.join("locked").exists());
        } else {
            clean(&f.resume());
            assert_eq!(kept(&f.dst.join("locked")), kept(&source));
            assert!(shares_data(&source, &f.dst.join("locked")));
        }
        assert!(locked(&source));
        f.assert_no_stage();
    }
}

#[test]
fn a_cancelled_clone_leaves_nothing_behind() {
    let f = Fixture::new();
    let source = f.src.join("data");
    fs::write(&source, "data").unwrap();
    let mut job = f.job(&source, Transfer::Copy);
    job.run(|progress| match progress {
        JobProgress::Copying { bytes: 1.., .. } => Err(crashed()),
        _ => Ok(()),
    })
    .unwrap_err();
    job.discard().unwrap();
    assert!(fs::read_dir(&f.dst).unwrap().next().is_none());
}

#[test]
fn a_clone_fits_where_a_second_copy_would_not() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "APFS");
    f.src = volume.0.join("source");
    f.dst = volume.0.join("target");
    fs::create_dir(&f.src).unwrap();
    fs::create_dir(&f.dst).unwrap();
    let source = f.src.join("data");
    let mut data = vec![0; 25 * 1024 * 1024];
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = (index * 31 % 251) as u8;
    }
    fs::write(&source, &data).unwrap();
    open(&source).sync_all().unwrap();
    with(NO_CLONE, || {
        let error = f.job(&source, Transfer::Copy).run(quiet).unwrap_err();
        assert!(error.is::<crate::NoSpace>(), "{error:#}");
    });
    clean(&f.job(&source, Transfer::Copy).run(quiet).unwrap());
    assert_eq!(fs::read(f.dst.join("data")).unwrap(), data);
}

/// Compressed files look like one big hole. The system volume is full of them, and nothing
/// can be cloned from it, so this takes the path that copies data.
#[test]
fn compressed_files_are_copied_not_zeroed() {
    let f = Fixture::new();
    let source = [
        "/System/Applications/Calculator.app/Contents/Info.plist",
        "/System/Applications/TextEdit.app/Contents/Info.plist",
        "/System/Applications/Chess.app/Contents/Info.plist",
    ]
    .map(Path::new)
    .into_iter()
    .find(|path| {
        path.exists() && open(path).metadata().unwrap().st_flags() & libc::UF_COMPRESSED != 0
    })
    .expect("no compressed system file to test with");
    clean(&f.job(source, Transfer::Copy).run(quiet).unwrap());
    let copied = fs::read(f.dst.join("Info.plist")).unwrap();
    assert!(copied.iter().any(|byte| *byte != 0));
    assert_eq!(copied, fs::read(source).unwrap());
}

#[test]
fn only_one_volume_shares_data() {
    let f = Fixture::new();
    assert!(can_clone(&f.src, &f.dst));
    // The system volume has the same device number as the one we write to.
    assert!(!can_clone(Path::new("/System/Library"), &f.dst));
    let volume = Volume::new(&f, "ExFAT");
    assert!(!can_clone(&volume.0, &volume.0));
}

/// The files have the same APFS clone ID, so neither has data of its own.
fn shares_data(left: &Path, right: &Path) -> bool {
    const CLONE_ID: u32 = 0x100; // ATTR_CMNEXT_CLONEID
    const EXTENDED: u32 = 0x20; // FSOPT_ATTR_CMN_EXTENDED
    let id = |path: &Path| {
        let mut list = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: 0,
            volattr: 0,
            dirattr: 0,
            fileattr: 0,
            forkattr: CLONE_ID,
        };
        let mut reply = [0_u8; 12]; // length, then the ID
        // SAFETY: the buffer has the size that is passed.
        check(unsafe {
            libc::fgetattrlist(
                open(path).as_raw_fd(),
                ptr::from_mut(&mut list).cast(),
                reply.as_mut_ptr().cast(),
                reply.len(),
                EXTENDED,
            )
        })
        .unwrap();
        assert_eq!(reply[..4], 12_u32.to_ne_bytes());
        u64::from_ne_bytes(reply[4..].try_into().unwrap())
    };
    id(left) != 0 && id(left) == id(right)
}

#[test]
fn a_locked_file_and_link_copy_on_their_own() {
    let f = Fixture::new();
    let tree = f.tree();
    for name in ["locked", "link", "denied", "plain"] {
        let source = tree.join(name);
        clean(&f.job(&source, Transfer::Copy).run(quiet).unwrap());
        assert_eq!(kept(&f.dst.join(name)), kept(&source), "{name}");
    }
    f.assert_no_stage();
}

#[test]
fn a_locked_file_replaces_another_after_an_interruption() {
    let f = Fixture::new();
    let source = f.tree().join("locked");
    fs::write(f.dst.join("locked"), "old").unwrap();
    let mut job = f.job(&source, Transfer::Copy);
    let outcome = job.run(quiet).unwrap();
    let permit = outcome.errors[0]
        .conflict_details
        .unwrap()
        .overwrite
        .unwrap();
    job.overwrite(permit).unwrap();
    with(CRASH_DURING_SEAL, || job.run(quiet).unwrap_err());
    drop(job);
    clean(&f.resume());
    assert_eq!(kept(&f.dst.join("locked")), kept(&source));
    f.assert_no_stage();
}

#[test]
fn an_interrupted_finish_is_completed_on_resume() {
    for crash in [CRASH_DURING_SEAL, CRASH_AFTER_SEAL] {
        let f = Fixture::new();
        let tree = f.tree();
        f.seal(&tree);
        let before = kept(&tree);
        let mut job = f.job(&tree, Transfer::Copy);
        with(crash, || job.run(quiet).unwrap_err());
        drop(job);
        assert!(f.dst.join("tree").exists(), "already published");
        assert_eq!(locked(&f.dst.join("tree")), crash == CRASH_AFTER_SEAL);
        // The journal has what is left to do; the source may be gone by now.
        unseal(&open(&tree)).unwrap();
        fs::rename(&tree, f.src.join("elsewhere")).unwrap();
        clean(&f.resume());
        assert_eq!(kept(&f.dst.join("tree")), before);
        f.assert_no_stage();
    }
}

/// Stop at every progress report in turn, then resume or discard.
#[test]
fn a_stage_with_locked_items_resumes_and_discards() {
    for (discard, quirks) in [(false, 0), (true, 0), (false, NO_CLONE), (true, NO_CLONE)] {
        for stop in 0.. {
            set(quirks);
            let f = Fixture::new();
            let tree = f.tree();
            f.seal(&tree);
            let before = kept(&tree);
            let mut job = f.job(&tree, Transfer::Copy);
            let mut seen = 0;
            let result = job.run(|_| {
                seen += 1;
                if seen > stop {
                    return Err(crashed());
                }
                Ok(())
            });
            drop(job);
            if result.is_ok() {
                set(0);
                assert!(stop > 10, "the job was never interrupted");
                break;
            }
            let pending = pending_jobs(&f.jobs);
            let mut job = Job::open(&pending[0].journal).unwrap();
            if discard {
                job.discard().unwrap();
            } else {
                clean(&job.run(quiet).unwrap());
                assert_eq!(kept(&f.dst.join("tree")), before, "stopped at {stop}");
            }
            assert_eq!(kept(&tree), before);
            f.assert_no_stage();
        }
    }
}

#[test]
fn what_the_destination_refuses_is_reported_even_after_a_restart() {
    let f = Fixture::new();
    let tree = f.tree();
    f.seal(&tree);
    let all = NO_ACL | NO_FLAGS | NO_CREATED | NO_XATTR;
    let mut job = f.job(&tree, Transfer::Copy);
    with(all | CRASH_DURING_SEAL, || job.run(quiet).unwrap_err());
    drop(job);
    let outcome = f.resume();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        outcome.metadata_dropped,
        [
            "creation dates",
            "access lists",
            "locked or hidden flags",
            "extended attributes"
        ]
    );
    assert_eq!(
        fs::read(f.dst.join("tree/inner/deep")).unwrap(),
        b"inner/deep"
    );

    // Only what was lost is named.
    let f = Fixture::new();
    let file = f.src.join("file");
    fs::write(&file, "data").unwrap();
    with(NO_ACL | NO_FLAGS | NO_XATTR, || {
        clean(&f.job(&file, Transfer::Copy).run(quiet).unwrap());
    });
}

#[test]
fn inherited_rules_follow_the_folder_that_hands_them_down() {
    let f = Fixture::new();
    let hand_down = "file_inherit,directory_inherit";
    tool(
        "chmod",
        &["+a", &format!("user:_www allow read,{hand_down}")],
        &f.src,
    );
    tool(
        "chmod",
        &["+a", &format!("user:_ftp allow read,{hand_down}")],
        &f.dst,
    );
    let tree = f.src.join("tree");
    fs::create_dir(&tree).unwrap();
    tool(
        "chmod",
        &["+a", &format!("group:staff allow write,{hand_down}")],
        &tree,
    );
    fs::write(tree.join("file"), "data").unwrap();
    assert_eq!(rules(&open(&tree.join("file")), true).len(), 2);

    clean(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
    let copied = f.dst.join("tree");
    // From the new parent, not the old one.
    let handed = rules(&open(&copied), true);
    assert_eq!(handed.len(), 1);
    assert!(
        rules(&open(&f.dst), false)
            .iter()
            .any(|rule| rule.2 == handed[0].2)
    );
    // The folder's own rule, and through it the file's.
    let own = rules(&open(&copied), false);
    assert_eq!(own, rules(&open(&tree), false));
    let file = rules(&open(&copied.join("file")), true);
    assert_eq!(file.len(), 2);
    assert!(file.contains(&own[0]) && file.contains(&handed[0]));
}

#[test]
fn undo_trashes_a_locked_copy_even_when_interrupted() {
    let f = Fixture::new();
    let tree = f.tree();
    f.seal(&tree);
    let before = kept(&tree);
    let history = UndoHistory::new(&f.jobs);
    let trash = Trash::new(&f.root.path().join("data"));
    clean(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
    with(CRASH_AFTER_UNSEAL, || history.undo(&trash).unwrap_err());
    assert_eq!(history.undo(&trash).unwrap(), Some(1));
    assert!(!f.dst.join("tree").exists());
    assert_eq!(f.trashed(&trash).len(), 1);
    assert_eq!(kept(&tree), before, "the original stays locked");
}

#[test]
fn undo_leaves_a_changed_copy_locked_and_in_place() {
    let f = Fixture::new();
    let tree = f.tree();
    f.seal(&tree);
    let history = UndoHistory::new(&f.jobs);
    let trash = Trash::new(&f.root.path().join("data"));
    clean(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
    let copied = f.dst.join("tree");
    fs::write(copied.join("hidden"), "edited").unwrap();
    history.undo(&trash).unwrap_err();
    assert!(locked(&copied));
    assert_eq!(fs::read(copied.join("hidden")).unwrap(), b"edited");
}

#[test]
fn a_new_file_from_a_template_is_new_and_unlocked() {
    let f = Fixture::new();
    let tree = f.tree();
    let made = crate::make_file(&f.dst, OsStr::new("new"), Some(&tree.join("locked"))).unwrap();
    assert!(!locked(&made));
    let made = crate::make_file(&f.dst, OsStr::new("aged"), Some(&tree.join("plain"))).unwrap();
    assert_ne!(
        open(&made).metadata().unwrap().st_birthtime(),
        1_000_000_000
    );
    assert!(rules(&open(&made), false).is_empty());
}

/// A mounted disk image, detached when dropped.
pub(crate) struct Volume(pub PathBuf, #[expect(dead_code)] Detach);

impl Volume {
    fn new(f: &Fixture, format: &str) -> Self {
        Self::at(f.root.path(), format)
    }

    pub(crate) fn at(folder: &Path, format: &str) -> Self {
        let image = folder.join(format!("{format}.dmg"));
        let mount = folder.join(format!("volume {format}"));
        fs::create_dir(&mount).unwrap();
        // Now and then a busy Mac fails to make one.
        for attempt in 1.. {
            let output = Command::new("hdiutil")
                .args([
                    "create", "-size", "40m", "-fs", format, "-volname", "xxtest",
                ])
                .args(["-ov".as_ref(), image.as_os_str()])
                .output()
                .unwrap();
            if output.status.success() {
                break;
            }
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(attempt < 5, "no {format} disk image: {error}");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        Self::attach(&image, mount)
    }

    fn attach(image: &Path, mount: PathBuf) -> Self {
        let detach = Detach::at_the_end(image);
        tool(
            "hdiutil",
            &[
                "attach",
                "-quiet",
                "-nobrowse",
                "-mountpoint",
                mount.to_str().unwrap(),
            ],
            image,
        );
        Self(mount, detach)
    }
}

#[test]
fn a_move_to_another_volume_keeps_everything_and_removes_the_source() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "APFS");
    f.dst = volume.0.clone();
    let tree = f.tree();
    let before = kept(&tree);
    clean(&f.job(&tree, Transfer::Move).run(quiet).unwrap());
    assert_eq!(kept(&f.dst.join("tree")), before);
    assert!(!tree.exists());
    f.assert_no_stage();

    // Undo brings it back the same way.
    let trash = Trash::new(&f.root.path().join("data"));
    assert_eq!(UndoHistory::new(&f.jobs).undo(&trash).unwrap(), Some(1));
    assert_eq!(kept(&tree), before);
    assert!(!f.dst.join("tree").exists());
    f.assert_no_stage();
}

/// What of `source` a copy at `copy` doesn't have. Formats keep dates to the second at best.
fn losses(source: &Path, copy: &Path) -> BTreeSet<(PathBuf, String)> {
    let near = |a: (i64, i64), b: (i64, i64)| (a.0 - b.0).abs() <= 1;
    let copied = kept(copy);
    let mut lost = BTreeSet::new();
    for (path, item) in kept(source) {
        let mut lose = |what: &str| lost.insert((path.clone(), what.to_owned()));
        let Some(new) = copied.get(&path) else {
            lose("item");
            continue;
        };
        let from = source.join(&path);
        if from.is_symlink() {
            if fs::read_link(&from).ok() != fs::read_link(copy.join(&path)).ok() {
                lose("target");
            }
        } else if from.is_file() && fs::read(&from).unwrap() != fs::read(copy.join(&path)).unwrap()
        {
            lose("data");
        }
        if item.mode != new.mode {
            lose("mode");
        }
        if !near(item.created, new.created) {
            lose("created");
        }
        if !near(item.modified, new.modified) {
            lose("modified");
        }
        if item.flags != new.flags {
            lose("flags");
        }
        if item.rules != new.rules {
            lose("rules");
        }
        for (name, value) in &item.attributes {
            if new.attributes.get(name) != Some(value) {
                lose(name);
            }
        }
    }
    lost
}

/// XXPLORER-N2 on the real thing, where renaming can't refuse to replace and nothing has links.
#[test]
fn an_interrupted_move_on_exfat_resumes() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "ExFAT");
    f.src = volume.0.join("from");
    f.dst = volume.0.join("to");
    fs::create_dir(&f.src).unwrap();
    fs::create_dir(&f.dst).unwrap();
    fs::write(f.src.join("file"), "text").unwrap();
    fs::write(f.src.join("empty"), "").unwrap();
    fs::create_dir(f.src.join("folder")).unwrap();
    fs::write(f.src.join("folder/inner"), "inner").unwrap();
    for name in ["file", "empty", "folder"] {
        let mut job = f.job(&f.src.join(name), Transfer::Move);
        with(CRASH_AFTER_CLAIM, || job.run(quiet).unwrap_err());
        assert!(f.src.join(name).exists());
        assert!(f.dst.join(name).exists(), "the claim");
        drop(job);
        clean(&f.resume());
        assert!(!f.src.join(name).exists());
    }
    assert_eq!(fs::read(f.dst.join("file")).unwrap(), b"text");
    assert_eq!(fs::read(f.dst.join("empty")).unwrap(), b"");
    assert_eq!(fs::read(f.dst.join("folder/inner")).unwrap(), b"inner");
}

/// MAC-T2: every kind of metadata, after each operation and on each format, against `cp -Rp`.
#[test]
fn no_operation_loses_metadata_that_cp_keeps() {
    for format in ["APFS", "Case-sensitive APFS", "HFS+", "ExFAT"] {
        let mut f = Fixture::new();
        let volume = Volume::new(&f, format);
        let tree = f.tree();
        let rich = tree.join("rich");
        fs::write(&rich, "rich").unwrap();
        fs::write(rich.join("..namedfork/rsrc"), "a resource fork").unwrap();
        let info = "54455854747478740000".to_owned() + &"0".repeat(44);
        let large = "5A".repeat(20_000);
        for (name, hex) in [
            ("com.apple.FinderInfo", info.as_str()),
            ("com.apple.metadata:_kMDItemUserTags", "62706C697374"),
            ("user.large", &large),
        ] {
            tool("xattr", &["-wx", name, hex], &rich);
        }
        let quarantine = "0083;5f000000;Safari;";
        tool("xattr", &["-w", "com.apple.quarantine", quarantine], &rich);
        tool(
            "xattr",
            &["-s", "-w", "user.note", "link"],
            &tree.join("hidden"),
        );
        tool("chmod", &["+a", "user:_www allow read"], &rich);
        fs::write(tree.join("program"), "#!/bin/sh").unwrap();
        fs::set_permissions(tree.join("program"), fs::Permissions::from_mode(0o751)).unwrap();
        fs::write(tree.join("empty"), "").unwrap();
        age(&rich);
        age(&tree);
        let exfat = format == "ExFAT";
        if exfat {
            for name in ["link", "denied"] {
                unseal(&open(&tree.join(name))).unwrap();
                fs::remove_file(tree.join(name)).unwrap(); // exFAT has no links
            }
        }
        let place = |name: &str| {
            let folder = volume.0.join(name);
            fs::create_dir(&folder).unwrap();
            folder
        };

        // cp may complain about what the format can't hold. What it did copy counts.
        let reference = place("cp").join("tree");
        let _ = Command::new("cp")
            .arg("-Rp")
            .args([&tree, &reference])
            .output()
            .unwrap();
        let allowed = losses(&tree, &reference);
        let check = |what: &str, copy: &Path| {
            let lost = losses(&tree, copy);
            let more: Vec<_> = lost.difference(&allowed).collect();
            assert!(more.is_empty(), "{format}, {what}: {more:?}");
            if !exfat {
                assert!(lost.is_empty(), "{format}, {what}: {lost:?}");
            }
        };
        let report = |outcome: &JobOutcome| {
            assert!(outcome.errors.is_empty(), "{format}: {:?}", outcome.errors);
            if exfat {
                assert!(outcome.permissions_dropped);
                assert!(outcome.metadata_dropped.contains(&"access lists"));
            } else {
                clean(outcome);
            }
        };

        f.dst = place("copy");
        report(&f.job(&tree, Transfer::Copy).run(quiet).unwrap());
        check("copy", &f.dst.join("tree"));

        f.dst = place("resumed");
        let mut job = f.job(&tree, Transfer::Copy);
        job.run(|progress| match progress {
            JobProgress::Ready { .. } => Err(crashed()),
            _ => Ok(()),
        })
        .unwrap_err();
        drop(job);
        report(&f.resume());
        check("resumed copy", &f.dst.join("tree"));

        // From the volume to itself: nothing more is lost.
        let there = f.dst.join("tree");
        f.dst = place("within");
        let outcome = f.job(&there, Transfer::Copy).run(quiet).unwrap();
        assert!(outcome.errors.is_empty(), "{format}: {:?}", outcome.errors);
        check("copy within the volume", &f.dst.join("tree"));

        f.dst = place("replaced");
        let old = f.dst.join(rich.file_name().unwrap());
        fs::write(&old, "old").unwrap();
        let mut job = f.job(&rich, Transfer::Copy);
        overwrite(&mut job);
        report(&job.run(quiet).unwrap());
        drop(job);
        let lost = losses(&rich, &old);
        let named = Path::new(rich.file_name().unwrap());
        assert!(
            lost.iter()
                .all(|(_, what)| allowed.contains(&(named.to_owned(), what.clone()))),
            "{format}, replacing: {lost:?}"
        );

        f.dst = place("moved");
        let before = kept(&tree);
        report(&f.job(&tree, Transfer::Move).run(quiet).unwrap());
        assert!(!tree.exists());
        f.assert_no_stage();
        if exfat {
            continue;
        }
        let trash = Trash::new(&f.root.path().join("data"));
        assert_eq!(UndoHistory::new(&f.jobs).undo(&trash).unwrap(), Some(1));
        if format != "HFS+" {
            assert_eq!(kept(&tree), before, "{format}, move and undo");
        }
        check("the other copies still match after undo", &there);
        f.assert_no_stage();
    }
}

#[test]
fn a_locked_item_is_not_half_moved() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "APFS");
    f.dst = volume.0.clone();
    let tree = f.tree();
    for name in ["locked", "denied"] {
        let source = tree.join(name);
        let before = kept(&source);
        let outcome = f.job(&source, Transfer::Move).run(quiet).unwrap();
        assert_eq!(outcome.errors.len(), 1);
        // Only a lock can be lifted. An access rule isn't ours to change.
        assert_eq!(outcome.errors[0].unlock.is_some(), name == "locked");
        assert!(!f.dst.join(name).exists(), "no second copy");
        assert_eq!(kept(&source), before);
        f.assert_no_stage();
    }
    // A denial about someone else doesn't matter.
    let other = tree.join("hidden");
    tool("chmod", &["+a", "user:_www deny delete"], &other);
    let before = kept(&other);
    clean(&f.job(&other, Transfer::Move).run(quiet).unwrap());
    assert_eq!(kept(&f.dst.join("hidden")), before);
    assert!(!other.exists());
}

#[test]
fn an_exfat_volume_gets_the_data_and_the_job_says_what_it_lost() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "ExFAT");
    f.dst = volume.0.clone();
    let tree = f.tree();
    for name in ["link", "denied"] {
        unseal(&open(&tree.join(name))).unwrap();
        fs::remove_file(tree.join(name)).unwrap(); // exFAT has no links
    }
    let check = |outcome: &JobOutcome| {
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        assert!(outcome.permissions_dropped);
        assert!(outcome.metadata_dropped.contains(&"access lists"));
        let copied = f.dst.join("tree");
        let file = open(&copied.join("plain"));
        assert_eq!(file.metadata().unwrap().st_birthtime(), 1_000_000_000);
        assert_eq!(fs::read(copied.join("plain")).unwrap(), b"plain");
        assert_eq!(fs::read(copied.join("inner/deep")).unwrap(), b"inner/deep");
        let mut note = [0; 8];
        let size = rustix::fs::getxattr(copied.join("plain"), "user.note", &mut note).unwrap();
        assert_eq!(&note[..size], b"kept");
        f.assert_no_stage();
    };
    // An interrupted copy keeps the attributes macOS put in companion files.
    let mut job = f.job(&tree, Transfer::Copy);
    job.run(|progress| match progress {
        JobProgress::Ready { .. } => Err(crashed()),
        _ => Ok(()),
    })
    .unwrap_err();
    drop(job);
    check(&f.resume());
    unseal(&open(&f.dst.join("tree/locked"))).unwrap();
    tool("chflags", &["-R", "nouchg"], &f.dst.join("tree"));
    fs::remove_dir_all(f.dst.join("tree")).unwrap();

    check(&f.job(&tree, Transfer::Move).run(quiet).unwrap());
    assert!(!tree.exists());
}

fn rename(f: &Fixture, from: &Path, to: &str) -> Job {
    let mappings = [(from.to_owned(), to.into())];
    Job::rename(&f.jobs, from.parent().unwrap(), &mappings, quiet).unwrap()
}

/// Run until the job asks about a lock, and agree.
fn agree(job: &mut Job) {
    let mut outcome = job.run(quiet).unwrap();
    assert_eq!(outcome.errors.len(), 1);
    let error = outcome.errors.remove(0);
    assert!(format!("{:#}", error.error).ends_with("is locked"));
    job.unlock(error.unlock.expect("no permit")).unwrap();
}

/// Run until the job reports a name conflict, and overwrite.
fn overwrite(job: &mut Job) {
    let outcome = job.run(quiet).unwrap();
    let conflict = outcome.errors[0].conflict_details.expect("no conflict");
    job.overwrite(conflict.overwrite.unwrap()).unwrap();
}

#[test]
fn a_locked_item_is_renamed_only_after_asking_and_stays_locked() {
    for (name, flags) in [("file", "uchg"), ("log", "uappnd"), ("folder", "uchg")] {
        let f = Fixture::new();
        let trash = Trash::new(&f.root.path().join("data"));
        let source = f.src.join(name);
        if name == "folder" {
            fs::create_dir(&source).unwrap();
            fs::write(source.join("inside"), "x").unwrap();
        } else {
            fs::write(&source, "x").unwrap();
        }
        tool("chflags", &[flags], &source);
        let before = kept(&source);
        let mut job = rename(&f, &source, "new");
        agree(&mut job);
        assert_eq!(kept(&source), before, "asking changes nothing");
        assert!(!f.src.join("new").exists());
        clean(&job.run(quiet).unwrap());
        drop(job);
        assert_eq!(kept(&f.src.join("new")), before);
        assert!(!source.exists());
        assert_eq!(UndoHistory::new(&f.jobs).undo(&trash).unwrap(), Some(1));
        assert_eq!(kept(&source), before, "undo keeps the lock without asking");
    }
}

#[test]
fn an_interrupted_rename_locks_the_item_again() {
    for crash in [CRASH_AFTER_UNLOCK, CRASH_BEFORE_RELOCK] {
        for discard in [false, true] {
            let f = Fixture::new();
            let source = f.tree().join("locked");
            let before = kept(&source);
            let mut job = rename(&f, &source, "new");
            agree(&mut job);
            with(crash, || job.run(quiet).unwrap_err());
            drop(job);
            let renamed = source.with_file_name("new");
            let moved = crash == CRASH_BEFORE_RELOCK;
            assert_eq!(renamed.exists(), moved);
            assert!(!locked(if moved { &renamed } else { &source }));
            if discard {
                let pending = pending_jobs(&f.jobs);
                Job::open(&pending[0].journal).unwrap().discard().unwrap();
            } else {
                clean(&f.resume());
            }
            let now = if moved || !discard { &renamed } else { &source };
            assert_eq!(kept(now), before, "crash {crash}, discard {discard}");
        }
    }
}

#[test]
fn a_failed_rename_locks_the_item_again_and_can_still_overwrite() {
    let f = Fixture::new();
    let tree = f.tree();
    let source = tree.join("locked");
    let before = kept(&source);
    let mut job = rename(&f, &source, "new");
    agree(&mut job);
    fs::write(tree.join("new"), "taken meanwhile").unwrap();
    overwrite(&mut job);
    assert_eq!(kept(&source), before);
    clean(&job.run(quiet).unwrap());
    assert_eq!(kept(&tree.join("new")), before);
    assert_eq!(fs::read(tree.join("new")).unwrap(), b"locked");
    assert!(!source.exists());
}

#[test]
fn the_name_is_asked_about_before_the_lock() {
    let f = Fixture::new();
    let tree = f.tree();
    let mut job = rename(&f, &tree.join("locked"), "plain");
    let outcome = job.run(quiet).unwrap();
    assert!(outcome.errors[0].conflict && outcome.errors[0].unlock.is_none());
    job.keep_both(0).unwrap();
    agree(&mut job);
    clean(&job.run(quiet).unwrap());
    assert!(locked(&tree.join("plain (2)")));
}

#[test]
fn a_locked_item_is_replaced_only_after_asking() {
    for quirk in [0, EXCHANGE_INVAL] {
        for crash in [0, CRASH_AFTER_UNLOCK, CRASH_AFTER_DISPLACE] {
            // An exchange moves nothing aside.
            if crash == CRASH_AFTER_DISPLACE && quirk == 0 {
                continue;
            }
            for discard in [false, true] {
                let f = Fixture::new();
                let source = f.src.join("file");
                let target = f.dst.join("file");
                fs::write(&source, "new").unwrap();
                fs::write(&target, "old").unwrap();
                tool("chflags", &["uchg"], &target);
                let before = kept(&target);
                let mut job = f.job(&source, Transfer::Copy);
                with(quirk, || {
                    overwrite(&mut job);
                    agree(&mut job);
                });
                assert_eq!(kept(&target), before);
                if crash != 0 {
                    with(quirk | crash, || job.run(quiet).unwrap_err());
                    assert!(!target.exists() || !locked(&target));
                }
                if discard {
                    job.discard().unwrap();
                    assert_eq!(kept(&target), before);
                    assert_eq!(fs::read(&target).unwrap(), b"old");
                } else {
                    with(quirk, || clean(&job.run(quiet).unwrap()));
                    assert_eq!(fs::read(&target).unwrap(), b"new");
                    assert!(!locked(&target), "the new file has its own flags");
                }
                assert_eq!(fs::read(&source).unwrap(), b"new");
                f.assert_no_stage();
            }
        }
    }
}

#[test]
fn a_locked_item_moves_to_another_volume_after_asking() {
    for crash in [0, CRASH_AFTER_UNLOCK, CRASH_DURING_SEAL, CRASH_AFTER_SEAL] {
        let mut f = Fixture::new();
        let trash = Trash::new(&f.root.path().join("data"));
        let volume = Volume::new(&f, "APFS");
        f.dst = volume.0.clone();
        let source = f.tree().join("locked");
        let before = kept(&source);
        let mut job = f.job(&source, Transfer::Move);
        agree(&mut job);
        f.assert_no_stage();
        if crash != 0 {
            with(crash, || job.run(quiet).unwrap_err());
            drop(job);
            clean(&f.resume());
        } else {
            clean(&job.run(quiet).unwrap());
            drop(job);
        }
        let moved = f.dst.join("locked");
        assert_eq!(kept(&moved), before);
        assert!(!source.exists());
        f.assert_no_stage();
        assert_eq!(UndoHistory::new(&f.jobs).undo(&trash).unwrap(), Some(1));
        assert_eq!(kept(&source), before);
        assert!(!moved.exists());
    }
}

#[test]
fn a_discarded_move_to_another_volume_locks_the_source_again() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "APFS");
    f.dst = volume.0.clone();
    let source = f.tree().join("locked");
    let before = kept(&source);
    let mut job = f.job(&source, Transfer::Move);
    agree(&mut job);
    with(CRASH_AFTER_UNLOCK, || job.run(quiet).unwrap_err());
    assert!(!locked(&source));
    job.discard().unwrap();
    assert_eq!(kept(&source), before);
    f.assert_no_stage();
}

#[test]
fn a_locked_item_is_trashed_restored_and_deleted_only_after_asking() {
    let f = Fixture::new();
    let history = UndoHistory::new(&f.jobs);
    let trash = Trash::new(&f.root.path().join("data"));
    let source = f.tree().join("locked");
    let before = kept(&source);
    let plain = f.src.join("tree/plain");
    assert_eq!(
        crate::locked_items(&[plain, source.clone()]),
        vec![source.clone()]
    );

    let (count, errors) = history.trash(&trash, std::slice::from_ref(&source));
    assert_eq!(count, 0);
    assert!(errors[0].is::<crate::Locked>());
    assert_eq!(kept(&source), before);
    assert!(f.trashed(&trash).is_empty());

    let agreed = trash.clone().unlocking();
    let (count, errors) = history.trash(&agreed, std::slice::from_ref(&source));
    assert!(count == 1 && errors.is_empty(), "{errors:?}");
    assert!(!source.exists());
    let entry = f.trashed(&trash).remove(0);
    assert_eq!(kept(&entry.path), before, "still locked in the Trash");
    assert_eq!(history.undo(&trash).unwrap(), Some(1));
    assert_eq!(kept(&source), before);

    agreed.put(&source).unwrap();
    let entry = f.trashed(&trash).remove(0);
    trash.restore(&entry).unwrap();
    assert_eq!(kept(&source), before);

    // Something else took its place: it stays locked in the Trash.
    agreed.put(&source).unwrap();
    fs::write(&source, "another").unwrap();
    let entry = f.trashed(&trash).remove(0);
    trash.restore(&entry).unwrap_err();
    assert_eq!(kept(&entry.path), before);

    let entry = f.trashed(&trash).remove(0);
    assert_eq!(trash.locked(std::slice::from_ref(&entry)), 1);
    assert!(trash.delete(&entry).unwrap_err().is::<crate::Locked>());
    assert!(entry.path.exists());
    agreed.delete(&entry).unwrap();
    assert!(!entry.path.exists());
}

#[test]
fn an_interrupted_trash_loses_at_most_the_lock() {
    let f = Fixture::new();
    let trash = Trash::new(&f.root.path().join("data")).unlocking();
    let source = f.tree().join("locked");
    with(CRASH_AFTER_UNLOCK, || trash.put(&source).unwrap_err());
    assert_eq!(fs::read(&source).unwrap(), b"locked");
    let stored = with(CRASH_BEFORE_RELOCK, || trash.put(&source)).unwrap();
    assert_eq!(fs::read(stored).unwrap(), b"locked");
    assert_eq!(f.trashed(&trash).len(), 1);
}

#[test]
fn deleting_a_folder_with_locked_items_is_all_or_nothing() {
    let f = Fixture::new();
    let folder = f.src.join("folder");
    fs::create_dir_all(folder.join("inner")).unwrap();
    for name in ["a", "inner/b", "z"] {
        fs::write(folder.join(name), name).unwrap();
    }
    tool("chflags", &["uchg"], &folder.join("z"));
    tool("chflags", &["uchg"], &folder.join("inner"));
    let before = kept(&folder);
    let plan = crate::ErasePlan::prepare(&folder).unwrap();
    assert_eq!(plan.locked(), 2);
    let error = plan.run().unwrap_err();
    assert_eq!(error.to_string(), "“folder” contains 2 locked items");
    assert_eq!(kept(&folder), before);
    plan.unlocking().run().unwrap();
    assert!(!folder.exists());
}

#[test]
fn a_locked_folder_explains_why_nothing_in_it_can_change() {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, "APFS");
    let trash = Trash::new(&f.root.path().join("data")).unlocking();
    let folder = f.src.join("folder");
    fs::create_dir(&folder).unwrap();
    let item = folder.join("item");
    fs::write(&item, "x").unwrap();
    tool("chflags", &["uchg"], &folder);
    let says = |error: &anyhow::Error| {
        let text = format!("{error:#}");
        assert!(text.contains("The folder “folder” is locked"), "{text}");
    };
    says(&rename(&f, &item, "new").run(quiet).unwrap().errors[0].error);
    says(&trash.put(&item).unwrap_err());
    says(&crate::make_folder(&folder, OsStr::new("new")).unwrap_err());
    // Out of it, to another volume: no copy is left behind.
    f.dst = volume.0.clone();
    says(&f.job(&item, Transfer::Move).run(quiet).unwrap().errors[0].error);
    assert!(!f.dst.join("item").exists());
    // Into it.
    let other = f.src.join("other");
    fs::write(&other, "y").unwrap();
    f.dst = folder.clone();
    says(&f.job(&other, Transfer::Copy).run(quiet).unwrap().errors[0].error);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
}

#[test]
fn an_access_rule_is_explained_and_never_removed() {
    let f = Fixture::new();
    let source = f.tree().join("denied");
    let before = kept(&source);
    let trash = Trash::new(&f.root.path().join("data")).unlocking();
    for error in [
        rename(&f, &source, "new")
            .run(quiet)
            .unwrap()
            .errors
            .remove(0)
            .error,
        trash.put(&source).unwrap_err(),
        crate::ErasePlan::prepare(&source)
            .unwrap()
            .unlocking()
            .run()
            .unwrap_err(),
    ] {
        let text = format!("{error:#}");
        assert!(text.contains("“denied” has an access rule"), "{text}");
    }
    assert_eq!(kept(&source), before);
    assert!(f.trashed(&trash).is_empty());
}

// The system's Trash. Each test has its own volume, whose Trash is on that volume, so nothing
// reaches the Trash of whoever runs them.

/// One test at a time: going back and forth between Trash folders means waiting.
static TRASH: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The system's Trash on a new volume, which is also where the fixture's sources go.
fn on_volume(format: &str) -> (Fixture, Volume, Trash) {
    let mut f = Fixture::new();
    let volume = Volume::new(&f, format);
    f.src = volume.0.clone();
    let trash = Trash::on_volume(&volume.0.join("data"), &volume.0);
    (f, volume, trash)
}

/// macOS writes the Put Back notes a little later.
fn put_back_entries(trash: &Trash, volume: &Volume, count: usize) -> Vec<crate::TrashEntry> {
    for _ in 0..100 {
        Trash::forget_origins(&volume.0);
        let entries = trash.entries().unwrap();
        if entries.iter().filter(|e| e.original.is_some()).count() >= count {
            return entries;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let missing: Vec<_> = trash.entries().unwrap();
    let missing: Vec<_> = missing.iter().filter(|e| e.original.is_none()).collect();
    panic!("macOS didn't note {missing:#?}");
}

#[test]
fn the_system_trash_takes_lists_and_returns_items() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    for format in ["APFS", "ExFAT", "MS-DOS FAT32"] {
        let (f, volume, trash) = on_volume(format);
        let folder = f.src.join("a folder");
        fs::create_dir_all(folder.join("inner")).unwrap();
        fs::write(folder.join("inner/file"), "inside").unwrap();
        let mut items = vec![folder.join("inner")];
        for name in ["plain.txt", "日本語 é.txt", ".hidden", "empty"] {
            let contents = if name == "empty" { "" } else { name };
            fs::write(folder.join(name), contents).unwrap();
            items.push(folder.join(name));
        }
        if format == "APFS" {
            fs::write(folder.join("with:colon"), "c").unwrap();
            items.push(folder.join("with:colon"));
            std::os::unix::fs::symlink("/nowhere", folder.join("link")).unwrap();
            items.push(folder.join("link"));
        }
        // The same name twice: macOS renames the second.
        fs::write(f.src.join("plain.txt"), "second").unwrap();
        items.push(f.src.join("plain.txt"));

        let history = UndoHistory::new(&f.jobs);
        let (count, errors) = history.trash(&trash, &items);
        assert!(errors.is_empty(), "{format}: {errors:?}");
        assert_eq!(count, items.len());
        assert!(items.iter().all(|item| item.symlink_metadata().is_err()));

        // Known at once, and later from the notes Finder reads too.
        for entries in [
            trash.entries().unwrap(),
            put_back_entries(&trash, &volume, items.len()),
        ] {
            let mut found: Vec<_> = entries.iter().filter_map(|e| e.original.clone()).collect();
            let mut expected = items.clone();
            found.sort();
            expected.sort();
            assert_eq!(found, expected, "{format}");
            assert!(entries.iter().all(|e| e.deletion_date.starts_with("20")));
        }
        assert_eq!(history.undo(&trash).unwrap(), Some(items.len()), "{format}");
        assert_eq!(fs::read(folder.join("plain.txt")).unwrap(), b"plain.txt");
        assert_eq!(fs::read(f.src.join("plain.txt")).unwrap(), b"second");
        assert_eq!(fs::read(folder.join("inner/file")).unwrap(), b"inside");
        assert!(items.iter().all(|item| item.symlink_metadata().is_ok()));
        assert!(trash.entries().unwrap().is_empty());
    }
}

#[test]
fn put_back_is_noted_on_two_disks_at_once() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, first, trash) = on_volume("APFS");
    let (g, second, _) = on_volume("APFS");
    let mut items = Vec::new();
    for name in ["1", "2", "3"] {
        for fixture in [&f, &g] {
            fs::write(fixture.src.join(name), name).unwrap();
            items.push(fixture.src.join(name));
        }
    }
    let (count, errors) = UndoHistory::new(&f.jobs).trash(&trash, &items);
    assert!(count == 6 && errors.is_empty(), "{errors:?}");
    put_back_entries(&trash, &first, 3);
    let other = Trash::on_volume(&second.0.join("data"), &second.0);
    put_back_entries(&other, &second, 3);
}

#[test]
fn the_system_trash_restores_and_deletes_single_items() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, volume, trash) = on_volume("APFS");
    let file = f.src.join("file");
    fs::write(&file, "1").unwrap();
    trash.put(&file).unwrap();
    fs::write(&file, "2").unwrap();
    let entry = put_back_entries(&trash, &volume, 1).remove(0);
    trash.restore(&entry).unwrap_err();
    assert_eq!(fs::read(&file).unwrap(), b"2", "never replaces");
    fs::remove_file(&file).unwrap();
    assert_eq!(trash.restore(&entry).unwrap(), file);
    assert_eq!(fs::read(&file).unwrap(), b"1");

    tool("chflags", &["uchg"], &file);
    let before = kept(&file);
    assert!(trash.put(&file).unwrap_err().is::<crate::Locked>());
    let agreed = trash.clone().unlocking();
    let stored = agreed.put(&file).unwrap();
    assert_eq!(kept(&stored), before);
    let entry = trash.entries().unwrap().remove(0);
    trash.restore(&entry).unwrap();
    assert_eq!(kept(&file), before);
    let stored = agreed.put(&file).unwrap();
    assert!(trash.put(&stored).is_err(), "already there");
    let entry = trash.entries().unwrap().remove(0);
    assert!(trash.delete(&entry).unwrap_err().is::<crate::Locked>());
    agreed.delete(&entry).unwrap();
    assert!(trash.entries().unwrap().is_empty());
    assert!(!stored.exists());

    // Moved in by hand: listed, but nobody knows where from.
    fs::write(&stored, "by hand").unwrap();
    let mut entry = trash.entries().unwrap().remove(0);
    entry.original = None;
    let error = trash.restore(&entry).unwrap_err().to_string();
    assert!(error.contains("didn't note"), "{error}");
}

#[test]
fn an_interrupted_move_to_the_system_trash_is_found_again() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    for format in ["APFS", "ExFAT"] {
        for contents in ["old", ""] {
            let (f, _volume, trash) = on_volume(format);
            let file = f.src.join("file.txt");
            // Take the name, so that macOS picks one the journal didn't expect.
            fs::write(&file, "other").unwrap();
            let put = trash.put(&file);
            put.unwrap_or_else(|e| panic!("{format} {contents:?}: {e:#}"));
            fs::write(&file, contents).unwrap();
            let history = UndoHistory::new(&f.jobs);
            let mut undo = history.begin_conversion(trash.clone()).unwrap();
            // The date of a new file on exFAT can move once more (`Trash::put_now`), and a
            // snapshot rightly holds to the first.
            for _ in 0..3 {
                let snapshot = crate::TrashSnapshot::file(&file).unwrap();
                let error = with(CRASH_AFTER_TRASH, || {
                    undo.trash_originals(&[snapshot]).unwrap_err()
                });
                if !file.exists() || !format!("{error:#}").contains("changed") {
                    break;
                }
            }
            drop(undo);
            assert!(!file.exists());
            assert_eq!(trash.entries().unwrap().len(), 2);
            let undone = history
                .undo(&trash)
                .map_err(|e| format!("{format} {contents:?}: {e:#}"));
            assert_eq!(undone.unwrap(), Some(1));
            assert_eq!(fs::read_to_string(&file).unwrap(), contents);
            assert_eq!(trash.entries().unwrap().len(), 1);
        }
    }
}

#[test]
fn a_refused_move_to_the_system_trash_says_what_changed() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, _volume, trash) = on_volume("APFS");
    let file = f.src.join("file");
    fs::write(&file, "x").unwrap();
    let source = crate::tree::PinnedDir::resolve(&f.src).unwrap();
    let name = OsStr::new("file");
    let stamp = source.open().unwrap().stamp(name).unwrap().unwrap();
    let refused = trash.put_checked(&source, name, stamp, |_, _, _| {
        fs::write(&file, "longer")?;
        Ok(())
    });
    let error = format!("{:#}", refused.err().unwrap());
    assert!(error.contains("Trash: different size"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), b"longer");
    assert!(trash.entries().unwrap().is_empty());
}

#[test]
fn an_item_that_changes_on_its_way_to_the_system_trash_comes_back() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, _volume, trash) = on_volume("APFS");
    let file = f.src.join("file");
    fs::write(&file, "x").unwrap();
    let source = crate::tree::PinnedDir::resolve(&f.src).unwrap();
    let name = OsStr::new("file");
    let stamp = source.open().unwrap().stamp(name).unwrap().unwrap();
    let mut looks = 0;
    let refused = trash.put_checked(&source, name, stamp, |_, _, _| {
        looks += 1;
        anyhow::ensure!(looks < 2, "changed inside");
        Ok(())
    });
    assert_eq!(refused.err().unwrap().to_string(), "changed inside");
    assert_eq!(fs::read(&file).unwrap(), b"x");
    assert!(trash.entries().unwrap().is_empty());
}

#[test]
fn a_volume_without_a_trash_says_so_and_changes_nothing() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, volume, trash) = on_volume("APFS");
    fs::write(volume.0.join(".Trashes"), "in the way").unwrap();
    let file = f.src.join("file");
    fs::write(&file, "x").unwrap();
    assert_eq!(
        crate::without_trash(std::slice::from_ref(&file)),
        vec![file.clone()]
    );
    let error = trash.put(&file).unwrap_err();
    assert!(error.is::<crate::NoTrash>(), "{error:#}");
    assert_eq!(fs::read(&file).unwrap(), b"x");
    assert!(crate::without_trash(&[f.root.path().join("jobs")]).is_empty());
}

#[test]
fn the_old_trash_moves_to_the_system_one() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let (f, volume, trash) = on_volume("APFS");
    let old = Trash::new(&volume.0.join("data"));
    fs::create_dir(volume.0.join("data")).unwrap();
    let gone = f.src.join("gone");
    fs::create_dir(&gone).unwrap();
    let (back, taken, orphan) = (f.src.join("back"), f.src.join("taken"), gone.join("orphan"));
    for path in [&back, &taken, &orphan] {
        fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
        old.put(path).unwrap();
    }
    fs::write(&taken, "new").unwrap();
    fs::remove_dir(&gone).unwrap();
    assert_eq!(trash.old_items().unwrap().len(), 3);
    assert!(old.old_items().unwrap().is_empty());
    assert!(trash.entries().unwrap().is_empty());

    let (count, errors) = trash.adopt_old_items();
    assert!(count == 3 && errors.is_empty(), "{errors:?}");
    assert!(trash.old_items().unwrap().is_empty());
    assert!(old.entries().unwrap().is_empty());
    assert!(!back.exists());
    assert_eq!(fs::read(&taken).unwrap(), b"new");
    let entries = trash.entries().unwrap();
    let of = |name: &str| {
        let is = |e: &&crate::TrashEntry| e.path.file_name() == Some(OsStr::new(name));
        entries.iter().find(is).unwrap()
    };
    assert_eq!(of("back").original.as_ref(), Some(&back));
    assert_eq!(of("taken").original, None);
    assert_eq!(fs::read(&of("orphan").path).unwrap(), b"orphan");
}

/// Uses the Trash of whoever runs it, for a second, so it only runs when asked for. The point is
/// that this works without Full Disk Access.
#[test]
#[ignore = "puts a file in your own Trash and takes it out again"]
fn the_home_trash_needs_no_permission_for_undo() {
    let _turn = TRASH.lock().unwrap_or_else(|err| err.into_inner());
    let f = Fixture::new();
    let trash = Trash::system(&f.root.path().join("data"));
    let history = UndoHistory::new(&f.jobs);
    let file = f.src.join("xxplorer test file.txt");
    for contents in ["plain", "locked"] {
        fs::write(&file, contents).unwrap();
        let trash = if contents == "locked" {
            tool("chflags", &["uchg"], &file);
            trash.clone().unlocking()
        } else {
            trash.clone()
        };
        let (count, errors) = history.trash(&trash, std::slice::from_ref(&file));
        assert!(count == 1 && errors.is_empty(), "{errors:?}");
        assert!(!file.exists());
        let undone = history.undo(&trash).map_err(|err| format!("{err:#}"));
        assert_eq!(undone.unwrap(), Some(1));
        assert_eq!(fs::read_to_string(&file).unwrap(), contents);
        assert_eq!(locked(&file), contents == "locked");
        tool("chflags", &["nouchg"], &file);
    }
    match trash.entries() {
        Ok(entries) => println!("The Trash can be listed: {} items", entries.len()),
        Err(error) => assert!(error.is::<crate::TrashHidden>(), "{error:#}"),
    }
}

const COMPOSED: &str = "caf\u{e9}.txt";
const DECOMPOSED: &str = "cafe\u{301}.txt";

/// A folder that only fits where case matters (MAC-F5).
fn case_tree(volume: &Volume) -> PathBuf {
    let tree = volume.0.join("tree");
    fs::create_dir_all(tree.join("Dir")).unwrap();
    fs::create_dir(tree.join("dir")).unwrap();
    for (name, text) in [
        ("Foo", "one"),
        ("foo", "two"),
        ("Dir/a", "a"),
        ("dir/b", "b"),
    ] {
        fs::write(tree.join(name), text).unwrap();
    }
    tree
}

#[test]
fn a_folder_that_would_lose_a_file_to_another_case_is_refused_before_copying() {
    let f = Fixture::new();
    let volume = Volume::new(&f, "Case-sensitive APFS");
    let tree = case_tree(&volume);
    for operation in [Transfer::Copy, Transfer::Move] {
        let error = Job::create(
            &f.jobs,
            std::slice::from_ref(&tree),
            &f.dst,
            operation,
            quiet,
        )
        .err()
        .unwrap();
        let error = format!("{error:#}");
        assert!(error.contains("Dir") && error.contains("dir"), "{error}");
        assert!(fs::read_dir(&f.dst).unwrap().next().is_none());
    }
    // Both fit on another volume where case matters, and as links.
    fs::create_dir(volume.0.join("other")).unwrap();
    let mut job = Job::create(
        &f.jobs,
        std::slice::from_ref(&tree),
        &volume.0.join("other"),
        Transfer::Copy,
        quiet,
    )
    .unwrap();
    clean(&job.run(quiet).unwrap());
    for (name, text) in [
        ("Foo", "one"),
        ("foo", "two"),
        ("Dir/a", "a"),
        ("dir/b", "b"),
    ] {
        let path = volume.0.join("other/tree").join(name);
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
}

/// A share can ignore case without saying so. Then the copy itself has to notice.
#[test]
fn a_copy_never_replaces_one_of_its_own_files() {
    let f = Fixture::new();
    let volume = Volume::new(&f, "Case-sensitive APFS");
    let tree = case_tree(&volume);
    for names in [["Foo", "foo"], ["Dir", "dir"]] {
        let source = volume.0.join(format!("only {}", names[0]));
        fs::create_dir(&source).unwrap();
        for name in names {
            fs::rename(tree.join(name), source.join(name)).unwrap();
        }
        let from = Dir::open_absolute(&volume.0.canonicalize().unwrap()).unwrap();
        let to = Dir::open_absolute(&f.dst.canonicalize().unwrap()).unwrap();
        let name = source.file_name().unwrap();
        let stamp = from.stamp(name).unwrap().unwrap();
        let error = crate::tree::copy(&from, name, &to, name, stamp, &mut |_| Ok(())).unwrap_err();
        assert!(error.to_string().contains(names[1]), "{error}");
    }
}

#[test]
fn accented_names_move_to_formats_that_respell_them() {
    for format in ["HFS+", "ExFAT", "MS-DOS FAT32"] {
        let mut f = Fixture::new();
        let volume = Volume::new(&f, format);
        f.dst = volume.0.clone();
        let tree = f.src.join("tr\u{e9}e");
        fs::create_dir_all(tree.join("\u{fc}ber")).unwrap();
        fs::write(tree.join(COMPOSED), "top").unwrap();
        fs::write(tree.join("\u{fc}ber").join(DECOMPOSED), "inside").unwrap();
        let outcome = f.job(&tree, Transfer::Move).run(quiet).unwrap();
        assert!(outcome.errors.is_empty(), "{format}: {:?}", outcome.errors);
        assert!(!tree.exists(), "{format}");
        let moved = f.dst.join("tr\u{e9}e");
        assert_eq!(fs::read_to_string(moved.join(COMPOSED)).unwrap(), "top");
        let inside = moved.join("\u{fc}ber").join(COMPOSED);
        assert_eq!(fs::read_to_string(inside).unwrap(), "inside");
    }
}

#[test]
fn renaming_several_items_follows_the_volumes_names() {
    let f = Fixture::new();
    for name in ["a", "b", "one", "two", DECOMPOSED] {
        fs::write(f.src.join(name), name).unwrap();
    }
    let rename = |pairs: &[(&str, &str)]| {
        let items: Vec<_> = pairs
            .iter()
            .map(|(from, to)| (f.src.join(from), std::ffi::OsString::from(to)))
            .collect();
        Job::rename(&f.jobs, &f.src, &items, quiet).map(|mut job| job.run(quiet).unwrap())
    };
    // "a" has to wait for "b", although it asks for "B".
    let outcome = rename(&[("a", "B"), ("b", "c")]).unwrap();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(fs::read_to_string(f.src.join("B")).unwrap(), "a");
    assert_eq!(fs::read_to_string(f.src.join("c")).unwrap(), "b");
    // Two items can't both get a name that is one name here.
    let error = rename(&[("one", "New"), ("two", "new")]).err().unwrap();
    assert!(
        error.to_string().contains("same destination name"),
        "{error:#}"
    );
    // Only the spelling changes.
    rename(&[("B", "b"), (DECOMPOSED, COMPOSED)]).unwrap();
    let names = Dir::open_absolute(&f.src.canonicalize().unwrap())
        .unwrap()
        .names()
        .unwrap();
    assert!(
        names.contains(&"b".into()) && names.contains(&COMPOSED.into()),
        "{names:?}"
    );
}

fn note(path: &Path) -> Option<Vec<u8>> {
    let mut note = [0; 32];
    rustix::fs::getxattr(path, "user.note", &mut note)
        .ok()
        .map(|size| note[..size].to_vec())
}

fn annotate(path: &Path) {
    rustix::fs::setxattr(path, "user.note", b"kept", rustix::fs::XattrFlags::empty()).unwrap();
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != ".fseventsd")
        .collect();
    names.sort();
    names
}

#[test]
fn attribute_files_go_with_their_owner_and_nothing_else_is_mistaken_for_one() {
    for format in ["ExFAT", "MS-DOS FAT32"] {
        let f = Fixture::new();
        let volume = Volume::new(&f, format);
        assert!(!crate::native::stores_attributes(&open(&volume.0)));
        let tree = volume.0.join("tree");
        fs::create_dir_all(tree.join("inner")).unwrap();
        for name in ["noted", "inner/deep", "own"] {
            fs::write(tree.join(name), name).unwrap();
        }
        for name in ["noted", "inner", "inner/deep"] {
            annotate(&tree.join(name));
        }
        // Without an owner, or not what macOS writes: somebody's data.
        fs::copy(tree.join("._noted"), tree.join("._orphan")).unwrap();
        fs::write(tree.join("._own"), "not attributes").unwrap();

        let history = UndoHistory::new(&f.jobs);
        let trash = Trash::new(&f.root.path().join("data"));
        for operation in [Transfer::Copy, Transfer::Move] {
            clean(&f.job(&tree, operation).run(quiet).unwrap());
            let copied = f.dst.join("tree");
            assert_eq!(
                names(&copied),
                ["._orphan", "._own", "inner", "noted", "own"],
                "{format}"
            );
            assert_eq!(names(&copied.join("inner")), ["deep"]);
            assert_eq!(fs::read(copied.join("._own")).unwrap(), b"not attributes");
            for name in ["noted", "inner", "inner/deep"] {
                assert_eq!(note(&copied.join(name)).as_deref(), Some(&b"kept"[..]));
            }
            if operation == Transfer::Copy {
                assert_eq!(history.undo(&trash).unwrap(), Some(1));
                assert!(!copied.exists());
            }
        }
        assert_eq!(names(&volume.0), [""; 0], "the move left nothing");

        // Back again, then undone: the new attribute files aren't strangers in the copy.
        let copied = f.dst.join("tree");
        fs::remove_file(copied.join("._own")).unwrap();
        fs::remove_file(copied.join("._orphan")).unwrap();
        let mut job = Job::create(
            &f.jobs,
            std::slice::from_ref(&copied),
            &volume.0,
            Transfer::Copy,
            quiet,
        )
        .unwrap();
        assert!(job.run(quiet).unwrap().errors.is_empty());
        assert!(names(&tree).contains(&"._noted".to_owned()));
        drop(job);
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert!(!tree.exists());
    }
}

#[test]
fn an_attribute_file_selected_with_its_owner_is_not_missed() {
    let f = Fixture::new();
    let volume = Volume::new(&f, "ExFAT");
    let item = |name: &str| volume.0.join(name);
    for name in ["a", "b"] {
        fs::write(item(name), name).unwrap();
        annotate(&item(name));
    }
    fs::write(item("c"), "c").unwrap();
    fs::write(item("._c"), "not attributes").unwrap();
    let selected = ["a", "._a", "._b", "c", "._c"].map(item);
    assert_eq!(
        crate::without_companions(&selected),
        ["a", "._b", "c", "._c"].map(item)
    );
    let pair = ["a", "._a"].map(item);
    let mut job = Job::create(&f.jobs, &pair, &f.dst, Transfer::Move, quiet).unwrap();
    clean(&job.run(quiet).unwrap());
    assert_eq!(names(&f.dst), ["a"]);
    assert_eq!(note(&f.dst.join("a")).as_deref(), Some(&b"kept"[..]));
}

#[test]
fn a_copy_can_leave_attribute_files_out_where_the_disk_needs_them() {
    let f = Fixture::new();
    let volume = Volume::new(&f, "ExFAT");
    let tree = f.src.join("tree");
    fs::create_dir(&tree).unwrap();
    for name in ["noted", "old"] {
        fs::write(tree.join(name), name).unwrap();
        annotate(&tree.join(name));
    }
    annotate(&tree);
    fs::create_dir(tree.join("inner")).unwrap();
    let fork = "com.apple.ResourceFork";
    let content = [b'c'; 300];
    for (name, fork_data) in [("old", &content[..]), ("broken", b"short")] {
        fs::write(tree.join(name), name).unwrap();
        let empty = rustix::fs::XattrFlags::empty();
        rustix::fs::setxattr(tree.join(name), fork, fork_data, empty).unwrap();
    }
    let copy = |to: &Path| {
        let mut job = Job::create(
            &f.jobs,
            std::slice::from_ref(&tree),
            to,
            Transfer::Copy,
            quiet,
        )
        .unwrap();
        job.leave_no_companions(true);
        let outcome = job.run(quiet).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        to.join("tree")
    };
    let copied = copy(&volume.0);
    assert_eq!(names(&volume.0), ["tree"]);
    let mut found = names(&copied);
    // macOS 15 stores the fork that is no fork, and later versions refuse it.
    found.retain(|name| name != "._broken");
    assert_eq!(found, ["._old", "broken", "inner", "noted", "old"]);
    let mut value = [0; 400];
    let size = rustix::fs::getxattr(copied.join("old"), fork, &mut value).unwrap();
    assert_eq!(value[..size], content);
    assert_eq!(note(&copied.join("old")), None);
    // Where the disk stores attributes, they all come along.
    assert_eq!(
        note(&copy(&f.dst).join("noted")).as_deref(),
        Some(&b"kept"[..])
    );
}

/// Many small files, whose contents follow from their names.
fn many(folder: &Path, count: usize) -> PathBuf {
    let tree = folder.join("many");
    for index in 0..count {
        let part = tree.join(format!("{}", index / 100));
        if index % 100 == 0 {
            fs::create_dir_all(&part).unwrap();
        }
        fs::write(part.join(format!("{index}")), content(index)).unwrap();
    }
    tree
}

fn content(index: usize) -> Vec<u8> {
    format!("{index} ").repeat(1 + index % 4000).into_bytes()
}

#[test]
fn after_a_power_cut_the_journal_lists_only_what_is_on_the_disk() {
    const COUNT: usize = 600;
    for (kind, quirk, inside) in [
        ("another disk", 0, false),
        ("the same disk", crate::quirks::NO_CLONE, true),
        ("clones", 0, true),
    ] {
        let f = Fixture::new();
        let volume = Volume::new(&f, "APFS");
        let tree = many(if inside { &volume.0 } else { &f.src }, COUNT);
        let (jobs, to) = (volume.0.join("jobs"), volume.0.join("to"));
        fs::create_dir(&to).unwrap();
        let image = f.root.path().join("APFS.dmg");
        let mut cuts = Vec::new();
        with(quirk, || {
            let sources = [tree.clone()];
            let mut job = Job::create(&jobs, &sources, &to, Transfer::Copy, quiet).unwrap();
            let mut files = 0;
            let mut cut = || {
                let copy = f.root.path().join(format!("cut {}.dmg", cuts.len()));
                tool("cp", &["-c", image.to_str().unwrap()], &copy);
                cuts.push(copy);
            };
            let outcome = job.run(|progress| {
                match progress {
                    JobProgress::Copying { .. } => {
                        // Long enough for some of it to have been settled.
                        std::thread::sleep(std::time::Duration::from_millis(1));
                        files += 1;
                        if files % (COUNT / 2) == 0 {
                            cut();
                        }
                    }
                    JobProgress::Ready { .. } => cut(),
                    _ => {}
                }
                Ok(())
            });
            clean(&outcome.unwrap());
            cut();
        });
        drop(volume);

        let (mut listed, last) = (Vec::new(), cuts.len() - 1);
        for (index, cut) in cuts.iter().enumerate() {
            let volume = Volume::attach(cut, f.root.path().join("volume APFS"));
            let journal = fs::read_dir(volume.0.join("jobs")).unwrap().next();
            let job = Job::open(&journal.unwrap().unwrap().path()).unwrap();
            let to = volume.0.join("to");
            let copied = if index == last {
                to.join("many")
            } else {
                let stage = fs::read_dir(&to).unwrap().next().map(|e| e.unwrap().path());
                stage.unwrap_or_else(|| to.clone()).join("item")
            };
            let mut count = 0;
            for (relative, stamp) in job.listed() {
                let path = copied.join(&relative);
                let Ok(now) = fs::symlink_metadata(&path) else {
                    continue; // Recovery copies it again.
                };
                // The disk has another number now.
                let mut now = Stamp::of(&now).unwrap();
                now.inode.dev = stamp.inode.dev;
                if now != stamp || now.kind != Kind::Regular {
                    continue;
                }
                let name = relative.file_name().unwrap().to_str().unwrap();
                let expected = content(name.parse().unwrap());
                assert_eq!(fs::read(&path).unwrap(), expected, "{kind}, cut {index}");
                count += 1;
            }
            listed.push(count);
        }
        eprintln!("{kind}: {listed:?} files listed and whole");
        // From the moment that it says all is copied, all of it is.
        assert_eq!(listed[last - 1..], [COUNT, COUNT], "{kind}");
        assert!(listed[..last - 1].iter().any(|count| *count > 0), "{kind}");
    }
}

#[test]
#[ignore = "takes a while; measures copying 10,000 small files and 200 selected ones"]
fn small_files_copy_fast() {
    let f = Fixture::new();
    let tree = many(&f.src, 10_000);
    let time = |what: &str, sources: &[PathBuf], to: &Path, operation| {
        let start = std::time::Instant::now();
        let mut job = Job::create(&f.jobs, sources, to, operation, quiet).unwrap();
        let outcome = job.run(quiet).unwrap();
        assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
        eprintln!("{what}: {:.2?}", start.elapsed());
    };
    let folder = std::slice::from_ref(&tree);
    time("10,000 in a folder, clones", folder, &f.dst, Transfer::Copy);
    fs::remove_dir_all(f.dst.join("many")).unwrap();
    with(crate::quirks::NO_CLONE, || {
        time("10,000 in a folder, data", folder, &f.dst, Transfer::Copy);
    });
    let part = fs::read_dir(tree.join("0")).unwrap();
    let more = fs::read_dir(tree.join("1")).unwrap();
    let mut selected: Vec<_> = part.chain(more).map(|e| e.unwrap().path()).collect();
    time("200 selected, clones", &selected, &f.dst, Transfer::Copy);
    let volume = Volume::new(&f, "ExFAT");
    selected.truncate(20);
    time(
        "20 selected, to exFAT",
        &selected,
        &volume.0,
        Transfer::Copy,
    );
    let part = [tree.join("0")];
    time(
        "100 in a folder, to exFAT",
        &part,
        &volume.0,
        Transfer::Move,
    );
}

#[test]
fn aliases_are_made_repaired_and_undone() {
    use xx_core::alias::{is_alias, resolve};
    let f = Fixture::new();
    let stick = Volume::new(&f, "ExFAT");
    for (kind, parent) in [("the same disk", &f.dst), ("exFAT", &stick.0)] {
        let at = |name: &str| parent.join(name);
        let (file, folder) = (f.src.join("photo.png"), f.src.join("folder"));
        fs::write(&file, b"photo").unwrap();
        fs::create_dir_all(&folder).unwrap();
        let follow = |alias: &Path| {
            let to = resolve(alias, false);
            to.map(|to| to.canonicalize().unwrap())
        };
        let history = UndoHistory::new(&f.jobs);
        let gone = f.src.join("gone");
        let targets = [file.clone(), folder.clone(), file.clone(), gone];
        let (made, errors) = history.make_aliases(parent, &targets).unwrap();
        assert_eq!(errors.len(), 1, "{kind}: {errors:?}");
        let names = ["photo.png alias", "folder alias", "photo.png alias 2"];
        assert_eq!(made, names.map(at), "{kind}");
        for (alias, original) in made.iter().zip([&file, &folder, &file]) {
            let meta = fs::symlink_metadata(alias).unwrap();
            assert!(is_alias(alias, &meta), "{kind}");
            // The system agrees.
            let mut script = Command::new("osascript");
            script.args(["-l", "JavaScript", "-e"]).arg(
                "ObjC.import('Foundation'); function run(a) { const r = Ref(); \
                 $.NSURL.fileURLWithPath(a[0]).getResourceValueForKeyError(r, \
                 $.NSURLIsAliasFileKey, null); return ObjC.unwrap(r[0]) }",
            );
            let said = script.arg(alias).output().unwrap();
            assert_eq!(said.stdout, b"true\n", "{kind}: {said:?}");
            assert_eq!(follow(alias).unwrap(), *original, "{kind}: {alias:?}");
        }

        // Deleted originals can't be found, and the alias can get another.
        fs::remove_file(&file).unwrap();
        let alias = &made[0];
        assert!(follow(alias).is_err(), "{kind}");
        tool("xattr", &["-w", "user.note", "kept"], alias);
        let inode = fs::metadata(alias).unwrap().ino();
        crate::repair_alias(alias, &folder).unwrap();
        assert_eq!(follow(alias).unwrap(), folder);
        assert_eq!(fs::metadata(alias).unwrap().ino(), inode);
        let mut note = Command::new("xattr");
        let note = note.args(["-p", "user.note"]).arg(alias).output().unwrap();
        assert_eq!(note.stdout, b"kept\n", "{kind}");
        // Only aliases are repaired.
        let plain = at("plain");
        fs::write(&plain, b"mine").unwrap();
        assert!(crate::repair_alias(&plain, &folder).is_err());
        assert_eq!(fs::read(&plain).unwrap(), b"mine");
        fs::remove_file(&plain).unwrap();

        let twice = [folder.clone(), folder];
        let (made, _) = history.make_aliases(parent, &twice).unwrap();
        assert_eq!(made.len(), 2);
        let trash = Trash::new(&f.root.path().join("data"));
        assert_eq!(history.undo(&trash).unwrap(), Some(2), "{kind}");
        assert!(made.iter().all(|path| !path.exists()), "{kind}");
        assert!(at(names[2]).exists(), "{kind}");
    }
}

#[test]
fn earlier_versions_are_listed_and_restored_as_copies() {
    use objc2_foundation::{NSFileVersion, NSFileVersionAddingOptions as Options, NSURL};
    let f = Fixture::new();
    let file = f.src.join("note.txt");
    fs::write(&file, b"one").unwrap();
    let url = NSURL::from_file_path(&file).unwrap();
    for text in ["two", "three"] {
        NSFileVersion::addVersionOfItemAtURL_withContentsOfURL_options_error(
            &url,
            &url,
            Options::empty(),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, text).unwrap();
    }
    let versions = xx_core::versions::of(&file);
    let texts = versions.iter().map(|v| fs::read(&v.contents).unwrap());
    assert_eq!(texts.collect::<Vec<_>>(), [b"two", b"one"]);
    assert!(versions.iter().all(|version| version.conflict.is_none()));

    let history = UndoHistory::new(&f.jobs);
    for name in ["note (then).txt", "note (then 2).txt"] {
        let made = history.restore_version(&file, &versions[1].contents, "then");
        let made = made.unwrap();
        assert_eq!(made, f.src.join(name));
        assert_eq!(fs::read(&made).unwrap(), b"one");
        // It is the user's own file, not locked like the one it came from.
        let meta = fs::metadata(&made).unwrap();
        assert_eq!(meta.st_flags() & 0xffff, 0, "{:o}", meta.st_flags());
        assert_eq!(meta.mode(), fs::metadata(&file).unwrap().mode());
        fs::write(&made, b"changed").unwrap();
    }
    assert_eq!(fs::read(&file).unwrap(), b"three");
    assert_eq!(xx_core::versions::of(&file).len(), 2);
    let trash = Trash::new(&f.root.path().join("data"));
    assert_eq!(
        history.undo(&trash).unwrap_or(None),
        None,
        "a changed file stays"
    );
    let made = history
        .restore_version(&file, &versions[0].contents, "later")
        .unwrap();
    assert_eq!(history.undo(&trash).unwrap(), Some(1));
    assert!(!made.exists() && file.exists());
    NSFileVersion::removeOtherVersionsOfItemAtURL_error(&url).unwrap();

    // A document can be a folder.
    let package = f.src.join("letter.rtfd");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("TXT.rtf"), b"one").unwrap();
    let url = NSURL::from_file_path(&package).unwrap();
    NSFileVersion::addVersionOfItemAtURL_withContentsOfURL_options_error(
        &url,
        &url,
        Options::empty(),
    )
    .unwrap();
    fs::write(package.join("TXT.rtf"), b"two").unwrap();
    let versions = xx_core::versions::of(&package);
    assert_eq!(versions.len(), 1);
    let made = history.restore_version(&package, &versions[0].contents, "then");
    let text = made.unwrap().join("TXT.rtf");
    assert_eq!(fs::read(&text).unwrap(), b"one");
    fs::write(&text, b"changed").unwrap();
    NSFileVersion::removeOtherVersionsOfItemAtURL_error(&url).unwrap();
}

/// MAC-S8: an app dragged in over an older one, which the user chose to replace.
#[cfg(target_os = "macos")]
#[test]
fn an_app_that_replaces_another_keeps_its_signature() {
    let f = Fixture::new();
    let app = f.src.join("Tool.app");
    let contents = app.join("Contents");
    for folder in ["MacOS", "Resources", "Frameworks"] {
        fs::create_dir_all(contents.join(folder)).unwrap();
    }
    fs::copy("/bin/echo", contents.join("MacOS/Tool")).unwrap();
    fs::write(contents.join("Resources/a.txt"), b"data").unwrap();
    let kit = contents.join("Frameworks/libkit.dylib");
    fs::copy("/bin/echo", &kit).unwrap();
    std::os::unix::fs::symlink("a.txt", contents.join("Resources/b.txt")).unwrap();
    let plist = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>Tool</string>\
                 <key>CFBundleIdentifier</key><string>org.example.tool</string></dict></plist>";
    fs::write(contents.join("Info.plist"), plist).unwrap();
    let codesign = |args: &[&str], path: &Path| {
        let out = Command::new("codesign").args(args).arg(path).output();
        out.unwrap().status.success()
    };
    assert!(codesign(&["--force", "--sign", "-"], &kit));
    assert!(codesign(&["--force", "--sign", "-"], &app));
    let there = f.dst.join("Tool.app");
    fs::create_dir_all(there.join("Contents")).unwrap();
    fs::write(there.join("Contents/old"), b"old").unwrap();

    let mut job = f.job(&app, Transfer::Copy);
    let outcome = job.run(quiet).unwrap();
    assert!(outcome.errors[0].conflict);
    drop(job);
    assert!(there.join("Contents/old").exists());
    // As "Replace" does, only not into the user's own Trash.
    fs::rename(&there, f.root.path().join("Trashed.app")).unwrap();
    let outcome = f.resume();
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert!(!there.join("Contents/old").exists());
    assert!(codesign(&["--verify", "--deep", "--strict"], &there));
}
