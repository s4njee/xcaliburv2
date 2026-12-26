//! A part without its index beside it: tar headers, PAX records and the index in the part.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use xb_format::PartReader;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let _threads = common::ThreadsEnd::new();
    let Ok(mut part) = PartReader::open(Cursor::new(bytes)) else {
        return;
    };
    let rows: Vec<_> = part.records().iter().map(|row| row.header_offset).collect();
    for offset in rows.into_iter().take(100) {
        let _ = part.read_at(offset, common::MOST, std::io::sink());
    }
});
