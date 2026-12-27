//! What an interrupted backup leaves.
#![no_main]

use common::{BASE, repository};
use libfuzzer_sys::fuzz_target;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let mut objects = BASE.objects.clone();
    let id = BASE.snapshot.snapshot_id.as_str();
    let stored = zstd::encode_all(bytes, 1).unwrap();
    objects.insert(format!("snapshots/{id}.1.checkpoint.zst"), stored.into());
    let (_, repo) = repository(objects);
    let ids = repo.checkpoints().unwrap();
    assert!(!ids.is_empty());
    for id in ids {
        let _ = repo.read_checkpoint(&id, |entry| entry.metadata().map(drop));
    }
});
