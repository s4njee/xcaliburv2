//! The Gallery (2026-12-03; research.md "Gallery"; `design/Gallery.dc.html`): every photo and
//! video in the Gallery folders as one timeline by date taken, grouped by month, with a year
//! scrubber. Subfolders are albums: opening one narrows the timeline to it ("Gallery › Trip").
//!
//! Like My Computer, the page covers a pane that sits at `~` underneath, so the header and
//! search behave as there; `Locations` reads `gallery:` (or `gallery:ALBUM`). Only the rows on
//! screen are drawn (`gpui::list`), so a timeline of tens of thousands stays cheap.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas, div, img, list,
    prelude::*,
};
use mkit::button::{Button, Size as ButtonSize, Variant};
use mkit::context_menu::MenuItem;
use xx_gallery::{Album, Item};

use super::Shell;
use crate::scale::px;
use crate::theme::Palette;
use crate::widgets::icon;

const GAP: f32 = 4.;
const PAD_X: f32 = 18.;
const SCRUBBER: f32 = 64.;
const MONTH_ROW: f32 = 40.;
const ALBUM_W: f32 = 148.;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Show {
    All,
    Photos,
    Videos,
}

impl Show {
    const ALL: [Show; 3] = [Show::All, Show::Photos, Show::Videos];
    fn label(self) -> &'static str {
        match self {
            Show::All => "All",
            Show::Photos => "Photos",
            Show::Videos => "Videos",
        }
    }
    fn keeps(self, item: &Item) -> bool {
        match self {
            Show::All => true,
            Show::Photos => !item.video,
            Show::Videos => item.video,
        }
    }
}

/// The thumbnail sizes the status bar's zoom slider (and Ctrl+= and Ctrl+−) steps through, in
/// design units.
const TILE_SIZES: [f32; 10] = [64., 80., 96., 112., 132., 156., 180., 220., 260., 320.];
/// The page's S, M and L buttons: three of those steps.
const PRESETS: [(&str, usize); 3] = [("S", 2), ("M", 4), ("L", 6)];
/// M.
const DEFAULT_TILE: usize = 4;

/// The step nearest `size` (the remembered `[gallery] size`), or M.
fn tile_level(size: Option<u16>) -> usize {
    let Some(size) = size else {
        return DEFAULT_TILE;
    };
    let size = f32::from(size);
    (0..TILE_SIZES.len())
        .min_by(|&a, &b| {
            (TILE_SIZES[a] - size)
                .abs()
                .total_cmp(&(TILE_SIZES[b] - size).abs())
        })
        .unwrap_or(DEFAULT_TILE)
}

#[derive(Clone, Debug, PartialEq)]
struct Key {
    generation: u64,
    scope: Option<PathBuf>,
    show: Show,
    cols: usize,
}

enum Row {
    Albums(Vec<Album>),
    Month { title: String, count: usize },
    Tiles(Vec<usize>),
}

struct Layout {
    rows: Vec<Row>,
    /// Each year's first row, newest first.
    years: Vec<(i16, usize)>,
    shown: usize,
    photos: usize,
    videos: usize,
}

/// The Gallery while it covers the pane.
pub(super) struct View {
    /// An album (a folder under a Gallery folder), or the whole Gallery.
    scope: Option<PathBuf>,
    show: Show,
    tile: usize,
    selected: Option<PathBuf>,
    list: ListState,
    layout: RefCell<Option<(Key, Rc<Layout>)>>,
    /// This visit asked for all the thumbnails, and which scan of the Gallery they were asked
    /// for (a scan still finding photos adds more).
    making: bool,
    queued: std::cell::Cell<Option<u64>>,
    /// The thumbnails' width as last drawn, for the size to make them at.
    tile_w: std::cell::Cell<f32>,
    /// The index state last published to `Locations`: (generation, scanning).
    published: std::cell::Cell<(u64, bool)>,
}

impl View {
    fn new(tile: usize) -> Self {
        Self {
            scope: None,
            show: Show::All,
            tile,
            making: false,
            queued: std::cell::Cell::new(None),
            tile_w: std::cell::Cell::new(TILE_SIZES[tile]),
            selected: None,
            list: ListState::new(0, ListAlignment::Top, gpui::px(600.)),
            layout: RefCell::new(None),
            published: std::cell::Cell::new((u64::MAX, false)),
        }
    }

