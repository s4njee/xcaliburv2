//! What the list and icon views share: measuring the scroll area, the rubber band, Ctrl+wheel
//! zoom, and the kind glyphs (design style or system icon theme).

use crate::scale::px;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollWheelEvent, Styled, Window,
    canvas, div, img, point, prelude::*, size,
};
use xx_core::{BandMode, Entry, ViewMode};

use super::{Band, Shell};
use crate::assets::MONO;
use crate::theme::Palette;
use crate::widgets::{icon, kind_icon};
use crate::{Desktop, IconPrefs};
use gpui::ImageSource;
use xx_core::IconStyle;
use xx_desktop::kind_icons;

/// Icon-view geometry (`design/Main.dc.html`: padding 16, `minmax(112px, 1fr)`, gap 8; tile
/// padding 10/6, 64 px icon area, 4 px gaps, 20 px name, 16 px meta).
pub(super) const GRID_PAD: f32 = 16.;
pub(super) const GRID_GAP: f32 = 8.;
/// List view padding (`padding: 4px 8px` around header and rows; rows follow the header
/// directly, so the row area itself has no top padding).
pub(super) const LIST_PAD_X: f32 = 8.;
pub(super) const LIST_PAD_Y: f32 = 4.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid {
    pub cols: usize,
    pub tile_w: f32,
    pub tile_h: f32,
    /// Row pitch: tile plus the gap below it.
    pub row_h: f32,
    pub icon: f32,
}

impl Grid {
    pub fn new(width: f32, icon: f32) -> Self {
        let min_tile = icon + 48.; // 64 px icon → the design's 112 px minimum
        let avail = (width - 2. * GRID_PAD).max(min_tile);
        let cols = (((avail + GRID_GAP) / (min_tile + GRID_GAP)).floor() as usize).max(1);
        let tile_w = (avail - GRID_GAP * (cols as f32 - 1.)) / cols as f32;
        let tile_h = icon + 64.;
        Self {
            cols,
            tile_w,
            tile_h,
            row_h: tile_h + GRID_GAP,
            icon,
        }
    }

    /// Item indices whose tiles intersect `r` (content coordinates).
    fn hits(&self, r: Bounds<Pixels>, n: usize) -> Vec<usize> {
        let (l, t, rr, b) = rect_f32(r);
        let pitch_x = self.tile_w + GRID_GAP;
        let mut out = Vec::new();
        let rows = n.div_ceil(self.cols);
        let first_row = (((t - GRID_PAD) / self.row_h).floor().max(0.)) as usize;
        let last_row = (((b - GRID_PAD) / self.row_h).floor().max(0.)) as usize;
        for row in first_row..=last_row.min(rows.saturating_sub(1)) {
            let y0 = GRID_PAD + row as f32 * self.row_h;
            if b < y0 || t > y0 + self.tile_h {
                continue;
            }
            for col in 0..self.cols {
                let x0 = GRID_PAD + col as f32 * pitch_x;
                if rr < x0 || l > x0 + self.tile_w {
                    continue;
                }
                let ix = row * self.cols + col;
                if ix < n {
                    out.push(ix);
                }
            }
        }
        out
    }
}

fn rect_f32(r: Bounds<Pixels>) -> (f32, f32, f32, f32) {
    (
        r.origin.x.into(),
        r.origin.y.into(),
        (r.origin.x + r.size.width).into(),
        (r.origin.y + r.size.height).into(),
    )
}

fn normalized(a: Point<Pixels>, b: Point<Pixels>) -> Bounds<Pixels> {
    let origin = point(a.x.min(b.x), a.y.min(b.y));
    let far = point(a.x.max(b.x), a.y.max(b.y));
    Bounds::new(origin, size(far.x - origin.x, far.y - origin.y))
}

/// Where a glyph is drawn: an icon-view tile with an `area` px icon box, or the preview pane.
/// Largest thumbnail box in the preview pane (the glyph itself is 112 px).
pub(super) const PREVIEW_THUMB: (f32, f32) = (240., 180.);

/// The hover group of an item (a list row, icon tile or column row), for its selection toggle.
pub(super) const ITEM_GROUP: &str = "xx-item";

#[derive(Clone, Copy)]
pub(super) enum GlyphSize {
    Tile(f32),
    Preview,
}

