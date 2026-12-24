//! Checking a compressed tar for damage. The first byte chooses the codec, and the second whether where
//! members start is known.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::io::Cursor;
use xc_core::codec::Filter;
use xc_core::stream::verify::{VerifySettings, verify};

mod common;

fuzz_target!(|bytes: &[u8]| {
    let &[choice, known, ref bytes @ ..] = bytes else {
        return;
    };
    let filter = [Filter::None, Filter::Zstd, Filter::Xz][usize::from(choice) % 3];
    let mut settings = VerifySettings::new(filter);
    settings.members = (known % 2 == 1).then(|| vec![0, 1024, 4096]);
    let mut last = None;
    let report = verify::<()>(Cursor::new(bytes.to_vec()), settings, |member| {
        assert!(last < Some(member.offset), "members come in order");
        assert!(member.contents.start <= member.contents.end);
        last = Some(member.offset);
        if member.offset > common::MOST {
            return Err(xc_core::Error::invalid_request("enough"));
        }
        Ok(())
    });
    if let Ok(report) = report {
        assert!(!report.is_whole() || report.ended);
    }
});
