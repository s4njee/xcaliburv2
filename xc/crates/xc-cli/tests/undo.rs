//! An extraction that fails, is stopped or is killed leaves the destination as it was (EXT-3).
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

fn xc(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xc"));
    command
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .stdin(Stdio::null());
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    xc(root).args(args).output().unwrap()
}

/// A tar of small files. The names say what is in them, and `target` makes a link.
fn tar(members: &[(&str, Option<&str>)]) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, target) in members {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(1_000_000);
        if let Some(target) = target {
            header.set_mode(0o777);
            header.set_size(0);
            header.set_entry_type(tar::EntryType::Symlink);
            archive.append_link(&mut header, name, target).unwrap();
        } else if name.ends_with('/') {
            header.set_mode(0o700);
            header.set_size(0);
            header.set_entry_type(tar::EntryType::Directory);
            archive
                .append_data(&mut header, name, std::io::empty())
                .unwrap();
        } else {
            header.set_mode(0o600);
            header.set_size(name.len() as u64);
            archive
                .append_data(&mut header, name, name.as_bytes())
                .unwrap();
        }
    }
    archive.into_inner().unwrap()
}

type Tree = BTreeMap<String, (u32, i64, i64, Vec<u8>)>;

/// Everything below `root`, with modes, times and contents.
fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, path: &Path, out: &mut Tree) {
        let meta = path.symlink_metadata().unwrap();
        let contents = if meta.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                walk(root, &entry.unwrap().path(), out);
            }
            Vec::new()
        } else if meta.is_symlink() {
            fs::read_link(path)
                .unwrap()
                .into_os_string()
                .into_encoded_bytes()
        } else {
            fs::read(path).unwrap()
        };
        let name = path.strip_prefix(root).unwrap().display().to_string();
        out.insert(
            name,
            (meta.mode(), meta.mtime(), meta.mtime_nsec(), contents),
        );
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

/// A destination with something of its own at most of the archive's names.
fn destination(path: &Path) {
    fs::create_dir_all(path.join("dir/own")).unwrap();
    for name in ["file", "link", "dir/file", "dir/own/kept"] {
        fs::write(path.join(name), "old").unwrap();
    }
    fs::set_permissions(path.join("file"), fs::Permissions::from_mode(0o640)).unwrap();
    for name in ["file", "dir/own", "dir", "."] {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(500_000);
        let file = fs::File::open(path.join(name)).unwrap();
        file.set_modified(time).unwrap();
    }
}

const MEMBERS: [(&str, Option<&str>); 7] = [
    ("dir/", None),
    ("dir/file", None),
    ("dir/new/deep", None),
    ("file", None),
    ("link", Some("file")),
    ("file", None),
    ("last", None),
];

#[test]
fn a_failed_extraction_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Cut in the contents of the last member.
    let mut cut = tar(&MEMBERS);
    cut.truncate(cut.len() - 1024 - 510);
    fs::write(root.join("cut.tar"), cut).unwrap();

    for policy in [
        &["--overwrite"][..],
        &["--backup"],
        &["--rename"],
        &["--keep-newer"],
        &["--skip-existing"],
    ] {
        let out = root.join("out");
        destination(&out);
        let before = tree(&out);
        let args = [&["extract", "cut.tar", "-C", "out"], policy].concat();
        let output = run(root, &args);
        assert_eq!(output.status.code(), Some(5), "{policy:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("--keep-partial"), "{policy:?}: {said}");
        assert_eq!(tree(&out), before, "{policy:?}");

        let output = run(root, &[&args[..], &["--keep-partial"]].concat());
        assert_eq!(output.status.code(), Some(5), "{policy:?}: {output:?}");
        assert!(out.join("dir/new/deep").exists());
        assert_ne!(tree(&out), before, "{policy:?}");
        fs::remove_dir_all(&out).unwrap();
    }

    // Folders that xc made for the archive go too.
    for args in [
        &["extract", "cut.tar"][..],
        &["extract", "cut.tar", "-C", "new/deeper"],
        &["extract", "cut.tar", "-C", "new/../other"],
    ] {
        let output = run(root, args);
        assert!(!output.status.success(), "{output:?}");
    }
    assert!(!root.join("cut").exists());
    assert!(!root.join("new/deeper").exists());
}

/// `xc extract -` with the first `bytes` of the archive, waiting for more.
fn waiting(root: &Path, archive: &[u8], bytes: usize, args: &[&str]) -> Child {
    let mut child = xc(root)
        .args(["extract", "-"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&archive[..bytes])
        .unwrap();
    child
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(60), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn stages(path: &Path) -> usize {
    fs::read_dir(path)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".xc-extract-")
        })
        .count()
}

/// Enough after the first members that they are written while xc waits for the rest.
fn long() -> Vec<u8> {
    let mut members = MEMBERS.to_vec();
    members.truncate(5);
    let names: Vec<_> = (0..200).map(|n| format!("more/{n}")).collect();
    members.extend(names.iter().map(|name| (name.as_str(), None)));
    tar(&members)
}

