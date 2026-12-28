// Ported from xxplorer crates/xx-ui/src/{widgets,mac_frame}.rs @ 531fef0d7f875e13b3b45c9d305d45c71aa70910.

//! The shape the window takes in each theme. Dark has xxplorer's: the sidebar on the window
//! itself, the content in one rounded panel set into it, rounded neutral selections and quiet
//! sentence-case labels ([`panels`]). The other themes keep the dense Blackbird bars.

use crate::{
    scale::{self, px},
    theme::{Palette, Scheme},
    widgets,
};
use gpui::{
    AnyElement, Decorations, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, Point, Stateful, Styled, Window, div, point, prelude::*, rgb,
};

/// The gap between the window's edge, the sidebar and the content panel.
pub(crate) const PANEL_GAP: f32 = 8.;
/// The panel's margins and hairlines, both sides together.
pub(crate) const PANEL_EDGES: f32 = 2. * (PANEL_GAP + 1.);
/// The header's height in the panel.
pub(crate) const BAR: f32 = 48.;
/// The other themes' title bar.
const TITLE_BAR: f32 = 52.;
/// The Mac's three window buttons: 14 pt each, up to 9 pt apart (macOS 26), and the room after
/// them. The system draws them at its own size whatever the UI scale.
const LIGHTS: f32 = 60.;
const LIGHT_HEIGHT: f32 = 14.;
const AFTER_LIGHTS: f32 = 12.;

/// Whether the theme has xxplorer's panel shape.
pub(crate) fn panels(p: Palette) -> bool {
    p.scheme == Scheme::MkitDark
}

fn over(alpha: f32) -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(alpha)
}

/// What lies under the pointer.
pub(crate) fn hover(p: Palette) -> Hsla {
    if panels(p) {
        over(0.06)
    } else {
        p.bg_control.into()
    }
}

/// A selected row, tab or open menu.
pub(crate) fn selected(p: Palette) -> Hsla {
    if panels(p) {
        over(0.10)
    } else {
        p.accent_tint.into()
    }
}

/// The current row of the sidebar.
pub(crate) fn current_row(row: Stateful<Div>, p: Palette) -> Stateful<Div> {
    row.bg(selected(p))
        .text_color(p.text_primary)
        .when(!panels(p), |d| d.shadow(vec![widgets::inset_bar(p.accent)]))
}

/// The rounded fill of a list row, its first child: 1 px short of the row above and below, so
/// that neighbours sit 2 px apart. The row is `relative()` and the hover group `group`.
pub(crate) fn row_fill(is_selected: bool, group: &'static str, p: Palette) -> Div {
    let fill = div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(1.))
        .bottom(px(1.))
        .rounded(px(p.radius_control));
    if is_selected {
        fill.bg(selected(p))
    } else {
        fill.group_hover(group, move |s| s.bg(hover(p)))
    }
}

/// A caption as the theme writes it: Blackbird's are in capitals.
pub(crate) fn caption(text: &str, p: Palette) -> String {
    if panels(p) {
        text.to_owned()
    } else {
        text.to_uppercase()
    }
}

pub(crate) fn section_label(text: &'static str, p: Palette) -> AnyElement {
    if !panels(p) {
        return widgets::section_label(text, p).into_any_element();
    }
    div()
        .px(px(8.))
        .pt(px(8.))
        .pb(px(4.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_dim)
        .child(text)
        .into_any_element()
}

/// Between two breadcrumbs.
pub(crate) fn separator(p: Palette) -> AnyElement {
    if !panels(p) {
        return widgets::icon("chevron-right", 13., p.text_faint).into_any_element();
    }
    div()
        .w(px(14.))
        .flex()
        .flex_none()
        .justify_center()
        .text_color(p.text_faint)
        .child("/")
        .into_any_element()
}

/// A borderless button in the header, 28 px square.
pub(crate) fn header_button(
    id: &'static str,
    glyph: &str,
    enabled: bool,
    p: Palette,
) -> Stateful<Div> {
    if !panels(p) {
        return widgets::icon_button(id, glyph, true, p);
    }
    div()
        .id(id)
        .debug_selector(|| id.into())
        .size(px(28.))
        .rounded(px(p.radius_control))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .when(enabled, |d| d.hover(move |s| s.bg(hover(p))))
        .on_mouse_down(gpui::MouseButton::Left, widgets::stop)
        .child(widgets::icon(
            glyph,
            16.,
            if enabled {
                p.text_primary
            } else {
                p.state_disabled
            },
        ))
}

/// What stands beside the sidebar: a rounded panel set into the window.
pub(crate) fn content_panel(p: Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .m(px(PANEL_GAP))
        .rounded(px(p.radius_panel))
        .border_1()
        .border_color(p.border_default)
        .bg(p.bg_app)
        .overflow_hidden()
        .flex()
        .flex_col()
}

/// Where the Mac's first window button goes, in system points from the window's corner: level
/// with the header.
pub(crate) fn lights(p: Palette) -> Point<Pixels> {
    let middle = if panels(p) {
        PANEL_GAP + 1. + BAR / 2.
    } else {
        TITLE_BAR / 2.
    };
    point(
        gpui::px((f32::from(px(PANEL_GAP + 1.)) + 11.).round()),
        gpui::px((f32::from(px(middle)) - LIGHT_HEIGHT / 2.).round().max(0.)),
    )
}

/// Design units from the window's left edge that the Mac's window buttons need; none elsewhere,
/// or in full screen, where the system hides them.
pub(crate) fn lights_room(window: &Window, p: Palette) -> f32 {
    if !cfg!(target_os = "macos") || window.is_fullscreen() {
        return 0.;
    }
    scale::units(lights(p).x + gpui::px(LIGHTS + AFTER_LIGHTS))
}

/// Design units between the window's edges and what we draw in it: room for the shadow we draw
/// ourselves, where the system does not.
pub(crate) fn window_insets(window: &Window) -> (f32, f32) {
    match window.window_decorations() {
        Decorations::Client { tiling } => {
            let inset = |tiled: bool| {
                if tiled {
                    0.
                } else {
                    scale::units(crate::csd::SHADOW)
                }
            };
            (inset(tiling.left), inset(tiling.right))
        }
        Decorations::Server => (0., 0.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blackbird::Accent;

    #[test]
    fn the_macs_window_buttons_are_level_with_the_header() {
        for (scheme, middle) in [
            (Scheme::MkitDark, PANEL_GAP + 1. + BAR / 2.),
            (Scheme::BlackbirdDark, TITLE_BAR / 2.),
        ] {
            let y = f32::from(lights(Palette::new(scheme, Accent::Red)).y) + LIGHT_HEIGHT / 2.;
            assert!((y - f32::from(px(middle))).abs() <= 0.5, "{scheme:?}: {y}");
        }
    }

    #[test]
    fn only_dark_has_the_panel_shape_and_sentence_case() {
        for scheme in Scheme::ALL {
            let p = Palette::new(scheme, Accent::Red);
            assert_eq!(panels(p), scheme == Scheme::MkitDark);
            assert_eq!(caption("Packed", p) == "Packed", panels(p));
        }
    }
}