    /// The rows for these items at this width, rebuilt only when something they depend on
    /// changes.
    fn layout(&self, snap: &crate::gallery::Snapshot, cols: usize) -> Rc<Layout> {
        let key = Key {
            generation: snap.generation,
            scope: self.scope.clone(),
            show: self.show,
            cols,
        };
        if let Some((have, layout)) = &*self.layout.borrow()
            && *have == key
        {
            return layout.clone();
        }
        let items = &snap.items;
        let shown: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.scope
                    .as_ref()
                    .is_none_or(|scope| item.path.starts_with(scope))
                    && self.show.keeps(item)
            })
            .map(|(i, _)| i)
            .collect();
        let videos = shown.iter().filter(|&&i| items[i].video).count();
        let mut rows = vec![Row::Albums(albums_in(
            items,
            self.scope.as_deref(),
            &snap.roots,
        ))];
        let mut years: Vec<(i16, usize)> = Vec::new();
        let tz = jiff::tz::TimeZone::system();
        for month in xx_gallery::months(items, &shown, &tz) {
            if years.last().is_none_or(|(y, _)| *y != month.year) {
                years.push((month.year, rows.len()));
            }
            rows.push(Row::Month {
                title: format!(
                    "{} {}",
                    MONTHS[(month.month as usize).saturating_sub(1).min(11)],
                    month.year
                ),
                count: month.end - month.start,
            });
            for chunk in shown[month.start..month.end].chunks(cols.max(1)) {
                rows.push(Row::Tiles(chunk.to_vec()));
            }
        }
        let layout = Rc::new(Layout {
            rows,
            years,
            shown: shown.len(),
            photos: shown.len() - videos,
            videos,
        });
        if self
            .layout
            .borrow()
            .as_ref()
            .is_none_or(|(have, _)| have.scope != key.scope || have.show != key.show)
        {
            self.list.reset(layout.rows.len());
        } else {
            // Same view, new items or width: keep the scroll position.
            let top = self.list.logical_scroll_top();
            self.list.reset(layout.rows.len());
            self.list.scroll_to(ListOffset {
                item_ix: top.item_ix.min(layout.rows.len().saturating_sub(1)),
                offset_in_item: top.offset_in_item,
            });
        }
        *self.layout.borrow_mut() = Some((key, layout.clone()));
        layout
    }
}

/// The albums shown: inside an album, its subfolders; at the top, the first Gallery folder's
/// subfolders, then each other Gallery folder as an album of its own.
fn albums_in(items: &[Item], scope: Option<&Path>, roots: &[PathBuf]) -> Vec<Album> {
    match scope {
        Some(scope) => xx_gallery::albums(items, scope),
        None => {
            let Some((first, rest)) = roots.split_first() else {
                return Vec::new();
            };
            let mut out = xx_gallery::albums(items, first);
            for root in rest {
                let mut found = items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.path.starts_with(root));
                if let Some((cover, _)) = found.next() {
                    out.push(Album {
                        path: root.clone(),
                        count: 1 + found.count(),
                        cover,
                    });
                }
            }
            out
        }
    }
}

/// A folder's name as an album: a Photos library bundle without its `.photoslibrary`.
fn name_of(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    match name.strip_suffix(".photoslibrary") {
        Some(stem) if !stem.is_empty() => stem.to_owned(),
        _ => name,
    }
}

/// "1 item", "1,204 items".
fn counted(n: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        xx_core::format_count(n as u64),
        if n == 1 { one } else { many }
    )
}

fn media_entry(item: &Item, cx: &App) -> xx_core::Entry {
    let modified = UNIX_EPOCH + Duration::from_secs(item.mtime.max(0) as u64);
    let mut entry = xx_core::Entry::new(item.path.clone(), false, item.size, Some(modified));
    entry.online_only = item.online_only;
    entry.mode = 0o100_644; // a regular file: thumbnails are only made for those
    if let Some(desktop) = cx.try_global::<crate::Desktop>() {
        desktop.mime.annotate(&mut entry);
    }
    entry
}

/// An item's thumbnail at about `size` units, or its kind's glyph until there is one.
fn thumb(item: &Item, size: f32, p: Palette, cx: &App) -> AnyElement {
    let entry = media_entry(item, cx);
    match crate::thumbnails::get(&entry, size, cx) {
        Some(path) => img(path)
            .size_full()
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element(),
        None => icon(
            if item.video { "video" } else { "image" },
            24.,
            p.text_muted,
        )
        .into_any_element(),
    }
}

impl Shell {
    pub(super) fn is_gallery(&self) -> bool {
        self.gallery.is_some()
    }

    /// While the Gallery covers the pane, the zoom slider sizes its thumbnails: the step it is
    /// at and the last one.
    pub(super) fn gallery_zoom(&self) -> Option<(u8, u8)> {
        let view = self.gallery.as_ref()?;
        Some((view.tile as u8, (TILE_SIZES.len() - 1) as u8))
    }

