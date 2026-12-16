#![no_main]

use libfuzzer_sys::fuzz_target;
use xc_core::manifest::{Reader, write_header, write_member};

fuzz_target!(|bytes: &[u8]| {
    let Ok(mut reader) = Reader::new(bytes) else {
        return;
    };
    let header = reader.header().clone();
    let mut encoded = Vec::new();
    write_header(&mut encoded, &header).unwrap();
    loop {
        match reader.next_member() {
            Ok(Some(member)) => write_member(&mut encoded, &member, &header.algorithms).unwrap(),
            Ok(None) => {
                assert_eq!(encoded, bytes);
                return;
            }
            Err(_) => return,
        }
    }
});
