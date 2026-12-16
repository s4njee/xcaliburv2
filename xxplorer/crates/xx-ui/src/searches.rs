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

/// Write `search` as a Finder Smart Folder in `~/Library/Saved Searches` (MAC-X3), when Spotlight
/// alone can find what it finds. A search of `/` is one of This Mac.
#[cfg(target_os = "macos")]
pub fn save_smart_folder(search: &SavedSearch) -> Result<(), String> {
    use xx_core::smart_folder::{Scope, folder, write};
    let query = xx_search::Query::parse(&search.query, &xx_search::now())
        .map_err(|error| format!("{error:#}"))?;
    let raw = xx_search::index::spotlight_whole(&query)?;
    let scope = if search.folder == std::path::Path::new("/") {
        Scope::Computer
    } else {
        Scope::Folder(search.folder.clone())
    };
    let name: String = (search.name.chars())
        .map(|c| if matches!(c, '/' | ':') { '-' } else { c })
        .collect();
    let file = folder(&xx_desktop::xdg::home()).join(format!("{}.savedSearch", name.trim()));
    write(&file, &raw, &scope, &search.query).map_err(|error| error.to_string())
}

/// Finder's Smart Folders (MAC-X3) that aren't also one of ours by name.
#[cfg(target_os = "macos")]
pub fn finder_folders(cx: &App) -> Vec<xx_core::smart_folder::SmartFolder> {
    let ours = list(cx);
    let dir = xx_core::smart_folder::folder(&xx_desktop::xdg::home());
    xx_core::smart_folder::list(&dir)
        .into_iter()
        .filter(|folder| {
            !ours
                .iter()
                .any(|our| our.name.eq_ignore_ascii_case(&folder.name))
        })
        .collect()
}
