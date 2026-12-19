//! Desktop views and daemon client for xxbackup.

pub mod assets;
pub mod bb;
mod gallery;
pub mod theme;
mod window;

pub use window::{Mode, open_window};

use xb_proto as _;

pub const APP_ID: &str = "dev.xxbackup.Xxbackup";

/// Pass [`assets::Assets`] to `Application::with_assets`, then initialize
/// the text system and both theme globals before opening the first window.
pub fn init(cx: &mut gpui::App) -> gpui::Result<()> {
    blackbird::fonts::load(cx)?;
    window::bind_keys(cx);
    blackbird::theme::apply(theme::dark(), cx);
    Ok(())
}