#[test]
fn a_stopped_or_killed_extraction_is_undone() {
    let archive = long();
    let half = archive.len() / 2;
    for signal in [rustix::process::Signal::INT, rustix::process::Signal::KILL] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let out = root.join("out");
        destination(&out);
        let before = tree(&out);
        let mut child = waiting(root, &archive, half, &["-C", "out", "--overwrite"]);
        until("the first members", || out.join("more/20").exists());
        assert_eq!(fs::read(out.join("file")).unwrap(), b"file");
        let pid = rustix::process::Pid::from_child(&child);
        rustix::process::kill_process(pid, signal).unwrap();
        if signal == rustix::process::Signal::INT {
            let output = child.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(130), "{output:?}");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(said.contains("as it was before"), "{said}");
        } else {
            child.wait().unwrap();
            // The next extraction to the same place cleans up, also when it fails itself.
            assert_eq!(stages(&out), 1);
            fs::write(root.join("cut.tar"), &archive[..half]).unwrap();
            let args = ["extract", "cut.tar", "-C", "out", "--overwrite"];
            assert!(!run(root, &args).status.success());
        }
        assert_eq!(tree(&out), before, "{signal:?}");
    }
}

#[test]
fn a_saved_file_that_the_journal_does_not_know_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("file"), "old").unwrap();
    let mut members = vec![("file", None)];
    let names: Vec<_> = (0..200).map(|n| format!("more/{n}")).collect();
    members.extend(names.iter().map(|name| (name.as_str(), None)));
    let archive = tar(&members);
    let mut child = waiting(
        root,
        &archive,
        archive.len() / 2,
        &["-C", "out", "--overwrite"],
    );
    until("the first members", || out.join("more/20").exists());
    child.kill().unwrap();
    child.wait().unwrap();

    // Another file number, as on a disk that gives new ones each time it is mounted.
    let stage = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains(".xc-extract-"))
        .unwrap();
    let saved = fs::read_dir(&stage)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| fs::read(path).is_ok_and(|contents| contents == b"old"))
        .unwrap();
    fs::copy(&saved, root.join("copy")).unwrap();
    fs::rename(root.join("copy"), &saved).unwrap();

    fs::write(root.join("a.tar"), tar(&[("other", None)])).unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "out"]);
    assert!(!output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("move it to where you want it"), "{said}");
    assert_eq!(fs::read(&saved).unwrap(), b"old");
}

#[test]
fn a_replaced_file_is_there_at_every_moment() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("file"), "old").unwrap();
    let members = vec![("file", None); 400];
    fs::write(root.join("a.tar"), tar(&members)).unwrap();
    let mut child = xc(root)
        .args(["extract", "a.tar", "-C", "out", "--overwrite"])
        .spawn()
        .unwrap();
    let mut looks = 0;
    let status = loop {
        let status = child.try_wait().unwrap();
        for _ in 0..50 {
            let contents = fs::read(out.join("file")).expect("the file is missing");
            assert!(contents == b"old" || contents == b"file", "{contents:?}");
            looks += 1;
        }
        if let Some(status) = status {
            break status;
        }
    };
    assert!(status.success());
    assert!(looks > 50);
    assert_eq!(fs::read(out.join("file")).unwrap(), b"file");
}

#[test]
fn extractions_to_one_place_do_not_disturb_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let archive = long();
    let half = archive.len() / 2;
    // Not empty, so that members go to their places one by one.
    fs::create_dir(root.join("out")).unwrap();
    fs::write(root.join("out/own"), "own").unwrap();
    let mut child = waiting(root, &archive, half, &["-C", "out"]);
    until("the first members", || root.join("out/more/20").exists());
    // Into a folder that the first one made.
    fs::write(root.join("b.tar"), tar(&[("more/b", None), ("b", None)])).unwrap();
    let output = run(root, &["extract", "b.tar", "-C", "out"]);
    assert!(output.status.success(), "{output:?}");
    // The first one now finds its archive cut short.
    drop(child.stdin.take());
    assert!(!child.wait().unwrap().success());
    let left = tree(&root.join("out"));
    let names: Vec<_> = left.keys().map(String::as_str).collect();
    assert_eq!(names, ["", "b", "more", "more/b", "own"]);

    let children: Vec<_> = (0..8)
        .map(|n| {
            let name = format!("{n}.tar");
            let member = format!("shared/{n}");
            fs::write(root.join(&name), tar(&[(&member, None)])).unwrap();
            xc(root)
                .args(["extract", &name, "--here"])
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(fs::read_dir(root.join("shared")).unwrap().count(), 8);
    assert_eq!(stages(root), 0);
}

#[test]
fn only_a_folder_below_the_destination_is_writable() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir_all(out.join("mine")).unwrap();
    fs::set_permissions(&out, fs::Permissions::from_mode(0o555)).unwrap();
    let archive = tar(&[("mine/a", None), ("mine/b", None)]);
    fs::write(root.join("a.tar"), &archive).unwrap();
    fs::write(root.join("cut.tar"), &archive[..archive.len() - 1024 - 510]).unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "out"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(out.join("mine/b")).unwrap(), b"mine/b");
    // Nothing can be undone here, and xc does not claim it.
    let output = run(root, &["extract", "cut.tar", "-C", "out", "--overwrite"]);
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!said.contains("undone"), "{said}");
    fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn new_files_get_the_group_of_their_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let shared = root.join("out/shared");
    fs::create_dir_all(&shared).unwrap();
    let own = fs::metadata(&shared).unwrap().gid();
    let groups = rustix::process::getgroups().unwrap();
    let Some(group) = groups.into_iter().find(|group| group.as_raw() != own) else {
        return;
    };
    if std::os::unix::fs::chown(&shared, None, Some(group.as_raw())).is_err() {
        return;
    }
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o2755)).unwrap();
    fs::write(root.join("a.tar"), tar(&[("shared/a", None), ("b", None)])).unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "out"]);
    assert!(output.status.success(), "{output:?}");
    let gid = |name| fs::metadata(root.join(name)).unwrap().gid();
    assert_eq!(gid("out/shared/a"), group.as_raw());
    assert_eq!(gid("out/b"), own);
}

