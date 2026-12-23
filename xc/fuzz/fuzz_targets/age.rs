//! What xc reads of age files before it has a key: headers, recipients and identities.
#![no_main]

use libfuzzer_sys::fuzz_target;
use xc_core::envelope;

fuzz_target!(|bytes: &[u8]| {
    envelope::is_age(bytes);
    if let Ok(Some(header)) = envelope::Header::read(bytes) {
        header.describe();
    }
    let _ = envelope::parse_recipients(bytes);
    let _ = envelope::parse_identities(bytes);
});
