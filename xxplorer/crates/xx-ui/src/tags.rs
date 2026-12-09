//! Tags (M7, plan §6.9): add and remove `user.xdg.tags` on files, the store behind the
//! sidebar's Tags section, and each tag's colour.

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global, Hsla};
use xx_core::tags::{TagStore, default_store};

struct Known(TagStore);
impl Global for Known {}

/// Tag colours are data, like Disk Usage's file classes, not chrome: the same eight in every
/// theme, picked to stay apart from each other on dark and light surfaces.
const PALETTE: [u32; 8] = [
    0x3b82f6, 0x22c55e, 0xf59e0b, 0xef4444, 0xa855f7, 0x14b8a6, 0xec4899, 0x84cc16,
];

pub fn colour(slot: usize) -> Hsla {
    gpui::rgb(PALETTE[slot % PALETTE.len()]).into()
}

pub fn init(cx: &mut App) {
    cx.set_global(Known(TagStore::load(default_store())));
}

/// Known tags in creation order: name and colour slot.
pub fn list(cx: &App) -> Vec<(String, usize)> {
    cx.try_global::<Known>()
        .map(|known| {
            known
                .0
                .tags
                .iter()
                .map(|tag| (tag.name.clone(), tag.colour))
                .collect()
        })
        .unwrap_or_default()
}

pub fn colour_of(name: &str, cx: &App) -> Option<usize> {
    cx.try_global::<Known>()?.0.find(name).map(|tag| tag.colour)
}

/// Files xxplorer knows carry `name` (not yet checked against their attribute).
pub fn known_paths(name: &str, cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Known>()
        .and_then(|known| known.0.find(name))
        .map(|tag| tag.paths.iter().cloned().collect())
        .unwrap_or_default()
}

/// Remember that files found by a search carry `name` (so the next view is instant).
pub fn learn(paths: &[PathBuf], name: &str, cx: &mut App) {
    if !cx.has_global::<Known>() || paths.is_empty() {
        return;
    }
    cx.update_global::<Known, _>(|known, _| {
        let mut changed = false;
        for path in paths {
            changed |= known.0.note(path, name, true);
        }
        if changed && let Err(error) = known.0.save() {
            tracing::warn!("saving tags: {error}");
        }
    });
}

/// Add (`on`) or remove `tag` on every path, keeping their other tags. Returns the files that
/// couldn't be changed, with why.
pub fn apply(paths: &[PathBuf], tag: &str, on: bool, cx: &mut App) -> Vec<(PathBuf, String)> {
    let tag = tag.trim().replace(',', "");
    if tag.is_empty() {
        return Vec::new();
    }
    if !cx.has_global::<Known>() {
        init(cx);
    }
    let mut failed = Vec::new();
    let mut done = Vec::new();
    for path in paths {
        let mut tags = xx_core::tags::read(path);
        let had = tags.iter().any(|have| have.eq_ignore_ascii_case(&tag));
        if had == on {
            done.push(path.clone());
            continue;
        }
        if on {
            tags.push(tag.clone());
        } else {
            tags.retain(|have| !have.eq_ignore_ascii_case(&tag));
        }
        match xx_core::tags::write(path, &tags) {
            Ok(()) => done.push(path.clone()),
            Err(error) => failed.push((path.clone(), plain(&error))),
        }
    }
    cx.update_global::<Known, _>(|known, _| {
        for path in &done {
            known.0.note(path, &tag, on);
        }
        // A tag with no files still shows: it's in use somewhere else, or about to be.
        if let Err(error) = known.0.save() {
            tracing::warn!("saving tags: {error}");
        }
    });
    cx.refresh_windows();
    failed
}

pub fn forget(name: &str, cx: &mut App) {
    if !cx.has_global::<Known>() {
        return;
    }
    cx.update_global::<Known, _>(|known, _| {
        known.0.forget(name);
        if let Err(error) = known.0.save() {
            tracing::warn!("saving tags: {error}");
        }
    });
    cx.refresh_windows();
}

fn plain(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(95) => "this filesystem keeps no tags".into(),
        _ => error.to_string(),
    }
}

/// The tags on `path`, for menus (reads the attribute).
pub fn of(path: &Path) -> Vec<String> {
    xx_core::tags::read(path)
}
