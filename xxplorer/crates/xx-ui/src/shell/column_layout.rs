//! Shared pointer resizing for details headers and folder columns.

use crate::scale::px;
use gpui::{
    Context, CursorStyle, DispatchPhase, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, StatefulInteractiveElement, Styled,
    canvas, div,
};
use xx_core::Column;

use super::Shell;
use crate::theme::Palette;

#[derive(Clone, Copy)]
pub(super) enum ResizeTarget {
    /// The line left of `right`'s header. Both sides of it change, so that it stays under the
    /// pointer: the columns end at the right edge of the list, and Name takes what they leave.
    Details {
        left: Option<(Column, u16)>,
        right: Column,
    },
    Browser {
        first: bool,
    },
    /// The preview pane's left edge (S19): dragging left widens it.
    Preview,
}

pub(super) struct Resize {
    target: ResizeTarget,
    start: Pixels,
    width: u16,
    changed: bool,
    /// Kind's width when the drag began. It is fitted to the room there is, which the drag
    /// changes, and then would move under the pointer.
    kind: Option<u16>,
}

/// How far the line between two headers can go: neither gets narrower than a column can be.
fn split(left: Option<u16>, right: u16, by: f32) -> (Option<u16>, u16) {
    let range = xx_core::view::COLUMN_WIDTHS;
    let (narrowest, widest) = (f32::from(*range.start()), f32::from(*range.end()));
    let (mut least, mut most) = (f32::from(right) - widest, f32::from(right) - narrowest);
    if let Some(left) = left {
        least = least.max(narrowest - f32::from(left));
        most = most.min(widest - f32::from(left));
    }
    let by = by.round().clamp(least.min(0.), most.max(0.));
    let moved = |width: u16, by: f32| (f32::from(width) + by) as u16;
    (left.map(|left| moved(left, by)), moved(right, -by))
}

impl Shell {
    /// The width Kind keeps while a line between headers is dragged.
    pub(super) fn held_kind(&self) -> Option<u16> {
        self.column_resize.as_ref()?.kind
    }

    /// The line left of a header, which sits in the gap between the two.
    pub(super) fn header_resize_handle(
        left: Option<(Column, u16)>,
        right: (Column, u16),
        gap: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let group = format!("resize-{}", right.0.token());
        div()
            .id("resize")
            .group(group.clone())
            .absolute()
            .top_0()
            .left(px(-gap))
            .h_full()
            .w(px(gap))
            .flex()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .group_hover(group, |s| s.bg(p.border)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.band = None;
                    let sized = [left.map(|(column, _)| column), Some(right.0)];
                    let kind = (!sized.contains(&Some(Column::Kind)))
                        .then(|| this.details_width(Column::Kind));
                    this.column_resize = Some(Resize {
                        target: ResizeTarget::Details {
                            left,
                            right: right.0,
                        },
                        start: event.position.x,
                        width: right.1,
                        changed: false,
                        kind,
                    });
                    cx.stop_propagation();
                }),
            )
            // Neither a sort nor the start of moving the column.
            .on_click(|_, _, cx| cx.stop_propagation())
    }

    pub(super) fn column_resize_handle(
        target: ResizeTarget,
        width: u16,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .right(px(-3.))
            .h_full()
            .w(px(6.))
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|s| s.bg(p.border.opacity(0.5)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.band = None;
                    this.column_resize = Some(Resize {
                        target,
                        start: event.position.x,
                        width,
                        changed: false,
                        kind: None,
                    });
                    cx.stop_propagation();
                }),
            )
    }

    /// The preview pane's left edge, dragged to resize it (S19).
    pub(super) fn preview_resize_handle(p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("preview-resize")
            .debug_selector(|| "preview-resize".into())
            .absolute()
            .top_0()
            .left(px(-3.))
            .h_full()
            .w(px(6.))
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|s| s.bg(p.border.opacity(0.5)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    this.band = None;
                    this.column_resize = Some(Resize {
                        target: ResizeTarget::Preview,
                        start: event.position.x,
                        width: crate::preview_width::get(cx),
                        changed: false,
                        kind: None,
                    });
                    cx.stop_propagation();
                }),
            )
    }

    pub(super) fn column_resize_events(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = cx.weak_entity();
        div().absolute().size_full().child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let shell = shell.clone();
                    let release = shell.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        shell
                            .update(cx, |this, cx| {
                                let Some(resize) = this.column_resize.as_mut() else {
                                    return;
                                };
                                // Widths are stored in design units.
                                let delta = crate::scale::units(e.position.x - resize.start);
                                let width = (f32::from(resize.width) + delta).round() as u16;
                                resize.changed |= width != resize.width;
                                if resize.changed {
                                    match resize.target {
                                        ResizeTarget::Details { left, right } => {
                                            let from = left.map(|(_, width)| width);
                                            let (to, width) = split(from, resize.width, delta);
                                            if let Some(((left, _), to)) = left.zip(to) {
                                                this.settings.set_column_width(left, to);
                                            }
                                            this.settings.set_column_width(right, width);
                                        }
                                        ResizeTarget::Browser { first } => {
                                            this.settings.set_pane_width(first, width)
                                        }
                                        ResizeTarget::Preview => {
                                            let wider = f32::from(resize.width) - delta;
                                            crate::preview_width::set(
                                                wider.round().clamp(0., f32::from(u16::MAX)) as u16,
                                                cx,
                                            )
                                        }
                                    }
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            })
                            .ok();
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            release
                                .update(cx, |this, cx| {
                                    if let Some(resize) = this.column_resize.take() {
                                        // Kind stays as it was drawn, if it would now be fitted
                                        // to another width.
                                        if resize.changed
                                            && this.settings.columns.contains(&Column::Kind)
                                            && let Some(kind) = resize.kind
                                            && this
                                                .settings
                                                .chosen_column_width(Column::Kind)
                                                .is_none()
                                            && this.details_width(Column::Kind) != kind
                                        {
                                            this.settings.set_column_width(Column::Kind, kind);
                                        }
                                        match resize.target {
                                            ResizeTarget::Preview if resize.changed => {
                                                crate::preview_width::save(cx)
                                            }
                                            ResizeTarget::Preview => {}
                                            _ if resize.changed => this.save_settings(cx),
                                            _ => {}
                                        }
                                        cx.stop_propagation();
                                    }
                                })
                                .ok();
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn the_line_between_headers_stops_at_the_narrowest_and_widest() {
        // Name's side takes what is left, so only the right one counts.
        assert_eq!(split(None, 150, 30.), (None, 120));
        assert_eq!(split(None, 150, 500.), (None, 56));
        assert_eq!(split(None, 150, -900.), (None, 640));
        // Two columns trade: their sum stays.
        assert_eq!(split(Some(100), 150, 20.), (Some(120), 130));
        assert_eq!(split(Some(100), 150, 500.), (Some(194), 56));
        assert_eq!(split(Some(100), 150, -500.), (Some(56), 194));
        assert_eq!(split(Some(600), 300, 500.), (Some(640), 260));
    }
}
