//! Desktop views and daemon client for xxbackup.

pub mod assets;
pub mod bb;
mod editor;
mod form;
mod gallery;
mod guide;
mod jobs;
mod keys;
pub mod link;
mod look;
mod mount;
mod overview;
mod plans;
mod protect;
mod restore;
mod say;
mod search;
mod settings;
#[cfg(feature = "shots")]
mod shots;
mod snapshots;
mod storage;
mod storage_dialog;
pub mod theme;
mod window;

pub use link::Scope;
pub use window::{Mode, open_window};

pub const APP_ID: &str = "dev.xxbackup.Xxbackup";

/// Pass [`assets::Assets`] to `Application::with_assets`, then initialize
/// the text system and both theme globals before opening the first window.
pub fn init(cx: &mut gpui::App) -> gpui::Result<()> {
    blackbird::fonts::load(cx)?;
    window::bind_keys(cx);
    look::load();
    blackbird::theme::apply(theme::dark(), cx);
    Ok(())
}
