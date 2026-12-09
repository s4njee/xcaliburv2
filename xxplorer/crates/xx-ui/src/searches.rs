//! Saved searches (M7, plan §6.8) shared by every window: the sidebar lists them, the ⋯ menu
//! saves the one on screen.

use gpui::{App, BorrowAppContext, Global};
use xx_core::searches::{SavedSearch, SavedSearches, default_file};

struct Saved(SavedSearches);
impl Global for Saved {}

/// Load `searches.toml` once, at startup.
pub fn init(cx: &mut App) {
    cx.set_global(Saved(SavedSearches::load(default_file())));
}

pub fn list(cx: &App) -> Vec<SavedSearch> {
    cx.try_global::<Saved>()
        .map(|saved| saved.0.list.clone())
        .unwrap_or_default()
}

/// Save (or replace by name) and write the file; every window's sidebar updates.
pub fn add(search: SavedSearch, cx: &mut App) -> std::io::Result<()> {
    if !cx.has_global::<Saved>() {
        init(cx);
    }
    let result = cx.update_global::<Saved, _>(|saved, _| {
        saved.0.add(search);
        saved.0.save()
    });
    cx.refresh_windows();
    result
}

pub fn remove(name: &str, cx: &mut App) -> std::io::Result<()> {
    if !cx.has_global::<Saved>() {
        return Ok(());
    }
    let result = cx.update_global::<Saved, _>(|saved, _| {
        saved.0.remove(name);
        saved.0.save()
    });
    cx.refresh_windows();
    result
}
