//! An index read back from the cache. The input is what follows the archive's identity in the file.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use xc_core::browse::{IndexCache, OpenOptions};

mod common;

struct Cached {
    archive: Vec<u8>,
    options: OpenOptions,
    file: PathBuf,
    identity: Vec<u8>,
}

fuzz_target!(|bytes: &[u8]| {
    static CACHED: OnceLock<Cached> = OnceLock::new();
    let cached = CACHED.get_or_init(|| {
        let dir = common::work().join("cache");
        let options = OpenOptions::new().cache(IndexCache::new(&dir));
        let archive = include_bytes!("../../crates/xc-cli/tests/fixtures/listing.tar").to_vec();
        common::open(&archive, Some("same"), &options).expect("the fixture opens");
        let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let mut identity = fs::read(&file).unwrap();
        identity.truncate(common::IDENTITY);
        Cached {
            archive,
            options,
            file,
            identity,
        }
    });
    fs::write(&cached.file, [&cached.identity, bytes].concat()).unwrap();
    if let Some(index) = common::open(&cached.archive, Some("same"), &cached.options) {
        common::browse(&index);
    }
});
