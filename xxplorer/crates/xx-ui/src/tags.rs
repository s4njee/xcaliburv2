//! Tags (M7, plan §6.9): add and remove tags on files, the store behind the
//! sidebar's Tags section, and each tag's colour. On a Mac the tags and colours are Finder's
//! (MAC-S1).

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Div, Global, Hsla, Styled, div, px};
use xx_core::tags::Tag;
use xx_core::tags::{TagStore, default_store};

struct Known(TagStore);
impl Global for Known {}

/// Tag colours are data, like Disk Usage's file classes, not chrome: the same eight in every
/// theme, picked to stay apart from each other on dark and light surfaces.
const PALETTE: [u32; 8] = [
    0x3b82f6, 0x22c55e, 0xf59e0b, 0xef4444, 0xa855f7, 0x14b8a6, 0xec4899, 0x84cc16,
];

/// Finder's, by its numbers from 1: grey, green, purple, blue, yellow, red and orange.
const FINDER: [u32; 7] = [
    0x8e8e93, 0x32c759, 0xaf52de, 0x0a84ff, 0xffcc00, 0xff453a, 0xff9f0a,
];

/// The colour in `slot`; a tag can be without one on a Mac.
fn colour(slot: usize) -> Option<u32> {
    if cfg!(target_os = "macos") {
        FINDER.get(slot.checked_sub(1)?).copied()
    } else {
        Some(PALETTE[slot % PALETTE.len()])
    }
}

/// A tag's dot: filled, or a ring in `plain` for a tag without a colour.
pub fn dot(slot: usize, size: f32, plain: Hsla) -> Div {
    let dot = div().size(px(size)).flex_none().rounded_full();
    match colour(slot) {
        Some(colour) => dot.bg(gpui::rgb(colour)),
        None => dot.border_1().border_color(plain),
    }
}

/// The dots after an item's name, as Finder draws them: coloured tags only, the last three,
/// each over the one before it. `under` is what they lie on.
pub fn dots(tags: &[Tag], size: f32, under: Hsla) -> Option<Div> {
    let coloured: Vec<u8> = (tags.iter().map(|tag| tag.colour))
        .filter(|colour| *colour > 0)
        .collect();
    if coloured.is_empty() {
        return None;
    }
    let last = &coloured[coloured.len().saturating_sub(3)..];
    let overlap = (size * 0.45).round();
    let dots = last.iter().enumerate().map(|(i, colour)| {
        let dot = dot((*colour).into(), size, under)
            .border_1()
            .border_color(under);
        if i > 0 { dot.ml(px(-overlap)) } else { dot }
    });
    use gpui::ParentElement;
    Some(div().flex().flex_none().items_center().children(dots))
}

/// The tag's dot as a picture for a menu, drawn once.
pub fn picture(slot: usize) -> Option<PathBuf> {
    let colour = colour(slot)?;
    let file = xx_desktop::xdg::cache_home().join(format!("xxplorer/tags/{colour:06x}.svg"));
    if !file.exists() {
        std::fs::create_dir_all(file.parent()?).ok()?;
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5" fill="#{colour:06x}"/></svg>"##
        );
        std::fs::write(&file, svg).ok()?;
    }
    Some(file)
}

pub fn init(cx: &mut App) {
    cx.set_global(Known(TagStore::load(default_store())));
    #[cfg(target_os = "macos")]
    if !cfg!(test) {
        follow_finder(cx);
    }
}

/// Files that still have the tags of an xxplorer from before it knew Finder's, until the user
/// has said what to do with them.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct Older(pub Vec<PathBuf>);
#[cfg(target_os = "macos")]
impl Global for Older {}

