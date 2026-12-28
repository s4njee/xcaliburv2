//! xxplorer's own files, which people edit and other programs can damage.
#![no_main]

use xx_core::config::Config;
use xxplorer_fuzz::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let hidden = xx_core::hidden::HiddenStore::parse(bytes).serialize();
    // What was read is written so that it is read the same.
    assert_eq!(
        xx_core::hidden::HiddenStore::parse(&hidden).serialize(),
        hidden
    );
    #[cfg(unix)]
    {
        let views = xx_core::view::ViewStore::parse(bytes).serialize();
        assert_eq!(xx_core::view::ViewStore::parse(&views).serialize(), views);
    }
    let _ = xx_core::tags::parse(bytes);
    let _ = xx_core::access::Acl::parse(bytes);
    #[cfg(unix)]
    let _ = xx_core::copied::Copied::from_json(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = Config::parse(text);
        let _ = xx_core::config::parse_hex(text);
    }
});
