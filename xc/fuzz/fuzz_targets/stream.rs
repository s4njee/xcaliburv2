//! Reading an archive from its start, as `xc list`, `xc test` and extraction do: tar in Rust, and
//! the formats libarchive reads.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::fs;
use xc_core::{Error, ErrorKind, archive};

mod common;

fuzz_target!(|bytes: &[u8]| {
    let path = common::work().join("stream");
    fs::write(&path, bytes).unwrap();
    let mut left = common::MOST;
    let _ = archive::visit(&path, |_, content| {
        let mut buffer = [0; 8192];
        loop {
            let count = content.read(&mut buffer)?;
            if count == 0 {
                return Ok(());
            }
            left = left.saturating_sub(count as u64);
            if left == 0 {
                return Err(Error::new(ErrorKind::Cancelled, "enough"));
            }
        }
    });
});
