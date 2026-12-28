//! Entries as they are in a manifest, without its checks. Nothing may appear or change beside the target.
#![no_main]

use common::{BASE, Fence, repository};
use libfuzzer_sys::fuzz_target;
use xb_core::job::Silent;
use xb_core::restore::{Overwrite, RestoreOptions, restore_entries};
use xb_format::snapshot::Entry;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let entries: Vec<Entry> = bytes
        .split(|&byte| byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .take(40)
        .filter(|entry: &Entry| entry.size <= common::MOST)
        .collect();
    if entries.is_empty() {
        return;
    }
    let (_, repo) = repository(BASE.objects.clone());
    let fence = Fence::new();
    let options = RestoreOptions {
        overwrite: Overwrite::Always,
        delete: bytes.len() % 2 == 1,
        numeric_ids: true,
        threads: 2,
        ..RestoreOptions::default()
    };
    // The second time finds what the first one made.
    for _ in 0..2 {
        let _ = restore_entries(
            &repo,
            &BASE.snapshot,
            &entries,
            &fence.inside,
            &options,
            &mut Silent,
        );
        fence.check();
    }
});
