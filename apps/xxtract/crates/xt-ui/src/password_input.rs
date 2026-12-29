//! Single-line secret input. Unlike a general text field it has no undo
//! history, clipboard export, or plaintext accessibility/IME value.

use gpui::{
    Bounds, Context, ElementInputHandler, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    IntoElement, KeyDownEvent, MouseButton, Pixels, Point, Render, Role, UTF16Selection, Window,
    canvas, div, prelude::*,
};
use std::ops::Range;
use xt_core::engine::questions::Secret;

use crate::{scale::px, theme::Palette};

pub(crate) struct Changed;
pub(crate) struct Submit;

pub(crate) struct PasswordInput {
    label: &'static str,
    id: &'static str,
    secret: Secret,
    selection: Range<usize>,
    anchor: usize,
    marked: Option<Range<usize>>,
    focus: FocusHandle,
    revealed: bool,
}

impl EventEmitter<Changed> for PasswordInput {}
impl EventEmitter<Submit> for PasswordInput {}

impl PasswordInput {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self::labeled("Password", "password-input", cx)
    }

    pub(crate) fn labeled(label: &'static str, id: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            label,
            id,
            secret: Secret::new(Vec::new()),
            selection: 0..0,
            anchor: 0,
            marked: None,
            focus: cx.focus_handle().tab_stop(true),
            revealed: false,
        }
    }

    fn text(&self) -> &str {
        std::str::from_utf8(self.secret.expose()).expect("password input is UTF-8")
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.secret.expose().is_empty()
    }

    pub(crate) fn secret(&self) -> &Secret {
        &self.secret
    }

    pub(crate) fn take(&mut self, cx: &mut Context<Self>) -> Secret {
        self.selection = 0..0;
        self.anchor = 0;
        self.marked = None;
        self.revealed = false;
        cx.notify();
        std::mem::replace(&mut self.secret, Secret::new(Vec::new()))
    }

    pub(crate) fn revealed(&self) -> bool {
        self.revealed
    }

    pub(crate) fn toggle_reveal(&mut self, cx: &mut Context<Self>) {
        self.revealed = !self.revealed;
        cx.notify();
    }

    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let source = self.secret.expose();
        let mut updated = Vec::with_capacity(source.len() - range.len() + text.len());
        updated.extend_from_slice(&source[..range.start]);
        updated.extend_from_slice(text.as_bytes());
        updated.extend_from_slice(&source[range.end..]);
        self.secret = Secret::new(updated);
        let cursor = range.start + text.len();
        self.selection = cursor..cursor;
        self.anchor = cursor;
        self.marked = None;
        cx.emit(Changed);
        cx.notify();
    }

    fn prev(&self, index: usize) -> usize {
        self.text()[..index]
            .char_indices()
            .next_back()
            .map_or(0, |(start, _)| start)
    }

    fn next(&self, index: usize) -> usize {
        index
            + self.text()[index..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn position(&mut self, index: usize, extend: bool, cx: &mut Context<Self>) {
        if !extend {
            self.anchor = index;
        }
        self.selection = self.anchor.min(index)..self.anchor.max(index);
        self.marked = None;
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let mods = stroke.modifiers;
        let cursor = if self.anchor == self.selection.start {
            self.selection.end
        } else {
            self.selection.start
        };
        if mods.alt || mods.platform {
            return;
        }
        if mods.control {
            match stroke.key.as_str() {
                "a" => {
                    self.anchor = 0;
                    self.position(self.text().len(), true, cx);
                }
                "v" => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|value| value.text()) {
                        let pasted = Secret::new(text.into_bytes());
                        if let Ok(value) = std::str::from_utf8(pasted.expose()) {
                            self.replace(self.selection.clone(), value, cx);
                        }
                    }
                }
                // Never leave a selection in the desktop clipboard.
                "c" | "x" | "z" | "y" => {}
                _ => return,
            }
        } else {
            match stroke.key.as_str() {
                "backspace" | "delete" => {
                    let range = if !self.selection.is_empty() {
                        self.selection.clone()
                    } else if stroke.key == "backspace" {
                        self.prev(cursor)..cursor
                    } else {
                        cursor..self.next(cursor)
                    };
                    self.replace(range, "", cx);
                }
                "left" => {
                    let next = if !mods.shift && !self.selection.is_empty() {
                        self.selection.start
                    } else {
                        self.prev(cursor)
                    };
                    self.position(next, mods.shift, cx);
                }
                "right" => {
                    let next = if !mods.shift && !self.selection.is_empty() {
                        self.selection.end
                    } else {
                        self.next(cursor)
                    };
                    self.position(next, mods.shift, cx);
                }
                "home" => self.position(0, mods.shift, cx),
                "end" => self.position(self.text().len(), mods.shift, cx),
                "enter" if self.marked.is_none() => cx.emit(Submit),
                _ => return,
            }
        }
        cx.stop_propagation();
    }

    fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        utf16_to_byte(self.text(), range.start)..utf16_to_byte(self.text(), range.end)
    }

    fn utf16_range(&self, range: Range<usize>) -> Range<usize> {
        let text = self.text();
        text[..range.start].encode_utf16().count()..text[..range.end].encode_utf16().count()
    }
}

// Platform input uses UTF-16 offsets. Clamp offsets inside a surrogate pair
// to the start of that character, so edits never split UTF-8 bytes.
fn utf16_to_byte(text: &str, target: usize) -> usize {
    let mut offset = 0;
    for (byte, ch) in text.char_indices() {
        offset += ch.len_utf16();
        if offset > target {
            return byte;
        }
    }
    text.len()
}

impl Focusable for PasswordInput {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for PasswordInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf16_range(self.byte_range(range));
        let masked = "•".repeat(range.len());
        *adjusted = Some(range);
        Some(masked)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range(self.selection.clone()),
            reversed: self.anchor == self.selection.end,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.byte_range(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        self.replace(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.byte_range(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone());
        let start = range.start;
        self.replace(range, text, cx);
        self.marked = (!text.is_empty()).then_some(start..start + text.len());
        if let Some(selected) = selected {
            self.selection = start + utf16_to_byte(text, selected.start)
                ..start + utf16_to_byte(text, selected.end);
            self.anchor = self.selection.start;
        }
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for PasswordInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let id = self.id;
        let input = cx.entity();
        let text = self.text();
        let display = |segment: &str| {
            if self.revealed {
                xt_core::fmt::label(segment)
            } else {
                "•".repeat(segment.chars().count())
            }
        };
        let before = display(&text[..self.selection.start]);
        let selected = display(&text[self.selection.clone()]);
        let after = display(&text[self.selection.end..]);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(12.))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(self.label),
            )
            .child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(Role::PasswordInput)
                    .aria_label(self.label)
                    .track_focus(&focus)
                    .relative()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .px(px(8.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .bg(p.bg_panel)
                    .border_1()
                    .border_color(if focused { p.accent } else { p.border_control })
                    .rounded(px(p.radius_control))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, w, cx| {
                            w.focus(&this.focus, cx);
                            this.position(this.text().len(), false, cx);
                        }),
                    )
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(before)
                    .when(!selected.is_empty(), |d| {
                        d.child(div().when(focused, |d| d.bg(p.accent_tint)).child(selected))
                    })
                    .when(focused && self.selection.is_empty(), |d| {
                        d.child(div().w(px(1.)).h(px(14.)).bg(p.accent))
                    })
                    .child(after)
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, (), window, cx| {
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(bounds, input.clone()),
                                    cx,
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
    }
}
