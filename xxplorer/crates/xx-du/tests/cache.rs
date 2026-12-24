//! The scan cache round-trips a scan, is keyed by its root, and survives a damaged file.
#![cfg(unix)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xx_du::{ROOT, ScanOptions, SizeMode, cache, scan_path};

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

#[test]
fn a_cached_scan_comes_back_for_its_root_only() {
    let data = tempfile::tempdir().unwrap();
    let root = data.path().canonicalize().unwrap();
    write(&root.join("a/big.bin"), 300_000);
    write(&root.join("b/small.txt"), 2_000);
    let tree = scan_path(
        &root,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    let dir = tempfile::tempdir().unwrap();
    assert!(cache::load(dir.path(), &root).is_none());
    cache::save(dir.path(), &tree).unwrap();
    let (back, saved) = cache::load(dir.path(), &root).expect("cached");
    assert!(saved.elapsed().unwrap().as_secs() < 60);
    assert_eq!(
        back.size(ROOT, SizeMode::Apparent),
        tree.size(ROOT, SizeMode::Apparent)
    );
    assert_eq!(back.items(ROOT), tree.items(ROOT));
    assert_eq!(back.info.root, root);
    // Another root has no cache.
    assert!(cache::load(dir.path(), &root.join("a")).is_none());
    // A damaged cache file is ignored, not an error.
    let file = cache::file_for(dir.path(), &root).unwrap();
    std::fs::write(&file, b"not zstd").unwrap();
    assert!(cache::load(dir.path(), &root).is_none());
}

/// A share's scan is found by its address after a remount, at the new mount point (N19).
#[test]
fn a_shares_scan_follows_it_to_a_new_mount_point() {
    let data = tempfile::tempdir().unwrap();
    let before = data.path().canonicalize().unwrap().join("host-abc");
    write(&before.join("Films/big.mkv"), 300_000);
    write(&before.join("notes.txt"), 2_000);
    let tree = scan_path(
        &before,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    let dir = tempfile::tempdir().unwrap();
    let address = "smb://nas/media";
    assert!(cache::load_for_share(dir.path(), address, &before).is_none());
    cache::save_for_share(dir.path(), &tree, address).unwrap();
    // Mounted again somewhere else: the old folder is gone.
    let after = data.path().canonicalize().unwrap().join("host-xyz");
    std::fs::rename(&before, &after).unwrap();
    let (back, _) = cache::load_for_share(dir.path(), address, &after).expect("found again");
    assert_eq!(back.info.root, after);
    assert!(back.info.imported);
    assert_eq!(back.path(ROOT), after);
    let films = back
        .find(&after.join("Films"))
        .expect("the tree is under the new root");
    assert_eq!(back.path(films), after.join("Films"));
    assert_eq!(
        back.size(ROOT, SizeMode::Apparent),
        tree.size(ROOT, SizeMode::Apparent)
    );
    // Another folder of the share, or another server, has none.
    assert!(cache::load_for_share(dir.path(), "smb://nas/media/Films", &after).is_none());
    assert!(cache::load_for_share(dir.path(), "smb://other/media", &after).is_none());
    // The path-keyed cache is separate.
    assert!(cache::load(dir.path(), &after).is_none());
}
