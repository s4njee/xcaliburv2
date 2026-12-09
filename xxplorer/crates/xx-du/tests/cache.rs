//! The scan cache round-trips a scan, is keyed by its root, and survives a damaged file.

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
