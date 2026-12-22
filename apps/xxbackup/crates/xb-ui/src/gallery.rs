// Ported from xxtract crates/xt-ui/src/gallery.rs @ 2a7f19a07d; keep in step.
//! Development-only samples. No daemon or repository is involved.

use crate::{
    bb::{self, Button, Dot, Progress, ProgressStyle, Rate, Tone},
    theme::Palette,
    window::MainWindow,
};
use blackbird::scale::px;
use gpui::{Context, Div, FontWeight, Role, div, prelude::*, size};

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(12.))
}

fn sample(title: &'static str, metric: &'static str, content: Div, p: Palette) -> Div {
    div()
        .flex()
        .items_center()
        .flex_none()
        .gap(px(24.))
        .py(px(24.))
        .border_t_1()
        .border_color(p.border_subtle)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .w(px(215.))
                .gap(px(4.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_dim)
                        .child(metric),
                ),
        )
        .child(content.flex_1().min_w_0())
}

pub(crate) fn gallery(
    last_button: Option<&'static str>,
    p: Palette,
    cx: &Context<MainWindow>,
) -> impl IntoElement {
    let buttons = row()
        .children(
            [
                ("default-button", "Default", Button::Default, false),
                ("primary-button", "Primary", Button::Primary, false),
                ("danger-button", "Danger", Button::Danger, false),
                ("ghost-button", "Ghost", Button::Ghost, false),
                ("large-button", "Large", Button::Default, true),
            ]
            .map(|(id, label, variant, large)| {
                let view = cx.weak_entity();
                bb::activate(bb::button(id, label, variant, large, p), p, move |_, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.last_button = Some(label);
                        cx.notify();
                    });
                })
            }),
        )
        .child(bb::button(
            "disabled-button",
            "Disabled",
            Button::Disabled,
            false,
            p,
        ));

    let chips = row().children(
        [
            ("chip-default", "Local", Tone::Default, false),
            ("chip-accent", "Snapshot", Tone::Accent, false),
            ("chip-error", "Failed", Tone::Error, false),
            ("chip-warn", "Late", Tone::Warn, false),
            ("chip-cyan", "Replicating", Tone::Cyan, false),
            ("chip-apps", "Immutable", Tone::Apps, false),
            ("chip-skip", "Skipped", Tone::Skip, false),
            ("chip-pill", "Protected", Tone::Accent, true),
        ]
        .map(|(id, label, tone, pill)| bb::chip(id, label, tone, pill, p)),
    );

    let dots = row().gap(px(18.)).children(
        [
            ("dot-idle", "Idle", Dot::Idle),
            ("dot-active", "Running", Dot::Downloading),
            ("dot-complete", "Protected", Dot::Seeding),
            ("dot-stopped", "Stopped", Dot::Stopped),
            ("dot-error", "Failed", Dot::Error),
            ("dot-warn", "Late", Dot::Warn),
            ("dot-check", "Checking", Dot::Checking),
            ("dot-upload", "Uploading", Dot::Dht),
        ]
        .map(|(id, label, state)| {
            row()
                .gap(px(6.))
                .child(bb::status_dot(id, label, state, p))
                .child(label)
        }),
    );

    let cards = row().children(
        [
            (
                "stat-protected",
                "Protected data",
                "2.41 TB",
                "1.18 M files · 6 plans",
                Rate::Neutral,
            ),
            (
                "stat-stored",
                "Stored",
                "684 GB",
                "3.6× dedup · 1.4× zstd",
                Rate::Neutral,
            ),
            (
                "stat-upload",
                "Uploading",
                "182 MB/s",
                "photos-weekly",
                Rate::Up,
            ),
            (
                "stat-download",
                "Restoring",
                "24 MB/s",
                "home-daily",
                Rate::Down,
            ),
        ]
        .map(|(id, label, value, sub, tone)| bb::stat_card(id, label, value, sub, tone, p)),
    );

    let bars = row().gap(px(18.)).children(
        [
            ("bar-active", "Running", 0.64, Progress::Active, false),
            ("bar-complete", "Complete", 1., Progress::Complete, false),
            ("bar-error", "Failed", 0.47, Progress::Error, false),
            ("bar-thin", "Stopped", 0.30, Progress::Stopped, true),
        ]
        .map(|(id, label, fraction, state, thin)| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .w(px(160.))
                .text_color(p.text_secondary)
                .child(label)
                .child(bb::progress(
                    id,
                    label,
                    fraction,
                    state,
                    ProgressStyle {
                        thin,
                        show_text: matches!(state, Progress::Active),
                    },
                    p,
                ))
        }),
    );

    // JobProgress.dc.html's upload samples, with a second series for comparison.
    let up = [
        120., 140., 150., 170., 160., 182., 175., 190., 186., 170., 178., 182., 165., 176., 184.,
        190., 182., 180., 176., 182.,
    ];
    let down = [10., 38., 28., 72., 100., 94., 40., 54., 58., 45., 63., 12.];
    let charts = row()
        .gap(px(18.))
        .child(bb::sparkline(
            "spark-up",
            "Upload rate",
            &[],
            &up,
            size(258., 64.),
            p,
        ))
        .child(bb::sparkline(
            "spark-down",
            "Download rate",
            &down,
            &[],
            size(170., 26.),
            p,
        ))
        .child(bb::sparkline(
            "spark-both",
            "Upload and download rates",
            &down,
            &up,
            size(170., 26.),
            p,
        ));

    div()
        .id("gallery")
        .overflow_y_scroll()
        .min_h_0()
        .flex_1()
        .px(px(32.))
        .py(px(24.))
        .flex()
        .flex_col()
        .child(
            row()
                .flex_none()
                .pb(px(20.))
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Component gallery"),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .text_color(p.text_dim)
                        .child("xxplorer Dark  ·  Sample data"),
                ),
        )
        .child(sample(
            "Buttons",
            "24 / 28 px high · 6 px radius",
            buttons,
            p,
        ))
        .child(sample("Label chips", "16 px · 18 px pill", chips, p))
        .child(sample("Status dots", "7 px diameter", dots, p))
        .child(sample(
            "Stat cards",
            "160 px minimum · 12 px padding",
            cards,
            p,
        ))
        .child(sample(
            "Progress bars",
            "12 / 4 px high · 80 px minimum",
            bars,
            p,
        ))
        .child(sample(
            "Sparklines",
            "258 × 64 and 170 × 26 px plots",
            charts,
            p,
        ))
        .child(
            div()
                .flex_none()
                .pt(px(16.))
                .border_t_1()
                .border_color(p.border_subtle)
                .id("button-feedback")
                .role(Role::Status)
                .aria_label("Button activation")
                .text_color(p.text_muted)
                .child(
                    last_button
                        .map(|label| format!("{label} button activated"))
                        .unwrap_or_else(|| {
                            "Use Tab to focus a button, then press Enter or Space.".into()
                        }),
                ),
        )
}
