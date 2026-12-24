//! WIN-C01 acceptance on disposable NTFS trees.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
    },
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
use xx_du::{Kind, ROOT, ScanOptions, SizeMode, Tree, cache, flags, scan_path};

fn scan(path: &Path) -> Tree {
    let tree = scan_path(
        path,
        &ScanOptions {
            threads: 3,
            ..ScanOptions::default()
        },
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    assert!(tree.info.complete, "{:?}", tree.errors);
    tree
}

#[test]
fn windows_cache_round_trips_literal_names_and_link_totals() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let root_plain = parent.join("scan");
    let cache_dir = parent.join("cache");
    fs::create_dir(&root_plain)?;
    let legacy = OsString::from_wide(&[b'd' as u16, 0xd800, 46, 32]);
    let root = root_plain.join(&legacy);
    fs::create_dir(&root)?;
    let names = root.join("🚀");
    let other = root.join("other");
    fs::create_dir(&names)?;
    fs::create_dir(&other)?;
    let name = OsString::from_wide(&[0xdc00, 46, 32]);
    let linked = names.join(&name);
    let alias = other.join("alias");
    fs::write(&linked, vec![5; 16_384])?;
    fs::hard_link(&linked, &alias)?;
    fs::write(other.join("ordinary.txt"), vec![4; 8_192])?;
    let tree = scan(&root);
    let cache_file = cache::file_for(&cache_dir, &root).unwrap();
    cache::save(&cache_dir, &tree)?;
    let (mut snapshot, when) = cache::load(&cache_dir, &root).unwrap();
    assert_eq!(when, fs::metadata(&cache_file)?.modified()?);
    assert_eq!(tree.info.root, root);
    assert_eq!(snapshot.info.started, tree.info.started);
    assert_eq!(snapshot.info.duration, tree.info.duration);
    assert!(snapshot.info.complete && snapshot.info.imported);
    assert_eq!(snapshot.len(), tree.len());
    assert_eq!(snapshot.dev(ROOT), tree.dev(ROOT));
    let linked_id = snapshot.find(&linked).unwrap();
    assert_eq!(snapshot.name_os(linked_id), name);
    assert_eq!(snapshot.path(linked_id), linked);
    assert_eq!(fs::read(snapshot.path(linked_id))?, vec![5; 16_384]);

    let all = [&root, &names, &other, &linked, &alias];
    for path in all {
        let a = tree.find(path).unwrap();
        let b = snapshot.find(path).unwrap();
        assert_eq!(snapshot.kind(b), tree.kind(a));
        assert_eq!(snapshot.class(b), tree.class(a));
        assert_eq!(snapshot.flags(b), tree.flags(a));
        assert_eq!(snapshot.mtime(b), tree.mtime(a));
        assert_eq!(snapshot.newest(b), tree.newest(a));
        assert_eq!(snapshot.items(b), tree.items(a));
        assert_eq!(snapshot.hardlink(b), tree.hardlink(a));
        for mode in [SizeMode::Allocated, SizeMode::Apparent] {
            assert_eq!(snapshot.own_size(b, mode), tree.own_size(a, mode));
            assert_eq!(snapshot.size(b, mode), tree.size(a, mode));
        }
    }
    let before = snapshot.size(ROOT, SizeMode::Apparent);
    assert!(snapshot.remove(linked_id));
    assert_eq!(snapshot.size(ROOT, SizeMode::Apparent), before);
    let alias_id = snapshot.find(&alias).unwrap();
    assert!(snapshot.remove(alias_id));
    assert_eq!(snapshot.size(ROOT, SizeMode::Apparent), before - 16_384);
    assert!(linked.exists() && alias.exists());
    cache::save(&cache_dir, &snapshot)?;
    assert_eq!(
        cache::load(&cache_dir, &root)
            .unwrap()
            .0
            .size(ROOT, SizeMode::Apparent),
        before
    );
    Ok(())
}

#[test]
fn windows_cache_restores_a_32k_class_scan_root() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let cache_dir = base.join("cache");
    let mut root = base.join("deep");
    fs::create_dir(&root)?;
    let component = "long".repeat(60);
    while root.as_os_str().encode_wide().count() < 31_800 {
        root.push(&component);
        fs::create_dir(&root)?;
    }
    let file = root.join("payload");
    fs::write(&file, b"untouched")?;
    let tree = scan(&root);
    cache::save(&cache_dir, &tree)?;
    let (snapshot, _) = cache::load(&cache_dir, &root).unwrap();
    assert_eq!(snapshot.info.root, root);
    let restored = snapshot.path(snapshot.find(&file).unwrap());
    assert_eq!(restored, file);
    assert_eq!(fs::read(restored)?, b"untouched");

    fs::remove_file(file)?;
    while root != base {
        fs::remove_dir(&root)?;
        assert!(root.pop());
    }
    Ok(())
}

