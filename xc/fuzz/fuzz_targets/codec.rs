//! Each codec's reader. The first byte chooses it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::{self, Read};
use xc_core::codec::Filter;

mod common;

const FILTERS: [Filter; 4] = [Filter::Gzip, Filter::Bzip2, Filter::Xz, Filter::Zstd];

fuzz_target!(|bytes: &[u8]| {
    let Some((&choice, bytes)) = bytes.split_first() else {
        return;
    };
    Filter::detect(bytes);
    if let Ok(reader) = FILTERS[usize::from(choice) % FILTERS.len()].reader(bytes) {
        let _ = io::copy(&mut reader.take(common::MOST), &mut io::sink());
    }
});
