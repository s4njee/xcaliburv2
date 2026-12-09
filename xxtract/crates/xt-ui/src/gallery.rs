//! Hidden development gallery for the Blackbird components.

use gpui::{Div, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*};

use crate::{
    assets,
    bb::{self, Button, Dot, Progress, ProgressStyle, Rate, Tone},
    scale::px,
    theme::Palette,
    widgets,
};

pub fn gallery(p: Palette) -> impl IntoElement {
    div()
        .id("gallery")
        .overflow_y_scroll()
        .flex_1()
        .min_h_0()
        .size_full()
        .p(px(p.space_20))
        .flex()
        .flex_col()
        .gap(px(p.space_10))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child("Blackbird component gallery"),
        )
        .child(swatch(
            "Typography",
            "IBM Plex Sans 400 / 500 / 600 · IBM Plex Mono 400 / 500",
            p,
            row(p)
                .child("Plex Sans 400")
                .child(div().font_weight(FontWeight::MEDIUM).child("Plex Sans 500"))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Plex Sans 600"),
                )
                .child(
                    div()
                        .font_family(assets::MONO)
                        .child("Plex Mono 0123456789"),
                )
                .child(
                    div()
                        .font_family(assets::MONO)
                        .font_weight(FontWeight::MEDIUM)
                        .child("Plex Mono 500"),
                ),
        ))
        .child(swatch(
            "Button",
            "24 / 28 px height · 9 / 14 px padding · radius 3 · Tab, Space or Enter",
            p,
            row(p)
                .children(
                    [
                        ("default-button", "Default", Button::Default, false),
                        ("primary-button", "Primary", Button::Primary, false),
                        ("danger-button", "Danger", Button::Danger, false),
                        ("ghost-button", "Ghost", Button::Ghost, false),
                        ("large-button", "Large", Button::Default, true),
                    ]
                    .map(|(id, label, variant, large)| {
                        widgets::focusable_button(
                            bb::button(id, label, variant, large, p),
                            label,
                            p,
                            |_, _| {},
                        )
                    }),
                )
                .child(bb::button(
                    "disabled-button",
                    "Disabled",
                    Button::Disabled,
                    false,
                    p,
                )),
        ))
        .child(swatch(
            "IconButton",
            "28 × 26 px · native 34 × 30 px",
            p,
            row(p)
                .child(widgets::window_control(
                    "icon-regular",
                    "Search",
                    "find",
                    p,
                    |_, _| {},
                ))
                .child(widgets::focusable_button(
                    widgets::icon_button("icon-native", "chevron-left", true, p),
                    "Back",
                    p,
                    |_, _| {},
                ))
                .child(widgets::unavailable(
                    widgets::icon_button("icon-disabled", "chevron-right", true, p),
                    "Forward",
                    "No forward history",
                )),
        ))
        .child(swatch(
            "LabelChip",
            "16 px square / 18 px pill · 6 / 8 px horizontal padding",
            p,
            row(p).children(
                [
                    ("chip-default", "Default", Tone::Default, false),
                    ("chip-accent", "Accent", Tone::Accent, false),
                    ("chip-error", "Error", Tone::Error, false),
                    ("chip-warn", "Warn", Tone::Warn, false),
                    ("chip-cyan", "Cyan", Tone::Cyan, false),
                    ("chip-apps", "Apps", Tone::Apps, false),
                    ("chip-skip", "Skip", Tone::Skip, false),
                    ("chip-pill", "Pill", Tone::Accent, true),
                ]
                .map(|(id, label, tone, pill)| bb::chip(id, label, tone, pill, p)),
            ),
        ))
        .child(swatch(
            "StatusDot",
            "7 × 7 px",
            p,
            row(p).children(
                [
                    ("dot-idle", "Idle", Dot::Idle),
                    ("dot-active", "Active", Dot::Downloading),
                    ("dot-seeding", "Seeding", Dot::Seeding),
                    ("dot-stopped", "Stopped", Dot::Stopped),
                    ("dot-error", "Error", Dot::Error),
                    ("dot-warn", "Warn", Dot::Warn),
                    ("dot-checking", "Checking", Dot::Checking),
                    ("dot-dht", "DHT", Dot::Dht),
                ]
                .map(|(id, label, state)| {
                    row(p)
                        .child(bb::status_dot(id, label, state, p))
                        .child(label)
                }),
            ),
        ))
        .child(swatch(
            "ProgressBar",
            "12 / 4 px height · minimum width 80 px",
            p,
            row(p).children(
                [
                    ("bar-active", "Active", 0.54, Progress::Active, false, true),
                    ("bar-done", "Complete", 1., Progress::Complete, false, false),
                    ("bar-error", "Error", 0.72, Progress::Error, false, false),
                    (
                        "bar-stopped",
                        "Stopped",
                        0.3,
                        Progress::Stopped,
                        true,
                        false,
                    ),
                ]
                .map(|(id, label, value, state, thin, text)| {
                    div()
                        .w(px(115.))
                        .flex()
                        .flex_col()
                        .gap(px(p.space_4))
                        .child(label)
                        .child(bb::progress(
                            id,
                            label,
                            value,
                            state,
                            ProgressStyle {
                                thin,
                                show_text: text,
                            },
                            p,
                        ))
                }),
            ),
        ))
        .child(swatch(
            "SidebarItem",
            "26 px height · 2 px current marker · count or color swatch",
            p,
            div()
                .w(px(250.))
                .flex()
                .flex_col()
                .bg(p.bg_sidebar)
                .child(widgets::focusable_button(
                    widgets::sidebar_row(
                        "side-archive",
                        "photos.zip",
                        Some("148 MB"),
                        None,
                        true,
                        p,
                    ),
                    "photos.zip",
                    p,
                    |_, _| {},
                ))
                .child(widgets::focusable_button(
                    widgets::sidebar_row(
                        "side-downloads",
                        "Downloads",
                        None,
                        Some(p.rate_up),
                        false,
                        p,
                    ),
                    "Downloads",
                    p,
                    |_, _| {},
                )),
        ))
        .child(swatch(
            "StatCard",
            "160 px minimum width · 12 px padding · radius 4",
            p,
            row(p)
                .child(bb::stat_card(
                    "stat-neutral",
                    "Processed",
                    "42",
                    "of 91 entries",
                    Rate::Neutral,
                    p,
                ))
                .child(bb::stat_card(
                    "stat-down",
                    "Input",
                    "24 MB/s",
                    "estimated",
                    Rate::Down,
                    p,
                ))
                .child(bb::stat_card(
                    "stat-up",
                    "Output",
                    "4 MB/s",
                    "estimated",
                    Rate::Up,
                    p,
                )),
        ))
}

fn row(p: Palette) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(p.space_8))
        .text_color(p.text_body)
}

fn swatch(name: &'static str, metrics: &'static str, p: Palette, content: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(p.space_4))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.text_dim)
                .child(metrics),
        )
        .child(content)
}
