//! The suite's bundled fonts (OFL): Geist and Geist Mono for Light and high contrast
//! (`blackbird/assets/fonts/LICENSE.txt`), IBM Plex Sans and Mono for Blackbird
//! (`blackbird/assets/fonts/IBMPlex-LICENSE.txt`, `IBMPlexMono-LICENSE.txt`), Inter and OpenMono for Dark
//! (`Inter-LICENSE.txt`, `OpenMono-LICENSE.txt`), cut by `blackbird/assets/make-opencode-fonts.py`.

pub(crate) const GEIST_REGULAR: &[u8] =
    include_bytes!("../../blackbird/assets/fonts/Geist-Regular.ttf");
pub(crate) const PLEX_REGULAR: &[u8] =
    include_bytes!("../../blackbird/assets/fonts/IBMPlexSans-Regular.ttf");
pub(crate) const INTER_REGULAR: &[u8] =
    include_bytes!("../../blackbird/assets/fonts/XcaliburInter-Regular.ttf");

pub const BUNDLED: &[&[u8]] = &[
    GEIST_REGULAR,
    include_bytes!("../../blackbird/assets/fonts/Geist-Medium.ttf"),
    include_bytes!("../../blackbird/assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../../blackbird/assets/fonts/GeistMono-Regular.ttf"),
    include_bytes!("../../blackbird/assets/fonts/GeistMono-Medium.ttf"),
    PLEX_REGULAR,
    include_bytes!("../../blackbird/assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../blackbird/assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../blackbird/assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../blackbird/assets/fonts/IBMPlexMono-Medium.ttf"),
    INTER_REGULAR,
    include_bytes!("../../blackbird/assets/fonts/XcaliburInter-Medium.ttf"),
    include_bytes!("../../blackbird/assets/fonts/XcaliburInter-SemiBold.ttf"),
    include_bytes!("../../blackbird/assets/fonts/XcaliburOpenMono-Regular.ttf"),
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
