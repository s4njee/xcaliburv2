//! What every backend has to do.
#![allow(dead_code)]

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use xb_store::Backend;

pub fn bytes(mut reader: impl Read) -> Vec<u8> {
    let mut data = Vec::new();
    reader.read_to_end(&mut data).unwrap();
    data
}

pub fn expect_error<T>(result: io::Result<T>, kind: ErrorKind) {
    match result {
        Ok(_) => panic!("expected {kind:?}"),
        Err(error) => assert_eq!(error.kind(), kind, "{error}"),
    }
}

pub fn conformance(backend: &dyn Backend) {
    assert!(backend.list("").unwrap().is_empty());

    let key = "parts/ab/first.tar";
    let sibling = "parts/ab/first.idx";
    let other = "parts/abc/second.tar";
    for (path, mut data) in [
        (key, b"abcdef".as_slice()),
        (sibling, b"index"),
        (other, b""),
    ] {
        backend.put_once(path, &mut data).unwrap();
    }
    expect_error(
        backend.put_once(key, &mut b"replacement".as_slice()),
        ErrorKind::AlreadyExists,
    );
    let size = backend.stat(key).unwrap().size;
    assert_eq!(size, 6);
    assert_eq!(bytes(backend.get(key).unwrap()), b"abcdef");
    assert_eq!(bytes(backend.get_range(key, 1..4).unwrap()), b"bcd");
    assert_eq!(bytes(backend.get_range(key, 6..6).unwrap()), b"");
    assert_eq!(bytes(backend.get_range(other, 0..0).unwrap()), b"");
    expect_error(backend.get_range(key, 1..7), ErrorKind::UnexpectedEof);
    expect_error(backend.get_range(key, 7..7), ErrorKind::UnexpectedEof);
    expect_error(backend.get_range(key, size..2), ErrorKind::InvalidInput);

    assert_eq!(backend.list("parts/ab/").unwrap(), [sibling, key]);
    assert_eq!(backend.list("parts/ab/fir").unwrap(), [sibling, key]);
    assert_eq!(backend.list("parts/ab").unwrap(), [sibling, key, other]);
    assert!(backend.list("parts/missing/").unwrap().is_empty());
    assert!(backend.list("parts/ab/first.tar/").unwrap().is_empty());
    let stats = backend.list_stats("parts/").unwrap();
    assert_eq!(stats.len(), backend.list("parts/").unwrap().len());
    for (key, listed) in stats {
        let stat = backend.stat(&key).unwrap();
        assert_eq!(listed.size, stat.size, "{key}");
        // Some storage lists times with more digits.
        let apart = match listed.modified.duration_since(stat.modified) {
            Ok(apart) => apart,
            Err(error) => error.duration(),
        };
        assert!(apart.as_secs() < 1, "{key}: {apart:?}");
    }
    for invalid in ["/parts/ab", "../outside", "parts//ab", "parts/./ab"] {
        expect_error(backend.get(invalid), ErrorKind::InvalidInput);
        expect_error(backend.list(invalid), ErrorKind::InvalidInput);
        expect_error(backend.delete(invalid), ErrorKind::InvalidInput);
    }
    backend.delete(key).unwrap();
    assert_eq!(backend.list("").unwrap(), [sibling, other]);
    expect_error(backend.get(key), ErrorKind::NotFound);
    expect_error(backend.stat(key), ErrorKind::NotFound);
    expect_error(backend.delete(key), ErrorKind::NotFound);

    assert!(backend.snapshot_names().unwrap().is_empty());
    assert!(backend.checkpoint_names().unwrap().is_empty());
    for path in [
        "snapshots/one/a",
        "snapshots/one/b",
        "snapshots/two.1.checkpoint.zst",
    ] {
        backend.put_once(path, &mut b"x".as_slice()).unwrap();
    }
    assert_eq!(backend.snapshot_names().unwrap(), ["one"]);
    assert_eq!(
        backend.checkpoint_names().unwrap(),
        ["two.1.checkpoint.zst"]
    );
}

/// `root` is where the backend keeps its files.
pub fn cleaning(backend: &dyn Backend, root: &Path) {
    let snapshots = root.join("snapshots");
    for name in ["empty", "used", "left"] {
        std::fs::create_dir_all(snapshots.join(name)).unwrap();
    }
    std::fs::create_dir_all(root.join("parts/00")).unwrap();
    std::fs::write(snapshots.join("used/a"), "a").unwrap();
    std::fs::write(snapshots.join("used/.pending-1"), "a").unwrap();
    std::fs::write(snapshots.join("left/.pending-2"), "a").unwrap();
    let now = std::time::SystemTime::now();
    let hour = std::time::Duration::from_secs(3600);
    assert_eq!(backend.clean(now - hour).unwrap(), 0);
    assert!(snapshots.join("used/.pending-1").exists());
    assert!(!snapshots.join("empty").exists());
    assert_eq!(backend.clean(now + hour).unwrap(), 2);
    assert!(!snapshots.join("left").exists());
    assert!(root.join("parts/00").exists());
    assert_eq!(backend.list("snapshots/").unwrap(), ["snapshots/used/a"]);
}

/// Objects of every size that is uploaded in another way, read back in order
/// and in pieces.
pub fn large_objects(backend: &dyn Backend) {
    const MIB: usize = 1 << 20;
    let data: Vec<u8> = (0..20 * MIB as u32 / 4)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    for size in [8 * MIB - 1, 8 * MIB, 8 * MIB + 1, 20 * MIB] {
        let key = format!("parts/00/{size}.tar");
        backend.put_once(&key, &mut &data[..size]).unwrap();
        assert_eq!(backend.stat(&key).unwrap().size, size as u64);
        assert!(bytes(backend.get(&key).unwrap()) == data[..size], "{size}");
        expect_error(
            backend.put_once(&key, &mut &data[1..size]),
            ErrorKind::AlreadyExists,
        );
        let mut object = backend.get(&key).unwrap();
        for at in [size - 5, 3, 5 * MIB, 5 * MIB + 7, 0] {
            object.seek(SeekFrom::Start(at as u64)).unwrap();
            let mut piece = [0; 5];
            object.read_exact(&mut piece).unwrap();
            assert_eq!(piece, data[at..at + 5], "{size} at {at}");
        }
        backend.delete(&key).unwrap();
    }
}
