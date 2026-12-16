//! A narrow, draggable thumb for the existing virtualized file listing.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AppContext, Bounds, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, ScrollHandle, Styled, Window, canvas, fill, point, size,
};

use crate::{scale::px, theme::Palette};

/// How long an overlay scroll bar stays after the last movement.
const LINGER: Duration = Duration::from_millis(900);

#[derive(Default, Clone)]
pub(super) struct Scrollbar(Rc<Cell<Option<Pixels>>>, Rc<Cell<Option<Seen>>>);

/// Where the list was and since when, to hide the bar once it rests (MAC-A6).
#[derive(Clone, Copy)]
struct Seen {
    offset: Pixels,
    since: Instant,
}

impl Scrollbar {
    pub(super) fn cancel(&self) {
        self.0.set(None);
    }

    pub(super) fn overlay(&self, handle: ScrollHandle, p: Palette) -> impl IntoElement + use<> {
        let drag = self.0.clone();
        let seen = self.1.clone();
        let measure = handle.clone();
        canvas(
            move |viewport, window, _| {
                let scroller = measure.bounds();
                let top = viewport.top().max(scroller.top()) + px(4.);
                let bottom = viewport.bottom().min(scroller.bottom()) - px(4.);
                let track = Bounds::new(
                    point(viewport.right() - px(12.), top),
                    size(px(12.), bottom - top),
                );
                let thumb = Thumb::new(
                    track,
                    scroller.size.height,
                    measure.max_offset().y,
                    measure.offset().y,
                )?;
                Some((thumb, window.insert_hitbox(track, HitboxBehavior::Normal)))
            },
            move |_, state, window, cx| {
                let Some((thumb, hitbox)) = state else {
                    drag.set(None);
                    return;
                };
                let mac = crate::plasma::mac(cx);
                let hovered = hitbox.is_hovered(window);
                let active = hovered || drag.get().is_some();
                let resting = mac.overlay_scroll_bars && {
                    let now = match seen.get() {
                        Some(seen) if seen.offset == thumb.offset => seen,
                        // Also the first frame: the bar shows briefly that there is more.
                        _ => {
                            let handle = window.window_handle();
                            cx.spawn(async move |cx| {
                                cx.background_executor().timer(LINGER).await;
                                let _ = cx.update_window(handle, |_, window, _| window.refresh());
                            })
                            .detach();
                            Seen {
                                offset: thumb.offset,
                                since: Instant::now(),
                            }
                        }
                    };
                    seen.set(Some(now));
                    now.since.elapsed() >= LINGER
                };
                let width = if active { px(6.) } else { px(4.) };
                let bounds = Bounds::new(
                    point(thumb.track.center().x - width / 2., thumb.top()),
                    size(width, thumb.height),
                );
                let color = if active {
                    p.text.opacity(0.74)
                } else {
                    p.text_muted.opacity(0.7)
                };
                if active || !resting {
                    window.paint_quad(fill(bounds, color).corner_radii(if p.sharp {
                        px(0.)
                    } else {
                        width / 2.
                    }));
                }

                let down = drag.clone();
                let scroll = handle.clone();
                let move_hitbox = hitbox.clone();
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || e.button != MouseButton::Left
                        || !hitbox.is_hovered_at(e.position, window)
                    {
                        return;
                    }
                    let within = e.position.y - thumb.top();
                    if within >= px(0.) && within <= thumb.height {
                        down.set(Some(within));
                        window.refresh();
                    } else if !mac.click_jumps {
                        // A page towards the click, as System Settings' other choice does.
                        let y = thumb.page(e.position.y);
                        scroll_to(&scroll, y, window);
                    } else {
                        let offset = thumb.height / 2.;
                        down.set(Some(offset));
                        scroll_to(&scroll, thumb.offset_for(e.position.y, offset), window);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                });
                let moving = drag.clone();
                let scroll = handle.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if let Some(grab) = moving.get() {
                        if e.dragging() {
                            scroll_to(&scroll, thumb.offset_for(e.position.y, grab), window);
                            cx.stop_propagation();
                        } else {
                            // A release outside the window can arrive only as a later move.
                            moving.set(None);
                            window.refresh();
                        }
                    } else if hovered != move_hitbox.is_hovered_at(e.position, window) {
                        window.refresh();
                    }
                });
                let up = drag.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && e.button == MouseButton::Left
                        && up.take().is_some()
                    {
                        window.refresh();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

#[derive(Clone, Copy)]
struct Thumb {
    track: Bounds<Pixels>,
    height: Pixels,
    travel: Pixels,
    range: Pixels,
    offset: Pixels,
    visible: Pixels,
}

impl Thumb {
    fn new(track: Bounds<Pixels>, visible: Pixels, range: Pixels, offset: Pixels) -> Option<Self> {
        let length = track.size.height;
        if range <= px(0.5) || visible <= px(0.) || length <= px(1.) {
            return None;
        }
        let height = (length * (visible / (visible + range)))
            .max(px(24.).min(length * 0.75))
            .min(length - px(1.));
        Some(Self {
            track,
            height,
            travel: length - height,
            range,
            offset,
            visible,
        })
    }

    fn top(self) -> Pixels {
        self.track.top() + self.travel * (-self.offset / self.range).clamp(0., 1.)
    }

    /// The offset a page up or down from here, towards `pointer`.
    fn page(self, pointer: Pixels) -> Pixels {
        // A little of the last page stays in sight.
        let page = self.visible * 0.9;
        let to = if pointer < self.top() {
            self.offset + page
        } else {
            self.offset - page
        };
        to.clamp(-self.range, px(0.))
    }

    fn offset_for(self, pointer: Pixels, grab: Pixels) -> Pixels {
        -self.range * ((pointer - grab - self.track.top()) / self.travel).clamp(0., 1.)
    }
}

fn scroll_to(handle: &ScrollHandle, y: Pixels, window: &mut Window) {
    handle.set_offset(point(handle.offset().x, y));
    window.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::px;

    #[test]
    fn no_thumb_without_overflow() {
        let track = Bounds::new(point(px(0.), px(0.)), size(px(12.), px(300.)));
        assert!(Thumb::new(track, px(300.), px(0.), px(0.)).is_none());
    }

    #[test]
    fn thumb_position_and_drag_are_inverse_and_clamped() {
        let track = Bounds::new(point(px(0.), px(10.)), size(px(12.), px(300.)));
        let thumb = Thumb::new(track, px(300.), px(900.), px(-450.)).unwrap();
        assert_eq!(thumb.height, px(75.));
        let grab = px(8.);
        assert_eq!(thumb.offset_for(thumb.top() + grab, grab), px(-450.));
        assert_eq!(thumb.offset_for(track.top(), grab), px(0.));
        assert_eq!(thumb.offset_for(track.bottom(), grab), px(-900.));
    }

    #[test]
    fn a_click_can_turn_a_page() {
        let track = Bounds::new(point(px(0.), px(0.)), size(px(12.), px(300.)));
        let thumb = |offset| Thumb::new(track, px(300.), px(900.), px(offset)).unwrap();
        assert_eq!(thumb(0.).page(px(290.)), px(-270.));
        assert_eq!(thumb(-450.).page(px(1.)), px(-180.));
        assert_eq!(thumb(-800.).page(px(299.)), px(-900.));
        assert_eq!(thumb(-100.).page(px(0.)), px(0.));
    }

    #[test]
    fn tiny_viewport_leaves_space_to_drag() {
        let track = Bounds::new(point(px(0.), px(0.)), size(px(12.), px(8.)));
        let thumb = Thumb::new(track, px(16.), px(16000.), px(0.)).unwrap();
        assert!(thumb.height > px(0.) && thumb.travel > px(0.));
    }
}