#[test]
fn windows_cache_rejects_a_different_root_or_replacement_at_the_same_name() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("scan");
    let other = tmp.path().join("other");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir(&root)?;
    fs::create_dir(&other)?;
    fs::write(root.join("original"), b"old data")?;
    let old = scan(&root);
    cache::save(&cache_dir, &old)?;
    let key = cache::file_for(&cache_dir, &root).unwrap();
    let previous = fs::read(&key)?;
    assert!(cache::load(&cache_dir, &root).is_some());

    let other_key = cache::file_for(&cache_dir, &other).unwrap();
    assert_ne!(other_key, key);
    fs::copy(&key, other_key)?;
    assert!(cache::load(&cache_dir, &other).is_none());

    fs::rename(&root, tmp.path().join("moved"))?;
    fs::create_dir(&root)?;
    fs::write(root.join("replacement"), b"replacement data")?;
    assert_eq!(cache::file_for(&cache_dir, &root).unwrap(), key);
    assert!(cache::load(&cache_dir, &root).is_none());
    cache::save(&cache_dir, &old)?;
    assert_eq!(fs::read(&key)?, previous);
    assert!(cache::load(&cache_dir, &root).is_none());
    let fresh = scan(&root);
    cache::save(&cache_dir, &fresh)?;
    let (hit, _) = cache::load(&cache_dir, &root).unwrap();
    assert!(hit.find(&fresh.info.root.join("replacement")).is_some());
    assert!(hit.find(&fresh.info.root.join("original")).is_none());
    assert!(cache::file_for(&cache_dir, &tmp.path().join("missing")).is_none());
    Ok(())
}

#[test]
fn failed_publication_and_incomplete_scans_leave_the_last_cache() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("scan");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir(&root)?;
    let old = scan(&root);
    cache::save(&cache_dir, &old)?;
    let target = cache::file_for(&cache_dir, &root).unwrap();
    let previous = fs::read(&target)?;
    fs::write(root.join("added"), b"new item")?;

    let mut updated = scan(&root);
    updated.info.complete = false;
    cache::save(&cache_dir, &updated)?;
    assert_eq!(previous, fs::read(&target)?);
    updated.info.complete = true;

    // FILE_SHARE_READ only, so Windows won't replace this name until the reader drops.
    let held = OpenOptions::new().read(true).share_mode(1).open(&target)?;
    assert!(cache::save(&cache_dir, &updated).is_err());
    assert_eq!(previous, fs::read(&target)?);
    assert_eq!(fs::read_dir(&cache_dir)?.count(), 1);
    drop(held);

    cache::save(&cache_dir, &updated)?;
    assert_eq!(cache::load(&cache_dir, &root).unwrap().0.items(ROOT), 1);
    Ok(())
}

#[test]
fn windows_cache_drops_bad_frames_and_invalid_native_components() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("scan");
    let cache_dir = tmp.path().join("cache");
    fs::create_dir(&root)?;
    fs::write(root.join("ok"), b"bytes")?;
    let original = scan(&root);
    cache::save(&cache_dir, &original)?;
    let file = cache::file_for(&cache_dir, &root).unwrap();
    let healthy = fs::read(&file)?;
    let miss = |bytes: &[u8]| -> io::Result<()> {
        fs::write(&file, bytes)?;
        assert!(cache::load(&cache_dir, &root).is_none());
        assert_eq!(fs::read(&file)?, bytes);
        Ok(())
    };
    miss(b"legacy cache")?;
    let mut future = healthy.clone();
    future[5] = b'2';
    miss(&future)?;
    miss(&healthy[..healthy.len() - 1])?;
    let mut appended = healthy.clone();
    appended.extend_from_slice(&healthy[8..]);
    miss(&appended)?;

    let expanded = zstd::decode_all(&healthy[8..])?;
    let len = u32::from_le_bytes(expanded[..4].try_into().unwrap()) as usize;
    let root_node = 4 + len + 24 + 24 + 12 + 12;
    let child_token = root_node + 28 + 4;
    let bad_record = |transform: &dyn Fn(&mut [u8])| -> io::Result<()> {
        let mut body = expanded.clone();
        transform(&mut body);
        let mut bytes = healthy[..8].to_vec();
        bytes.extend(zstd::encode_all(body.as_slice(), 3)?);
        miss(&bytes)
    };
    bad_record(&|body| body[child_token + 4] = 1)?; // Unix tag in a Windows component.
    bad_record(&|body| {
        // The original two-unit component now decodes to "..".
        body[child_token + 9..child_token + 13].copy_from_slice(&[46, 0, 46, 0]);
    })?;
    bad_record(&|body| body[root_node + 24..root_node + 28].fill(255))?; // Huge child count.
    bad_record(&|body| body[root_node + 4..root_node + 12].fill(255))?; // Overflow with a child.
    miss(&healthy[..8])?;

    fs::write(&file, healthy)?;
    let (valid, _) = cache::load(&cache_dir, &root).unwrap();
    assert_eq!(valid.kind(ROOT), Kind::Dir);
    assert_eq!(valid.flags(ROOT) & flags::READ_ERROR, 0);
    Ok(())
}
