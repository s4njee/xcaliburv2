//! WIN-R02. A Linux ncdu scan cache from the production cache writer.
#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::fs::{self, File, FileTimes};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use xx_du::{ROOT, SizeMode, cache, ncdu};

#[test]
fn linux_scan_cache_loads_legacy_bytes_and_totals_for_its_root_only() {
    // Root metadata is used for keying only. This test never scans or writes to `/`.
    let root = Path::new("/");
    let dir = tempfile::tempdir().unwrap();
    let slot = cache::file_for(dir.path(), root).unwrap();
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/linux-v1/scan.ncdu.zst");
    if std::env::var("XXPLORER_BLESS_LINUX_PERSISTENCE").as_deref() == Ok("1") {
        let scan = b"[1,2,{},[{\"name\":\"/\",\"asize\":4096,\"dsize\":4096},\
            [{\"name\":\"cache-\xff\",\"asize\":512,\"dsize\":4096},\
            {\"name\":\"ledger.txt\",\"asize\":513,\"dsize\":4096,\"mtime\":1800000000}],\
            {\"name\":\"report.txt\",\"asize\":29,\"dsize\":4096}]]";
        cache::save(dir.path(), &ncdu::import(scan).unwrap()).unwrap();
        fs::create_dir_all(golden.parent().unwrap()).unwrap();
        fs::copy(&slot, &golden).unwrap();
    }
    fs::copy(&golden, &slot).unwrap();
    let modified = UNIX_EPOCH + Duration::from_secs(1_800_000_100);
    File::options()
        .write(true)
        .open(&slot)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    let (tree, saved) = cache::load(dir.path(), root).unwrap();
    assert_eq!(saved, modified);
    assert_eq!(tree.info.root, root);
    assert!(tree.info.imported);
    assert_eq!(tree.len(), 4);
    assert_eq!(tree.size(ROOT, SizeMode::Apparent), 5150);
    assert_eq!(tree.size(ROOT, SizeMode::Allocated), 16_384);
    let file = Path::new(OsStr::from_bytes(b"/cache-\xff/ledger.txt"));
    let node = tree.find(file).unwrap();
    assert_eq!(tree.path(node), file);
    assert_eq!(
        tree.mtime(node),
        Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000))
    );

    let wrong_root = tempfile::tempdir().unwrap();
    let wrong_slot = cache::file_for(dir.path(), wrong_root.path()).unwrap();
    fs::copy(&golden, wrong_slot).unwrap();
    assert!(cache::load(dir.path(), wrong_root.path()).is_none());
}