impl Shell {
    /// Window point at item `ix` in the list or icon view (for menus opened from the keyboard),
    /// or `None` when it isn't laid out or is scrolled out of view.
    pub(super) fn item_anchor(&self, ix: usize) -> Option<Point<Pixels>> {
        let b = self.view_bounds;
        let off = self.scroll_offset();
        let local = match self.settings.mode {
            ViewMode::Icons => {
                let g = self.grid();
                let (row, col) = (ix / g.cols.max(1), ix % g.cols.max(1));
                point(
                    px(GRID_PAD + col as f32 * (g.tile_w + GRID_GAP) + g.tile_w * 0.5),
                    px(GRID_PAD + row as f32 * g.row_h + g.tile_h * 0.5),
                )
            }
            ViewMode::List => {
                let h = self.row_size().0;
                point(px(LIST_PAD_X + 120.), px(ix as f32 * h + h * 0.5))
            }
            ViewMode::Columns => return None,
        };
        let p = b.origin + local + off;
        b.contains(&p).then_some(p)
    }

    pub(super) fn grid(&self) -> Grid {
        let w = crate::scale::units(self.view_bounds.size.width);
        // First frame: nothing measured yet; assume the default window minus the sidebar.
        let w = if w > 1. { w } else { 1280. - 221. };
        Grid::new(w, self.settings.icon_size())
    }

