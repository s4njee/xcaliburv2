//! Keys, signatures and the rules that people type.
#![no_main]

use libfuzzer_sys::fuzz_target;
use xb_format::{RepositoryIdentity, SecretString, SigningKey, TrustedKeys};

fuzz_target!(|bytes: &[u8]| {
    let Ok(text) = str::from_utf8(bytes) else {
        return;
    };
    let _ = TrustedKeys::parse(text);
    let _ = SigningKey::parse(text);
    let _ = RepositoryIdentity::from_key(&SecretString::from(text));
    let _ = text.parse::<xb_core::prune::MaxUnused>();
    let _ = text.parse::<xb_core::check::Subset>();
    let _ = text.parse::<xb_core::snapshots::GroupBy>();
    let _ = xb_core::parse_size(text);
});
