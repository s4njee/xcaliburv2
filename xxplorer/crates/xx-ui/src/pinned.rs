//! Pinned files and the My Computer page's hidden sections, shared by every window
//! (`xx_core::pinned`, 2026-12-03).

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global};
use xx_core::pinned::{Pinned, default_file};

pub(crate) struct Store(Pinned);
impl Global for Store {}

/// Load `pinned.toml` once, at startup.
pub fn init(cx: &mut App) {
    cx.set_global(Store(Pinned::load(default_file())));
}

pub fn files(cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Store>()
        .map(|s| s.0.files.clone())
        .unwrap_or_default()
}

pub fn is_pinned(path: &Path, cx: &App) -> bool {
    cx.try_global::<Store>()
        .is_some_and(|s| s.0.is_pinned(path))
}

pub fn section_hidden(token: &str, cx: &App) -> bool {
    cx.try_global::<Store>()
        .is_some_and(|s| s.0.section_hidden(token))
}

/// Change the list, write the file, and redraw every window (their My Computer pages).
fn change(cx: &mut App, f: impl FnOnce(&mut Pinned) -> bool) -> std::io::Result<bool> {
    if !cx.has_global::<Store>() {
        init(cx);
    }
    let result = cx.update_global::<Store, _>(|store, _| {
        let changed = f(&mut store.0);
        store.0.save().map(|()| changed)
    });
    cx.refresh_windows();
    result
}

/// Pin `path`; false if its name can't be stored (not UTF-8).
pub fn pin(path: &Path, cx: &mut App) -> std::io::Result<bool> {
    change(cx, |p| p.pin(path))
}

pub fn unpin(path: &Path, cx: &mut App) -> std::io::Result<bool> {
    change(cx, |p| {
        p.unpin(path);
        true
    })
}

pub fn set_section_hidden(token: &str, hidden: bool, cx: &mut App) -> std::io::Result<bool> {
    change(cx, |p| {
        p.set_section_hidden(token, hidden);
        true
    })
}
