//! Icon view (plan §3.2): a `uniform_list` of tile rows, 112 px minimum tiles that stretch to
//! fill the width, as CSS `repeat(auto-fill, minmax(112px, 1fr))` does in the design.

use crate::scale::px;
use gpui::{
    AnyElement, BoxShadow, ClickEvent, Context, ElementId, FontWeight, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, prelude::*, uniform_list,
};

use super::Shell;
use super::views::{GRID_GAP, GRID_PAD, GlyphSize, Grid};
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
        let list = uniform_list(
            "tiles",
            rows,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                // One screen of lookahead below what's visible (plan §6.3 scheduling).
                let ahead = range.end..(range.end + range.len()).min(rows);
                let start = ahead.start * g.cols;
                let end = (ahead.end * g.cols).min(this.listing.len());
                for e in &this.listing.entries()[start.min(end)..end] {
                    crate::thumbnails::prefetch(e, g.icon, cx);
                }
                range
                    .map(|row| this.render_tile_row(row, g, p, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .px(px(GRID_PAD))
        .py(px(GRID_PAD));
        div()
            .id("icon-area")
            .role(Role::ListBox)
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

    fn render_tile_row(
        &self,
        row: usize,
        g: Grid,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let start = row * g.cols;
        let end = (start + g.cols).min(self.listing.len());
        let mut r = div()
            .w_full()
            .h(px(g.row_h))
            .flex()
            .items_start()
            .gap(px(GRID_GAP));
        for ix in start..end {
            r = r.child(self.render_tile(ix, g, p, cx));
        }
        r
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
        let single = crate::settings::single_click(cx);
        let glyph = self.big_glyph(e, GlyphSize::Tile(g.icon), p, cx);
        let glyph = self.selectable(ix, glyph, g.icon, p, cx);
        let e = &self.listing.entries()[ix];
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
            .gap(px(4.))
            .px(px(6.))
            .py(px(10.))
            .rounded(px(6.))
            .group(super::views::ITEM_GROUP)
            .when(single, |d| d.cursor_pointer())
            .when(!single, |d| d.cursor_default())
            .when(selected, |d| d.bg(p.muted).shadow(vec![ring]))
            .when(!selected, |d| d.hover(|s| s.bg(p.muted.opacity(0.5))))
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
            .when(!self.is_renaming(&e.path), |tile| {
                tile.child(
                    // The design's label is `max-width: 100%` plus padding in content-box, so it may
                    // use the tile's padding too: the full tile width.
                    div()
                        .max_w(px(g.tile_w))
                        .flex_none()
                        .px(px(6.))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(selected, |d| {
                            d.bg(p.text)
                                .text_color(p.surface)
                                .font_weight(FontWeight::MEDIUM)
                        })
                        .child(super::shown_name(e, cx)),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(p.text_muted)
                    .whitespace_nowrap()
                    .child(e.meta()),
            );
        let tile = self.entry_drag(tile, &e.path, e.is_dir, cx);
        if e.is_dir {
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
