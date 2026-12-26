//! The lines of a manifest after the first, with a commit that names it. `check` reads all lists.
#![no_main]

use common::{BASE, repository};
use libfuzzer_sys::fuzz_target;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let mut snapshot = BASE.snapshot.clone();
    let id = snapshot.snapshot_id.as_str();
    let key = format!("snapshots/{id}/manifest.jsonl.zst");
    let mut objects = BASE.objects.clone();
    let old = zstd::decode_all(&*objects[&key]).unwrap();
    let first = old.split_inclusive(|&byte| byte == b'\n').next().unwrap();
    let stored = zstd::encode_all(&*[first, bytes].concat(), 1).unwrap();
    snapshot.hashes.manifest = blake3::hash(&stored).to_string();
    objects.insert(key, stored.into());
    let (_, repo) = repository(objects);
    let _ = repo.read_manifest(&snapshot, |entry| {
        // What was read can be written, and means the same.
        let again = serde_json::to_vec(&entry).unwrap();
        assert!(serde_json::from_slice::<xb_format::snapshot::Entry>(&again).unwrap() == entry);
        let _ = entry.metadata();
        Ok(())
    });
    let _ = repo.verify_manifest(&snapshot, |_| Ok(()));
});