    /// Back to M; false when no Gallery covers the pane.
    pub(super) fn reset_gallery_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        if self.gallery.is_none() {
            return false;
        }
        self.set_gallery_zoom(DEFAULT_TILE, cx);
        true
    }

    /// The Gallery's thumbnail size, for the status bar.
    pub(super) fn gallery_tile_size(&self) -> Option<f32> {
        Some(TILE_SIZES[self.gallery.as_ref()?.tile])
    }

    /// Size the Gallery's thumbnails at step `level` (clamped), and remember it. Whether it
    /// changed; false when no Gallery covers the pane.
    pub(super) fn set_gallery_zoom(&mut self, level: usize, cx: &mut Context<Self>) -> bool {
        let level = level.min(TILE_SIZES.len() - 1);
        let Some(view) = &mut self.gallery else {
            return false;
        };
        if view.tile == level {
            return false;
        }
        view.tile = level;
        crate::settings::set_gallery_size(TILE_SIZES[level] as u16, cx);
        cx.notify();
        true
    }

    pub(super) fn can_go_up_in_gallery(&self) -> bool {
        self.gallery
            .as_ref()
            .is_some_and(|view| view.scope.is_some())
    }

    /// Show the Gallery: the pane goes to `~` (so Back returns to where it was), then the
    /// timeline covers the listing.
    pub(super) fn show_gallery(&mut self, cx: &mut Context<Self>) {
        let home = xx_desktop::xdg::home();
        if self.location != home || self.is_searching() || self.is_computer() {
            self.navigate(home, cx);
        }
        self.search
            .update(cx, |field, cx| field.set_query(String::new(), cx));
        self.listing.set_filter("");
        self.listing.clear_facets();
        self.listing.clear_selection();
        let tile = tile_level(crate::settings::gallery(cx).size);
        self.gallery = Some(View::new(tile));
        crate::gallery::ensure(cx);
        self.publish(cx);
        cx.notify();
    }

    /// Open an album, or go back to the whole Gallery (`None`).
    pub(super) fn gallery_scope(&mut self, scope: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.gallery {
            view.scope = scope;
            view.selected = None;
            self.publish(cx);
            cx.notify();
        }
    }

    /// Back and Up inside an album: up one album, then to the whole Gallery. False when they
    /// should go back as usual.
    pub(super) fn gallery_up(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(view) = &self.gallery else {
            return false;
        };
        let Some(scope) = view.scope.clone() else {
            return false;
        };
        let roots = crate::gallery::roots(cx);
        let parent = scope
            .parent()
            .filter(|parent| {
                roots
                    .iter()
                    .any(|root| parent.starts_with(root) && parent != root)
            })
            .map(Path::to_path_buf);
        self.gallery_scope(parent, cx);
        true
    }

    /// `Locations` on the Gallery: `gallery:` or `gallery:ALBUM`, the items shown, "…" while
    /// scanning.
    pub(super) fn gallery_location(&self, cx: &App) -> Option<(String, usize, bool)> {
        let view = self.gallery.as_ref()?;
        let snap = crate::gallery::snapshot(cx);
        let shown = view
            .layout
            .borrow()
            .as_ref()
            .filter(|(key, _)| {
                key.generation == snap.generation
                    && key.scope == view.scope
                    && key.show == view.show
            })
            .map(|(_, layout)| layout.shown)
            .unwrap_or_else(|| {
                snap.items
                    .iter()
                    .filter(|item| {
                        view.scope
                            .as_ref()
                            .is_none_or(|scope| item.path.starts_with(scope))
                            && view.show.keeps(item)
                    })
                    .count()
            });
        let location = match &view.scope {
            Some(scope) => format!("gallery:{}", scope.display()),
            None => "gallery:".into(),
        };
        Some((location, shown, snap.scanning))
    }

    pub(super) fn gallery_status(&self, cx: &App) -> Option<String> {
        let view = self.gallery.as_ref()?;
        let snap = crate::gallery::snapshot(cx);
        let layout = view.layout.borrow();
        let (shown, photos, videos) = layout
            .as_ref()
            .map(|(_, l)| (l.shown, l.photos, l.videos))
            .unwrap_or_default();
        let mut text = [
            counted(shown, "item", "items"),
            counted(photos, "photo", "photos"),
            counted(videos, "video", "videos"),
        ]
        .join(" · ");
        if snap.scanning {
            text.push_str(&format!(
                " · Looking for photos… {} found",
                xx_core::format_count(snap.found as u64)
            ));
        }
        Some(text)
    }

    pub(super) fn gallery_crumbs(&self) -> Option<Vec<(PathBuf, String, Option<&'static str>)>> {
        let view = self.gallery.as_ref()?;
        let mut crumbs = vec![(
            PathBuf::from(GALLERY_CRUMB),
            "Gallery".to_string(),
            Some("image"),
        )];
        if let Some(scope) = &view.scope {
            crumbs.push((scope.clone(), name_of(scope), None));
        }
        Some(crumbs)
    }

    /// The menu on a photo or video.
    fn open_gallery_menu(
        &mut self,
        path: PathBuf,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = &mut self.gallery {
            view.selected = Some(path.clone());
        }
        let pinned = crate::pinned::is_pinned(&path, cx);
        let mut items = vec![
            MenuItem::new("gallery-open", "Open"),
            MenuItem::new("gallery-reveal", "Show in folder").icon("icons/folder.svg"),
            MenuItem::separator(),
            if pinned {
                MenuItem::new("unpin-file", "Unpin from My Computer").icon("icons/monitor.svg")
            } else {
                MenuItem::new("pin-file", "Pin to My Computer").icon("icons/monitor.svg")
            },
            MenuItem::new("copy-path", "Copy path").icon("icons/link.svg"),
            MenuItem::separator(),
            MenuItem::new("gallery-make-thumbnails", "Make all thumbnails").icon("icons/image.svg"),
        ];
        if let Some(item) = crate::gallery::snapshot(cx)
            .items
            .iter()
            .find(|item| item.path == path)
        {
            let entry = media_entry(item, cx);
            if super::xview::eligible(&[&entry], cx) {
                items.insert(1, MenuItem::new(super::xview::MENU_ID, super::xview::LABEL));
            }
            if let Some(menu) = super::conversion::menu(&[&entry], cx) {
                items.insert(2, menu);
            }
        }
        self.show_menu(items, vec![path], position, window, cx);
    }

    pub(super) fn gallery_conversion_entry(
        &self,
        path: &std::path::Path,
        cx: &App,
    ) -> Option<xx_core::Entry> {
        self.gallery.as_ref()?;
        let snap = crate::gallery::snapshot(cx);
        snap.items
            .iter()
            .find(|item| item.path == path)
            .map(|item| media_entry(item, cx))
    }

    /// The Gallery menu's own items; false for the shared ones.
    pub(super) fn run_gallery_item(
        &mut self,
        id: &str,
        targets: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(path) = targets.first().cloned() else {
            return false;
        };
        match id {
            "gallery-open" => self.open_or_run(path, window, cx),
            "gallery-make-thumbnails" => self.make_gallery_thumbnails(cx),
            "gallery-reveal" => {
                if let Some(dir) = path.parent() {
                    self.navigate_and_select(dir.to_path_buf(), vec![path.clone()], cx);
                }
            }
            "gallery-folder-remove" => {
                let mut prefs = crate::settings::gallery(cx);
                let mut folders = prefs
                    .folders
                    .take()
                    .unwrap_or_else(|| vec![crate::gallery::pictures_dir()]);
                folders.retain(|f| *f != path);
                prefs.folders = Some(folders);
                crate::settings::set_gallery(prefs, cx).detach();
                self.gallery_scope(None, cx);
            }
            _ => return false,
        }
        true
    }

    /// Add a folder to the Gallery (the header's "Add folder…" or a folder's item menu).
    pub(super) fn add_gallery_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if !folder.is_dir() {
            self.status_notice(format!("{} isn't a folder", folder.display()), cx);
            return;
        }
        if folder.to_str().is_none() {
            self.status_notice("Can't add a folder whose name isn't UTF-8".into(), cx);
            return;
        }
        let mut prefs = crate::settings::gallery(cx);
        let mut folders = prefs
            .folders
            .take()
            .unwrap_or_else(|| vec![crate::gallery::pictures_dir()]);
        if !folders.contains(&folder) {
            folders.push(folder);
        }
        prefs.folders = Some(folders);
        crate::settings::set_gallery(prefs, cx).detach();
    }

    pub(super) fn render_gallery(
        &self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(view) = &self.gallery else {
            return div().into_any_element();
        };
        let snap = crate::gallery::snapshot(cx);
        let width = crate::scale::units(self.view_bounds.size.width).max(320.);
        let base = TILE_SIZES[view.tile];
        let avail = (width - 2. * PAD_X - SCRUBBER).max(base);
        let cols = (((avail + GAP) / (base + GAP)).floor() as usize).max(1);
        let tile_w = ((avail - GAP * (cols as f32 - 1.)) / cols as f32).floor();
        let layout = view.layout(&snap, cols);
        view.tile_w.set(tile_w);
        if view.making && view.queued.get() != Some(snap.generation) {
            let entries: Vec<_> = snap
                .items
                .iter()
                .map(|item| media_entry(item, cx))
                .collect();
            // None: the thumbnailers aren't known yet; the next frame asks again.
            if crate::thumbnails::make_all(&entries, tile_w, cx).is_some() {
                view.queued.set(Some(snap.generation));
            }
        }
        // A scan finished (or started) since `Locations` was last told: tell it.
        if view.published.get() != (snap.generation, snap.scanning) {
            view.published.set((snap.generation, snap.scanning));
            self.publish(cx);
        }
        let weak = cx.weak_entity();

        let strip = self.gallery_strip(view, &snap, p, cx);
        let rows = {
            let layout = layout.clone();
            let items = snap.items.clone();
            let selected = view.selected.clone();
            let weak = weak.clone();
            let scope = view.scope.clone();
            list(view.list.clone(), move |ix, _, cx| match &layout.rows[ix] {
                Row::Albums(albums) => {
                    album_row(albums, &items, scope.is_some(), p, weak.clone(), cx)
                }
                Row::Month { title, count } => month_row(title, *count, p),
                Row::Tiles(tiles) => tile_row(
                    tiles,
                    &items,
                    tile_w,
                    selected.as_deref(),
                    p,
                    weak.clone(),
                    cx,
                ),
            })
            .flex_1()
            .min_w_0()
            .h_full()
        };
        let current_row = view.list.logical_scroll_top().item_ix;
        let current_year = layout
            .years
            .iter()
            .rev()
            .find(|(_, row)| *row <= current_row)
            .or(layout.years.first())
            .map(|(year, _)| *year);
        let scrubber = div()
            .id("gallery-years")
            .role(Role::Navigation)
            .aria_label("Years")
            .w(px(SCRUBBER))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(p.border)
            .py(px(14.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .overflow_y_scroll()
            .children(layout.years.iter().map(|&(year, row)| {
                let on = Some(year) == current_year;
                let list = view.list.clone();
                div()
                    .id(("gallery-year", year as usize))
                    .role(Role::Button)
                    .aria_label(SharedString::from(year.to_string()))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .when(on, |d| {
                        d.text_color(p.text)
                            .font_weight(FontWeight::SEMIBOLD)
                            .rounded(px(p.row_radius))
                            .when(!p.panels, |d| {
                                d.shadow(vec![blackbird::widgets::inset_bar(p.accent)])
                            })
                    })
                    .when(!on, |d| {
                        d.text_color(p.text_muted).hover(|s| s.text_color(p.text))
                    })
                    .child(year.to_string())
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        list.scroll_to(ListOffset {
                            item_ix: row,
                            offset_in_item: gpui::px(0.),
                        });
                        cx.notify();
                    }))
            }));
        let empty = layout.shown == 0;
        let body = if empty {
            let text = if snap.scanning {
                format!(
                    "Looking for photos and videos… {} found",
                    xx_core::format_count(snap.found as u64)
                )
            } else {
                match &view.scope {
                    Some(scope) => format!("No photos or videos in {}", name_of(scope)),
                    None => "No photos or videos in the Gallery folders".into(),
                }
            };
            div()
                .flex_1()
                .flex()
                .flex_col()
                .min_h_0()
                .child(rows)
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.text_muted)
                        .child(text),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(rows)
                .child(scrubber)
                .into_any_element()
        };
        let _ = window;
        div()
            .id("gallery")
            .role(Role::Region)
            .aria_label("Gallery")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(strip)
            .children(self.thumbnails_bar(view, &snap, p, cx))
            .child(body)
            // The pane's width, for the number of columns (as the file views record it).
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let changed = weak
                            .update(cx, |this, _| {
                                let changed = this.view_bounds != bounds;
                                this.view_bounds = bounds;
                                changed
                            })
                            .unwrap_or(false);
                        if changed {
                            let weak = weak.clone();
                            cx.defer(move |cx| {
                                weak.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    /// Make thumbnails of the whole Gallery at the size it shows, behind what is on screen.
    fn make_gallery_thumbnails(&mut self, cx: &mut Context<Self>) {
        crate::settings::set_gallery_offered(cx);
        if let Some(view) = &mut self.gallery {
            view.making = true;
            view.queued.set(None);
        }
        cx.notify();
    }

    /// Under the header: on the first visit, the offer to make all the thumbnails; while they
    /// are made, how far it got.
    fn thumbnails_bar(
        &self,
        view: &View,
        snap: &crate::gallery::Snapshot,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let button = |id: usize, label: &'static str, variant| {
            Button::new(label)
                .id(id)
                .size(ButtonSize::Small)
                .variant(variant)
        };
        let bar = div()
            .id("gallery-thumbnails")
            .debug_selector(|| "gallery-thumbnails".into())
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(PAD_X))
            .py(px(8.))
            .border_b_1()
            .border_color(p.border)
            .text_size(px(12.5));
        if let Some((done, total)) = crate::thumbnails::making_all(cx) {
            let fraction = done as f32 / total.max(1) as f32;
            let text = format!(
                "Making thumbnails… {} of {}",
                xx_core::format_count(done as u64),
                xx_core::format_count(total as u64)
            );
            return Some(
                bar.role(Role::ProgressIndicator)
                    .aria_label(SharedString::from(text.clone()))
                    .child(div().text_color(p.text).whitespace_nowrap().child(text))
                    .child(
                        div().flex_1().h(px(4.)).rounded(px(2.)).bg(p.muted).child(
                            div()
                                .h_full()
                                .rounded(px(2.))
                                .bg(p.accent)
                                .w(gpui::relative(fraction)),
                        ),
                    )
                    .child(button(0, "Stop", Variant::Outline).on_click(cx.listener(
                        |this, _, _, cx| {
                            crate::thumbnails::stop_making_all(cx);
                            if let Some(view) = &mut this.gallery {
                                view.making = false;
                            }
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        if view.making || snap.items.is_empty() || crate::settings::gallery(cx).offered {
            return None;
        }
        let text = format!(
            "Make thumbnails for all {} photos and videos now? Then the Gallery scrolls without \
             waiting for them. They're made in the background, after what's on screen.",
            xx_core::format_count(snap.items.len() as u64)
        );
        Some(
            bar.child(div().flex_1().min_w_0().text_color(p.text).child(text))
                .child(
                    button(1, "Make thumbnails", Variant::Default)
                        .on_click(cx.listener(|this, _, _, cx| this.make_gallery_thumbnails(cx))),
                )
                .child(
                    button(2, "Not now", Variant::Ghost).on_click(cx.listener(|_, _, _, cx| {
                        crate::settings::set_gallery_offered(cx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
        )
    }

    /// The bar under the header: the Gallery folders (or the album's path), what to show and
    /// the tile size.
    fn gallery_strip(
        &self,
        view: &View,
        snap: &crate::gallery::Snapshot,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chip = |id: gpui::ElementId, text: String| {
            div()
                .id(id)
                .px(px(8.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(p.corner(4.))
                .bg(p.muted)
                .text_size(px(11.5))
                .text_color(p.text)
                .child(text)
        };
        let toggle = |id: gpui::ElementId, label: &'static str, on: bool| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(on)
                .px(px(8.))
                .h(px(22.))
                .flex()
                .items_center()
                .rounded(p.corner(4.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected).text_color(p.text))
                .when(!on, |d| d.text_color(p.text_muted).hover(|s| s.bg(p.hover)))
                .child(label)
        };
        let mut left = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .flex_1()
            .min_w_0();
        match &view.scope {
            None => {
                left = left.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .mr(px(4.))
                        .child("Folders"),
                );
                for (i, root) in snap.roots.iter().enumerate() {
                    let target = root.clone();
                    left = left.child(
                        chip(("gallery-folder", i).into(), super::tilde(root)).on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let items = vec![MenuItem::new(
                                    "gallery-folder-remove",
                                    "Remove from the Gallery",
                                )];
                                this.show_menu(items, vec![target.clone()], e.position, window, cx);
                            }),
                        ),
                    );
                }
                left = left.child(
                    toggle("gallery-add-folder".into(), "+ Add folder…", false).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.prompt_gallery_folder(window, cx)
                        }),
                    ),
                );
            }
            Some(scope) => {
                let open = scope.clone();
                left = left
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(super::tilde(scope)),
                    )
                    .child(
                        toggle("gallery-open-folder".into(), "Open folder", false).on_click(
                            cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.navigate(open.clone(), cx)
                            }),
                        ),
                    );
            }
        }
        let mut right = div().flex().items_center().gap(px(2.));
        if let Some(item) = view
            .selected
            .as_ref()
            .and_then(|path| snap.items.iter().find(|item| &item.path == path))
        {
            let entry = media_entry(item, cx);
            right = right.children(self.xview_button("library-xview", &entry, p, cx));
            if let Some(kind) = crate::convert::Kind::from_entry(&entry) {
                right = right.child(
                    toggle(
                        "gallery-convert".into(),
                        if item.video {
                            "Convert video…"
                        } else {
                            "Convert image…"
                        },
                        false,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_convert(vec![entry.clone()], kind, window, cx)
                    })),
                );
            }
        }
        for (i, show) in Show::ALL.into_iter().enumerate() {
            right = right.child(
                toggle(("gallery-show", i).into(), show.label(), view.show == show).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(view) = &mut this.gallery {
                            view.show = show;
                        }
                        this.publish(cx);
                        cx.notify();
                    }),
                ),
            );
        }
        right = right.child(div().w(px(10.)));
        for (i, (label, level)) in PRESETS.into_iter().enumerate() {
            right = right.child(
                toggle(("gallery-size", i).into(), label, view.tile == level).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_gallery_zoom(level, cx);
                    }),
                ),
            );
        }
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(6.))
            .min_h(px(36.))
            .bg(p.pane)
            .border_b_1()
            .border_color(p.border)
            .child(left)
            .child(right)
            .into_any_element()
    }
}

