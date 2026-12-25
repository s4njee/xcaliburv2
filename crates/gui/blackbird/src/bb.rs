//! Blackbird's components: buttons, chips, progress bars, status dots and stat cards, with
//! the metrics of xxtract's `design/theme/bundle.css`.

use crate::{scale::px, theme::Palette};
use gpui::{
    Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, prelude::*, relative,
};

#[derive(Clone, Copy)]
pub enum Button {
    Default,
    Primary,
    Danger,
    Ghost,
    Disabled,
}

pub fn button(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    variant: Button,
    large: bool,
    p: Palette,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let text: SharedString = text.into();
    let (fill, border, fg, hovered) = match variant {
        Button::Default => (
            Some(p.bg_control),
            p.border_control,
            p.text_body,
            p.bg_control_active,
        ),
        Button::Primary => (Some(p.accent), p.accent, p.on_accent, p.accent_text),
        Button::Danger => (
            Some(p.bg_control),
            p.border_control,
            p.status_error,
            p.bg_control_active,
        ),
        Button::Ghost => (
            None,
            p.border_control,
            p.text_secondary,
            p.bg_control_active,
        ),
        Button::Disabled => (
            Some(p.bg_control),
            p.border_default,
            p.text_ghost,
            p.bg_control,
        ),
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Button)
        .aria_label(text.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(if large { p.h_header } else { p.h_control }))
        .px(px(if large { p.space_14 } else { 9. }))
        .rounded(px(p.radius_control))
        .border_1()
        .border_color(border)
        .when_some(fill, |d, c| d.bg(c))
        .text_size(px(12.))
        .text_color(fg)
        .whitespace_nowrap()
        .when(matches!(variant, Button::Primary), |d| {
            d.font_weight(FontWeight::SEMIBOLD)
        })
        .when(!matches!(variant, Button::Disabled), |d| {
            d.hover(move |s| s.bg(hovered))
        })
        .child(text)
}

#[derive(Clone, Copy)]
pub enum Tone {
    Default,
    Accent,
    Error,
    Warn,
    Cyan,
    Apps,
    Skip,
}

pub fn chip(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    tone: Tone,
    pill: bool,
    p: Palette,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let text: SharedString = text.into();
    let (bg, fg) = match tone {
        Tone::Default => (p.bg_track, p.text_muted),
        Tone::Accent => (p.accent_tint, p.accent_text),
        Tone::Error => (p.error_tint, p.error_text),
        Tone::Warn => (p.warn_tint, p.status_warn),
        Tone::Cyan => (p.rate_up_tint, p.rate_up_text),
        Tone::Apps => (p.apps_tint, p.label_apps_text),
        Tone::Skip => (p.bg_track_dim, p.text_muted),
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Label)
        .aria_label(text.clone())
        .flex()
        .flex_none()
        .items_center()
        .h(px(if pill { 18. } else { 16. }))
        .px(px(if pill { 8. } else { 6. }))
        .rounded(px(if pill { p.radius_full } else { p.radius_chip }))
        .text_size(px(if pill { 11. } else { 10.5 }))
        .bg(bg)
        .text_color(fg)
        .child(text)
}

#[derive(Clone, Copy)]
pub enum Progress {
    Active,
    Complete,
    Stopped,
    Error,
}

#[derive(Clone, Copy, Default)]
pub struct ProgressStyle {
    pub thin: bool,
    pub show_text: bool,
}

pub fn progress(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    fraction: f32,
    state: Progress,
    style: ProgressStyle,
    p: Palette,
) -> impl IntoElement {
    let value = format!("{:.0}%", fraction.clamp(0., 1.) * 100.);
    progress_with(id, label, fraction, state, style, value, p)
}

/// The same with other words than the percentage on the bar.
pub fn progress_with(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    fraction: f32,
    state: Progress,
    style: ProgressStyle,
    value: impl Into<SharedString>,
    p: Palette,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let value: SharedString = value.into();
    let ProgressStyle { thin, show_text } = style;
    let fraction = fraction.clamp(0., 1.);
    let fill = match state {
        Progress::Active => p.progress_active,
        Progress::Complete => p.progress_complete,
        Progress::Stopped => p.state_disabled,
        Progress::Error => p.status_error,
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .aria_value(value.clone())
        .relative()
        .w_full()
        .min_w(px(80.))
        .h(px(if thin { 4. } else { 12. }))
        .rounded(px(p.radius_chip))
        .overflow_hidden()
        .bg(p.bg_track)
        .child(div().h_full().w(relative(fraction)).bg(fill))
        .when(show_text && !thin, |d| {
            d.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .px(px(3.))
                            .text_size(px(9.5))
                            .text_color(p.text_primary)
                            .bg(p.progress_label_backdrop())
                            .child(value),
                    ),
            )
        })
}

#[derive(Clone, Copy)]
pub enum Dot {
    Idle,
    Downloading,
    Seeding,
    Stopped,
    Error,
    Warn,
    Checking,
    Dht,
}

pub fn status_dot(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    state: Dot,
    p: Palette,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let color = match state {
        Dot::Idle => p.accent,
        Dot::Downloading => p.progress_active,
        Dot::Seeding => p.progress_complete,
        Dot::Stopped => p.state_disabled,
        Dot::Error => p.status_error,
        Dot::Warn => p.status_warn,
        Dot::Checking => p.label_apps,
        Dot::Dht => p.rate_up,
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Status)
        .aria_label(label)
        .size(px(7.))
        .flex_none()
        .rounded_full()
        .bg(color)
}

#[derive(Clone, Copy)]
pub enum Rate {
    Neutral,
    Down,
    Up,
}

pub fn stat_card(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    rate: Rate,
    p: Palette,
) -> impl IntoElement {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let value: SharedString = value.into();
    let subtitle: SharedString = subtitle.into();
    let color = match rate {
        Rate::Neutral => p.text_primary,
        Rate::Down => p.accent,
        Rate::Up => p.rate_up,
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Group)
        .aria_label(label.clone())
        .aria_description(format!("{value}, {subtitle}"))
        .flex_1()
        .min_w(px(160.))
        .p(px(p.space_12))
        .flex()
        .flex_col()
        .gap(px(5.))
        .rounded(px(p.radius_card))
        .border_1()
        .border_color(p.border_default)
        .bg(p.bg_chrome)
        .child(
            div()
                .text_size(px(10.5))
                .text_color(p.text_dim)
                .child(label.to_uppercase()),
        )
        .child(
            div()
                .text_size(px(22.))
                .line_height(px(24.2))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color)
                .child(value),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.text_dim)
                .child(subtitle),
        )
}
