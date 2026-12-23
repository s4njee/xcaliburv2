//! Format detection and the index readers: tar with PAX and sparse records, seek tables, ZIP and 7z.
#![no_main]

use libfuzzer_sys::fuzz_target;
use xc_core::archive::Format;
use xc_core::browse::OpenOptions;

mod common;

fuzz_target!(|bytes: &[u8]| {
    Format::detect(bytes);
    if let Some(index) = common::open(bytes, None, &OpenOptions::new()) {
        common::browse(&index);
    }
});