/// Whether the extraction to the empty folder `out` has made `name` out of sight.
fn staged(out: &Path, name: &str) -> bool {
    fs::read_dir(out).is_ok_and(|mut entries| {
        entries.any(|entry| entry.unwrap().path().join("tree").join(name).exists())
    })
}

#[test]
fn an_empty_destination_is_filled_at_once() {
    let archive = long();
    let half = archive.len() / 2;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let out = root.join("out");
    fs::create_dir(&out).unwrap();
    let mut child = waiting(root, &archive, half, &["-C", "out"]);
    until("the first members", || staged(&out, "more/20"));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(stages(&out), 1);

    // The next one cleans up and is not hindered.
    fs::write(root.join("a.tar"), &archive).unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "out"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stages(&out), 0);
    assert!(out.join("more/199").exists());
    // The same as when members go to their places one by one.
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("other/own"), "own").unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "other"]);
    assert!(output.status.success(), "{output:?}");
    let (mut one, mut other) = (tree(&out), tree(&root.join("other")));
    other.remove("own");
    // The archive has no entry for these, so they have the time of their making.
    for name in ["", "more", "dir/new"] {
        one.remove(name);
        other.remove(name);
    }
    assert_eq!(one, other);
}

#[test]
fn what_appears_in_an_empty_destination_is_kept() {
    let archive = long();
    let half = archive.len() / 2;
    for overwrite in [false, true] {
        for clash in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let out = root.join("out");
            fs::create_dir(&out).unwrap();
            let args = ["-C", "out", "--overwrite"];
            let args = &args[..if overwrite { 3 } else { 2 }];
            let mut child = waiting(root, &archive, half, args);
            until("the first members", || staged(&out, "more/20"));
            // Sorted last but one, after others have been moved.
            let theirs = if clash { "more/99" } else { "more/theirs" };
            fs::create_dir(out.join("more")).unwrap();
            fs::write(out.join(theirs), "theirs").unwrap();
            let before = tree(&out.join("more"));
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&archive[half..])
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert_eq!(stages(&out), 0);
            if clash && !overwrite {
                assert_eq!(output.status.code(), Some(6), "{output:?}");
                let said = String::from_utf8_lossy(&output.stderr);
                assert!(said.contains("more/99 appeared"), "{said}");
                assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
                let after = tree(&out.join("more"));
                assert!(after.keys().eq(before.keys()));
                assert_eq!(after["99"], before["99"]);
                continue;
            }
            assert!(output.status.success(), "{output:?}");
            let expected = if clash { "more/99" } else { "theirs" };
            assert_eq!(fs::read_to_string(out.join(theirs)).unwrap(), expected);
            assert_eq!(fs::read(out.join("more/100")).unwrap(), b"more/100");
            assert_eq!(fs::read(out.join("dir/file")).unwrap(), b"dir/file");
        }
    }
}

#[test]
fn read_only_folders_are_moved_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut archive = tar::Builder::new(Vec::new());
    for name in ["sealed/", "sealed/inner/"] {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(1_000_000);
        header.set_mode(0o555);
        header.set_size(0);
        header.set_entry_type(tar::EntryType::Directory);
        archive
            .append_data(&mut header, name, std::io::empty())
            .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o444);
        header.set_size(1);
        archive
            .append_data(&mut header, format!("{name}file"), &b"x"[..])
            .unwrap();
    }
    fs::write(root.join("a.tar"), archive.into_inner().unwrap()).unwrap();
    let output = run(root, &["extract", "a.tar", "-C", "out"]);
    assert!(output.status.success(), "{output:?}");
    for name in ["out/sealed", "out/sealed/inner"] {
        let meta = root.join(name).metadata().unwrap();
        assert_eq!((meta.mode() & 0o7777, meta.mtime()), (0o555, 1_000_000));
    }
    for name in ["out/sealed", "out/sealed/inner"] {
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
}
