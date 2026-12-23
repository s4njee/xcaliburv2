//! `xc extract --salvage` recovers what can be read of a damaged archive (VER-3).
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// `a.tar` of three files in `t`, each holding its name many times.
fn fixture(root: &Path, extra: &[&str]) -> Vec<u8> {
    fs::create_dir(root.join("t")).unwrap();
    for name in ["one", "two", "three"] {
        fs::write(root.join("t").join(name), name.repeat(500)).unwrap();
    }
    let output = run(root, &[&["create", "a.tar", "t"], extra].concat());
    assert!(output.status.success(), "{}", said(&output));
    fs::read(root.join("a.tar")).unwrap()
}

fn flip(root: &Path, mut bytes: Vec<u8>, pattern: &str) {
    let at = bytes
        .windows(pattern.len())
        .position(|part| part == pattern.as_bytes())
        .unwrap();
    bytes[at] ^= 1;
    fs::write(root.join("a.tar"), bytes).unwrap();
}

#[test]
fn a_lost_member_is_named_and_the_rest_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bytes = fixture(root, &[]);
    flip(root, bytes, "t/two");
    // The ordinary way fails and points to this one.
    let output = run(root, &["extract", "a.tar", "-C", "plain"]);
    assert_eq!(output.status.code(), Some(5));
    assert!(said(&output).contains("--salvage"), "{}", said(&output));

    fs::create_dir(root.join("a")).unwrap();
    let output = run(root, &["extract", "a.tar", "--salvage"]);
    let text = said(&output);
    assert_eq!(output.status.code(), Some(5), "{text}");
    // Into a new folder, although the archive has a single root.
    assert_eq!(
        fs::read(root.join("a-2/t/one")).unwrap(),
        b"one".repeat(500)
    );
    assert!(root.join("a-2/t/three").exists());
    assert_eq!(fs::read_dir(root.join("a-2/t")).unwrap().count(), 2);
    assert!(text.contains("u/two: "), "{text}");
    assert!(text.contains("recovered 3 entries into a-2"), "{text}");
    assert!(text.contains("no checksum for each file"), "{text}");
}

#[test]
fn a_manifest_tells_damaged_contents_and_names_what_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bytes = fixture(root, &["--manifest"]);
    flip(root, bytes.clone(), "twotwo");
    let output = run(root, &["extract", "a.tar", "--salvage", "-C", "out"]);
    let text = said(&output);
    assert_eq!(output.status.code(), Some(5), "{text}");
    assert!(text.contains("t/two: "), "{text}");
    assert!(text.contains("The rest matches its checksums"), "{text}");
    assert!(!root.join("out/t/two").exists());
    assert_eq!(
        fs::read(root.join("out/t/one")).unwrap(),
        b"one".repeat(500)
    );

    // The name in the archive is not what it was, but the manifest has it.
    flip(root, bytes, "t/two");
    let output = run(root, &["extract", "a.tar", "--salvage", "-C", "gone"]);
    let text = said(&output);
    assert!(text.contains("t/two: it is in the manifest"), "{text}");
}

#[test]
fn members_can_be_chosen_and_existing_files_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fixture(root, &[]);
    let output = run(
        root,
        &["extract", "a.tar", "t/one", "--salvage", "-C", "out"],
    );
    assert!(output.status.success(), "{}", said(&output));
    assert_eq!(fs::read_dir(root.join("out/t")).unwrap().count(), 1);
    fs::write(root.join("out/t/one"), "mine").unwrap();
    let output = run(root, &["extract", "a.tar", "--salvage", "-C", "out"]);
    assert_eq!(output.status.code(), Some(6), "{}", said(&output));
    assert_eq!(fs::read(root.join("out/t/one")).unwrap(), b"mine");
}

#[test]
fn it_needs_an_archive_in_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("text"), "no archive\n".repeat(200)).unwrap();
    for (name, status) in [("-", 2), ("missing", 3), ("text", 4)] {
        let output = run(root, &["extract", name, "--salvage"]);
        assert_eq!(output.status.code(), Some(status), "{}", said(&output));
    }
    let left: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(
        left.iter().all(|name| name == "text" || name == "cache"),
        "{left:?}"
    );
}