/// Finder's favourites, then the tags Spotlight finds on files.
#[cfg(target_os = "macos")]
fn follow_finder(cx: &mut App) {
    use gpui::AppContext;
    let task = cx.background_spawn(async {
        let mut tags: Vec<Tag> = Vec::new();
        for path in xx_sys::tags::files(None) {
            for tag in xx_core::tags::of(&path) {
                if !tags.iter().any(|have| have.is(&tag.name)) {
                    tags.push(tag);
                }
            }
        }
        (xx_sys::tags::favourites(), tags, xx_core::tags::older())
    });
    cx.spawn(async move |cx| {
        let (favourites, tags, older) = task.await;
        cx.update(|cx| {
            cx.set_global(Older(older));
            cx.update_global::<Known, _>(|known, _| {
                let mut changed = known.0.follow(&favourites);
                for tag in &tags {
                    changed |= known.0.see(tag);
                }
                if changed {
                    save(&known.0);
                }
            });
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Entries were listed: know the tags on them.
pub fn see(entries: &[xx_core::Entry], cx: &mut App) {
    let mut tags = entries.iter().flat_map(|entry| &entry.tags).peekable();
    if tags.peek().is_none() || !cx.has_global::<Known>() {
        return;
    }
    // Asked first without `update_global`, which tells everyone who watches it.
    let known = &cx.global::<Known>().0;
    let mut news: Vec<Tag> = Vec::new();
    for tag in tags {
        let colour = known.find(&tag.name).map(|known| known.colour);
        if colour != Some(tag.colour.into()) && !news.iter().any(|have| have.is(&tag.name)) {
            news.push(tag.clone());
        }
    }
    if news.is_empty() {
        return;
    }
    cx.update_global::<Known, _>(|known, _| {
        for tag in &news {
            known.0.see(tag);
        }
        save(&known.0);
    });
    cx.refresh_windows();
}

fn save(store: &TagStore) {
    if let Err(error) = store.save() {
        tracing::warn!("saving tags: {error}");
    }
}

/// Known tags in creation order: name and colour slot.
pub fn list(cx: &App) -> Vec<(String, usize)> {
    cx.try_global::<Known>()
        .map(|known| {
            known
                .0
                .tags
                .iter()
                .filter(|tag| !tag.hidden)
                .map(|tag| (tag.name.clone(), tag.colour))
                .collect()
        })
        .unwrap_or_default()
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
        if changed {
            save(&known.0);
        }
    });
}

/// Add (`on`) or remove `tag` on every path, keeping their other tags. Returns the files that
/// couldn't be changed, with why.
pub fn apply(paths: &[PathBuf], tag: &str, on: bool, cx: &mut App) -> Vec<(PathBuf, String)> {
    let mut tag = tag.trim().to_owned();
    if !cfg!(target_os = "macos") {
        tag.retain(|c| c != ',');
    }
    if tag.is_empty() {
        return Vec::new();
    }
    if !cx.has_global::<Known>() {
        init(cx);
    }
    // A tag that is known has its colour, and one that isn't may be a standard one.
    let mut new = Tag::new(&tag);
    if cfg!(target_os = "macos")
        && let Some(known) = cx.global::<Known>().0.find(&tag)
    {
        new.name = known.name.clone();
        new.colour = known.colour.min(7) as u8;
    }
    let mut failed = Vec::new();
    let mut done = Vec::new();
    for path in paths {
        let mut tags = match xx_core::tags::for_edit(path) {
            Ok(tags) => tags,
            Err(error) => {
                failed.push((path.clone(), plain(&error)));
                continue;
            }
        };
        let had = tags.iter().any(|have| have.is(&tag));
        if had == on {
            done.push(path.clone());
            continue;
        }
        if on {
            tags.push(new.clone());
        } else {
            tags.retain(|have| !have.is(&tag));
        }
        match xx_core::tags::set(path, &tags) {
            Ok(()) => done.push(path.clone()),
            Err(error) => failed.push((path.clone(), plain(&error))),
        }
    }
    cx.update_global::<Known, _>(|known, _| {
        for path in &done {
            known.0.note(path, &tag, on);
        }
        // A tag with no files still shows: it's in use somewhere else, or about to be.
        save(&known.0);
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
        save(&known.0);
    });
    cx.refresh_windows();
}

fn plain(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::Unsupported {
        return "this disk can't keep tags".into();
    }
    match error.raw_os_error() {
        // EOPNOTSUPP on Linux; ENOTSUP on macOS.
        Some(95 | 45) => "this filesystem keeps no tags".into(),
        _ => error.to_string(),
    }
}

/// The tags on `path`, for menus (reads the attribute).
pub fn of(path: &Path) -> Vec<String> {
    xx_core::tags::read(path)
}

/// Finder's favourites and the tags in use keep their order in groups.
pub fn order(cx: &App) -> Vec<String> {
    list(cx).into_iter().map(|(name, _)| name).collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[gpui::test]
    fn windows_tags_update_an_isolated_reverse_index(cx: &mut gpui::TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("item.txt");
        let invalid = folder.path().join("invalid.txt");
        std::fs::write(&file, b"contents").unwrap();
        std::fs::write(&invalid, b"other").unwrap();
        xx_winapi::side_streams::write(&invalid, "xdg.tags", &[0xff]).unwrap();
        let index = folder.path().join("tags");
        cx.update(|cx| {
            cx.set_global(Known(TagStore::open_in(&index).unwrap()));
            assert!(apply(std::slice::from_ref(&file), "Blue", true, cx).is_empty());
            assert_eq!(known_paths("Blue", cx), std::slice::from_ref(&file));
            assert_eq!(list(cx).len(), 1);
            assert!(colour(list(cx)[0].1).is_some());
            assert_eq!(
                TagStore::open_in(&index)
                    .unwrap()
                    .find("Blue")
                    .unwrap()
                    .paths
                    .len(),
                1
            );
            assert_eq!(
                apply(std::slice::from_ref(&invalid), "Blue", true, cx).len(),
                1
            );
            assert_eq!(
                xx_winapi::side_streams::read(&invalid, "xdg.tags").unwrap(),
                Some(vec![0xff])
            );
            assert_eq!(known_paths("Blue", cx), std::slice::from_ref(&file));
            assert!(apply(std::slice::from_ref(&file), "Blue", false, cx).is_empty());
            assert!(known_paths("Blue", cx).is_empty());
        });
        assert!(xx_core::tags::read(&file).is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), b"contents");
    }
}
