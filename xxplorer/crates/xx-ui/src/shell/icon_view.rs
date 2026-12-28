//! Icon view (plan §3.2): a `uniform_list` of tile rows, 112 px minimum tiles that stretch to
//! fill the width, as CSS `repeat(auto-fill, minmax(112px, 1fr))` does in the design.

use crate::scale::px;
use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, ElementId, FontWeight, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, prelude::*, uniform_list,
};

use super::gestures::up_and_down;
use super::views::{GRID_PAD, GlyphSize, Grid, LABEL_LINE, Line, Lines};
use super::{Shell, ViewMode};
use crate::theme::Palette;

impl Shell {
    pub(super) fn render_icon_view(
        &self,
        p: Palette,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let g = self.grid();
        let rows = self.listing.len().div_ceil(g.cols);
        let lines = self.lines();
        let list = uniform_list(
            "tiles",
            lines.as_ref().map_or(rows, Lines::len),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                if let Some(lines) = &lines {
                    return this.render_tile_lines(lines, range, g, p, cx);
                }
                this.cloud.on_screen = range.start * g.cols..range.end * g.cols;
                // One screen of lookahead below what's visible (plan §6.3 scheduling).
                let ahead = range.end..(range.end + range.len()).min(rows);
                let start = ahead.start * g.cols;
                let end = (ahead.end * g.cols).min(this.listing.len());
                let ahead = start.min(end)..end;
                for e in this.listing.entries()[ahead]
                    .iter()
                    .filter(|_| this.shows_thumbnails())
                {
                    crate::thumbnails::prefetch(e, g.icon, cx);
                }
                range
                    .map(|row| {
                        let start = row * g.cols;
                        let end = (start + g.cols).min(this.listing.len());
                        this.render_tile_row(start..end, g, p, cx)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .map(up_and_down)
        .size_full()
        .px(px(GRID_PAD))
        .py(px(GRID_PAD));
        div()
            .id("icon-area")
            .role(Role::ListBox)
            .a11y_synthetic_children(|builder| builder.parent_node().set_multiselectable())
            .aria_label(super::folder_label(&self.location))
            .relative()
            .flex_1()
            .min_h_0()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::view_mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| this.band_end(cx)),
            )
            .child(list)
            .child(self.view_overlay(p, cx))
            .into_any_element()
    }

    pub(super) fn render_tile_row(
        &self,
        items: std::ops::Range<usize>,
        g: Grid,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut r = div()
            .w_full()
            .h(px(g.row_h))
            .flex()
            .items_start()
            .gap(px(g.gap));
        for ix in items {
            r = r.child(self.render_tile(ix, g, p, cx));
        }
        r
    }

    /// The lines of a grouped view. A row of tiles spans several: the first of them that is on
    /// screen draws it.
    fn render_tile_lines(
        &mut self,
        lines: &Lines,
        range: std::ops::Range<usize>,
        g: Grid,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let shown = lines.place_range(&range);
        let ahead = shown.end..(shown.end + shown.len()).min(self.listing.len());
        for e in (self.listing.entries()[ahead].iter()).filter(|_| self.shows_thumbnails()) {
            crate::thumbnails::prefetch(e, g.icon, cx);
        }
        self.cloud.on_screen = shown;
        let first = range.start;
        range
            .map(|line| match lines.at(line) {
                Line::Heading(number) => self
                    .group_heading(&lines.sections[number], p)
                    .h(px(lines.height))
                    .into_any_element(),
                Line::Items(row, above) => div()
                    .relative()
                    .w_full()
                    .h(px(lines.height))
                    .when(above == 0 || line == first, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(px(-(above as f32) * lines.height))
                                .child(self.render_tile_row(row, g, p, cx)),
                        )
                    })
                    .into_any_element(),
            })
            .collect()
    }

    fn render_tile(&self, ix: usize, g: Grid, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.listing.entries()[ix];
        let selected = self.listing.is_selected(&e.path);
        let ring = BoxShadow {
            color: p.selection_ring,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(1.),
            inset: true,
        };
        // Single-click mode: a click opens, with the pointing hand and a selection toggle (B14).
        let gallery = self.settings.mode == ViewMode::Gallery;
        let single = !gallery && crate::settings::single_click(cx);
        let glyph = self.big_glyph(e, GlyphSize::Tile(g.icon), p, cx);
        let glyph = if gallery {
            glyph
        } else {
            self.selectable(ix, glyph, g.icon, p, cx)
        };
        let e = &self.listing.entries()[ix];
        let renaming = self.is_renaming(&e.path);
        // S18: names wrap to the chosen lines; the focused item, selected, shows all of its
        // name, over the tiles below.
        let lines = if gallery {
            1
        } else {
            crate::settings::icon_label_lines()
        };
        let expand = !gallery && !renaming && selected && self.listing.is_cursor(&e.path);
        let label = |clamp: Option<u8>| {
            let pill = div()
                .max_w(px(g.tile_w))
                .flex_none()
                .px(px(6.))
                .rounded(p.corner(4.))
                .overflow_hidden()
                .when(selected, |d| {
                    d.bg(p.text)
                        .text_color(p.surface)
                        .font_weight(FontWeight::MEDIUM)
                });
            match clamp {
                Some(1) => pill.child(super::centered_name_line(e, cx)),
                Some(lines) => pill.child(
                    div()
                        .text_center()
                        .line_height(px(LABEL_LINE))
                        .line_clamp(usize::from(lines))
                        .text_ellipsis()
                        .child(super::shown_name(e, cx)),
                ),
                None => pill.child(
                    div()
                        .text_center()
                        .when(lines > 1, |d| d.line_height(px(LABEL_LINE)))
                        .child(super::shown_name(e, cx)),
                ),
            }
        };
        let shown = (!renaming).then(|| label(Some(lines)));
        let full = expand.then(|| label(None));
        let tile = div()
            .id(ElementId::Path(e.path.as_path().into()))
            .role(Role::ListBoxOption)
            .aria_label(SharedString::from(e.display_name.clone()))
            .aria_selected(selected)
            .when(self.listing.is_cursor(&e.path), |d| {
                d.aria_active_descendant()
            })
            .w(px(g.tile_w))
            .h(px(g.tile_h))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(if gallery { 2. } else { 4. }))
            .px(px(6.))
            .py(px(g.pad))
            .when(gallery, |d| {
                d.relative().text_size(px(11.)).line_height(px(16.))
            })
            .rounded(p.corner(6.))
            .group(super::views::ITEM_GROUP)
            .when(single, |d| d.cursor_pointer())
            .when(!single, |d| d.cursor_default())
            .text_color(if selected { p.text } else { p.name })
            .when(selected, |d| d.bg(p.muted).shadow(vec![ring]))
            .when(!selected, |d| d.hover(|s| s.bg(p.row_hover)))
            // UI-25: just appeared or changed; under the tile's contents.
            .when_some(self.fresh_glow(&e.path, p.corner(6.), p, cx), |d, glow| {
                d.relative().child(glow)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, _| this.item_pressed = true),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.click_item(ix, e, window, cx)
            }))
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.item_hovered(ix, *hovered, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| this.middle_open(ix, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(Some(ix), e.position, window, cx)
                }),
            )
            .child(
                div()
                    .h(px(g.icon))
                    .w_full()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(glyph),
            )
            .when_some(
                self.is_renaming(&e.path)
                    .then(|| self.inline_rename_editor(cx))
                    .flatten(),
                |tile, editor| tile.child(div().w(px(g.tile_w)).flex().child(editor)),
            )
            // The design's label is `max-width: 100%` plus padding in content-box, so it may use
            // the tile's padding too: the full tile width.
            .children(shown)
            // Drawn after everything else, so the next row doesn't cover it; it takes the clicks
            // on it, rather than the tile it lies over.
            .when_some(full, |tile, full| {
                tile.relative().child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .left_0()
                            .w(px(g.tile_w))
                            .top(px(g.pad + g.icon + 4.))
                            .flex()
                            .justify_center()
                            .occlude()
                            .child(full),
                    )
                    .with_priority(1),
                )
            })
            // The strip has no room for the size, which is under the preview.
            .child(if gallery {
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .children(crate::tags::dots(&e.tags, 9., p.background))
                    .children(super::cloud::badge(e, p, cx))
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(p.text_muted)
                    .whitespace_nowrap()
                    .children(super::cloud::badge(e, p, cx))
                    .children(crate::tags::dots(&e.tags, 10., p.background))
                    .child(e.meta())
                    .children(self.progress_bar(e, 32., p))
            });
        let tile = self.entry_drag(tile, &e.path, e.is_dir, cx);
        if super::browsable_folder(e) {
            Self::folder_drop(
                Self::spring_target(tile, e.path.clone(), cx),
                e.path.clone(),
                cx,
            )
        } else {
            tile
        }
        .into_any_element()
    }
}
