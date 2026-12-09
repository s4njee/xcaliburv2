//! Blackbird's small element builders. The colour-only ones ([`icon`], [`top_bar`],
//! [`inset_bar`]) serve every theme; the rest paint from the [`Palette`] global.

use crate::{scale::px, theme::Palette};
use gpui::{
    App, BoxShadow, Div, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Rgba, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Svg,
    Window, div, point, prelude::*, svg,
};

/// Mouse-down handler that keeps the click from reaching a header's window-drag handler.
pub fn stop(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// An icon from the app's assets, `icons/<name>.svg`.
pub fn icon(name: &str, size: f32, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// Attach the hint to the control's existing identity. The pinned mkit
/// Tooltip creates a new wrapper ID per render, which loses keyboard focus.
pub fn tip(label: impl Into<SharedString>, child: Stateful<Div>) -> Stateful<Div> {
    let label = label.into();
    child.tooltip(move |_, cx| cx.new(|_| Hint::new(label.clone(), "", None)).into())
}

pub fn command_tip(
    label: SharedString,
    shortcut: &'static str,
    reason: Option<String>,
    child: Stateful<Div>,
) -> Stateful<Div> {
    child.tooltip(move |_, cx| {
        cx.new(|_| Hint::new(label.clone(), shortcut, reason.clone()))
            .into()
    })
}

struct Hint {
    label: SharedString,
    shortcut: Option<mkit::key_hint::KeyChord>,
    reason: Option<String>,
}

impl Hint {
    fn new(label: SharedString, shortcut: &str, reason: Option<String>) -> Self {
        Self {
            label,
            shortcut: mkit::key_hint::KeyChord::parse(shortcut),
            reason,
        }
    }
}

impl gpui::Render for Hint {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        div()
            .px(px(p.space_8))
            .py(px(p.space_4))
            .rounded(px(p.radius_control))
            .border_1()
            .border_color(p.border_strong)
            .bg(p.bg_elevated)
            .text_size(px(11.))
            .text_color(p.text_body)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .child(self.label.clone())
                    .when_some(self.shortcut.clone(), |d, chord| {
                        d.child(
                            div()
                                .text_color(p.text_dim)
                                .child(mkit::key_hint::KeyHint::new(chord).inline()),
                        )
                    }),
            )
            .when_some(self.reason.clone(), |d, reason| {
                d.child(div().text_color(p.text_secondary).child(reason))
            })
    }
}

pub fn focusable_button(
    el: Stateful<Div>,
    name: impl Into<SharedString>,
    p: Palette,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    el.role(Role::Button)
        .aria_label(name)
        .focusable()
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(move |style| style.border_2().border_color(p.accent))
        .on_click(move |_, window, cx| action(window, cx))
}

pub fn unavailable(
    el: Stateful<Div>,
    name: &'static str,
    reason: &'static str,
) -> impl IntoElement {
    tip(
        format!("{name} — {reason}"),
        el.role(Role::Button)
            .aria_label(name)
            .aria_description(reason)
            .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
    )
}

pub fn icon_button(id: &'static str, glyph: &str, native: bool, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .w(px(if native { 34. } else { 28. }))
        .h(px(if native { 30. } else { 26. }))
        .rounded(px(if native {
            p.radius_native
        } else {
            p.radius_control
        }))
        .border_1()
        .border_color(if native {
            p.bg_control_selected
        } else {
            p.border_default
        })
        .when(native, |d| d.bg(p.bg_control))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(
            glyph,
            13.,
            if native { p.text_body } else { p.text_muted },
        ))
}

pub fn window_control(
    id: &'static str,
    label: &'static str,
    glyph: &str,
    p: Palette,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    tip(
        label,
        focusable_button(
            icon_button(id, glyph, false, p).hover(move |s| s.bg(p.bg_control)),
            label,
            p,
            action,
        ),
    )
}

pub fn section_label(text: &'static str, p: Palette) -> impl IntoElement {
    div()
        .text_size(px(10.))
        .text_color(p.text_dim)
        .px(px(8.))
        .pb(px(p.space_6))
        .child(text.to_uppercase())
}

pub fn empty_state(text: &'static str, p: Palette) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(p.space_8))
        .child(icon("archive", 24., p.text_dim))
        .child(
            div()
                .text_color(p.text_primary)
                .text_size(px(16.))
                .child(text),
        )
}

/// A 2 px rule along an element's top edge (an active tab).
pub fn top_bar(color: impl Into<Hsla>) -> BoxShadow {
    selection_bar(color.into(), point(px(0.), px(2.)))
}

/// A 2 px rule along an element's left edge (a selected or active row).
pub fn inset_bar(color: impl Into<Hsla>) -> BoxShadow {
    selection_bar(color.into(), point(px(2.), px(0.)))
}

fn selection_bar(color: Hsla, offset: gpui::Point<gpui::Pixels>) -> BoxShadow {
    BoxShadow {
        color,
        offset,
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

/// A Blackbird sidebar row. The parent adds activation and focus for available rows.
pub fn sidebar_row(
    id: &'static str,
    label: &'static str,
    count: Option<&'static str>,
    swatch: Option<Rgba>,
    current: bool,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(|| id.into())
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(current)
        .h(px(p.h_row_compact))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(p.space_8))
        .px(px(p.space_12))
        .pl(px(p.space_12 + 2.))
        .text_size(px(12.5))
        .text_color(p.text_secondary)
        .when(current, |d| {
            d.bg(p.accent_tint)
                .text_color(p.text_primary)
                .shadow(vec![inset_bar(p.accent)])
        })
        .when_some(swatch, |d, color| {
            d.child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded(px(p.radius_chip))
                    .bg(color),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(label),
        )
        .when_some(count, |d, value| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(p.text_dim)
                    .child(value),
            )
        })
}
