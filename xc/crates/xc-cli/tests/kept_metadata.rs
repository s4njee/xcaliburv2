//! What `xc create` stores of a file besides its contents, and `xc extract` gives back (XS-1).

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const HOLE: u64 = 100 << 20;
const TIME: (i64, u32) = (1_700_000_000, 123_456_789);

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn xc(root: &Path, args: &[&str]) -> String {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn set_time(path: &Path) {
    let time = SystemTime::UNIX_EPOCH + Duration::new(TIME.0 as u64, TIME.1);
    File::open(path).unwrap().set_modified(time).unwrap();
}

/// The value of `name`, if this file system takes attributes at all.
fn note(path: &Path, name: &str) -> Option<Vec<u8>> {
    xattr::get(path, name).unwrap()
}

/// A folder with a file that has two names, a file with a hole, attributes and exact times. False
/// where the file system takes no attributes.
fn tree(root: &Path) -> bool {
    let tree = root.join("tree");
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join("file"), "data").unwrap();
    fs::hard_link(tree.join("file"), tree.join("name")).unwrap();
    let mut hole = File::create(tree.join("hole")).unwrap();
    hole.write_all(b"start").unwrap();
    hole.seek(SeekFrom::Start(HOLE)).unwrap();
    hole.write_all(b"end").unwrap();
    drop(hole);
    fs::write(tree.join("locked"), "read only").unwrap();
    let mut attributes = true;
    for (path, value) in [("file", "one"), ("hole", "two"), ("locked", "three")] {
        attributes &= xattr::set(tree.join(path), "user.note", value.as_bytes()).is_ok();
    }
    attributes &= xattr::set(&tree, "user.note", b"folder").is_ok();
    let _ = xattr::set(
        tree.join("file"),
        "user.xdg.origin.url",
        b"https://example.com",
    );
    fs::set_permissions(tree.join("locked"), fs::Permissions::from_mode(0o444)).unwrap();
    for name in ["file", "hole", "locked", ""] {
        set_time(&tree.join(name));
    }
    attributes
}

fn check(tree: &Path, attributes: bool, linked: bool) {
    for (name, value) in [
        ("file", "one"),
        ("name", "one"),
        ("hole", "two"),
        ("locked", "three"),
        ("", "folder"),
    ] {
        let path = tree.join(name);
        let metadata = fs::metadata(&path).unwrap();
        assert_eq!(
            (metadata.mtime(), metadata.mtime_nsec()),
            (TIME.0, i64::from(TIME.1)),
            "{path:?}"
        );
        if attributes {
            let found = note(&path, "user.note");
            assert_eq!(found.as_deref(), Some(value.as_bytes()), "{path:?}");
        }
    }
    let [file, name] = ["file", "name"].map(|name| fs::metadata(tree.join(name)).unwrap().ino());
    assert_eq!(file == name, linked);
    let hole = fs::read(tree.join("hole")).unwrap();
    assert_eq!(hole.len() as u64, HOLE + 3);
    assert!(hole.starts_with(b"start\0") && hole.ends_with(b"\0end"));
    let locked = fs::metadata(tree.join("locked")).unwrap();
    assert_eq!(locked.mode() & 0o777, 0o444);
}

fn blocks(path: &Path) -> u64 {
    fs::metadata(path).unwrap().blocks() * 512
}

#[test]
fn a_tree_comes_back_as_it_was() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let attributes = tree(root);
    let holes = blocks(&root.join("tree/hole")) < HOLE / 2;
    for name in ["a.tar", "a.tar.gz", "a.tar.zst"] {
        xc(root, &["create", name, "tree", "--manifest"]);
        assert!(fs::metadata(root.join(name)).unwrap().len() < HOLE / 2);
        xc(root, &["verify", name, "--members"]);
        // Read from start to end, and by the archive's index.
        for (out, select) in [("whole", &[][..]), ("some", &["tree"])] {
            let args = [&["extract", name, "-C", out], select].concat();
            xc(root, &args);
            let tree = root.join(out).join("tree");
            check(&tree, attributes, true);
            assert_eq!(note(&tree.join("file"), "user.xdg.origin.url"), None);
            if holes {
                assert!(blocks(&tree.join("hole")) < HOLE / 2, "{name}");
            }
            fs::remove_dir_all(root.join(out)).unwrap();
        }
        // One member, whose attributes are looked up.
        xc(root, &["extract", name, "-C", "one", "tree/locked"]);
        if attributes {
            let found = note(&root.join("one/tree/locked"), "user.note");
            assert_eq!(found.as_deref(), Some(&b"three"[..]), "{name}");
        }
        fs::remove_dir_all(root.join("one")).unwrap();
    }
    // A hole counts as read, so that the total is reached.
    let said = xc(root, &["create", "c.tar", "tree", "--progress=json"]);
    let done: serde_json::Value = serde_json::from_str(said.lines().last().unwrap()).unwrap();
    assert_eq!(done["input_bytes"], HOLE + 3 + 4 + 9);
    assert_eq!(done["entries"], 3);
    // The same archive each time.
    xc(root, &["create", "b.tar", "tree"]);
    assert_eq!(
        fs::read(root.join("a.tar")).unwrap(),
        fs::read(root.join("b.tar")).unwrap()
    );
}

