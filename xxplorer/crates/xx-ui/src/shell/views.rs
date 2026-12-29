//! What the list and icon views share: measuring the scroll area, the rubber band, Ctrl+wheel
//! zoom, and the kind glyphs (design style or system icon theme).

use crate::scale::px;
use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollWheelEvent, Styled, Window,
    canvas, div, img, point, prelude::*, size,
};
use xx_core::config::{IconSpacing, SelectToggles};
use xx_core::group::Section;
use xx_core::{BandMode, Entry, ViewMode};

use super::{Band, Shell};
use crate::theme::Palette;
use crate::widgets::{badge_icon, icon, kind_icon};
use crate::{Desktop, IconPrefs};
use gpui::ImageSource;
use xx_core::IconStyle;
use xx_desktop::kind_icons;

/// Icon-view geometry (`design/Main.dc.html`: padding 16, `minmax(112px, 1fr)`, gap 8; tile
/// padding 10/6, 64 px icon area, 4 px gaps, 20 px name, 16 px meta).
pub(super) const GRID_PAD: f32 = 16.;
/// List view padding (`padding: 4px 8px` around header and rows; rows follow the header
/// directly, so the row area itself has no top padding).
pub(super) const LIST_PAD_X: f32 = 8.;
pub(super) const LIST_PAD_Y: f32 = 4.;

/// The icon size from which rows show any file's thumbnail: below it only a picture's says
/// more than its type's icon.
pub(super) const ROW_THUMBNAIL: f32 = 48.;

/// A line of an icon's wrapped name (S18). A one-line name keeps the theme's line height.
pub(super) const LABEL_LINE: f32 = 18.;

/// About how high a group's heading is among the tiles.
const HEADING: f32 = 34.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid {
    pub cols: usize,
    pub tile_w: f32,
    pub tile_h: f32,
    /// Between two tiles, and between two rows.
    pub gap: f32,
    /// Row pitch: tile plus the gap below it.
    pub row_h: f32,
    pub icon: f32,
    /// The tile's padding above and below.
    pub pad: f32,
}

/// An icon tile's padding above and below: 10, or 6 when compact (S31).
pub(super) fn tile_pad() -> f32 {
    if crate::theme::compact() { 6. } else { 10. }
}

impl Grid {
    /// Tiles for `icon`-sized icons whose names take up to `lines` lines (S18), with `pad`
    /// above and below (S31), as far apart as `spacing` says (MAC-A14).
    pub fn new(width: f32, icon: f32, lines: u8, pad: f32, spacing: IconSpacing) -> Self {
        // Normal: a 64 px icon has the design's 112 px minimum and 8 px gap.
        let (beside, gap) = match spacing {
            IconSpacing::Close => (24., 2.),
            IconSpacing::Normal => (48., 8.),
            IconSpacing::Wide => (88., 24.),
        };
        let min_tile = icon + beside;
        let avail = (width - 2. * GRID_PAD).max(min_tile);
        let cols = (((avail + gap) / (min_tile + gap)).floor() as usize).max(1);
        let tile_w = (avail - gap * (cols as f32 - 1.)) / cols as f32;
        // The gaps and the size line take 24; a one-line name the design's 20.
        let name = (LABEL_LINE * f32::from(lines.max(1))).max(20.);
        let tile_h = icon + 2. * pad + 24. + name;
        Self {
            cols,
            tile_w,
            tile_h,
            gap,
            row_h: tile_h + gap,
            icon,
            pad,
        }
    }

    /// Item indices whose tiles intersect `r` (content coordinates).
    fn hits(&self, r: Bounds<Pixels>, n: usize) -> Vec<usize> {
        self.hits_with_padding(r, n, GRID_PAD)
    }

