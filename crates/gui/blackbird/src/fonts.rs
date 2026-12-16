//! The suite's bundled fonts (OFL): Geist and Geist Mono for Light and high contrast
//! (`assets/fonts/LICENSE.txt`), IBM Plex Sans and Mono for Blackbird
//! (`assets/fonts/IBMPlex-LICENSE.txt`, `IBMPlexMono-LICENSE.txt`), Inter and OpenMono for Dark
//! (`Inter-LICENSE.txt`, `OpenMono-LICENSE.txt`), cut by `assets/make-opencode-fonts.py`.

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
    include_bytes!("../assets/fonts/XcaliburInter-Regular.ttf"),
    include_bytes!("../assets/fonts/XcaliburInter-Medium.ttf"),
    include_bytes!("../assets/fonts/XcaliburInter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/XcaliburOpenMono-Regular.ttf"),
];

pub const SANS: &str = "Geist";
pub const MONO: &str = "Geist Mono";
pub const PLEX_SANS: &str = "IBM Plex Sans";
pub const PLEX_MONO: &str = "IBM Plex Mono";
pub const INTER: &str = "Xcalibur Inter";
pub const OPEN_MONO: &str = "Xcalibur OpenMono";
/// The macOS themes' fonts: the system's own on a Mac (SF Pro and SF Mono, which can't be
/// bundled), Inter and OpenMono elsewhere.
#[cfg(target_os = "macos")]
pub const MAC_UI: &str = ".SystemUIFont";
#[cfg(not(target_os = "macos"))]
pub const MAC_UI: &str = INTER;
#[cfg(target_os = "macos")]
pub const MAC_MONO: &str = "Menlo";
#[cfg(not(target_os = "macos"))]
pub const MAC_MONO: &str = OPEN_MONO;

/// Add the bundled fonts to GPUI's text system.
pub fn load(cx: &mut App) -> gpui::Result<()> {
    cx.text_system()
        .add_fonts(FONTS.iter().copied().map(Cow::Borrowed).collect())
}
