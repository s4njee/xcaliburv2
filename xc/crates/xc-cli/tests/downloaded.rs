//! Files from a downloaded archive keep the mark that macOS put on it (backlog EXT-8).
#![cfg(target_os = "macos")]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use xc_core::browse::{ArchiveIndex, EntryId, OpenOptions, TempArea};

const MARK: &str = "com.apple.quarantine";
const VALUE: &[u8] = b"0083;00000000;xc fixture;";

fn xc(root: &Path, args: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn marked(path: &Path) -> bool {
    // macOS may change the flags and the program's name in the mark.
    xattr::get(path, MARK).unwrap().is_some()
}

#[test]
fn every_extracted_file_is_marked_when_the_archive_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("t/sub")).unwrap();
    fs::write(root.join("t/plain"), b"one").unwrap();
    fs::write(root.join("t/sub/empty"), b"").unwrap();
    fs::write(root.join("t/read-only"), b"two").unwrap();
    fs::set_permissions(root.join("t/read-only"), fs::Permissions::from_mode(0o444)).unwrap();
    fs::hard_link(root.join("t/plain"), root.join("t/link")).unwrap();

    let mut archives = vec!["a.tar.zst", "a.tar.gz"];
    if cfg!(feature = "libarchive") {
        archives.extend(["a.zip", "a.7z"]);
    }
    for archive in archives {
        xc(root, &["create", archive, "t"]);
        for expected in [false, true] {
            if expected {
                xattr::set(root.join(archive), MARK, VALUE).unwrap();
            }
            let out = root.join(format!("{archive}-{expected}"));
            xc(root, &["extract", archive, "-C", out.to_str().unwrap()]);
            for name in ["plain", "sub/empty", "read-only", "link"] {
                let file = out.join("t").join(name);
                assert_eq!(marked(&file), expected, "{}", file.display());
            }
        }
    }
}

#[test]
fn a_compressed_file_and_a_copy_to_open_are_marked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("letter"), b"one").unwrap();
    xc(root, &["compress", "letter", "-o", "raw.gz"]);
    xc(root, &["create", "inner.tar", "letter"]);
    xc(root, &["create", "outer.tar", "inner.tar"]);
    for name in ["raw.gz", "outer.tar"] {
        xattr::set(root.join(name), MARK, VALUE).unwrap();
    }
    xc(root, &["decompress", "raw.gz", "-o", "decompressed"]);
    assert!(marked(&root.join("decompressed")));
    xc(root, &["extract", "raw.gz", "-C", "out"]);
    assert!(marked(&root.join("out/raw")));

    let area = TempArea::new(root.join("temp"));
    let outer = ArchiveIndex::open(root.join("outer.tar")).unwrap();
    let copy = outer.extract_to_temp(EntryId(0), &area).unwrap();
    assert!(marked(copy.path()));
    let inner = outer
        .open_member(EntryId(0), &area, &OpenOptions::new())
        .unwrap();
    let copy = inner.extract_to_temp(EntryId(0), &area).unwrap();
    assert!(marked(copy.path()));
}
