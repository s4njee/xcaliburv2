//! Folders with an icon or a colour of their own (V8): what each folder's `.directory` asks for,
//! read on a background thread once per folder and version, and the pictures it leads to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{AnyElement, App, Global, Hsla, Image, ImageSource, IntoElement, Styled};
use xx_core::{Entry, IconStyle};
use xx_desktop::folder_look::{self, FolderLook};
use xx_desktop::kind_icons;
use xx_desktop::mime::MimeDb;

/// Kept for this many folders before starting over.
const MOST: usize = 20_000;

/// A folder's look, ready to draw.
#[derive(Clone, Debug)]
pub enum Look {
    Colour([u8; 3], &'static str),
    Named(String),
    /// A picture file, drawn by the thumbnail helper like any other.
    Picture(Arc<Entry>),
}

impl Look {
    pub fn tint(&self) -> Option<Hsla> {
        match self {
            Self::Colour([r, g, b], _) => {
                Some(gpui::rgb(u32::from(*r) << 16 | u32::from(*g) << 8 | u32::from(*b)).into())
            }
            _ => None,
        }
    }
}

/// A folder, its date, and what tells a picture from another file.
type Asked = (PathBuf, Option<SystemTime>, Option<Arc<MimeDb>>);

#[derive(Default)]
struct Looks {
    /// The date it was read at (None: whenever), and what was found.
    known: HashMap<PathBuf, (Option<SystemTime>, Option<Look>)>,
    /// The bundled sets' folders in another colour, by asset path.
    tinted: HashMap<(String, [u8; 3]), Option<Arc<Image>>>,
    wanted: Option<async_channel::Sender<Asked>>,
}

#[derive(Default)]
struct Shared(RefCell<Looks>);
impl Global for Shared {}

pub fn init(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded::<Asked>();
    cx.set_global(Shared(RefCell::new(Looks {
        wanted: Some(tx),
        ..Looks::default()
    })));
    let (done, found) = async_channel::unbounded();
    // A thread of its own: a folder on a drive that has gone to sleep keeps it waiting.
    let started = std::thread::Builder::new()
        .name("folder-looks".into())
        .spawn(move || {
            let _local = xx_core::cloud::no_downloads();
            while let Ok((path, modified, mime)) = rx.recv_blocking() {
                let look = folder_look::read(&path).and_then(|look| ready(look, mime.as_deref()));
                if done.send_blocking((path, modified, look)).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = started {
        tracing::warn!("folders' own icons won't show: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok(first) = found.recv().await {
            let mut news = vec![first];
            while let Ok(more) = found.try_recv() {
                news.push(more);
            }
            cx.update(|cx| {
                let mut changed = false;
                for (path, modified, look) in news {
                    let old = {
                        let mut looks = cx.global::<Shared>().0.borrow_mut();
                        looks.known.insert(path, (modified, look.clone()))
                    };
                    changed |= look.is_some() || old.is_some_and(|(_, old)| old.is_some());
                }
                // Nearly every folder has none: nothing to draw again.
                if changed {
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
}

/// Blocking: it reads the picture's date and kind.
fn ready(look: FolderLook, mime: Option<&MimeDb>) -> Option<Look> {
    Some(match look {
        FolderLook::Colour(c) => Look::Colour(c.rgb, c.icon),
        FolderLook::Named(name) => Look::Named(name),
        FolderLook::Picture(path) => {
            let mut entry = xx_core::fs::stat_entry(&path)?;
            mime?.annotate(&mut entry);
            Look::Picture(Arc::new(entry))
        }
    })
}

fn mime(cx: &App) -> Option<Arc<MimeDb>> {
    cx.try_global::<crate::Desktop>().map(|d| d.mime.clone())
}

/// The small picture for the folder at `path` in the sidebar and the folder tree: `usual`, in
/// the folder's colour if it has one, or its icon.
pub fn glyph(path: Option<&Path>, usual: &str, size: f32, colour: Hsla, cx: &App) -> AnyElement {
    let local = path.filter(|path| !crate::shell::network::on_network_volume(path, cx));
    let look = local.and_then(|path| get(path, None, cx));
    if let Some(look) = &look
        && look.tint().is_none()
        && let Some(picture) = picture(look, size, cx)
    {
        return (gpui::img(picture).size(crate::scale::px(size)).flex_none()).into_any_element();
    }
    // Finder's custom icon, which is where one set on a Mac is kept.
    #[cfg(target_os = "macos")]
    if let Some(path) = local
        && let Some(own) = crate::system_icons::get(
            &Entry::new(path.to_owned(), true, 0, None),
            size,
            false,
            false,
            cx,
        )
    {
        return (gpui::img(own).size(crate::scale::px(size)).flex_none()).into_any_element();
    }
    let tint = look.and_then(|look| look.tint());
    crate::widgets::icon(usual, size, tint.unwrap_or(colour)).into_any_element()
}

/// How the folder at `path` asks to be drawn, if that is known; else it is asked for and the
/// windows repaint once it is there. `modified`: the folder's date, when the caller knows it.
pub fn get(path: &Path, modified: Option<SystemTime>, cx: &App) -> Option<Look> {
    // Loaded a moment after the first window: it repaints then.
    let mime = cx.try_global::<crate::Desktop>()?.mime.clone();
    let mut looks = cx.try_global::<Shared>()?.0.borrow_mut();
    let known = looks.known.get(path).cloned();
    if let Some((at, look)) = &known
        && (modified.is_none() || *at == modified)
    {
        return look.clone();
    }
    if looks.known.len() >= MOST {
        looks.known.clear();
    }
    // The old one until the new one is read.
    let look = known.and_then(|(_, look)| look);
    looks
        .known
        .insert(path.to_owned(), (modified, look.clone()));
    if let Some(wanted) = &looks.wanted {
        let _ = wanted.try_send((path.to_owned(), modified, Some(mime)));
    }
    look
}

/// The look of `path` was changed here: read it again.
pub fn changed(path: &Path, cx: &mut App) {
    if let Some(shared) = cx.try_global::<Shared>() {
        let looks = shared.0.borrow();
        let at = looks.known.get(path).and_then(|(at, _)| *at);
        if let Some(wanted) = &looks.wanted {
            let _ = wanted.try_send((path.to_owned(), at, mime(cx)));
        }
    }
    cx.refresh_windows();
}

/// The picture for `look` at `size` logical pixels in the chosen icon style. None: the caller
/// draws its folder, in the look's colour if it has one.
pub fn picture(look: &Look, size: f32, cx: &App) -> Option<ImageSource> {
    let prefs = cx.try_global::<crate::IconPrefs>()?;
    let theme = prefs.theme.as_ref().filter(|theme| !theme.is_empty());
    let pixels = (size * 2.).round() as u32;
    let set = prefs.style.bundled_set();
    match look {
        Look::Picture(file) => crate::thumbnails::get(file, size, cx).map(ImageSource::from),
        Look::Colour(rgb, name) => {
            if let Some(set) = set {
                return tinted(crate::assets::kind_icon(set, "folder", size), *rgb, cx)
                    .map(ImageSource::from);
            }
            let theme = theme.filter(|_| prefs.style == IconStyle::System)?;
            theme.lookup(name, pixels).map(ImageSource::from)
        }
        Look::Named(name) => {
            let ours = kind_icons::NAMES.contains(&name.as_str());
            if ours && let Some(set) = set {
                return Some(crate::assets::kind_icon(set, name, size).into());
            }
            theme
                .and_then(|theme| theme.app_icon(name, pixels))
                .map(ImageSource::from)
                .or_else(|| ours.then(|| crate::assets::kind_icon("flat", name, size).into()))
        }
    }
}

/// The bundled icon `asset` in another colour, made once.
fn tinted(asset: gpui::SharedString, rgb: [u8; 3], cx: &App) -> Option<Arc<Image>> {
    let mut looks = cx.try_global::<Shared>()?.0.borrow_mut();
    (looks.tinted.entry((asset.to_string(), rgb)))
        .or_insert_with(|| {
            let png = gpui::AssetSource::load(&crate::assets::Assets, &asset).ok()??;
            let png = recolour(&png, rgb)?;
            Some(Arc::new(Image::from_bytes(gpui::ImageFormat::Png, png)))
        })
        .clone()
}

/// A PNG with its coloured parts in `rgb`, as light and dark as they were. White paper, grey
/// shadows and see-through parts stay; a picture that is all grey is coloured whole.
pub fn recolour(png: &[u8], rgb: [u8; 3]) -> Option<Vec<u8>> {
    let mut picture = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    let light = |p: &image::Rgba<u8>| {
        0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2])
    };
    let coloured = |p: &image::Rgba<u8>| {
        let (low, high) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        p[3] > 0 && u32::from(high - low) * 5 > u32::from(high)
    };
    let solid = picture.pixels().filter(|p| p[3] > 127).count();
    let some = (picture.pixels())
        .filter(|p| p[3] > 127 && coloured(p))
        .count();
    let all = some * 5 < solid;
    let of = |p: &image::Rgba<u8>| p[3] > 0 && (all || coloured(p));
    let (sum, count) = (picture.pixels())
        .filter(|p| p[3] > 127 && of(p))
        .fold((0., 0u32), |(sum, n), p| (sum + light(p), n + 1));
    let middle = (sum / count.max(1) as f32).max(1.);
    for p in picture.pixels_mut() {
        if !of(p) {
            continue;
        }
        let share = light(p) / middle;
        for (channel, wanted) in p.0.iter_mut().zip(rgb) {
            let wanted = f32::from(wanted);
            let value = if share <= 1. {
                wanted * share
            } else {
                wanted + (255. - wanted) * (share - 1.).min(1.)
            };
            *channel = value.round() as u8;
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_of_every_set_can_be_coloured() {
        for set in ["flat", "soft3d", "sonoma", "graphite"] {
            let asset = crate::assets::kind_icon(set, "folder", 32.);
            let png = gpui::AssetSource::load(&crate::assets::Assets, &asset)
                .unwrap()
                .unwrap();
            let red = recolour(&png, [0xda, 0x44, 0x53]).unwrap();
            let (old, new) = (
                image::load_from_memory(&png).unwrap().into_rgba8(),
                image::load_from_memory(&red).unwrap().into_rgba8(),
            );
            assert_eq!(old.dimensions(), new.dimensions());
            assert!(old.pixels().zip(new.pixels()).all(|(a, b)| a[3] == b[3]));
            let middle = new.get_pixel(new.width() / 2, new.height() * 2 / 3);
            assert!(
                middle[0] > middle[1] && middle[0] > middle[2],
                "{set}: {middle:?}"
            );
        }
        assert!(recolour(b"not a picture", [0; 3]).is_none());
    }
}
