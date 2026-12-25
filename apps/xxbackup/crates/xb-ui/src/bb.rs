// Ported from xxtract crates/xt-ui/src/gallery.rs @ 2a7f19a07d; keep in step.
//! xxbackup's artboard components, using the suite's common metrics and roles.

use crate::theme::{BODY_SIZE, Palette};
use blackbird::{bb as kit, scale::px, widgets};
use gpui::{
    App, Canvas, Div, IntoElement, MouseButton, PathBuilder, Role, SharedString, Size, Stateful,
    Window, canvas, div, point, prelude::*,
};
pub use kit::{
    Button, Dot, Progress, ProgressStyle, Rate, Tone, chip, progress, progress_with, status_dot,
};

pub fn button(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    variant: Button,
    large: bool,
    p: Palette,
) -> Stateful<Div> {
    kit::button(id, text, variant, large, p)
        .on_mouse_down(MouseButton::Left, widgets::stop)
        .text_size(px(BODY_SIZE))
        .when(matches!(variant, Button::Disabled), |d| {
            d.a11y_synthetic_children(|b| b.parent_node().set_disabled())
        })
}

pub(crate) fn activate(
    element: Stateful<Div>,
    p: Palette,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    element
        .focusable()
        .tab_index(0)
        .cursor_pointer()
        .focus_visible(move |s| {
            // Keep a 1 px gap so the ring is visible even around the primary fill.
            let ring = |color: gpui::Rgba, spread| gpui::BoxShadow {
                inset: false,
                color: color.into(),
                offset: Default::default(),
                blur_radius: px(0.),
                spread_radius: px(spread),
            };
            s.shadow(vec![ring(p.focus, 3.), ring(p.bg_panel, 1.)])
        })
        .on_click(move |_, window, cx| action(window, cx))
}

/// The three text lines, two gaps, padding and border total 100.2 logical px.
/// Keep that minimum even when individual line boxes round down at fractional scale.
pub fn stat_card(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    rate: Rate,
    p: Palette,
) -> impl IntoElement {
    // A grid gives the card all of the room.
    div()
        .grid()
        .min_h(px(100.))
        .child(kit::stat_card(id, label, value, subtitle, rate, p))
}

/// A pair of throughput series on one scale, as in design/ds/blackbird/components/bundle.js.
/// The supplied size is the plot area. Padding and border add 6 px to each dimension.
pub fn sparkline(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    down: &[f32],
    up: &[f32],
    plot: Size<f32>,
    p: Palette,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Image)
        .aria_label(label)
        .flex_none()
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_control))
        .bg(p.bg_panel)
        .p(px(2.))
        .child(lines(down, up, p).w(px(plot.width)).h(px(plot.height)))
}

fn lines(down: &[f32], up: &[f32], p: Palette) -> Canvas<()> {
    let maximum = down
        .iter()
        .chain(up)
        .copied()
        .filter(|v| v.is_finite())
        .fold(0., f32::max);
    let lines = [
        (series(down, maximum), p.accent),
        (series(up, maximum), p.rate_up),
    ];
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (samples, color) in lines {
                if samples.len() < 2 {
                    continue;
                }
                let mut path = PathBuilder::stroke(px(2.));
                for (i, (x, y)) in samples.into_iter().enumerate() {
                    let pos = bounds.origin + point(bounds.size.width * x, bounds.size.height * y);
                    if i == 0 {
                        path.move_to(pos);
                    } else {
                        path.line_to(pos);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
}

/// A panel with a title, the peak and two series, as `ThroughputChart` in the design.
pub fn chart(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    peak: impl Into<SharedString>,
    (down, up): (&[f32], &[f32]),
    keys: Div,
    height: f32,
    p: Palette,
) -> Stateful<Div> {
    let (id, title, peak): (SharedString, SharedString, SharedString) =
        (id.into(), title.into(), peak.into());
    let grid = |part: f32| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(gpui::relative(part))
            .h(px(1.))
            .bg(p.border_subtle)
    };
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .role(Role::Image)
        .aria_label(format!("{title}, {peak}"))
        .flex()
        .flex_col()
        .size_full()
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_card))
        .bg(p.bg_panel)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .flex_none()
                .gap(px(14.))
                .h(px(32.))
                .px(px(12.))
                .bg(p.bg_chrome)
                .border_b_1()
                .border_color(p.border_default)
                .text_size(px(12.))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(keys)
                .child(div().flex_1())
                .child(div().text_color(p.text_dim).child(peak)),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(px(height))
                .children([0.25, 0.5, 0.75].map(grid))
                .child(lines(down, up, p).size_full().absolute().inset_0()),
        )
}

fn series(samples: &[f32], maximum: f32) -> Vec<(f32, f32)> {
    let intervals = samples.len().saturating_sub(1).max(1) as f32;
    samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let ratio = if maximum > 0. && v.is_finite() {
                v.max(0.) / maximum
            } else {
                0.
            };
            (i as f32 / intervals, 1. - ratio * 0.9)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plots_use_one_peak_and_keep_ten_percent_headroom() {
        let a = series(&[0., 5., 10.], 10.);
        assert_eq!(a[0], (0., 1.));
        assert_eq!(a[1], (0.5, 0.55));
        assert!((a[2].1 - 0.1).abs() < 1e-6);
        assert_eq!(series(&[5.], 10.), [(0., 0.55)]);
        assert!(series(&[], 0.).is_empty());
        assert_eq!(series(&[0., 0.], 0.), [(0., 1.), (1., 1.)]);
        assert_eq!(
            series(&[-1., f32::NAN, f32::INFINITY], 1.),
            [(0., 1.), (0.5, 1.), (1., 1.)]
        );
    }
}
