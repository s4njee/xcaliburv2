//! `import-tar`: any tar becomes a snapshot that is whole.
#![no_main]

use common::{Memory, config, spec};
use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use xb_core::backup::import_tar;
use xb_core::check::check;
use xb_core::dedup::MemoryIndex;
use xb_core::job::Silent;
use xb_core::repository::Repository;
use xb_store::Backend;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let store: Arc<dyn Backend> = Arc::new(Memory::default());
    let repo = Repository::init(store, config()).unwrap();
    let imported = import_tar(
        &repo,
        &spec(Path::new("/")),
        Box::new(Cursor::new(bytes.to_vec())),
        &mut MemoryIndex::default(),
        &mut Silent,
        &mut || Ok(()),
    );
    let report = check(&repo, Some(None), &mut Silent).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    if let Ok(report) = imported {
        let snapshot = report.snapshot.unwrap();
        assert!(repo.snapshot(&snapshot.snapshot_id).unwrap().is_some());
    }
});
