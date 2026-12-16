//! The Mac's window frame (MAC-A2): no title bar of its own. The close, minimise and zoom
//! buttons sit over the sidebar, and the header is the toolbar that moves the window.
//!
//! The system draws those three buttons at its own size whatever the UI scale, so the room left
//! for them is worked out in system points and turned into design units.

use gpui::{Pixels, Point, Window, point};

use crate::scale::{self, px};

/// Width of the three buttons: 14 pt each, 6 pt apart.
const LIGHTS: f32 = 54.;
const LIGHT_HEIGHT: f32 = 14.;
/// Between the buttons and what follows them.
const AFTER: f32 = 12.;
/// The sidebar's margin and border when it is a box set into the window.
const BOX: f32 = 9.;
/// The header's height.
pub const BAR: f32 = 48.;

/// Whether windows are laid out this way: always on the Mac. A debug build elsewhere can be
/// told to, so the layout can be looked at (and the design boards checked) without a Mac.
pub fn active() -> bool {
    cfg!(target_os = "macos") || pretending()
}

/// Laid out as on a Mac where the system draws no buttons; we draw stand-ins.
pub fn pretending() -> bool {
    #[cfg(all(debug_assertions, not(target_os = "macos")))]
    {
        static ON: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| std::env::var_os("XXPLORER_MAC_LAYOUT").is_some());
        *ON
    }
    #[cfg(not(all(debug_assertions, not(target_os = "macos"))))]
    false
}

/// Where the first button goes, in system points from the window's corner. `panels`: the Dark
/// theme's frame, where the toolbar is inside a panel and so lower.
pub fn lights(panels: bool) -> Point<Pixels> {
    let middle = f32::from(px(BAR / 2. + if panels { BOX } else { 0. }));
    let left = f32::from(px(BOX)) + 11.;
    point(
        gpui::px(left.round()),
        gpui::px((middle - LIGHT_HEIGHT / 2.).round().max(0.)),
    )
}

/// Design units from the window's left edge that the buttons need; none in full screen, where
/// the system hides them.
pub fn inset(window: &Window) -> f32 {
    if !active() || window.is_fullscreen() {
        return 0.;
    }
    scale::units(lights(crate::theme::panels()).x + gpui::px(LIGHTS + AFTER))
}

/// How far down the sidebar's own top bar starts and how high it is, so that its buttons are
/// level with the header's.
pub fn sidebar_bar(panels: bool) -> (f32, f32) {
    if panels { (BOX, BAR) } else { (0., BAR - BOX) }
}

/// Stand-ins for the system's buttons, for [`pretending`].
pub fn stand_ins(panels: bool) -> gpui::Div {
    use gpui::{ParentElement, Styled, div, rgb};
    let at = lights(panels);
    div()
        .absolute()
        .left(at.x)
        .top(at.y)
        .flex()
        .gap(gpui::px(6.))
        .children([0xff5f57, 0xfebc2e, 0x28c840].map(|color| {
            div()
                .size(gpui::px(LIGHT_HEIGHT))
                .rounded_full()
                .bg(rgb(color))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_are_level_with_the_toolbar() {
        // At the scale in effect (tests run at 100 %).
        for panels in [false, true] {
            let (top, height) = sidebar_bar(panels);
            let buttons = f32::from(lights(panels).y) + LIGHT_HEIGHT / 2.;
            let header = f32::from(px(BAR / 2. + if panels { BOX } else { 0. }));
            assert!((buttons - header).abs() <= 0.5, "{buttons} and {header}");
            // The box's own border and margin are above the sidebar's bar.
            let bar = if panels {
                top + height / 2.
            } else {
                BOX + (height - BOX) / 2.
            };
            assert!((f32::from(px(bar)) - header).abs() <= 0.01, "{bar}");
        }
    }
}
