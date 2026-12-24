//! plan-ncdu.md D4's fault-injection exit: a target changed between the scan and an action is
//! refused. Every way it can change is tried on a real tree.
#![cfg(unix)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use xx_du::verify::{Changed, check, contents_changed};
use xx_du::{ScanOptions, Tree, scan_path};

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn scan(root: &Path) -> Tree {
    scan_path(
        root,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
}

/// Set a path's modified time `secs` into the past, so a later write shows as a change even
/// within the same second.
fn age(path: &Path, secs: u64) {
    let f = std::fs::File::options().read(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs))
        .unwrap();
}

#[test]
fn a_target_changed_after_the_scan_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    for name in ["same", "grown", "touched", "gone", "swapped", "kind"] {
        write(&root.join(name), b"0123456789");
        age(&root.join(name), 3600);
    }
    write(&root.join("folder/inside"), b"x");
    age(&root.join("folder/inside"), 3600);
    age(&root.join("folder"), 3600);
    let tree = scan(&root);
    let node = |name: &str| tree.find(&root.join(name)).unwrap();

    // Unchanged: allowed.
    assert_eq!(check(&tree, node("same")), Ok(()));
    assert_eq!(check(&tree, node("folder")), Ok(()));

    // Grown (and so modified): refused.
    std::fs::OpenOptions::new()
        .append(true)
        .open(root.join("grown"))
        .unwrap();
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(root.join("grown"))
            .unwrap();
        f.write_all(b"more").unwrap();
    }
    assert!(check(&tree, node("grown")).is_err());
    // Same length, new time.
    std::fs::write(root.join("touched"), b"9876543210").unwrap();
    assert_eq!(check(&tree, node("touched")), Err(Changed::Modified));
    // Deleted.
    std::fs::remove_file(root.join("gone")).unwrap();
    assert_eq!(check(&tree, node("gone")), Err(Changed::Gone));
    // Replaced by another file of the same length and an old time, but a different time.
    std::fs::remove_file(root.join("swapped")).unwrap();
    write(&root.join("swapped"), b"abcdefghij");
    age(&root.join("swapped"), 7200);
    assert_eq!(check(&tree, node("swapped")), Err(Changed::Modified));
    // Replaced by a folder.
    std::fs::remove_file(root.join("kind")).unwrap();
    std::fs::create_dir(root.join("kind")).unwrap();
    assert_eq!(check(&tree, node("kind")), Err(Changed::Kind));
    // A folder with a new entry.
    write(&root.join("folder/new"), b"y");
    assert_eq!(check(&tree, node("folder")), Err(Changed::Modified));
}

#[test]
fn a_folders_contents_are_compared_with_the_scan() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    write(&root.join("a"), b"1234");
    write(&root.join("gone"), b"1");
    write(&root.join("sub/inside"), b"x");
    let mut tree = scan(&root);
    let changed = |tree: &Tree| contents_changed(tree, xx_du::ROOT, |name| name == b"skipped");
    assert!(!changed(&tree));

    // Deeper changes, and what the scan leaves out, don't count.
    write(&root.join("sub/more"), b"x");
    write(&root.join("skipped"), b"x");
    assert!(!changed(&tree));

    // Something went. Once the tree knows, it is current again.
    std::fs::remove_file(root.join("gone")).unwrap();
    assert!(changed(&tree));
    let gone = tree.find(&root.join("gone")).unwrap();
    tree.remove(gone);
    assert!(!changed(&tree));

    // A new item, a file that grew, and a file that became a folder.
    write(&root.join("new"), b"x");
    assert!(changed(&tree));
    std::fs::remove_file(root.join("new")).unwrap();
    write(&root.join("a"), b"12345");
    assert!(changed(&tree));
    std::fs::remove_file(root.join("a")).unwrap();
    std::fs::create_dir(root.join("a")).unwrap();
    assert!(changed(&tree));
    std::fs::remove_dir(root.join("a")).unwrap();
    write(&root.join("a"), b"1234");
    assert!(!changed(&tree));

    std::fs::remove_dir_all(&root).unwrap();
    assert!(changed(&tree));
    std::fs::create_dir(&root).unwrap();
}
