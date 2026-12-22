//! Shared pointer resizing for details headers and folder columns.

use crate::scale::px;
use gpui::{
    Context, CursorStyle, DispatchPhase, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Styled, canvas, div,
};
use xx_core::Column;

use super::Shell;
use crate::theme::Palette;

#[derive(Clone, Copy)]
pub(super) enum ResizeTarget {
    Details(Column),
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
}

impl Shell {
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
                                        ResizeTarget::Details(c) => {
                                            this.settings.set_column_width(c, width)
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
