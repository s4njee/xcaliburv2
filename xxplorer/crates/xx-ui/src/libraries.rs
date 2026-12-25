//! The libraries (V18), shared by every window: the sidebar lists them, a folder's menu adds it
//! to one, and panes that show one follow what changes here.

use gpui::{App, BorrowAppContext, Global};
use xx_core::libraries::{Libraries, Library, default_file};

pub(crate) struct Shared(Libraries);
impl Global for Shared {}

/// Load `libraries.toml` once, at startup.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(Shared(Libraries::load(default_file())));
}

#[cfg(test)]
pub(crate) fn install(file: std::path::PathBuf, cx: &mut App) {
    cx.set_global(Shared(Libraries::load(file)));
}

pub(crate) fn list(cx: &App) -> Vec<Library> {
    cx.try_global::<Shared>()
        .map(|shared| shared.0.list.clone())
        .unwrap_or_default()
}

pub(crate) fn get(name: &str, cx: &App) -> Option<Library> {
    cx.try_global::<Shared>()?.0.get(name).cloned()
}

/// Change the list and write it. What couldn't be written isn't kept either.
pub(crate) fn change<R>(
    cx: &mut App,
    change: impl FnOnce(&mut Libraries) -> R,
) -> std::io::Result<R> {
    if !cx.has_global::<Shared>() {
        init(cx);
    }
    let result = cx.update_global::<Shared, _>(|shared, _| {
        let mut new = shared.0.clone();
        let result = change(&mut new);
        new.save()?;
        shared.0 = new;
        Ok(result)
    });
    cx.refresh_windows();
    result
}