/// The crumb that goes back to the whole Gallery (not a real path).
pub(super) const GALLERY_CRUMB: &str = "gallery:";

fn album_row(
    albums: &[Album],
    items: &Arc<Vec<Item>>,
    inside: bool,
    p: Palette,
    shell: WeakEntity<Shell>,
    cx: &mut App,
) -> AnyElement {
    let cards = albums.iter().enumerate().map(|(i, album)| {
        let path = album.path.clone();
        let shell = shell.clone();
        let name = name_of(&album.path);
        div()
            .id(("gallery-album", i))
            .role(Role::Button)
            .aria_label(SharedString::from(format!(
                "{name}, {}",
                counted(album.count, "item", "items")
            )))
            .w(px(ALBUM_W))
            .flex()
            .flex_col()
            .gap(px(4.))
            .cursor_pointer()
            .child(
                div()
                    .h(px(98.))
                    .w_full()
                    .rounded(p.corner(4.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.surface)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.border_color(p.accent))
                    .child(thumb(&items[album.cover], ALBUM_W, p, cx)),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.text)
                    .truncate()
                    .child(name),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(counted(album.count, "item", "items")),
            )
            .on_click(move |_, _, cx| {
                shell
                    .update(cx, |this, cx| this.gallery_scope(Some(path.clone()), cx))
                    .ok();
            })
    });
    let heading = if p.dense {
        "ALBUMS".to_string()
    } else {
        "Albums".to_string()
    };
    div()
        .px(px(PAD_X))
        .pt(px(14.))
        .pb(px(6.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(if p.dense { 10.5 } else { 13. }))
                        .font_weight(if p.dense {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::SEMIBOLD
                        })
                        .text_color(if p.dense { p.text_muted } else { p.text })
                        .child(heading),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child(albums.len().to_string()),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child("Each subfolder is an album"),
                ),
        )
        .when(albums.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(if inside {
                        "No folders inside this album."
                    } else {
                        "Folders inside the Gallery folders show here."
                    }),
            )
        })
        .child(div().flex().flex_wrap().gap(px(10.)).children(cards))
        .into_any_element()
}

