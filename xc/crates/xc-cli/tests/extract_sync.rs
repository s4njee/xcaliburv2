//! `xc extract --sync` removes what the archive no longer has, and nothing else (SCR-4).

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("HOME", root.join("home"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn write(root: &Path, names: &[&str]) {
    for name in names {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, *name).unwrap();
    }
}

/// Every path below `root`.
fn paths(root: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            found.insert(name.to_owned());
            if path.symlink_metadata().unwrap().is_dir() {
                folders.push(path);
            }
        }
    }
    found
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

const AGAIN: [&str; 3] = ["--sync", "--overwrite", "--skip-identical"];

#[test]
fn a_new_version_replaces_the_old_one_whole() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            "tool/bin/run",
            "tool/lib/old/a",
            "tool/lib/old/b",
            "tool/lib/c",
        ],
    );
    success(run(root, &["create", "one.tar", "tool"]));
    fs::remove_dir_all(root.join("tool/lib/old")).unwrap();
    write(root, &["tool/lib/new", "outside/kept"]);
    success(run(root, &["create", "two.tar", "tool"]));

    success(run(root, &["extract", "one.tar", "-C", "out"]));
    // Next to the archive's folder, a link to a folder, and a folder that is not in the archive.
    write(root, &["out/beside", "out/tool/mine/deep/file"]);
    symlink("../../outside", root.join("out/tool/link")).unwrap();
    let before = paths(&root.join("out"));

    let args = [&["extract", "two.tar", "-C", "out"][..], &AGAIN].concat();
    let planned = run(
        root,
        &[
            "extract",
            "two.tar",
            "-C",
            "out",
            "--sync",
            "--overwrite",
            "--dry-run",
            "--json",
        ],
    );
    let planned: Value = serde_json::from_str(&success(planned)).unwrap();
    let gone: BTreeSet<_> = planned["plan"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["outcome"] == "remove")
        .map(|item| item["path"].as_str().unwrap().to_owned())
        .collect();
    let expected = set(&[
        "tool/lib/old",
        "tool/lib/old/a",
        "tool/lib/old/b",
        "tool/link",
        "tool/mine",
        "tool/mine/deep",
        "tool/mine/deep/file",
    ]);
    assert_eq!(gone, expected);
    assert_eq!(paths(&root.join("out")), before);

    let done: Value =
        serde_json::from_str(&success(run(root, &[&args[..], &["--json"]].concat()))).unwrap();
    assert_eq!(done["changes"]["removed"], 7);
    let mut after = before;
    after.retain(|name| !expected.contains(name));
    after.insert("tool/lib/new".into());
    assert_eq!(paths(&root.join("out")), after);
    assert!(root.join("outside/kept").exists());

    // Again: nothing to do.
    let inode = |name: &str| {
        let of = root.join("out/tool").join(name).metadata().unwrap();
        (of.ino(), of.mtime(), of.mtime_nsec())
    };
    let state = ["bin/run", "lib", "lib/c"].map(inode);
    let done: Value =
        serde_json::from_str(&success(run(root, &[&args[..], &["--json"]].concat()))).unwrap();
    assert_eq!(done["changes"]["removed"], 0);
    assert_eq!(done["changes"]["written"], 0);
    assert_eq!(["bin/run", "lib", "lib/c"].map(inode), state);

    // Without a destination, in the folder where the archive is.
    write(root, &["tool/extra"]);
    success(run(root, &[&["extract", "two.tar"][..], &AGAIN].concat()));
    assert!(!root.join("tool/extra").exists());
    assert!(root.join("one.tar").exists() && root.join("out").exists());
    // With the folder's name taken off, that goes for the working folder's files too.
    success(run(
        root,
        &[
            &["extract", "two.tar", "--strip-components=1", "-C", "flat"][..],
            &AGAIN,
        ]
        .concat(),
    ));
    write(root, &["flat/extra", "flat/bin/extra"]);
    success(run(
        root,
        &[
            &["extract", "two.tar", "--strip-components=1", "-C", "flat"][..],
            &AGAIN,
        ]
        .concat(),
    ));
    assert_eq!(
        paths(&root.join("flat")),
        set(&["bin", "bin/run", "lib", "lib/c", "lib/new"])
    );
}

