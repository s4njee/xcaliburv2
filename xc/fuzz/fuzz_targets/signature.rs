//! Signature files and public keys, which come with an archive from somewhere else.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| xc_cli::fuzz_signature(bytes));
