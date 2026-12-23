#![no_main]

libfuzzer_sys::fuzz_target!(|input: &[u8]| xs_engine::fuzz::configuration(input));
