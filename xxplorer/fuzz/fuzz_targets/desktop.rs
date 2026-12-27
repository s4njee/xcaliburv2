//! What other programs write for the desktop: places, recent files, apps and menus.
#![no_main]

use std::path::Path;

use xxplorer_fuzz::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let _ = xx_desktop::places::parse_all(text);
    let _ = xx_desktop::recent::from_xbel(text);
    let file = Path::new("/apps/x.desktop");
    let _ = xx_desktop::apps::parse_desktop_entry("x.desktop", file, text, "de_DE.UTF-8");
    let _ = xx_desktop::servicemenus::hidden_in(text);
    let _ = xx_desktop::kde::KdeGlobals::parse(text);
    let _ = xx_desktop::kde::parse_colour(text);
    #[cfg(unix)]
    let _ = xx_thumb::thumbnailers::parse("x", text);
    let _ = xx_preview::explain::desktop(text, file);
    let _ = xx_preview::explain::unit(text, Path::new("/units/x.service"));
});
