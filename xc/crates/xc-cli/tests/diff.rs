//! `xc diff` (USE-2, MF6.1, VER-5).
#![cfg(feature = "libarchive")]

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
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

/// The report of two that differ.
fn differ(root: &Path, args: &[&str]) -> String {
    let output = xc(root, args);
    assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn at(path: &Path, seconds: u64) {
    let time = std::time::UNIX_EPOCH + std::time::Duration::new(seconds, 123_456_789);
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

/// A folder `p` with a file of every kind that all formats hold.
fn tree(root: &Path) {
    let p = root.join("p");
    fs::create_dir_all(p.join("sub/empty")).unwrap();
    fs::write(p.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    fs::write(p.join("b.bin"), [0, 1, 2, 3]).unwrap();
    fs::write(p.join("sub/c.txt"), "the same words\n").unwrap();
    fs::write(p.join("mode"), "mode\n").unwrap();
    fs::write(p.join("old"), "a file that moves\n").unwrap();
    fs::write(p.join("gone"), "gone\n").unwrap();
    symlink("a.txt", p.join("link")).unwrap();
    for name in ["a.txt", "b.bin", "sub/c.txt", "mode", "old", "gone"] {
        at(&p.join(name), 1_700_000_001);
    }
}

/// One change of each kind.
fn change(root: &Path) {
    let p = root.join("p");
    fs::write(p.join("a.txt"), "one\n2\nthree\n").unwrap();
    at(&p.join("a.txt"), 1_700_000_001);
    fs::write(p.join("b.bin"), [0, 1, 2, 4]).unwrap();
    at(&p.join("b.bin"), 1_700_000_001);
    at(&p.join("sub/c.txt"), 1_700_000_501);
    fs::set_permissions(p.join("mode"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(p.join("old"), p.join("sub/moved")).unwrap();
    fs::remove_file(p.join("gone")).unwrap();
    fs::write(p.join("new"), "new\n").unwrap();
    fs::remove_file(p.join("link")).unwrap();
    symlink("b.bin", p.join("link")).unwrap();
}

/// Folders change when something in them does, which is not what the test is about.
fn without_folders(report: &str) -> Vec<&str> {
    (report.lines())
        .filter(|line| {
            !["changed  p: ", "changed  p/sub: "]
                .iter()
                .any(|dir| line.starts_with(dir))
        })
        .collect()
}

const CHANGES: [&str; 8] = [
    "removed  p/gone",
    "added    p/new",
    "renamed  p/old → p/sub/moved",
    "changed  p/a.txt: contents, 14 → 12 bytes",
    "changed  p/b.bin: contents",
    "changed  p/link: target a.txt → b.bin",
    "changed  p/mode: mode 0644 → 0600",
    "changed  p/sub/c.txt: newer",
];

#[test]
fn a_converted_copy_has_no_differences() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    fs::hard_link(root.join("p/a.txt"), root.join("p/second-name")).unwrap();
    ok(root, &["create", "a.tar.gz", "p"]);
    for name in ["b.tar.zst", "c.zip", "d.7z", "e.tar.lz4"] {
        ok(root, &["convert", "a.tar.gz", name]);
        let said = ok(root, &["diff", "a.tar.gz", name]);
        assert!(said.starts_with("No differences in "), "{name}: {said}");
        ok(root, &["diff", name, "a.tar.gz"]);
    }
    ok(root, &["diff", "c.zip", "d.7z"]);
}

#[test]
fn each_change_is_reported_as_what_it_is() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    for name in ["a.tar.zst", "a.zip"] {
        ok(root, &["create", name, "p"]);
    }
    change(root);
    for name in ["b.tar.gz", "b.zip"] {
        ok(root, &["create", name, "p"]);
    }
    for old in ["a.tar.zst", "a.zip"] {
        // Against another archive, in the same or another format, and against the folder.
        for new in ["b.tar.gz", "b.zip", "."] {
            let said = differ(root, &["diff", old, new]);
            let lines = without_folders(&said);
            assert_eq!(lines[..8], CHANGES, "{old} {new}: {said}");
            assert_eq!(lines.len(), 9);
        }
    }
    // Back again.
    let back = differ(root, &["diff", "b.zip", "a.zip"]);
    assert!(back.contains("added    p/gone") && back.contains("renamed  p/sub/moved → p/old"));
}

#[test]
fn a_folder_is_compared_only_where_the_archive_has_something() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar", "p"]);
    // The archive itself, and what else is there, is not a part of it.
    fs::write(root.join("other"), "other\n").unwrap();
    ok(root, &["diff", "a.tar", "."]);
    fs::write(root.join("p/sub/extra"), "extra\n").unwrap();
    let said = differ(root, &["diff", "a.tar", "."]);
    assert!(said.contains("added    p/sub/extra\n") && !said.contains("other"));
}

#[test]
fn manifests_answer_without_the_contents() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar.zst", "p", "--manifest"]);
    change(root);
    ok(root, &["create", "b.tar.zst", "p", "--manifest"]);
    let read = differ(root, &["diff", "a.tar.zst", "b.tar.zst", "--read"]);
    assert_eq!(without_folders(&read)[..8], CHANGES);
    // Only the manifests are left.
    for name in ["a.tar.zst", "b.tar.zst"] {
        fs::remove_file(root.join(name)).unwrap();
    }
    let said = differ(root, &["diff", "a.tar.zst.manifest", "b.tar.zst.manifest"]);
    assert_eq!(without_folders(&said)[..8], CHANGES);
    assert!(said.trim_end().ends_with("(by their manifests)."), "{said}");
}

#[test]
fn a_manifest_with_another_hash_is_compared_with_that_one() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar", "p"]);
    let manifest = ok(root, &["manifest", "a.tar", "--hash", "sha256"]);
    fs::write(root.join("a.tar.manifest"), manifest).unwrap();
    ok(root, &["create", "b.tar.gz", "p"]);
    ok(root, &["diff", "a.tar", "b.tar.gz"]);
    ok(root, &["diff", "b.tar.gz", "a.tar"]);
    ok(root, &["diff", "a.tar", "."]);
    // Without a hash in common, the second archive is read.
    let manifest = ok(root, &["manifest", "b.tar.gz"]);
    fs::write(root.join("b.tar.gz.manifest"), manifest).unwrap();
    ok(root, &["diff", "a.tar", "b.tar.gz"]);
    let said = xc(root, &["diff", "a.tar.manifest", "b.tar.gz.manifest"]);
    assert_eq!(said.status.code(), Some(2), "{said:?}");
}

#[test]
fn content_shows_the_lines_of_text() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.zip", "p"]);
    change(root);
    ok(root, &["create", "b.tar.zst", "p"]);
    for new in ["b.tar.zst", "."] {
        let said = differ(root, &["diff", "a.zip", new, "--content"]);
        let lines = "--- p/a.txt\n+++ p/a.txt\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n";
        assert!(said.contains(lines), "{said}");
        assert!(said.contains("p/b.bin: not text"), "{said}");
    }
}

#[test]
fn split_and_encrypted_archives_can_be_compared() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    fs::write(root.join("password"), "correct horse battery staple").unwrap();
    ok(root, &["create", "a.7z", "p", "--volume-size", "100"]);
    let sealed = ["create", "b.zip", "p", "--encrypt", "aes"];
    let password = ["--password-file", "password"];
    ok(root, &[&sealed[..], &password].concat());
    ok(
        root,
        &[&["diff", "a.7z.002", "b.zip"][..], &password].concat(),
    );
    ok(root, &[&["diff", "b.zip", "."][..], &password].concat());
}