#[test]
fn attributes_can_be_left_out() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    if !tree(root) {
        return;
    }
    xc(root, &["create", "with.tar", "tree/file"]);
    xc(root, &["create", "without.tar", "tree/file", "--no-xattrs"]);
    xc(root, &["create", "same.tar", "tree/file", "--reproducible"]);
    for (archive, options, kept) in [
        ("with.tar", &[][..], true),
        ("with.tar", &["--no-xattrs"], false),
        ("without.tar", &[], false),
        ("same.tar", &[], false),
    ] {
        let said = xc(
            root,
            &[
                &["extract", archive, "-C", "out", "--progress=always"],
                options,
            ]
            .concat(),
        );
        let found = note(&root.join("out/tree/file"), "user.note");
        assert_eq!(found.is_some(), kept, "{archive} {options:?}");
        assert_eq!(
            said.contains("left out extended attributes"),
            archive == "with.tar" && !kept,
            "{said}"
        );
        fs::remove_dir_all(root.join("out")).unwrap();
    }
}

#[test]
fn changing_an_archive_keeps_them() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let attributes = tree(root);
    xc(root, &["create", "a.tar.zst", "tree"]);
    fs::write(root.join("more"), "more").unwrap();
    let _ = xattr::set(root.join("more"), "user.note", b"more");
    set_time(&root.join("more"));
    let check_more = |out: &str| {
        let more = root.join(out).join("more");
        let metadata = fs::metadata(&more).unwrap();
        assert_eq!(metadata.mtime_nsec(), i64::from(TIME.1));
        if attributes {
            assert_eq!(note(&more, "user.note").as_deref(), Some(&b"more"[..]));
        }
    };
    fs::copy(root.join("a.tar.zst"), root.join("b.tar.zst")).unwrap();
    for (command, name) in [("add", "a.tar.zst"), ("append", "b.tar.zst")] {
        xc(root, &[command, name, "more"]);
        xc(root, &["extract", name, "-C", command]);
        check(&root.join(command).join("tree"), attributes, true);
        check_more(command);
    }
    xc(root, &["convert", "a.tar.zst", "c.tar.gz"]);
    xc(root, &["extract", "c.tar.gz", "-C", "converted"]);
    check(&root.join("converted/tree"), attributes, true);
    check_more("converted");
}

#[cfg(feature = "libarchive")]
#[test]
fn a_zip_says_what_it_cannot_keep() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let attributes = tree(root);
    // The manifest has the exact time, which the ZIP can't store.
    xc(root, &["create", "a.tar.zst", "tree/file", "--manifest"]);
    let said = xc(root, &["convert", "a.tar.zst", "a.zip"]);
    assert!(
        said.contains("times were shortened to whole seconds"),
        "{said}"
    );
    assert_eq!(
        said.contains("extended attributes and ACLs were not copied"),
        attributes,
        "{said}"
    );
    xc(root, &["verify", "a.zip", "--members"]);
}

/// An ACL is stored, and restored only when asked: it can let others in.
#[cfg(target_os = "linux")]
#[test]
fn acls_are_restored_when_asked() {
    const ACL: &str = "system.posix_acl_access";
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("file"), "data").unwrap();
    // Version 2: the owner, user 12345, the group, the mask and others.
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, allowed, id) in [
        (0x01u16, 6u16, u32::MAX),
        (0x02, 6, 12_345),
        (0x04, 4, u32::MAX),
        (0x10, 6, u32::MAX),
        (0x20, 0, u32::MAX),
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(allowed.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    if let Err(error) = xattr::set(root.join("file"), ACL, &acl) {
        eprintln!("skipped, no ACLs here: {error}");
        return;
    }
    xc(root, &["create", "a.tar", "file"]);
    for (options, kept) in [(&[][..], false), (&["--acls"], true)] {
        let args = [
            &["extract", "a.tar", "-C", "out", "--progress=always"],
            options,
        ]
        .concat();
        let said = xc(root, &args);
        let found = note(&root.join("out/file"), ACL);
        assert_eq!(found, kept.then(|| acl.clone()), "{options:?}");
        assert_eq!(
            said.contains("left out extended attributes"),
            !kept,
            "{said}"
        );
        fs::remove_dir_all(root.join("out")).unwrap();
    }
}
