//! Register Blackbird’s bundled fonts with GPUI.

use std::borrow::Cow;

use gpui::App;

pub use blackbird_tokens::fonts::*;

/// Add the bundled fonts to GPUI's text system.
pub fn load(cx: &mut App) -> gpui::Result<()> {
    cx.text_system()
        .add_fonts(BUNDLED.iter().copied().map(Cow::Borrowed).collect())
}
