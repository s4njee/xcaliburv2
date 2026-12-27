//! Each codec's reader. The first byte chooses it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::{self, Read};
use xc_core::codec::Filter;

mod common;

const FILTERS: [Filter; 5] = [
    Filter::Gzip,
    Filter::Bzip2,
    Filter::Xz,
    Filter::Zstd,
    Filter::Lz4,
];

fuzz_target!(|bytes: &[u8]| {
    let Some((&choice, bytes)) = bytes.split_first() else {
        return;
    };
    Filter::detect(bytes);
    if let Ok(reader) = FILTERS[usize::from(choice) % FILTERS.len()].reader(bytes) {
        let mut reader = reader.take(common::MOST);
        if io::copy(&mut reader, &mut io::sink()).is_err() {
            // Some callers read on to learn what is wrong.
            assert!(reader.read(&mut [0; 64]).is_err());
        }
    }
});
