//! `xc FILE`, `xc -x FILE` and `xc -c PATH` (USE-4, DD3.2).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The names in the folder.
fn names(root: &Path) -> Vec<String> {
    let mut names: Vec<_> = (fs::read_dir(root).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !["cache", "data", "config"].contains(&name.as_str()))
        .collect();
    names.sort();
    names
}

fn tree() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let p = temp.path().join("in/p");
    fs::create_dir_all(&p).unwrap();
    for number in 0..40 {
        fs::write(p.join(format!("file{number}")), "x").unwrap();
    }
    fs::write(temp.path().join("notes"), "some notes\n").unwrap();
    temp
}

#[test]
fn a_folder_is_archived_beside_itself_and_shown_and_extracted() {
    let temp = tree();
    let root = temp.path();
    ok(root, &["-c", "in/p/"]);
    assert_eq!(names(&root.join("in")), ["p", "p.tar.zst"]);
    // Never over what is there.
    let again = xc(root, &["-c", "in/p"]);
    assert!(!again.status.success());

    let shown = ok(root, &["in/p.tar.zst"]);
    assert!(
        shown.contains("Entries:") && shown.contains("\np/\n"),
        "{shown}"
    );
    assert!(
        shown.contains(" more. xc list shows them all.\n"),
        "{shown}"
    );
    assert!(shown.lines().count() < 25);
    assert_eq!(names(root), ["in", "notes"], "nothing was written");

    ok(root, &["-x", "in/p.tar.zst"]);
    assert_eq!(fs::read(root.join("p/file7")).unwrap(), b"x");
    ok(root, &["in/p.tar.zst", "-x", "-C", "there"]);
    assert_eq!(names(&root.join("there/p")).len(), 40);
}

#[test]
fn a_small_archive_is_shown_whole() {
    let temp = tree();
    let root = temp.path();
    ok(root, &["create", "small.zip", "notes"]);
    let shown = ok(root, &["small.zip"]);
    assert!(shown.ends_with("\n\nnotes\n"), "{shown}");
}

#[test]
fn a_file_is_compressed_and_unpacked() {
    let temp = tree();
    let root = temp.path();
    ok(root, &["notes", "-c"]);
    assert_eq!(names(root), ["in", "notes", "notes.zst"]);
    fs::remove_file(root.join("notes")).unwrap();
    ok(root, &["-x", "notes.zst"]);
    assert_eq!(fs::read(root.join("notes")).unwrap(), b"some notes\n");
}

#[test]
fn what_is_not_clear_is_refused_with_a_way_to_say_it() {
    let temp = tree();
    let root = temp.path();
    ok(root, &["compress", "notes"]);
    ok(root, &["create", "a.zip", "notes"]);
    let before = names(root);
    for (args, hint) in [
        (&["notes"][..], "xc -c notes"),
        (&["in"], "xc -c in"),
        (&["notes.zst"], "xc -x notes.zst"),
        (&["-c", "a.zip"], "xc convert"),
        (&["-c", "."], "xc create ARCHIVE"),
        (&["-c", "in", "notes"], "xc create ARCHIVE"),
        (&["-x"], "-x needs an archive"),
        (&["-x", "absent"], "no such file"),
        (&["absent"], "unrecognized subcommand"),
    ] {
        let output = xc(root, args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(said.contains(hint), "{args:?}: {said}");
    }
    assert_eq!(names(root), before);
    // A command wins over a file of its name.
    fs::write(root.join("list"), "").unwrap();
    assert!(ok(root, &["list", "a.zip"]).contains("notes"));
}
