//! `xc find` (MF6.2).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Archives in several folders, with manifests beside them, inside them, alone, and none.
fn archives(root: &Path) {
    fs::create_dir_all(root.join("p/docs")).unwrap();
    fs::write(root.join("p/docs/Notes.md"), "what I look for\n").unwrap();
    fs::write(root.join("p/other"), "of the same len\n").unwrap();
    fs::create_dir_all(root.join("backups/old")).unwrap();
    let create = |name: &str, more: &[&str]| {
        ok(root, &[&["create", name, "p"][..], more].concat());
    };
    create("backups/beside.tar.gz", &["--manifest"]);
    create(
        "backups/old/hashes.tar",
        &["--manifest", "--hash", "sha256"],
    );
    create("backups/lone.zip", &["--manifest"]);
    fs::remove_file(root.join("backups/lone.zip")).unwrap();
    create("backups/none.tar", &[]);
    fs::write(root.join("backups/readme.txt"), "no archive\n").unwrap();
    fs::rename(root.join("p/docs/Notes.md"), root.join("p/copy")).unwrap();
    create("backups/renamed.tar.zst", &["--manifest"]);
}

#[test]
fn a_file_is_found_by_its_contents_under_any_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    let output = xc(root, &["find", "--hash", "p/copy", "backups"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "backups/beside.tar.gz: p/docs/Notes.md\n\
         backups/lone.zip: p/docs/Notes.md\n\
         backups/old/hashes.tar: p/docs/Notes.md\n\
         backups/renamed.tar.zst: p/copy\n"
    );
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("1 archive not searched"), "{said}");
}

#[test]
fn a_member_is_found_by_its_name() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    let count = |args: &[&str]| {
        ok(root, &[&["find", "--name"], args].concat())
            .lines()
            .count()
    };
    assert_eq!(count(&["*.md", "backups"]), 3);
    assert_eq!(count(&["p/*/notes.md", "-i", "backups"]), 3);
    assert_eq!(count(&["{copy,other}", "backups/renamed.tar.zst"]), 2);
    // Both have to be right.
    assert_eq!(count(&["*.md", "--hash", "p/copy"]), 3);
    for args in [
        &["p/*.md", "backups"][..],
        &["notes.md", "backups"],
        &["*.md", "--hash", "p/other", "backups"],
    ] {
        let output = xc(root, &[&["find", "--name"], args].concat());
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn a_damaged_manifest_is_passed_over_and_named() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archives(root);
    fs::write(root.join("backups/beside.tar.gz.manifest"), "{}\n").unwrap();
    let output = xc(root, &["find", "--hash", "p/copy", "backups"]);
    assert!(output.status.success());
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains("beside.tar.gz: not searched"), "{said}");
    assert_eq!(output.stdout.iter().filter(|&&b| b == b'\n').count(), 3);
}

#[test]
fn something_to_look_for_is_needed() {
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(xc(temp.path(), &["find", "."]).status.code(), Some(2));
    let missing = xc(temp.path(), &["find", "--hash", "absent", "."]);
    assert_eq!(missing.status.code(), Some(3));
}
