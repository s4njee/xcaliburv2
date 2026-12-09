//! Client-side decorations (plan §2.2, §3.2): KWin gets `WindowDecorations::Client`, so we draw
//! the window edge, rounding and shadow, and handle edge-resize ourselves. The header bar is the
//! drag area and carries the window controls.

use gpui::{
    AnyElement, App, Bounds, BoxShadow, CursorStyle, Decorations, Global, Hitbox, HitboxBehavior,
    Hsla, IntoElement, MouseButton, ParentElement, Pixels, Point, ResizeEdge, Size, Styled, Tiling,
    Window, canvas, div, point, prelude::*, px, transparent_black,
};

/// Room around the window for the shadow and resize handles.
pub const SHADOW: Pixels = px(10.0);
pub const ROUNDING: Pixels = px(10.0);

struct GlobalResizeEdge(ResizeEdge);
impl Global for GlobalResizeEdge {}

pub fn decorate(
    content: AnyElement,
    border: Hsla,
    window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    let decorations = window.window_decorations();
    match decorations {
        Decorations::Client { .. } => window.set_client_inset(SHADOW),
        Decorations::Server => window.set_client_inset(px(0.0)),
    }
    let Decorations::Client { tiling } = decorations else {
        return div().size_full().child(content).into_any_element();
    };

    div()
        .id("window-backdrop")
        .bg(transparent_black())
        .size_full()
        .when(!(tiling.top || tiling.right), |d| d.rounded_tr(ROUNDING))
        .when(!(tiling.top || tiling.left), |d| d.rounded_tl(ROUNDING))
        .when(!(tiling.bottom || tiling.right), |d| d.rounded_br(ROUNDING))
        .when(!(tiling.bottom || tiling.left), |d| d.rounded_bl(ROUNDING))
        .when(!tiling.top, |d| d.pt(SHADOW))
        .when(!tiling.bottom, |d| d.pb(SHADOW))
        .when(!tiling.left, |d| d.pl(SHADOW))
        .when(!tiling.right, |d| d.pr(SHADOW))
        .on_mouse_move(move |e, window, cx| {
            let size = window.window_bounds().get_bounds().size;
            let new_edge = resize_edge(e.position, SHADOW, size, tiling);
            let old = cx.try_global::<GlobalResizeEdge>().map(|g| g.0);
            if new_edge != old {
                window.refresh();
            }
        })
        .on_mouse_down(MouseButton::Left, move |e, window, _| {
            let size = window.window_bounds().get_bounds().size;
            if let Some(edge) = resize_edge(e.position, SHADOW, size, tiling) {
                window.start_window_resize(edge);
            }
        })
        .child(
            div()
                .cursor(CursorStyle::Arrow)
                .size_full()
                .overflow_hidden()
                .border_color(border)
                .when(!(tiling.top || tiling.right), |d| d.rounded_tr(ROUNDING))
                .when(!(tiling.top || tiling.left), |d| d.rounded_tl(ROUNDING))
                .when(!(tiling.bottom || tiling.right), |d| d.rounded_br(ROUNDING))
                .when(!(tiling.bottom || tiling.left), |d| d.rounded_bl(ROUNDING))
                .when(!tiling.top, |d| d.border_t_1())
                .when(!tiling.bottom, |d| d.border_b_1())
                .when(!tiling.left, |d| d.border_l_1())
                .when(!tiling.right, |d| d.border_r_1())
                .when(!tiling.is_tiled(), |d| {
                    d.shadow(vec![BoxShadow {
                        color: Hsla {
                            h: 0.,
                            s: 0.,
                            l: 0.,
                            a: 0.4,
                        },
                        offset: point(px(0.), px(0.)),
                        blur_radius: SHADOW / 2.,
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .child(
            canvas(
                |_bounds, window, _| {
                    window.insert_hitbox(
                        Bounds::new(
                            point(px(0.), px(0.)),
                            window.window_bounds().get_bounds().size,
                        ),
                        HitboxBehavior::Normal,
                    )
                },
                move |_bounds, hitbox: Hitbox, window, cx| {
                    let size = window.window_bounds().get_bounds().size;
                    let Some(edge) = resize_edge(window.mouse_position(), SHADOW, size, tiling)
                    else {
                        return;
                    };
                    cx.set_global(GlobalResizeEdge(edge));
                    window.set_cursor_style(cursor_for(edge), &hitbox);
                },
            )
            .size_full()
            .absolute(),
        )
        .into_any_element()
}

fn cursor_for(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Which resize edge, if any, `pos` is over. Corners get a larger grab area.
pub fn resize_edge(
    pos: Point<Pixels>,
    inset: Pixels,
    size: Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    let bounds = Bounds::new(Point::default(), size).inset(inset * 1.5);
    if bounds.contains(&pos) {
        return None;
    }
    let corner = Size {
        width: inset * 1.5,
        height: inset * 1.5,
    };
    let top_left = Bounds::new(point(px(0.), px(0.)), corner);
    if !tiling.top && top_left.contains(&pos) {
        return Some(ResizeEdge::TopLeft);
    }
    let top_right = Bounds::new(point(size.width - corner.width, px(0.)), corner);
    if !tiling.top && top_right.contains(&pos) {
        return Some(ResizeEdge::TopRight);
    }
    let bottom_left = Bounds::new(point(px(0.), size.height - corner.height), corner);
    if !tiling.bottom && bottom_left.contains(&pos) {
        return Some(ResizeEdge::BottomLeft);
    }
    let bottom_right = Bounds::new(
        point(size.width - corner.width, size.height - corner.height),
        corner,
    );
    if !tiling.bottom && bottom_right.contains(&pos) {
        return Some(ResizeEdge::BottomRight);
    }
    if !tiling.top && pos.y < inset {
        Some(ResizeEdge::Top)
    } else if !tiling.bottom && pos.y > size.height - inset {
        Some(ResizeEdge::Bottom)
    } else if !tiling.left && pos.x < inset {
        Some(ResizeEdge::Left)
    } else if !tiling.right && pos.x > size.width - inset {
        Some(ResizeEdge::Right)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn edges_and_corners() {
        let s = size(px(800.), px(600.));
        let t = Tiling::default();
        assert_eq!(resize_edge(point(px(400.), px(300.)), SHADOW, s, t), None);
        assert_eq!(
            resize_edge(point(px(2.), px(2.)), SHADOW, s, t),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            resize_edge(point(px(400.), px(3.)), SHADOW, s, t),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            resize_edge(point(px(797.), px(300.)), SHADOW, s, t),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            resize_edge(point(px(798.), px(598.)), SHADOW, s, t),
            Some(ResizeEdge::BottomRight)
        );
    }

    #[test]
    fn tiled_edges_do_not_resize() {
        let s = size(px(800.), px(600.));
        let t = Tiling {
            top: true,
            left: true,
            right: true,
            bottom: true,
        };
        assert_eq!(resize_edge(point(px(400.), px(3.)), SHADOW, s, t), None);
    }
}