    fn hits_with_padding(&self, r: Bounds<Pixels>, n: usize, pad: f32) -> Vec<usize> {
        let (l, t, rr, b) = rect_f32(r);
        let pitch_x = self.tile_w + self.gap;
        let mut out = Vec::new();
        let rows = n.div_ceil(self.cols);
        let first_row = (((t - pad) / self.row_h).floor().max(0.)) as usize;
        let last_row = (((b - pad) / self.row_h).floor().max(0.)) as usize;
        for row in first_row..=last_row.min(rows.saturating_sub(1)) {
            let y0 = pad + row as f32 * self.row_h;
            if b < y0 || t > y0 + self.tile_h {
                continue;
            }
            for col in 0..self.cols {
                let x0 = pad + col as f32 * pitch_x;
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

/// The lines a grouped list or icon view scrolls through (MAC-A14). All are equally high, so a
/// row of tiles takes several and a heading one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Lines {
    pub sections: Vec<Section>,
    cols: usize,
    /// Lines to one row of items.
    pub span: usize,
    pub height: f32,
}

#[derive(Debug, PartialEq)]
pub(super) enum Line {
    /// Of this section.
    Heading(usize),
    /// These items, and how many of the row's lines are above this one.
    Items(std::ops::Range<usize>, usize),
}

impl Lines {
    fn new(sections: Vec<Section>, cols: usize, row_h: f32, span: usize) -> Self {
        Self {
            sections,
            cols,
            span,
            height: row_h / span as f32,
        }
    }

    fn of_section(&self, section: &Section) -> usize {
        1 + section.len.div_ceil(self.cols) * self.span
    }

    pub fn len(&self) -> usize {
        self.sections.iter().map(|s| self.of_section(s)).sum()
    }

    pub fn at(&self, line: usize) -> Line {
        let mut start = 0;
        for (number, section) in self.sections.iter().enumerate() {
            let lines = self.of_section(section);
            if line < start + lines {
                let Some(within) = (line - start).checked_sub(1) else {
                    return Line::Heading(number);
                };
                let first = section.first + within / self.span * self.cols;
                let end = (first + self.cols).min(section.first + section.len);
                return Line::Items(first..end, within % self.span);
            }
            start += lines;
        }
        Line::Items(0..0, 0)
    }

    /// The items on the lines of `range`.
    pub fn place_range(&self, range: &std::ops::Range<usize>) -> std::ops::Range<usize> {
        let items = |line| match self.at(line) {
            Line::Items(row, _) => row,
            Line::Heading(number) => {
                let first = self.sections[number].first;
                first..first
            }
        };
        if range.is_empty() {
            return 0..0;
        }
        items(range.start).start..items(range.end - 1).end
    }

    /// The first line of the row with item `ix`, and its place in that row.
    pub fn place(&self, ix: usize) -> (usize, usize) {
        let mut start = 0;
        for section in &self.sections {
            if ix < section.first + section.len {
                let within = ix.saturating_sub(section.first);
                return (
                    start + 1 + within / self.cols * self.span,
                    within % self.cols,
                );
            }
            start += self.of_section(section);
        }
        (start.saturating_sub(1), 0)
    }

    /// The item `rows` rows further down (or up) in the same column, where there is one.
    fn step(&self, ix: usize, rows: isize) -> usize {
        let (line, col) = self.place(ix);
        let down = rows > 0;
        let mut best = ix;
        let mut left = rows.unsigned_abs();
        let mut line = line as isize;
        while left > 0 {
            line += if down { self.span as isize } else { -1 };
            if line < 0 || line as usize >= self.len() {
                break;
            }
            if let Line::Heading(_) = self.at(line as usize) {
                line += if down { 1 } else { -1 };
                if line < 0 {
                    break;
                }
            }
            let Line::Items(row, above) = self.at(line as usize) else {
                break;
            };
            line -= above as isize;
            best = (row.start + col).min(row.end.saturating_sub(1));
            left -= 1;
        }
        best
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

pub(super) fn image_entry(entry: &Entry) -> bool {
    entry
        .mime
        .as_deref()
        .is_some_and(|mime| mime.starts_with("image/"))
}

impl Shell {
    /// Window point at item `ix` in the list or icon view (for menus opened from the keyboard),
    /// or `None` when it isn't laid out or is scrolled out of view.
    pub(super) fn item_anchor(&self, ix: usize) -> Option<Point<Pixels>> {
        let b = self.view_bounds;
        let off = self.scroll_offset();
        let lines = self.lines();
        let local = match self.settings.mode {
            ViewMode::Icons => {
                let g = self.grid();
                let (top, col) = match &lines {
                    Some(lines) => {
                        let (line, col) = lines.place(ix);
                        (line as f32 * lines.height, col)
                    }
                    None => ((ix / g.cols.max(1)) as f32 * g.row_h, ix % g.cols.max(1)),
                };
                point(
                    px(GRID_PAD + col as f32 * (g.tile_w + g.gap) + g.tile_w * 0.5),
                    px(GRID_PAD + top + g.tile_h * 0.5),
                )
            }
            ViewMode::List => {
                let h = self.row_size().0;
                let row = lines.map_or(ix, |lines| lines.place(ix).0);
                point(px(LIST_PAD_X + 120.), px(row as f32 * h + h * 0.5))
            }
            ViewMode::Gallery => {
                let g = self.gallery_grid();
                let pad = super::gallery_view::STRIP_PAD;
                point(
                    px(pad + g.tile_w * 0.5),
                    px(pad + ix as f32 * g.row_h + g.tile_h * 0.5),
                )
            }
            ViewMode::Columns => return None,
        };
        let p = b.origin + local + off;
        b.contains(&p).then_some(p)
    }

    /// Keep the listing's groups as the view asks for them; a new day moves "Yesterday" on.
    pub(super) fn sync_groups(&mut self, cx: &gpui::App) {
        if !self.listing.facets().is_empty() {
            self.listing.renew_facets(&xx_core::dates::now());
        }
        let by = (self.settings.group)
            .filter(|_| matches!(self.settings.mode, ViewMode::List | ViewMode::Icons));
        if by.is_some() || self.grouped {
            self.grouped = by.is_some();
            let tags = match by {
                Some(xx_core::group::GroupBy::Tags) => crate::tags::order(cx),
                _ => Vec::new(),
            };
            self.listing.set_group(by, &tags, &xx_core::dates::now());
        }
        self.sync_tree(cx);
    }

    /// How the view is laid out while it shows groups.
    pub(super) fn lines(&self) -> Option<Lines> {
        let sections = self.listing.sections();
        if sections.is_empty() {
            return None;
        }
        Some(if self.settings.mode == ViewMode::Icons {
            let g = self.grid();
            let span = (g.row_h / HEADING).round().max(1.) as usize;
            Lines::new(sections, g.cols, g.row_h, span)
        } else {
            Lines::new(sections, 1, self.row_size().0, 1)
        })
    }

    /// The line to scroll to for item `ix` to show, with its heading if that comes next.
    pub(super) fn line_to_show(&self, lines: &Lines, ix: usize) -> usize {
        let (line, _) = lines.place(ix);
        let top = crate::scale::units(-self.scroll_offset().y);
        if line as f32 * lines.height >= top {
            return line + lines.span - 1;
        }
        match line.checked_sub(1).map(|above| (above, lines.at(above))) {
            Some((above, Line::Heading(_))) => above,
            _ => line,
        }
    }

    /// The item `rows` rows from the cursor in a grouped view.
    pub(super) fn row_from_cursor(&self, lines: &Lines, rows: isize) -> usize {
        match self.listing.cursor_index() {
            Some(ix) => lines.step(ix, rows),
            None => 0,
        }
    }

    pub(super) fn group_heading(&self, section: &Section, p: Palette) -> gpui::Stateful<gpui::Div> {
        div()
            .id(("group", section.first))
            .role(gpui::Role::Heading)
            .aria_label(match section.len {
                1 => format!("{}, 1 item", section.label),
                n => format!("{}, {n} items", section.label),
            })
            .w_full()
            .flex()
            .items_end()
            .gap(px(8.))
            .pb(px(4.))
            .text_size(px(p.text_size.0 - 1.))
            .text_color(p.text_muted)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(section.label.clone()),
            )
            .child(div().child(xx_core::entry::format_count(section.len as u64)))
            .child(div().flex_1().mb(px(7.)).h(px(1.)).bg(p.border))
    }

    pub(super) fn grid(&self) -> Grid {
        let w = crate::scale::units(self.view_bounds.size.width);
        // First frame: nothing measured yet; assume the default window minus the sidebar.
        let w = if w > 1. { w } else { 1280. - 221. };
        Grid::new(
            w,
            self.icon_size(),
            crate::settings::icon_label_lines(),
            tile_pad(),
            crate::settings::icon_spacing(),
        )
    }

    pub(super) fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll.0.borrow().base_handle.offset()
    }

    pub(super) fn view_scrollbar(&self, p: Palette) -> impl IntoElement + use<> {
        self.scrollbar
            .overlay(self.scroll.0.borrow().base_handle.clone(), p)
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
        if let Some(lines) = self.lines() {
            return self.grouped_hits(r, &lines);
        }
        match self.settings.mode {
            ViewMode::Icons => self.grid().hits(r, n),
            ViewMode::Gallery => {
                self.gallery_grid()
                    .hits_with_padding(r, n, super::gallery_view::STRIP_PAD)
            }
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

    fn grouped_hits(&self, r: Bounds<Pixels>, lines: &Lines) -> Vec<usize> {
        let icons = self.settings.mode == ViewMode::Icons;
        let (l, t, rr, b) = rect_f32(r);
        let w = crate::scale::units(self.view_bounds.size.width);
        if !icons && (rr < LIST_PAD_X || l > w - LIST_PAD_X) {
            return Vec::new();
        }
        let grid = self.grid();
        let mut hits = Vec::new();
        let mut top = 0.;
        for section in &lines.sections {
            let items = top + lines.height;
            top += lines.of_section(section) as f32 * lines.height;
            if b < items || t > top + GRID_PAD {
                continue;
            }
            let within = if icons {
                let moved = Bounds::new(point(r.origin.x, r.origin.y - gpui::px(items)), r.size);
                grid.hits(moved, section.len)
            } else {
                let row = |y: f32| ((y - items) / lines.height).floor().max(0.) as usize;
                (row(t)..section.len.min(row(b) + 1)).collect()
            };
            hits.extend(within.into_iter().map(|ix| section.first + ix));
        }
        hits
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
                                let changed = this.view_bounds != bounds
                                    || this.view_bounds_mode != this.settings.mode;
                                this.view_bounds = bounds;
                                this.view_bounds_mode = this.settings.mode;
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
            .when(self.settings.mode != ViewMode::List, |d| {
                d.child(self.view_scrollbar(p))
            })
    }

    /// The icon or colour a folder has of its own (V8). A folder on a share isn't asked: the
    /// server may take its time for each.
    fn folder_look(&self, e: &Entry, cx: &App) -> Option<crate::folder_looks::Look> {
        (e.is_dir && !self.on_share)
            .then(|| crate::folder_looks::get(&e.path, e.modified, cx))
            .flatten()
    }

    /// The image standing for `e` at `size` in the chosen icon style: the system theme's file
    /// (when it has one) or a bundled set's icon. None in the line style, which draws the
    /// design's glyphs.
    fn styled_icon(&self, e: &Entry, size: f32, cx: &App) -> Option<ImageSource> {
        let prefs = cx.try_global::<IconPrefs>()?;
        let desktop = cx.try_global::<Desktop>();
        if let Some(look) = self.folder_look(e, cx) {
            let picture = crate::folder_looks::picture(&look, size, cx);
            // One in a colour is drawn by the caller, unless the theme or the set has it.
            if picture.is_some() || look.tint().is_some() {
                return picture;
            }
        }
        if crate::words::MAC {
            let system = prefs.style == IconStyle::System;
            // A folder on a share isn't asked whether it has an icon of its own: the server
            // may take its time for each.
            if (system || !self.on_share)
                && let Some(image) = crate::system_icons::get(e, size, system, self.on_share, cx)
            {
                return Some(ImageSource::from(image));
            }
            if system {
                return None;
            }
        }
        // Until it is drawn, the design's glyph stands there.
        if cfg!(windows) && prefs.style == IconStyle::System {
            return crate::system_icons::get(e, size, true, self.on_share, cx)
                .map(ImageSource::from);
        }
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
        } else if e.is_alias && cfg!(not(windows)) {
            kind_icons::for_kind(e.kind)
        } else if let (Some(mime), Some(desktop)) = (e.mime.as_deref(), desktop) {
            kind_icons::pick(&desktop.mime.icon_names(mime))
        } else {
            kind_icons::for_kind(e.kind)
        };
        Some(ImageSource::from(crate::assets::kind_icon(set, name, size)))
    }

    /// Row-sized kind icon (list and column views).
    /// In single-click mode (B14), or as Settings says (S25), `glyph` with the selection toggle on its top-left corner:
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
        // S25: always, never, or while a single click opens.
        let toggles = crate::settings::general(cx).select_toggles;
        if toggles == SelectToggles::Never
            || toggles == SelectToggles::SingleClick && !crate::settings::single_click(cx)
        {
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
                    .when(toggles == SelectToggles::SingleClick, |d| {
                        d.opacity(0.).group_hover(ITEM_GROUP, |s| s.opacity(1.))
                    })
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

    /// Whether files show what is in them here (S28). Gallery view is about nothing else.
    pub(super) fn shows_thumbnails(&self) -> bool {
        self.settings.thumbnails || self.settings.mode == ViewMode::Gallery
    }

    pub(super) fn small_icon(&self, e: &Entry, size: f32, p: Palette, cx: &App) -> AnyElement {
        let thumbnail = (crate::thumbnails::shows_contents(e)
            && self.shows_thumbnails()
            && (size >= ROW_THUMBNAIL || image_entry(e)))
        .then(|| crate::thumbnails::get(e, size, cx))
        .flatten();
        let glyph = if let Some(path) = thumbnail {
            img(path)
                .size(px(size))
                // Else the layout uses the picture's own shape, and a tall one reaches into
                // the next row.
                .aspect_square()
                .object_fit(gpui::ObjectFit::Contain)
                .flex_none()
                .into_any_element()
        } else if let Some(src) = self.styled_icon(e, size, cx) {
            img(src).size(px(size)).flex_none().into_any_element()
        } else {
            let (ic, color) = kind_icon(e.kind, p);
            let own = self.folder_look(e, cx).and_then(|look| look.tint());
            icon(ic, size, own.unwrap_or(color)).into_any_element()
        };
        decorate(glyph, e, self.git_status(e, cx), size, p, cx)
    }

    /// The icon view's and preview's large glyph: a filled folder, or a page with the
    /// extension label (`design/Main.dc.html`); the system theme's icon when enabled.
    pub(super) fn big_glyph(&self, e: &Entry, at: GlyphSize, p: Palette, cx: &App) -> AnyElement {
        let area = match at {
            GlyphSize::Tile(a) => a,
            GlyphSize::Preview => 112.,
        };
        let git = self.git_status(e, cx);
        decorate(self.bare_glyph(e, at, p, cx), e, git, area, p, cx)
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
        // The preview pane shows one item, which was asked for.
        let thumbnails = matches!(at, GlyphSize::Preview) || self.shows_thumbnails();
        // Folders keep their glyph; their preview goes inside it (below).
        if thumbnails
            && crate::thumbnails::shows_contents(e)
            && let Some(path) = crate::thumbnails::get(e, thumb_w.max(thumb_h), cx)
        {
            let picture = img(path)
                .w(px(thumb_w))
                .h(px(thumb_h))
                // As in `small_icon`: a tall picture would cover the name below it.
                .aspect_ratio(thumb_w / thumb_h)
                .flex_none();
            // S28: what kind of file it is. The bottom corners have the emblems and the top left
            // one the selection's toggle.
            if matches!(at, GlyphSize::Tile(a) if a >= 48.)
                && crate::settings::previews(cx).kind_badge
            {
                let size = (area * 0.3).clamp(16., 40.);
                let badge = match self.styled_icon(e, size, cx) {
                    Some(src) => img(src).size(px(size)).into_any_element(),
                    None => {
                        let (name, color) = kind_icon(e.kind, p);
                        icon(name, size, color).into_any_element()
                    }
                };
                return div()
                    .relative()
                    .flex_none()
                    .child(picture)
                    .child(div().absolute().top_0().right_0().child(badge))
                    .into_any_element();
            }
            return picture.into_any_element();
        }
        if let Some(src) = self.styled_icon(e, area, cx) {
            let icon = img(src).size(px(area)).flex_none();
            // UI-23: a folder's pictures on the front of the icon set's folder, as on the
            // line-drawn one below. Every set's front panel spans about 10–90 % across and
            // 35–88 % down; the preview sits inside it, over the emblem.
            if e.is_dir
                && area >= 48.
                && thumbnails
                // An icon someone chose is what they want to see.
                && self.folder_look(e, cx).is_none_or(|look| look.tint().is_some())
                && let Some(inner) = crate::thumbnails::get(e, area, cx)
            {
                return div()
                    .relative()
                    .size(px(area))
                    .flex_none()
                    .child(icon)
                    .child(
                        img(inner)
                            .absolute()
                            .left(px(area * 0.17))
                            .top(px(area * 0.41))
                            .w(px(area * 0.66))
                            .h(px(area * 0.41))
                            .rounded(px(area * 0.04))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .into_any_element();
            }
            return icon.into_any_element();
        }
        if e.is_dir {
            let (s, line) = match at {
                GlyphSize::Tile(a) => (a * 60. / 64., "folder-line"),
                GlyphSize::Preview => (112., "folder-line-thin"),
            };
            // A folder preview (2×2 of the images inside) sits in the folder's body: on the
            // 24-unit glyph, x 3.5–20.5 and y 8–18.5.
            let inner = thumbnails
                .then(|| crate::thumbnails::get(e, s, cx))
                .flatten();
            let unit = s / 24.;
            let own = self.folder_look(e, cx).and_then(|look| look.tint());
            let (fill, edge) = match own {
                Some(colour) => (colour.opacity(0.35), colour),
                None => (p.folder_fill, p.folder),
            };
            return div()
                .relative()
                .size(px(s))
                .flex_none()
                .child(icon("folder-filled", s, fill))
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
                .child(icon(line, s, edge).absolute().top_0().left_0())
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
            .font_family(crate::theme::mono())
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
/// item this user can't open (a lock); and how it stands with Git (B24), in colour.
fn decorate(
    glyph: AnyElement,
    e: &Entry,
    git: Option<xx_sys::git::GitStatus>,
    size: f32,
    p: Palette,
    cx: &App,
) -> AnyElement {
    use xx_sys::git::GitStatus;
    static WHO: std::sync::LazyLock<xx_core::entry::Identity> =
        std::sync::LazyLock::new(xx_core::entry::Identity::current);
    let mut emblems = Vec::new();
    if !e.readable_by(&WHO) {
        emblems.push(("lock", "Can't be opened", p.text));
    }
    if e.is_alias {
        emblems.push((
            "link",
            crate::words::on_windows("Shortcut", "Alias"),
            p.text,
        ));
    } else if e.is_symlink {
        emblems.push(("link", "Link", p.text));
    } else if e.mount_point {
        emblems.push(("drive", "Mount point", p.text));
    }
    if e.cloud.as_ref().is_some_and(|status| status.shared) {
        emblems.push(("users", "Shared", p.text));
    }
    if let Some(git) = git {
        let (ic, color) = match git {
            GitStatus::Untracked => ("question", p.text_muted),
            GitStatus::Added => ("plus", p.success),
            GitStatus::Modified => ("pencil", p.warning),
            GitStatus::Conflicted => ("exclamation", p.danger),
        };
        emblems.push((ic, git.label(), color));
    }
    emblems.truncate(2);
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
        .children(
            emblems
                .into_iter()
                .enumerate()
                .map(|(i, (ic, label, color))| {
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
                        .child(if ic == "lock" && badge > 14. {
                            // Its two lines run together on the small mark of a list row.
                            badge_icon("lock-badge", badge * 0.72, badge * 0.72, p.dark, cx)
                                .into_any_element()
                        } else {
                            icon(ic, badge * 0.72, color).into_any_element()
                        })
                        .id(gpui::SharedString::from(format!("emblem-{label}")))
                        .aria_label(label);
                    // The first emblem sits bottom-right; a second one bottom-left.
                    if i == 0 {
                        corner.right(px(-badge * 0.2))
                    } else {
                        corner.left(px(-badge * 0.2))
                    }
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(cols: usize, span: usize) -> Lines {
        let section = |first, len| Section {
            label: String::new(),
            first,
            len,
        };
        Lines::new(
            vec![section(0, 5), section(5, 1), section(6, 4)],
            cols,
            100.,
            span,
        )
    }

    #[test]
    fn every_item_of_a_grouped_view_is_where_it_says() {
        for (cols, span) in [(1, 1), (3, 4), (4, 1)] {
            let lines = lines(cols, span);
            let mut seen = Vec::new();
            for line in 0..lines.len() {
                match lines.at(line) {
                    Line::Heading(_) => {}
                    Line::Items(row, above) => {
                        for ix in row.clone() {
                            assert_eq!(lines.place(ix), (line - above, ix - row.start));
                        }
                        if above == 0 {
                            seen.extend(row);
                        }
                    }
                }
            }
            assert_eq!(seen, (0..10).collect::<Vec<_>>());
        }
    }

    #[test]
    fn up_and_down_cross_headings_in_their_column() {
        // Rows: 0 1 2 | 3 4 — 5 — 6 7 8 | 9.
        let lines = lines(3, 4);
        assert_eq!(lines.step(1, 1), 4);
        assert_eq!(lines.step(2, 1), 4, "the last of a shorter row");
        assert_eq!(lines.step(3, 1), 5);
        assert_eq!(lines.step(5, 1), 6);
        assert_eq!(lines.step(9, 1), 9);
        assert_eq!(lines.step(7, -1), 5);
        assert_eq!(lines.step(5, -1), 3);
        assert_eq!(lines.step(1, -1), 1);
        assert_eq!(lines.step(0, 9), 9);
        assert_eq!(lines.step(9, -9), 0);
    }

    #[test]
    fn grid_matches_the_design_at_1280() {
        // 1280 window − 221 sidebar = 1059 content; − 32 padding = 1027 → 8 columns.
        let g = Grid::new(1059., 64., 1, 10., IconSpacing::Normal);
        assert_eq!(g.cols, 8);
        assert!(g.tile_w >= 112.);
        assert_eq!(g.tile_h, 128.);
        let narrow = Grid::new(100., 64., 1, 10., IconSpacing::Normal);
        assert_eq!(narrow.cols, 1);
        let big = Grid::new(1059., 256., 1, 10., IconSpacing::Normal);
        assert_eq!(big.cols, 3);
        // S18: each line a name may take beyond the first makes the tiles taller, not wider.
        let two = Grid::new(1059., 64., 2, 10., IconSpacing::Normal);
        assert_eq!((two.cols, two.tile_w), (g.cols, g.tile_w));
        assert_eq!(two.tile_h, 64. + 44. + 36.);
        assert_eq!(
            Grid::new(1059., 64., 4, 10., IconSpacing::Normal).tile_h,
            64. + 44. + 72.
        );
        assert_eq!(
            Grid::new(1059., 64., 4, 10., IconSpacing::Normal).row_h,
            64. + 44. + 72. + 8.
        );
        // S31: compact tiles are 8 px shorter, and as wide.
        let compact = Grid::new(1059., 64., 1, 6., IconSpacing::Normal);
        assert_eq!((compact.cols, compact.tile_h), (g.cols, 120.));
        // MAC-A14: spacing changes how many fit, not the icons or the names below them.
        let spaced = |spacing| {
            let grid = Grid::new(1059., 64., 1, 10., spacing);
            assert_eq!((grid.icon, grid.tile_h), (g.icon, g.tile_h));
            let used = grid.tile_w * grid.cols as f32 + grid.gap * (grid.cols as f32 - 1.);
            assert!((used - 1027.).abs() < 0.1, "{used}");
            grid.cols
        };
        assert_eq!(spaced(IconSpacing::Close), 11);
        assert_eq!(spaced(IconSpacing::Wide), 5);
    }

    #[test]
    fn grid_hits() {
        let g = Grid::new(1059., 64., 1, 10., IconSpacing::Normal);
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
