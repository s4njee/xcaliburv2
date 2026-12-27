//! Files shown as text, tables and trees, telling kinds of files apart, and ncdu's exports.
#![no_main]

use xx_preview::tree::{Format, parse};
use xxplorer_fuzz::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let _ = xx_preview::hex::lines(bytes);
    let _ = xx_desktop::magic::looks_like_text(bytes);
    let _ = xx_desktop::magic::Magic::parse(bytes).sniff(bytes);
    let _ = xx_preview::detect(bytes, None);
    let _ = xx_du::ncdu::import(bytes);
    if let Some(text) = xx_preview::text(bytes) {
        let _ = xx_preview::csv::parse(&text, None);
        for format in [Format::Json, Format::Yaml, Format::Toml] {
            let _ = parse(&text, format);
        }
    }
});
