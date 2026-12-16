//! `xc manifest --dupes` (MF6.4).

use std::fs;
use std::path::Path;
use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn xc(root: &Path, args: &[&str]) -> String {
    let output = Command::new(XC)
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn tree(root: &Path) {
    let dir = root.join("payload");
    fs::create_dir_all(dir.join("sub")).unwrap();
    let big = vec![7u8; 3000];
    fs::write(dir.join("one.bin"), &big).unwrap();
    fs::write(dir.join("sub/two.bin"), &big).unwrap();
    fs::write(dir.join("sub/three.bin"), &big).unwrap();
    fs::write(dir.join("a.txt"), b"same words").unwrap();
    fs::write(dir.join("b.txt"), b"same words").unwrap();
    fs::write(dir.join("unique.txt"), b"only one").unwrap();
    fs::write(dir.join("empty1"), b"").unwrap();
    fs::write(dir.join("empty2"), b"").unwrap();
}

/// The two sets, the bigger waste first, whatever the source.
fn assert_report(text: &str, source: &str) {
    let blocks: Vec<&str> = text.split("\n\n").collect();
    assert_eq!(blocks.len(), 3, "{text}");
    assert!(
        blocks[0].starts_with("3 copies of 2.9 KiB, 5.9 KiB wasted (blake3 "),
        "{text}"
    );
    for name in [
        "payload/one.bin",
        "payload/sub/two.bin",
        "payload/sub/three.bin",
    ] {
        assert!(blocks[0].contains(&format!("\n  {name}")), "{name}: {text}");
    }
    assert!(
        blocks[1].starts_with("2 copies of 10 B, 10 B wasted"),
        "{text}"
    );
    assert!(
        !text.contains("unique") && !text.contains("empty"),
        "{text}"
    );
    assert_eq!(
        blocks[2],
        format!("5 members in 2 sets of copies: 5.9 KiB wasted when extracted (found {source}).\n")
    );
}

#[test]
fn duplicates_are_found_from_any_manifest_or_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);

    // No manifest: the archive is read.
    xc(root, &["create", "plain.tar", "payload"]);
    assert_report(
        &xc(root, &["manifest", "--dupes", "plain.tar"]),
        "by reading the archive",
    );

    // A manifest file given directly.
    let manifest = xc(root, &["manifest", "plain.tar"]);
    fs::write(root.join("saved.manifest"), manifest).unwrap();
    assert_report(
        &xc(root, &["manifest", "--dupes", "saved.manifest"]),
        "from the manifest",
    );

    // A sidecar beside the archive.
    xc(root, &["create", "side.tar", "payload", "--manifest"]);
    assert!(root.join("side.tar.manifest").exists());
    assert_report(
        &xc(root, &["manifest", "--dupes", "side.tar"]),
        "from the sidecar manifest",
    );

    // The copy inside a seekable .tar.zst, with no sidecar.
    xc(root, &["create", "inside.tar.zst", "payload", "--manifest"]);
    fs::remove_file(root.join("inside.tar.zst.manifest")).unwrap();
    assert_report(
        &xc(root, &["manifest", "--dupes", "inside.tar.zst"]),
        "from the embedded manifest",
    );
}

#[test]
fn a_sidecar_for_another_archive_is_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    xc(
        root,
        &["create", "old.tar", "payload/unique.txt", "--manifest"],
    );
    xc(root, &["create", "new.tar", "payload"]);
    fs::rename(root.join("old.tar.manifest"), root.join("new.tar.manifest")).unwrap();
    assert_report(
        &xc(root, &["manifest", "--dupes", "new.tar"]),
        "by reading the archive",
    );
}

#[test]
fn an_archive_without_copies_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a"), b"one").unwrap();
    fs::write(root.join("b"), b"two").unwrap();
    xc(root, &["create", "x.tar", "a", "b"]);
    assert_eq!(
        xc(root, &["manifest", "--dupes", "x.tar"]),
        "No duplicate members (found by reading the archive).\n"
    );
}

#[test]
fn dupes_conflicts_with_export_and_hashes() {
    let dir = tempfile::tempdir().unwrap();
    for extra in [&["--export", "b3sum"][..], &["--hash", "sha256"]] {
        let output = Command::new(XC)
            .current_dir(dir.path())
            .args(["--no-config", "manifest", "--dupes", "x.tar"])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{extra:?}: {output:?}");
    }
}
