//! plan-ncdu.md D4's fault-injection exit: a target changed between the scan and an action is
//! refused. Every way it can change is tried on a real tree.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use xx_du::verify::{Changed, check};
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