fn month_row(title: &str, count: usize, p: Palette) -> AnyElement {
    div()
        .h(px(MONTH_ROW))
        .px(px(PAD_X))
        .pt(px(12.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(counted(count, "item", "items")),
        )
        .into_any_element()
}

fn tile_row(
    tiles: &[usize],
    items: &Arc<Vec<Item>>,
    tile_w: f32,
    selected: Option<&Path>,
    p: Palette,
    shell: WeakEntity<Shell>,
    cx: &mut App,
) -> AnyElement {
    let cells = tiles.iter().map(|&i| {
        let item = &items[i];
        let on = selected == Some(item.path.as_path());
        let (pick, menu) = (item.path.clone(), item.path.clone());
        let (shell, shell_menu) = (shell.clone(), shell.clone());
        div()
            .id(SharedString::from(item.path.to_string_lossy().into_owned()))
            .role(Role::Button)
            .aria_label(SharedString::from(name_of(&item.path)))
            .aria_selected(on)
            .relative()
            .size(px(tile_w))
            .flex_none()
            .rounded(p.corner(2.))
            .overflow_hidden()
            .bg(p.surface)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(thumb(item, tile_w, p, cx))
            .when(item.video, |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(4.))
                        .bottom(px(4.))
                        .px(px(5.))
                        .rounded(p.corner(2.))
                        .bg(gpui::rgba(0x0b0c0dc8))
                        .text_size(px(10.5))
                        .text_color(gpui::white())
                        .child("▶ video"),
                )
            })
            .when(item.online_only, |d| {
                d.child(
                    div()
                        .id("cloud-badge")
                        .role(Role::Image)
                        .aria_label(xx_core::cloud::CloudState::OnlineOnly.label())
                        .absolute()
                        .left(px(4.))
                        .bottom(px(4.))
                        .p(px(3.))
                        .rounded(p.corner(2.))
                        .bg(gpui::rgba(0x0b0c0dc8))
                        .child(crate::widgets::badge_icon("cloud", 18., 14., true, cx)),
                )
            })
            .when(on, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(p.corner(2.))
                        .border_2()
                        .border_color(p.accent),
                )
            })
            .on_click(move |e: &ClickEvent, window, cx| {
                let path = pick.clone();
                shell
                    .update(cx, |this, cx| {
                        if e.click_count() >= 2 {
                            this.open_or_run(path, window, cx);
                        } else if let Some(view) = &mut this.gallery {
                            view.selected = Some(path);
                            cx.notify();
                        }
                    })
                    .ok();
            })
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let path = menu.clone();
                shell_menu
                    .update(cx, |this, cx| {
                        this.open_gallery_menu(path, e.position, window, cx)
                    })
                    .ok();
            })
    });
    div()
        .px(px(PAD_X))
        .pb(px(GAP))
        .flex()
        .gap(px(GAP))
        .children(cells)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn a_remembered_size_lands_on_the_nearest_step() {
        assert_eq!(TILE_SIZES[tile_level(None)], 132., "M");
        assert_eq!(TILE_SIZES[tile_level(Some(180))], 180.);
        assert_eq!(TILE_SIZES[tile_level(Some(100))], 96.);
        assert_eq!(tile_level(Some(32)), 0);
        assert_eq!(tile_level(Some(512)), TILE_SIZES.len() - 1);
        for (label, level) in PRESETS {
            assert!(level < TILE_SIZES.len(), "{label}");
        }
    }

    /// The status bar's zoom sizes the Gallery's thumbnails while it covers the pane, and
    /// leaves the listing underneath alone (2026-12-16).
    #[gpui::test]
    fn the_zoom_slider_sizes_the_gallery(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let folder = temp.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(folder, cx));
        cx.run_until_parked();
        let listing = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(shell.gallery_zoom(), None, "no Gallery yet");
                let listing = shell.settings.zoom_level();
                // Not `show_gallery`, which would index the real Pictures folder.
                shell.gallery = Some(View::new(tile_level(None)));
                cx.notify();
                listing
            })
        });
        cx.run_until_parked();
        let slider_at = |shell: &Shell, cx: &App| {
            let (key, slider, _) = shell.zoom_slider.as_ref().unwrap();
            (key.1, slider.read(cx).values()[0])
        };
        cx.update(|_, cx| {
            let level = shell.read(cx).gallery_zoom().unwrap().0;
            assert_eq!(slider_at(shell.read(cx), cx), (true, f64::from(level)));
            shell.update(cx, |shell, cx| {
                shell.zoom(1, cx);
                assert_eq!(shell.gallery_tile_size(), Some(156.));
                shell.zoom(-3, cx);
                assert_eq!(shell.gallery_tile_size(), Some(96.));
                assert!(!shell.set_gallery_zoom(2, cx), "S is where it is");
                assert!(shell.set_gallery_zoom(99, cx));
                assert_eq!(shell.gallery_tile_size(), Some(320.), "clamped");
                assert_eq!(
                    shell.settings.zoom_level(),
                    listing,
                    "the listing kept its zoom"
                );
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let last = (TILE_SIZES.len() - 1) as f64;
            assert_eq!(
                slider_at(shell.read(cx), cx),
                (true, last),
                "the slider follows"
            );
            shell.update(cx, |shell, cx| {
                shell.reset_view_zoom(cx);
                assert_eq!(shell.gallery_tile_size(), Some(132.), "back to M");
                // "Make thumbnails": this visit asks for them, once the page is drawn.
                shell.make_gallery_thumbnails(cx);
                let view = shell.gallery.as_ref().unwrap();
                assert!(view.making && view.queued.get().is_none());
                shell.gallery = None;
                shell.zoom(1, cx);
                assert_ne!(
                    shell.settings.zoom_level(),
                    listing,
                    "the listing's own again"
                );
            });
        });
    }
}
