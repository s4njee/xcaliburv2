//! Icons as macOS draws them (MAC-A10): apps, folders with an icon of their own and drives have
//! theirs in every icon style, and the System style has everything from macOS. On Windows that
//! style has Windows' own icons (WIN-S05). They are drawn on a background thread, once per item or
//! kind of file.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{App, Global, Image};
use xx_core::Entry;

/// Kept for this many before starting over: a 64 px icon is about 5 kB.
const MOST: usize = 4_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Look {
    /// This item's, read again when the item changes.
    Item(PathBuf, Option<SystemTime>),
    /// That of every file with this extension.
    Extension(OsString),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    look: Look,
    pixels: u32,
    /// Only if the item has an icon apart from that of its kind.
    own: bool,
}

#[derive(Default)]
struct Icons {
    /// `None`: being drawn, or there is none.
    known: HashMap<Key, Option<Arc<Image>>>,
    wanted: Option<async_channel::Sender<(Key, PathBuf)>>,
}

#[derive(Default)]
struct Shared(RefCell<Icons>);
impl Global for Shared {}

pub fn init(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded::<(Key, PathBuf)>();
    cx.set_global(Shared(RefCell::new(Icons {
        known: HashMap::new(),
        wanted: Some(tx),
    })));
    let (done, drawn) = async_channel::unbounded();
    // A thread of its own: an item on a drive that has gone to sleep keeps it waiting.
    let started = std::thread::Builder::new()
        .name("system-icons".into())
        .spawn(move || {
            while let Ok((key, path)) = rx.recv_blocking() {
                if key.own && !xx_sys::icons::has_own(&path) {
                    continue;
                }
                let image = draw(&key, &path)
                    .map(|png| Arc::new(Image::from_bytes(gpui::ImageFormat::Png, png)));
                if done.send_blocking((key, image)).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = started {
        tracing::warn!("the system's icons won't show: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(first) = drawn.recv().await {
            let mut icons = vec![first];
            while let Ok(more) = drawn.try_recv() {
                icons.push(more);
            }
            cx.update(|cx| {
                (cx.global::<Shared>().0.borrow_mut().known).extend(icons);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

#[cfg(windows)]
fn draw(key: &Key, path: &std::path::Path) -> Option<Vec<u8>> {
    match &key.look {
        Look::Item(item, _) => xx_sys::icons::draw(item, key.pixels)
            // A program that can't be read, say.
            .or_else(|| xx_sys::icons::draw_type(path.extension(), key.pixels)),
        Look::Extension(extension) => {
            let extension = Some(extension.as_os_str()).filter(|text| !text.is_empty());
            xx_sys::icons::draw_type(extension, key.pixels)
        }
    }
}

#[cfg(not(windows))]
fn draw(key: &Key, path: &std::path::Path) -> Option<Vec<u8>> {
    xx_sys::icons::draw(path, key.pixels)
}

/// What `e` is looked up by. Only programs, shortcuts and the like are opened for an icon of
/// their own, and neither on a share (`remote`) nor if that would download them.
#[cfg(windows)]
fn look(e: &Entry, all: bool, remote: bool) -> Option<Look> {
    const OWN: [&str; 7] = ["exe", "scr", "ico", "cur", "ani", "lnk", "url"];
    if !all {
        return None;
    }
    if e.is_dir {
        return Some(match remote {
            false => Look::Item(e.path.clone(), e.modified),
            // As any plain folder.
            true => Look::Item(std::env::temp_dir(), None),
        });
    }
    let extension = (e.path.extension().unwrap_or_default()).to_ascii_lowercase();
    if !remote && !e.online_only && OWN.iter().any(|own| extension == *own) {
        return Some(Look::Item(e.path.clone(), e.modified));
    }
    Some(Look::Extension(extension))
}

/// What `e` is looked up by, for the icon of its own or (`all`) any.
#[cfg(not(windows))]
fn look(e: &Entry, all: bool, _: bool) -> Option<Look> {
    if e.is_dir {
        return Some(Look::Item(e.path.clone(), e.modified));
    }
    if !all {
        return None;
    }
    Some(match e.path.extension() {
        Some(extension) => Look::Extension(extension.to_ascii_lowercase()),
        None => Look::Item(e.path.clone(), e.modified),
    })
}

/// The system's icon for `e` at about `size` logical pixels, if it is drawn already; else it is
/// asked for and the windows repaint once it is there. `all`: the System style, where every
/// item has one. `remote`: it is on a share.
pub fn get(e: &Entry, size: f32, all: bool, remote: bool, cx: &App) -> Option<Arc<Image>> {
    let key = Key {
        look: look(e, all, remote)?,
        pixels: pixels(size),
        own: !all,
    };
    let mut icons = cx.try_global::<Shared>()?.0.borrow_mut();
    if let Some(known) = icons.known.get(&key) {
        return known.clone();
    }
    if icons.known.len() >= MOST {
        icons.known.clear();
    }
    icons.known.insert(key.clone(), None);
    if let Some(wanted) = &icons.wanted {
        let _ = wanted.try_send((key, e.path.clone()));
    }
    None
}

/// The item at `path` was given another icon: draw it again.
pub fn changed(path: &std::path::Path, cx: &mut App) {
    if let Some(shared) = cx.try_global::<Shared>() {
        (shared.0.borrow_mut().known)
            .retain(|key, _| !matches!(&key.look, Look::Item(item, _) if item == path));
    }
    cx.refresh_windows();
}

/// Twice the logical size for Retina and the like, in the sizes icons are made in.
fn pixels(size: f32) -> u32 {
    let wanted = (f32::from(crate::scale::px(size)) * 2.).round() as u32;
    let (made, largest): (&[u32], u32) = match cfg!(windows) {
        true => (&[32, 48, 64, 128], 256),
        false => (&[32, 64, 128, 256, 512], 1024),
    };
    (made.iter().copied())
        .find(|made| *made >= wanted)
        .unwrap_or(largest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_programs_and_the_like_are_opened() {
        let entry = |name: &str, dir: bool| Entry::new(name.into(), dir, 0, None);
        let program = entry(r"C:\a\b.EXE", false);
        let kind = Some(Look::Extension("exe".into()));
        assert!(matches!(look(&program, true, false), Some(Look::Item(..))));
        assert_eq!(look(&program, true, true), kind);
        let mut online = program.clone();
        online.online_only = true;
        assert_eq!(look(&online, true, false), kind);
        assert_eq!(look(&program, false, false), None);
        let (one, two) = (entry(r"C:\a.TXT", false), entry(r"C:\b.txt", false));
        assert_eq!(look(&one, true, false), look(&two, true, false));
        // A server isn't asked for each folder.
        let folders = [r"\\nas\a", r"\\nas\b"].map(|path| look(&entry(path, true), true, true));
        assert_eq!(folders[0], folders[1]);
    }

    #[cfg(not(windows))]
    #[test]
    fn files_share_the_icon_of_their_kind_and_folders_do_not() {
        let folder = tempfile::tempdir().unwrap();
        let entry = |name: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, b"x").unwrap();
            xx_core::fs::stat_entry(&path).unwrap()
        };
        let (one, two) = (entry("a.TXT"), entry("b.txt"));
        assert_eq!(look(&one, true, false), look(&two, true, false));
        assert_eq!(
            look(&one, false, false),
            None,
            "its kind's, drawn in the chosen style"
        );
        let dir = xx_core::fs::stat_entry(folder.path()).unwrap();
        assert!(matches!(look(&dir, false, false), Some(Look::Item(..))));
    }

    #[test]
    fn sizes_are_those_icons_come_in() {
        assert_eq!(pixels(16.), 32);
        assert_eq!(pixels(20.), if cfg!(windows) { 48 } else { 64 });
        assert_eq!(pixels(112.), 256);
        assert_eq!(pixels(900.), if cfg!(windows) { 256 } else { 1024 });
    }
}
