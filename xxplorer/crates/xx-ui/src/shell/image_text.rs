//! Selecting and copying the text in a picture, in Quick Look (MAC-Q7).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Bounds, ClipboardItem, Context, CursorStyle, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Styled, Task, canvas, div,
    prelude::*, relative,
};
use xx_core::Entry;
use xx_core::image_text::{Page, Place, Selection};

use super::Shell;
use super::preview::{Version, version};
use crate::scale::px;
use crate::theme::Palette;

/// Going through photos with the arrows reads none of them.
const PAUSE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct ImageText {
    of: Option<Version>,
    page: Option<Arc<Page>>,
    selected: Option<Selection>,
    dragging: bool,
    from: Option<usize>,
    /// Where the picture is in the window.
    area: Rc<Cell<Bounds<Pixels>>>,
    reading: Option<Task<()>>,
}

impl ImageText {
    fn page(&self, e: &Entry) -> Option<&Arc<Page>> {
        self.page
            .as_ref()
            .filter(|_| self.of.as_ref() == Some(&version(e)))
    }

    fn spot(&self, at: Point<Pixels>) -> (f32, f32) {
        let area = self.area.get();
        let at = at - area.origin;
        (
            at.x / area.size.width.max(gpui::px(1.)),
            at.y / area.size.height.max(gpui::px(1.)),
        )
    }
}

impl Shell {
    /// Have the picture in Quick Look read, once it has been there for a moment.
    pub(super) fn sync_image_text(&mut self, cx: &mut Context<Self>) {
        if self.preview.quick_look.is_none() {
            self.preview.text = ImageText::default();
            return;
        }
        let Some(e) = self.preview_target() else {
            return;
        };
        let of = version(&e);
        if self.preview.text.of.as_ref() == Some(&of) {
            return;
        }
        self.preview.text = ImageText {
            of: Some(of),
            ..ImageText::default()
        };
        let picture = e.is_regular_file()
            && !e.online_only
            && e.mime
                .as_deref()
                .is_some_and(|mime| mime.starts_with("image/"));
        if !picture {
            return;
        }
        let path = e.path;
        self.preview.text.reading = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let page = cx.background_spawn(async move {
                let _local = xx_core::cloud::no_downloads();
                xx_sys::image_text::read(&path)
            });
            let page = page.await;
            // Another picture would have dropped this task.
            let _ = this.update(cx, |this, cx| {
                this.preview.text.page = page.map(Arc::new);
                cx.notify();
            });
        }));
    }

    /// What lies over a picture drawn in `width` × `height`: the marks, and the mouse.
    pub(super) fn image_text_overlay(
        &self,
        e: &Entry,
        (width, height): (f32, f32),
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = &self.preview.text;
        let page = state.page(e)?;
        let (iw, ih) = (page.size.0 as f32, page.size.1 as f32);
        let scale = (width / iw).min(height / ih);
        let (w, h) = (iw * scale, ih * scale);
        let at = |place: Place| {
            div()
                .absolute()
                .left(relative(place.x))
                .top(relative(place.y))
                .w(relative(place.w))
                .h(relative(place.h))
        };
        let marks = state.selected.map(|selected| page.marks(selected));
        let area = state.area.clone();
        let overlay = div()
            .id("quick-look-text-in-image")
            .absolute()
            .left(px((width - w) / 2.))
            .top(px((height - h) / 2.))
            .w(px(w))
            .h(px(h))
            .child(
                canvas(move |bounds, _, _| area.set(bounds), |_, (), _, _| ())
                    .absolute()
                    .size_full(),
            )
            .children(page.lines().into_iter().enumerate().map(|(ix, place)| {
                at(place)
                    .id(("image-text-line", ix))
                    .cursor(CursorStyle::IBeam)
            }))
            .children((marks.into_iter().flatten()).map(|place| {
                at(place)
                    .rounded(p.corner(2.))
                    .bg(p.selection.opacity(0.35))
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    let state = &mut this.preview.text;
                    let Some(page) = state.page.clone() else {
                        return;
                    };
                    let (x, y) = state.spot(ev.position);
                    let on_text = page.lines().iter().any(|line| line.holds(x, y));
                    let word = page.nearest(x, y).filter(|_| on_text);
                    state.dragging = word.is_some();
                    // A click alone selects nothing; twice selects a word.
                    state.selected = word.filter(|_| ev.click_count > 1).map(|ix| (ix, ix));
                    state.from = word;
                    if word.is_some() {
                        cx.stop_propagation();
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let state = &mut this.preview.text;
                if !state.dragging {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    state.dragging = false;
                    return;
                }
                cx.stop_propagation();
                let (x, y) = state.spot(ev.position);
                let to = state.page.as_ref().and_then(|page| page.nearest(x, y));
                let selected = state.from.zip(to);
                if state.selected != selected {
                    state.selected = selected;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.preview.text.dragging = false),
            );
        Some(overlay.into_any_element())
    }

    /// There is text to copy in `e`: all of it, or a part that is selected.
    pub(super) fn image_text_button(&self, e: &Entry) -> Option<&'static str> {
        self.preview.text.page(e)?;
        Some(match self.preview.text.selected {
            Some(_) => "Copy Selected Text",
            None => "Copy Text",
        })
    }

    pub(super) fn select_image_text(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = &self.preview.text.page {
            self.preview.text.selected = Some((0, page.words.len() - 1));
            cx.notify();
        }
    }

    /// Copy what is selected, or with `all` everything if nothing is. False: there is nothing.
    pub(super) fn copy_image_text(&mut self, all: bool, cx: &mut Context<Self>) -> bool {
        let state = &self.preview.text;
        let Some(page) = &state.page else {
            return false;
        };
        let everything = all.then(|| (0, page.words.len() - 1));
        let Some(part) = state.selected.or(everything) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(page.text(part)));
        self.status_confirm("Copied the text".into(), cx);
        true
    }
}