    pub(super) fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll.0.borrow().base_handle.offset()
    }

    fn to_content(&self, window_pos: Point<Pixels>) -> Point<Pixels> {
        window_pos - self.view_bounds.origin - self.scroll_offset()
    }

    fn band_hits(&self, r: Bounds<Pixels>) -> Vec<usize> {
        // The band is measured; the layout below is in design units.
        let r = crate::scale::bounds_units(r);
        let n = self.listing.len();
        if n == 0 {
            return Vec::new();
        }
        match self.settings.mode {
            ViewMode::Icons => self.grid().hits(r, n),
            ViewMode::List | ViewMode::Columns => {
                let (l, t, rr, b) = rect_f32(r);
                let w = crate::scale::units(self.view_bounds.size.width);
                let pad = if self.settings.mode == ViewMode::List {
                    LIST_PAD_X
                } else {
                    0.
                };
                if rr < pad || l > w - pad || b < 0. {
                    return Vec::new();
                }
                let h = self.row_size().0;
                let first = (t / h).floor().max(0.) as usize;
                let last = ((b / h).floor().max(0.) as usize).min(n - 1);
                (first..=last).collect()
            }
        }
    }

    /// Mouse-down on the view background: focus the list and start a rubber band (items set
    /// `item_pressed` first, since handlers bubble child → parent).
    pub(super) fn view_mouse_down(
        &mut self,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        if std::mem::take(&mut self.item_pressed) {
            return;
        }
        let mode = if e.modifiers.control {
            BandMode::Toggle
        } else if e.modifiers.shift {
            BandMode::Add
        } else {
            BandMode::Replace
        };
        let origin = self.to_content(e.position);
        self.band = Some(Band {
            origin,
            current: origin,
            base: self.listing.selection().clone(),
            mode,
            dragging: false,
        });
        cx.notify();
    }

    fn band_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.band.is_none() {
            return;
        }
        // Drag past the top/bottom edge scrolls (by how far past, at most 40 px per event).
        let b = self.view_bounds;
        let handle = self.scroll.0.borrow().base_handle.clone();
        let mut off = handle.offset();
        let max = handle.max_offset();
        if pos.y > b.bottom() {
            off.y -= (pos.y - b.bottom()).min(px(40.));
        } else if pos.y < b.top() {
            off.y += (b.top() - pos.y).min(px(40.));
        }
        off.y = off.y.clamp(-max.y, px(0.));
        if off != handle.offset() {
            handle.set_offset(off);
        }
        let current = self.to_content(pos);
        let band = self.band.as_mut().unwrap();
        if !band.dragging && !band.exceeds_threshold(current) {
            return;
        }
        band.dragging = true;
        band.current = current;
        let rect = normalized(band.origin, band.current);
        let hits = self.band_hits(rect);
        let band = self.band.as_ref().unwrap();
        self.listing.band_select(&band.base, hits, band.mode);
        cx.notify();
    }

    pub(super) fn band_end(&mut self, cx: &mut Context<Self>) {
        let Some(band) = self.band.take() else {
            return;
        };
        if !band.dragging && band.mode == BandMode::Replace {
            // A plain click on empty space clears the selection.
            self.listing.clear_selection();
        }
        self.after_selection(None, cx);
    }

    fn on_wheel_zoom(&mut self, e: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let dy: f32 = e.delta.pixel_delta(px(20.)).y.into();
        self.wheel_zoom += dy;
        let step = if self.wheel_zoom >= 20. {
            1
        } else if self.wheel_zoom <= -20. {
            -1
        } else {
            return;
        };
        self.wheel_zoom = 0.;
        self.zoom(step, cx);
    }

    /// Absolute overlay over a view's scroll area: measures it, draws the rubber band, and
    /// while a band is active follows the pointer window-wide (element mouse-move handlers
    /// only fire while hovered). Also takes Ctrl+wheel for zoom before the list scrolls.
    pub(super) fn view_overlay(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let weak2 = weak.clone();
        let band_active = self.band.is_some();
        let band_rect = self.band.as_ref().filter(|b| b.dragging).map(|b| {
            let r = normalized(b.origin, b.current);
            Bounds::new(r.origin + self.scroll_offset(), r.size)
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let changed = weak
                            .update(cx, |this, _| {
                                let changed = this.view_bounds != bounds;
                                this.view_bounds = bounds;
                                changed
                            })
                            .unwrap_or(false);
                        // This frame was laid out with the old size (render runs before
                        // prepaint). A notify or refresh issued during the draw is dropped when
                        // the draw finishes, so notify once it is over.
                        if changed {
                            let weak = weak.clone();
                            cx.defer(move |cx| {
                                weak.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                        let _ = window;
                    },
                    move |bounds, _, window, _| {
                        let w = weak2.clone();
                        window.on_mouse_event(move |e: &ScrollWheelEvent, phase, _window, cx| {
                            if phase == DispatchPhase::Capture
                                && e.modifiers.control
                                && bounds.contains(&e.position)
                            {
                                w.update(cx, |this, cx| this.on_wheel_zoom(e, cx)).ok();
                                cx.stop_propagation();
                            }
                        });
                        if band_active {
                            let w = weak2.clone();
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _window, cx| {
                                if phase == DispatchPhase::Bubble {
                                    w.update(cx, |this, cx| this.band_move(e.position, cx)).ok();
                                }
                            });
                            let w = weak2.clone();
                            window.on_mouse_event(move |e: &MouseUpEvent, phase, _window, cx| {
                                if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                                    w.update(cx, |this, cx| this.band_end(cx)).ok();
                                }
                            });
                        }
                    },
                )
                .size_full(),
            )
            .when_some(band_rect, |d, r| {
                d.child(
                    div()
                        .absolute()
                        .left(r.origin.x)
                        .top(r.origin.y)
                        .w(r.size.width)
                        .h(r.size.height)
                        .bg(p.focus.opacity(0.15))
                        .border_1()
                        .border_color(p.focus.opacity(0.8)),
                )
            })
    }

    /// The image standing for `e` at `size` in the chosen icon style: the system theme's file
    /// (when it has one) or a bundled set's icon. None in the line style, which draws the
    /// design's glyphs.
    fn styled_icon(&self, e: &Entry, size: f32, cx: &App) -> Option<ImageSource> {
        let prefs = cx.try_global::<IconPrefs>()?;
        let desktop = cx.try_global::<Desktop>();
        let mime = e.mime.as_deref().unwrap_or(if e.is_dir {
            xx_desktop::mime::DIRECTORY
        } else {
            xx_desktop::mime::OCTET_STREAM
        });
        if prefs.style == IconStyle::System {
            let theme = prefs.theme.as_ref()?;
            return theme
                .lookup_any(&desktop?.mime.icon_names(mime), size.round() as u32)
                .map(ImageSource::from);
        }
        let set = prefs.style.bundled_set()?;
        let name = if e.is_dir {
            prefs
                .special_folders
                .iter()
                .find(|(p, _)| *p == e.path)
                .map_or("folder", |(_, n)| *n)
        } else if let (Some(mime), Some(desktop)) = (e.mime.as_deref(), desktop) {
            kind_icons::pick(&desktop.mime.icon_names(mime))
        } else {
            kind_icons::for_kind(e.kind)
        };
        Some(ImageSource::from(crate::assets::kind_icon(set, name, size)))
    }

    /// Row-sized kind icon (list and column views).
    /// In single-click mode (B14), `glyph` with the selection toggle on its top-left corner:
    /// a round button that selects or deselects the item without opening it. It shows while
    /// the item (an element in [`ITEM_GROUP`]) is hovered, and always on selected items.
    pub(super) fn selectable(
        &self,
        ix: usize,
        glyph: AnyElement,
        icon_size: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !crate::settings::single_click(cx) {
            return glyph;
        }
        let Some(e) = self.listing.entries().get(ix) else {
            return glyph;
        };
        let selected = self.listing.is_selected(&e.path);
        let size = (icon_size * 0.6).clamp(12., 22.);
        let toggle = div()
            .id(("select-toggle", ix))
            .role(gpui::Role::CheckBox)
            .aria_label(format!("Select {}", e.display_name))
            .aria_selected(selected)
            .absolute()
            .top(px(-size * 0.3))
            .left(px(-size * 0.3))
            .size(px(size))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .border_1()
            .when(selected, |d| d.bg(p.accent).border_color(p.accent))
            .when(!selected, |d| {
                d.bg(p.background)
                    .border_color(p.border)
                    .opacity(0.)
                    .group_hover(ITEM_GROUP, |s| s.opacity(1.))
            })
            .child(icon(
                if selected { "check" } else { "plus" },
                size * 0.7,
                if selected { p.accent_text } else { p.text },
            ))
            // The item's own press and click (which would open it) never see this one.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.item_pressed = true;
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                this.toggle_item(ix, window, cx);
            }));
        div()
            .relative()
            .flex_none()
            .child(glyph)
            .child(toggle)
            .into_any_element()
    }

    pub(super) fn small_icon(&self, e: &Entry, size: f32, p: Palette, cx: &App) -> AnyElement {
        let glyph = if let Some(src) = self.styled_icon(e, size, cx) {
            img(src).size(px(size)).flex_none().into_any_element()
        } else {
            let (ic, color) = kind_icon(e.kind, p);
            icon(ic, size, color).into_any_element()
        };
        decorate(glyph, e, size, p)
    }

    /// The icon view's and preview's large glyph: a filled folder, or a page with the
    /// extension label (`design/Main.dc.html`); the system theme's icon when enabled.
    pub(super) fn big_glyph(&self, e: &Entry, at: GlyphSize, p: Palette, cx: &App) -> AnyElement {
        let area = match at {
            GlyphSize::Tile(a) => a,
            GlyphSize::Preview => 112.,
        };
        decorate(self.bare_glyph(e, at, p, cx), e, area, p)
    }

    fn bare_glyph(&self, e: &Entry, at: GlyphSize, p: Palette, cx: &App) -> AnyElement {
        let area = match at {
            GlyphSize::Tile(a) => a,
            GlyphSize::Preview => 112.,
        };
        // A thumbnail replaces the glyph (fitted, aspect kept) once the helper has made one.
        let (thumb_w, thumb_h) = match at {
            GlyphSize::Tile(a) => (a, a),
            GlyphSize::Preview => (PREVIEW_THUMB.0, PREVIEW_THUMB.1),
        };
        // Folders keep their glyph; their preview goes inside it (below).
        if !e.is_dir
            && let Some(path) = crate::thumbnails::get(e, thumb_w.max(thumb_h), cx)
        {
            return img(path)
                .w(px(thumb_w))
                .h(px(thumb_h))
                .flex_none()
                .into_any_element();
        }
        if let Some(src) = self.styled_icon(e, area, cx) {
            return img(src).size(px(area)).flex_none().into_any_element();
        }
        if e.is_dir {
            let (s, line) = match at {
                GlyphSize::Tile(a) => (a * 60. / 64., "folder-line"),
                GlyphSize::Preview => (112., "folder-line-thin"),
            };
            // A folder preview (2×2 of the images inside) sits in the folder's body: on the
            // 24-unit glyph, x 3.5–20.5 and y 8–18.5.
            let inner = crate::thumbnails::get(e, s, cx);
            let unit = s / 24.;
            return div()
                .relative()
                .size(px(s))
                .flex_none()
                .child(icon("folder-filled", s, p.folder_fill))
                .when_some(inner, |d, path| {
                    d.child(
                        img(path)
                            .absolute()
                            .left(px(3.5 * unit))
                            .top(px(8. * unit))
                            .w(px(17. * unit))
                            .h(px(10.5 * unit))
                            .rounded(px(unit))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                })
                .child(icon(line, s, p.folder).absolute().top_0().left_0())
                .into_any_element();
        }
        // (width, height, small radius, folded-corner radius, label size, label padding)
        let (w, h, r, r_tr, label, pad) = match at {
            GlyphSize::Tile(a) => {
                let k = a / 64.;
                (44. * k, 56. * k, 4. * k, 12. * k, (10. * k).max(8.), 6. * k)
            }
            GlyphSize::Preview => (84., 108., 6., 20., 14., 12.),
        };
        let ext = e.extension_label();
        div()
            .w(px(w))
            .h(px(h))
            .flex_none()
            .rounded_tl(px(r))
            .rounded_tr(px(r_tr))
            .rounded_bl(px(r))
            .rounded_br(px(r))
            .bg(p.elevated_surface)
            .border_1()
            .border_color(p.border)
            .flex()
            .items_end()
            .justify_center()
            .pb(px(pad))
            .font_family(MONO)
            .text_size(px(label))
            .line_height(px(label + 2.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(p.text_muted)
            .overflow_hidden()
            .when_some(ext.filter(|_| w >= 30.), |d, ext| d.child(ext))
            .into_any_element()
    }
}

/// Emblems and translucency on an item's icon or thumbnail (B10), as Dolphin draws them: hidden
/// items at half opacity, and a badge in the corner for a symbolic link, a mount point, or an
/// item this user can't open (a lock).
fn decorate(glyph: AnyElement, e: &Entry, size: f32, p: Palette) -> AnyElement {
    static WHO: std::sync::LazyLock<xx_core::entry::Identity> =
        std::sync::LazyLock::new(xx_core::entry::Identity::current);
    let mut emblems = Vec::new();
    if !e.readable_by(&WHO) {
        emblems.push(("lock", "Can't be opened"));
    }
    if e.is_symlink {
        emblems.push(("link", "Link"));
    } else if e.mount_point {
        emblems.push(("drive", "Mount point"));
    }
    if !e.hidden && emblems.is_empty() {
        return glyph;
    }
    // A badge about 40 % of the icon, never too small to read or too big for the tile.
    let badge = (size * 0.42).clamp(10., 28.);
    div()
        .relative()
        .flex_none()
        .when(e.hidden, |d| d.opacity(0.5))
        .child(glyph)
        .children(emblems.into_iter().enumerate().map(|(i, (ic, label))| {
            let corner = div()
                .absolute()
                .bottom(px(-badge * 0.2))
                .size(px(badge))
                .rounded_full()
                .bg(p.background)
                .border_1()
                .border_color(p.border)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(ic, badge * 0.72, p.text))
                .id(gpui::SharedString::from(format!("emblem-{label}")))
                .aria_label(label);
            // The first emblem sits bottom-right; a second one bottom-left.
            if i == 0 {
                corner.right(px(-badge * 0.2))
            } else {
                corner.left(px(-badge * 0.2))
            }
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_matches_the_design_at_1280() {
        // 1280 window − 221 sidebar = 1059 content; − 32 padding = 1027 → 8 columns.
        let g = Grid::new(1059., 64.);
        assert_eq!(g.cols, 8);
        assert!(g.tile_w >= 112.);
        assert_eq!(g.tile_h, 128.);
        let narrow = Grid::new(100., 64.);
        assert_eq!(narrow.cols, 1);
        let big = Grid::new(1059., 256.);
        assert_eq!(big.cols, 3);
    }

    #[test]
    fn grid_hits() {
        let g = Grid::new(1059., 64.);
        let r = |x0: f32, y0: f32, x1: f32, y1: f32| {
            // Grid::hits takes design-space bounds. Other UI tests can change the
            // process-wide scale, so don't feed already scaled pixels to it.
            Bounds::new(
                point(gpui::px(x0), gpui::px(y0)),
                size(gpui::px(x1 - x0), gpui::px(y1 - y0)),
            )
        };
        // A band over the first two tiles of row 0.
        let hits = g.hits(r(20., 20., 16. + g.tile_w + 20., 30.), 20);
        assert_eq!(hits, [0, 1]);
        // In the padding above everything: nothing.
        assert!(g.hits(r(0., 0., 10., 10.), 20).is_empty());
        // Down into row 1, clipped to the item count.
        let tall = g.hits(r(20., 20., 2000., 16. + g.row_h + 10.), 10);
        assert_eq!(tall, (0..10).collect::<Vec<_>>());
    }
}
