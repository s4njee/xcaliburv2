//! Incremental archives whose names change on the way in or out (XCT-5). A restore deletes what the
//! archive's directory records don't list, so the records have to change with the names. GNU tar
//! leaves the names in the moves as they are, and can't restore a moved folder then.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, program: &str, args: &[&str]) -> Output {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env_remove("TAR_OPTIONS");
    command.output().unwrap()
}

fn xct(dir: &Path, args: &[&str]) {
    let output = run(dir, env!("CARGO_BIN_EXE_xct"), args);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {err}");
}

/// The files below `root` and what they hold.
fn files(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                found.insert(name.to_owned(), fs::read_to_string(&path).unwrap());
            }
        }
    }
    found
}

/// A full and a delta archive of `src`, in which a file went, one came, and a folder moved.
fn backups(root: &Path, args: &[&str]) {
    fs::create_dir_all(root.join("src/a")).unwrap();
    fs::create_dir(root.join("src/old")).unwrap();
    for name in ["a/keep", "a/gone", "old/moved"] {
        fs::write(root.join("src").join(name), name).unwrap();
    }
    let create = |archive| {
        xct(
            root,
            &[&["-cf", archive, "-g", "snapshot", "src"], args].concat(),
        )
    };
    create("full.tar");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::remove_file(root.join("src/a/gone")).unwrap();
    fs::write(root.join("src/a/new"), "a/new").unwrap();
    fs::rename(root.join("src/old"), root.join("src/other")).unwrap();
    create("delta.tar");
}

/// What the restored folder `folder` has to hold.
fn expected(folder: &str) -> BTreeMap<String, String> {
    [
        ("a/keep", "a/keep"),
        ("a/new", "a/new"),
        ("other/moved", "old/moved"),
    ]
    .map(|(name, data)| (format!("{folder}{name}"), data.to_owned()))
    .into()
}

#[test]
fn moves_and_deletions_follow_changed_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    backups(root, &[]);
    for (folder, args) in [
        ("out/", &["--transform=s,^src,out,"][..]),
        ("top/src/", &["--one-top-level=top"]),
        ("top/", &["--one-top-level=top", "--strip-components=1"]),
        ("", &["--strip-components=1"]),
    ] {
        let case = tempfile::tempdir_in(root).unwrap();
        let mut found = BTreeMap::new();
        for archive in ["../full.tar", "../delta.tar"] {
            xct(case.path(), &[&["-xGf", archive], args].concat());
            found = files(case.path());
        }
        assert_eq!(found, expected(folder), "{args:?}");
        if !folder.is_empty() {
            xct(case.path(), &[&["-dGf", "../delta.tar"], args].concat());
        }
    }
}

#[test]
fn an_archive_with_changed_names_restores_like_any_other() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    backups(root, &["--transform=s,^src,out,"]);
    let gnu = run(root, "tar", &["--version"]);
    let gnu = String::from_utf8_lossy(&gnu.stdout).contains("GNU tar");
    for program in [env!("CARGO_BIN_EXE_xct"), "tar"] {
        if program == "tar" && !gnu {
            eprintln!("skipping GNU tar");
            continue;
        }
        let case = tempfile::tempdir_in(root).unwrap();
        for archive in ["../full.tar", "../delta.tar"] {
            let output = run(case.path(), program, &["-xGf", archive]);
            let err = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{program}: {err}");
        }
        assert_eq!(files(case.path()), expected("out/"), "{program}");
    }
}

/// A restore of these would delete files that the backup has.
#[test]
fn names_that_a_restore_would_delete_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["one/sub", "two/sub"] {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("file"), folder).unwrap();
    }
    for (rule, message) in [
        ("s,^two,one,", "join the directories one and two"),
        ("s,/sub/,/,", "take one/sub/file out of its directory"),
        ("s,^two$,one/two,", "join the directories one and two"),
    ] {
        let transform = format!("--transform={rule}");
        let args = ["-cf", "a.tar", "-g", "snapshot", &transform, "one", "two"];
        let output = run(root, env!("CARGO_BIN_EXE_xct"), &args);
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{rule}: {err}");
        assert!(err.contains(message), "{rule}: {err}");
        assert!(!root.join("a.tar").exists() && !root.join("snapshot").exists());
    }

    xct(root, &["-cGf", "b.tar", "one", "two"]);
    fs::create_dir(root.join("out")).unwrap();
    let args = ["-xGf", "b.tar", "-C", "out", "--strip-components=1"];
    let output = run(root, env!("CARGO_BIN_EXE_xct"), &args);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("join the directories one/sub and two/sub"),
        "{err}"
    );
    assert_eq!(output.status.code(), Some(2));
}
