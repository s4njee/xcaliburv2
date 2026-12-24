//! File tooltips (backlog B15), as in Dolphin: hold the pointer on an item for [`DELAY`] and a
//! card shows its preview (the thumbnail or icon), name, kind and size, modified time, and the
//! inspector's extra rows (image dimensions, media duration and codecs). It never shows while
//! dragging, typing, renaming, banding, or with a menu or dialog open, and a key press, a click,
//! a scroll or leaving the item hides it.

use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use gpui::{
    AnyElement, AppContext, Context, FontWeight, IntoElement, ParentElement, Pixels, Point, Styled,
    Window, anchored, deferred, div, point,
};
use xx_core::fs::format_modified;

use super::Shell;
use super::views::GlyphSize;
use crate::scale::px;
use crate::theme::Palette;

/// How long the pointer rests on an item before its tooltip shows.
pub(super) const DELAY: Duration = Duration::from_millis(700);
/// Typing within this long keeps tooltips away (type-ahead moves the selection under it).
const AFTER_TYPING: Duration = Duration::from_secs(1);
/// The card's width in design units.
const WIDTH: f32 = 280.;

#[derive(Default)]
pub(super) struct ItemTip {
    /// Bumped on every hover change, so a timer that fires late knows it is stale.
    generation: u64,
    /// The item the pointer rests on, with where it entered.
    hovered: Option<(usize, Point<Pixels>)>,
    shown: Option<Shown>,
}

/// A file version: its path and modification time in seconds.
type Version = (PathBuf, i64);
/// The inspector's extra rows: (label, value).
type Rows = Vec<(&'static str, String)>;

struct Shown {
    path: PathBuf,
    at: Point<Pixels>,
    /// The inspector's extra rows, once loaded: (path, mtime) they describe, rows.
    details: Option<(Version, Rows)>,
}

fn version(e: &xx_core::Entry) -> Version {
    let mtime = e
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (e.path.clone(), mtime)
}

impl Shell {
    /// The pointer entered or left the item at `ix` (a list row, icon tile or column row).
    pub(super) fn item_hovered(
        &mut self,
        ix: usize,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tip = &mut self.item_tip;
        tip.generation += 1;
        if !hovered {
            if tip.hovered.is_some_and(|(i, _)| i == ix) {
                tip.hovered = None;
                self.hide_item_tip(cx);
            }
            return;
        }
        tip.hovered = Some((ix, window.mouse_position()));
        if tip.shown.take().is_some() {
            cx.notify();
        }
        let generation = tip.generation;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if this.item_tip.generation == generation {
                    this.show_item_tip(cx);
                }
            });
        })
        .detach();
    }

    /// Whether a tooltip may show now.
    fn tip_allowed(&self, cx: &Context<Self>) -> bool {
        // Not limited to the active window (GTK shows them there too; Qt doesn't): hover
        // only reaches a window under the pointer anyway.
        crate::settings::tooltips(cx)
            && !cx.has_active_drag()
            && self.menu.is_none()
            && self.band.is_none()
            && self.renaming.is_none()
            && self.file_prompt.is_none()
            && self.properties.is_none()
            && self.archive_prompt.is_none()
            && self.preview.quick_look.is_none()
            && self.typeahead.1.elapsed() > AFTER_TYPING
    }

    fn show_item_tip(&mut self, cx: &mut Context<Self>) {
        let Some((ix, at)) = self.item_tip.hovered else {
            return;
        };
        let Some(e) = self.listing.entries().get(ix).cloned() else {
            return;
        };
        if !self.tip_allowed(cx) {
            return;
        }
        let key = version(&e);
        self.item_tip.shown = Some(Shown {
            path: e.path.clone(),
            at,
            details: None,
        });
        cx.notify();
        let (path, is_dir) = (e.path.clone(), e.is_dir);
        let media = super::preview::is_media(e.mime.as_deref());
        let task =
            cx.background_spawn(async move { super::preview::item_details(&path, is_dir, media) });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(shown) = this.item_tip.shown.as_mut()
                    && shown.path == key.0
                {
                    shown.details = Some((key, rows));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Hide the tooltip (a key press, a click, a scroll, leaving the item).
    pub(super) fn hide_item_tip(&mut self, cx: &mut Context<Self>) {
        self.item_tip.generation += 1;
        if self.item_tip.shown.take().is_some() {
            cx.notify();
        }
    }

    /// The tooltip card, near where the pointer entered the item.
    pub(super) fn render_item_tip(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.item_tip.shown.as_ref()?;
        if !self.tip_allowed(cx) {
            return None;
        }
        let e = self
            .listing
            .entries()
            .iter()
            .find(|e| e.path == shown.path)?
            .clone();
        let kind = e
            .type_name
            .clone()
            .unwrap_or_else(|| if e.is_dir { "Folder" } else { "File" }.into());
        let details = shown
            .details
            .as_ref()
            .filter(|(key, _)| *key == version(&e))
            .map(|(_, rows)| rows.clone())
            .unwrap_or_default();
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_color(p.text_muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(value),
                )
        };
        let card = div()
            .w(px(WIDTH))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(p.corner(8.))
            .border_1()
            .border_color(p.border)
            .bg(p.elevated_surface)
            .shadow_lg()
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(p.text)
            .child(
                div()
                    .w_full()
                    .max_h(px(160.))
                    .flex()
                    .justify_center()
                    .overflow_hidden()
                    .child(self.big_glyph(&e, GlyphSize::Preview, p, cx)),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_normal()
                    .child(e.display_name.clone()),
            )
            .child(
                div()
                    .text_color(p.text_muted)
                    .child(format!("{kind} · {}", e.meta())),
            )
            .child(row("Modified", format_modified(e.modified)))
            .children(super::cloud::detail(&e).map(|(label, value)| row(label, value)))
            .children(details.into_iter().map(|(label, value)| row(label, value)));
        // Below and right of the pointer, kept inside the window; it takes no pointer input,
        // so it never steals the hover from the item beneath.
        let at = shown.at + point(px(14.), px(20.));
        Some(
            deferred(
                crate::image_lru::within(cx)
                    .child(anchored().position(at).snap_to_window().child(card)),
            )
            .with_priority(mkit::core::overlay::layer::TOOLTIP)
            .into_any_element(),
        )
    }
}