#[test]
fn what_the_selection_leaves_out_stays() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &["tree/a/one", "tree/b/one", "tree/data/one"]);
    success(run(root, &["create", "a.tar", "tree"]));
    success(run(root, &["extract", "a.tar", "-C", "out"]));
    let extra = ["out/tree/a/two", "out/tree/b/two", "out/tree/data/two"];
    write(root, &extra);
    let there = || extra.map(|name| root.join(name).exists());

    let with = |more: &[&str]| {
        let args = [&["extract", "a.tar", "-C", "out"][..], &AGAIN, more].concat();
        success(run(root, &args));
    };
    with(&["tree/a"]);
    assert_eq!(there(), [false, true, true]);
    with(&["--exclude=data"]);
    assert_eq!(there(), [false, false, true]);
    with(&["--glob", "tree/data/*.txt", "--allow-empty"]);
    assert_eq!(there(), [false, false, true]);
    // The excluded names are those in the archive, not those on the disk.
    let args = [
        &["extract", "a.tar", "-C", "out/tree", "--strip-components=1"][..],
        &["--exclude=tree/data"],
        &AGAIN,
    ];
    success(run(root, &args.concat()));
    assert_eq!(there(), [false, false, true]);
}

#[test]
fn the_archive_and_the_home_folder_are_safe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &["in/one", "in/two", "home/diary"]);
    let list = ["create", "../home/flat.tar", "one", "two"];
    success(run(&root.join("in"), &list));
    let args = [&["extract", "home/flat.tar", "-C", "home"][..], &AGAIN].concat();
    let refused = run(root, &args);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(paths(&root.join("home")), set(&["diary", "flat.tar"]));

    // In another folder, only the archive and what goes with it stay.
    fs::rename(root.join("home"), root.join("work")).unwrap();
    write(root, &["home/x", "work/flat.tar.minisig"]);
    let args = [&["extract", "flat.tar", "--here"][..], &AGAIN].concat();
    success(run(&root.join("work"), &args));
    assert_eq!(
        paths(&root.join("work")),
        set(&["flat.tar", "flat.tar.minisig", "one", "two"])
    );
}

#[test]
fn a_failed_extraction_removes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &["tree/one", "tree/two"]);
    success(run(root, &["create", "a.tar", "tree"]));
    success(run(root, &["extract", "a.tar", "-C", "out"]));
    write(root, &["out/tree/extra"]);
    let conflict = run(root, &["extract", "a.tar", "-C", "out", "--sync"]);
    assert_eq!(conflict.status.code(), Some(6), "{conflict:?}");
    let mut bytes = fs::read(root.join("a.tar")).unwrap();
    bytes.truncate(2100);
    fs::write(root.join("cut.tar"), bytes).unwrap();
    let cut = run(
        root,
        &[&["extract", "cut.tar", "-C", "out"][..], &AGAIN].concat(),
    );
    assert!(!cut.status.success());
    for args in [
        &["-", "-C", "out", "--sync"][..],
        &["a.tar", "-C", "out", "--sync", "--rename"],
        &["a.tar", "-C", "out", "--sync", "--on-conflict=backup"],
    ] {
        let refused = run(root, &[&["extract"], args].concat());
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    }
    assert!(root.join("out/tree/extra").exists());
}

/// The archive's spelling is not that of the file on the disk.
#[cfg(target_os = "macos")]
#[test]
fn another_spelling_of_a_name_is_the_same_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &["tree/Name", "tree/caf\u{e9}"]);
    success(run(root, &["create", "a.tar", "tree"]));
    write(
        root,
        &["out/tree/name", "out/tree/cafe\u{301}", "out/tree/x"],
    );
    if !root.join("out/tree/NAME").exists() {
        return; // The volume tells them apart.
    }
    success(run(
        root,
        &["extract", "a.tar", "-C", "out", "--sync", "--skip-existing"],
    ));
    assert_eq!(fs::read_dir(root.join("out/tree")).unwrap().count(), 2);
}
