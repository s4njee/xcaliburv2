//! The suite's bundled fonts (OFL): Geist and Geist Mono for the mkit themes
//! (`assets/fonts/LICENSE.txt`), IBM Plex Sans and Mono for Blackbird
//! (`assets/fonts/IBMPlex-LICENSE.txt`, `IBMPlexMono-LICENSE.txt`).

use std::borrow::Cow;

use gpui::App;

const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"),
];

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";
pub const PLEX_SANS: &str = "IBM Plex Sans";
pub const PLEX_MONO: &str = "IBM Plex Mono";

/// Add the bundled fonts to GPUI's text system.
pub fn load(cx: &mut App) -> gpui::Result<()> {
    cx.text_system()
        .add_fonts(FONTS.iter().copied().map(Cow::Borrowed).collect())
}
