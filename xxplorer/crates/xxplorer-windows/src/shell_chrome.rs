//! The shared shell toolbar frame. The platform decides which parts hit-test as window controls.

use gpui::{
    Background, Div, Hsla, InteractiveElement, Role, Stateful, StatefulInteractiveElement, Styled,
    div, px,
};

pub fn header_bar(fill: Background, edge: Hsla) -> Stateful<Div> {
    div()
        .id("header")
        .role(Role::Toolbar)
        .min_h(px(48.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .pl(px(12.))
        .pr(px(8.))
        .py(px(6.))
        .bg(fill)
        .border_b_1()
        .border_color(edge)
}

mod windows {
    use super::*;
    use gpui::{
        ClickEvent, IntoElement, ParentElement, PathBuilder, Window, WindowControlArea, canvas,
        point, prelude::FluentBuilder,
    };
    use mkit::core::theme::{HIGH_CONTRAST, Theme};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::{io, num::NonZeroIsize};

    fn hwnd(window: &Window) -> io::Result<NonZeroIsize> {
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return Err(io::Error::other("Expected a Win32 window"));
        };
        Ok(handle.hwnd)
    }

    pub fn enable_snap_hover(window: &Window) -> io::Result<()> {
        xx_winapi::window_chrome::enable_snap_hover(hwnd(window)?)
    }

    /// The preview's non-interactive location label doubles as its caption drag
    /// area. Navigation controls beside it remain ordinary client hit regions.
    pub fn drag_caption(label: String, integrated: bool) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .min_h(px(32.))
            .flex()
            .items_center()
            .when(integrated, |d| {
                d.window_control_area(WindowControlArea::Drag)
            })
            .child(div().min_w_0().truncate().child(label))
    }

    pub fn caption_buttons(maximized: bool, theme: &Theme) -> Div {
        div()
            .flex()
            .flex_none()
            .child(button(
                "minimize",
                "Minimize",
                "−",
                WindowControlArea::Min,
                theme,
            ))
            .child(button(
                "maximize",
                if maximized { "Restore" } else { "Maximize" },
                if maximized { "❐" } else { "□" },
                WindowControlArea::Max,
                theme,
            ))
            .child(button(
                "close",
                "Close window",
                "×",
                WindowControlArea::Close,
                theme,
            ))
    }

    fn button(
        id: &'static str,
        label: &'static str,
        glyph: &'static str,
        area: WindowControlArea,
        theme: &Theme,
    ) -> Stateful<Div> {
        let c = theme.colors;
        let is_contrast = theme.name == HIGH_CONTRAST.name;
        let hover = if area == WindowControlArea::Close {
            c.danger.opacity(0.18)
        } else {
            c.border
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .tab_stop(true)
            .window_control_area(area)
            .flex()
            .items_center()
            .justify_center()
            .w(px(42.))
            .h(px(32.))
            .text_color(c.text)
            .border_1()
            .border_color(c.background.opacity(0.))
            .hover(move |style| {
                if is_contrast {
                    // Keep the glyph on the native Window/WindowText color pair.
                    style.border_color(c.accent)
                } else {
                    style.bg(hover)
                }
            })
            .focus_visible(move |style| style.border_color(c.focus))
            .on_click(move |event, window, _| {
                // The Win32 non-client handler owns pointer activation.
                if let ClickEvent::Keyboard(_) = event {
                    match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        WindowControlArea::Close => window.remove_window(),
                        WindowControlArea::Drag => {}
                    }
                }
            })
            .child(caption_glyph(glyph, c.text.into()))
            .children(matches!(area, WindowControlArea::Max).then(maximize_bounds))
    }

    fn maximize_bounds() -> impl IntoElement {
        canvas(
            |bounds, window, _| {
                if let Ok(handle) = hwnd(window) {
                    let dpi = window.scale_factor();
                    let physical = |p| (f32::from(p) * dpi).round() as i32;
                    let corner = bounds.bottom_right();
                    xx_winapi::window_chrome::set_maximize_area(
                        handle,
                        xx_winapi::window_chrome::MaximizeArea {
                            left: physical(bounds.origin.x),
                            top: physical(bounds.origin.y),
                            right: physical(corner.x),
                            bottom: physical(corner.y),
                        },
                    );
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    fn caption_glyph(glyph: &'static str, text: Hsla) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let mut shape = PathBuilder::stroke(px(1.));
                let mut line = |points: &[(f32, f32)]| {
                    for (i, &(x, y)) in points.iter().enumerate() {
                        let p = bounds.origin + point(px(x), px(y));
                        if i == 0 {
                            shape.move_to(p);
                        } else {
                            shape.line_to(p);
                        }
                    }
                };
                match glyph {
                    "−" => line(&[(1., 6.5), (11., 6.5)]),
                    "❐" => {
                        line(&[(3.5, 3.5), (3.5, 1.5), (10.5, 1.5), (10.5, 8.5), (8.5, 8.5)]);
                        line(&[(1.5, 3.5), (8.5, 3.5), (8.5, 10.5), (1.5, 10.5), (1.5, 3.5)]);
                    }
                    "×" => {
                        line(&[(1.5, 1.5), (10.5, 10.5)]);
                        line(&[(1.5, 10.5), (10.5, 1.5)]);
                    }
                    _ => line(&[
                        (1.5, 1.5),
                        (10.5, 1.5),
                        (10.5, 10.5),
                        (1.5, 10.5),
                        (1.5, 1.5),
                    ]),
                }
                if let Ok(path) = shape.build() {
                    window.paint_path(path, text);
                }
            },
        )
        .size(px(12.))
    }
}

pub use windows::{caption_buttons, drag_caption, enable_snap_hover};
