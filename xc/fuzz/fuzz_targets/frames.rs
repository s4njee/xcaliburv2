//! Reading from the middle of a compressed stream, by the list of frames at its end. The first byte
//! chooses the codec, and the second where to start.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use xc_core::codec::Filter;
use xc_core::stream::frame::SeekableDecoder;

mod common;

fuzz_target!(|bytes: &[u8]| {
    let &[choice, place, ref bytes @ ..] = bytes else {
        return;
    };
    let filter = [Filter::Zstd, Filter::Xz][usize::from(choice) % 2];
    let Ok(mut decoder) = SeekableDecoder::open(Cursor::new(bytes.to_vec()), filter) else {
        return;
    };
    // Without a list it is the whole stream, which the codec target reads.
    let Some(size) = decoder.table().map(|table| table.uncompressed_size()) else {
        return;
    };
    for start in [size / 256 * u64::from(place), 0] {
        if decoder.seek(SeekFrom::Start(start)).is_ok() {
            let _ = io::copy(&mut (&mut decoder).take(common::MOST), &mut io::sink());
        }
    }
});
