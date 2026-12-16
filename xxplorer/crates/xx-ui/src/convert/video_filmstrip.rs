//! Filmstrip, scrub preview, and the three reachable timeline handles.
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, FocusHandle, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement,
    Pixels, Role, Styled, canvas, div, img, prelude::*, relative,
};
use xx_convert::{CropPreview, Tools, frame_preview};
use xx_ops::JobControl;

use super::{Convert, time, video_range::Mode};
use crate::{scale::px, theme::palette};

const TILES: usize = 14;
type ThumbnailStrip = Vec<Option<CropPreview>>;
type PreviewKey = (PathBuf, u64);

struct Work<K, V> {
    key: K,
    control: JobControl,
    value: Option<V>,
}

impl<K, V> Drop for Work<K, V> {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Handle {
    Start,
    End,
    Playhead,
}

impl Handle {
    fn slot(self) -> usize {
        match self {
            Self::Start => 0,
            Self::End => 1,
            Self::Playhead => 2,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Start => "Start handle",
            Self::End => "End handle",
            Self::Playhead => "Playhead",
        }
    }
}

#[derive(Default)]
pub(super) struct Filmstrip {
    tiles: Option<Work<PreviewKey, ThumbnailStrip>>,
    frame: Option<Work<PreviewKey, CropPreview>>,
    last_frame: Option<(u64, CropPreview)>,
    focus: Option<[FocusHandle; 3]>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Rc<Cell<Option<Handle>>>,
    playhead: u64,
    scrubbed: bool,
    pending_step: Option<(Handle, u64, i64)>,
}

impl Convert {
    pub(super) fn configure_filmstrip(&mut self, cx: &mut Context<Self>) {
        if self.range_editor.strip.focus.is_none() {
            self.range_editor.strip.focus = Some(std::array::from_fn(|_| {
                cx.focus_handle().tab_index(0).tab_stop(true)
            }));
        }
    }

    pub(super) fn sync_filmstrip(&mut self, cx: &mut Context<Self>) {
        let Some((tools, total)) = self.tools.zip(self.total_video_us().filter(|&n| n > 0)) else {
            return;
        };
        if self.kind != super::Kind::Video {
            return;
        }
        let path = self.sources[0].path.clone();
        if self
            .range_editor
            .strip
            .tiles
            .as_ref()
            .is_none_or(|work| work.key.0 != path || work.key.1 != total)
        {
            self.load_filmstrip(tools, path.clone(), total, cx);
        }
        if self.range_editor.strip.scrubbed {
            let playhead = self.range_editor.strip.playhead.min(total);
            let at = self
                .frame_index()
                .ok()
                .and_then(|index| index.timestamp(index.nearest(playhead)))
                .unwrap_or_else(|| playhead.min(total.saturating_sub(self.nominal_frame_us())));
            if self
                .range_editor
                .strip
                .frame
                .as_ref()
                .is_none_or(|work| work.key.0 != path || work.key.1 != at)
            {
                self.load_scrub_preview(tools, path, at, cx);
            }
        }
    }

    fn load_filmstrip(
        &mut self,
        tools: &'static Tools,
        path: PathBuf,
        total: u64,
        cx: &mut Context<Self>,
    ) {
        let key = (path.clone(), total);
        let control = JobControl::default();
        let live = control.clone();
        self.range_editor.strip.tiles = Some(Work {
            key: key.clone(),
            control: control.clone(),
            value: None,
        });
        let task = cx.background_spawn(async move {
            let mut tiles = Vec::with_capacity(TILES);
            for i in 0..TILES {
                if control.check().is_err() {
                    break;
                }
                // Include a sample from each of fourteen equal bands in time.
                let at = (u128::from(total) * (i * 2 + 1) as u128 / (2 * TILES) as u128) as u64;
                let mut preview = frame_preview(tools, &path, at, (160, 96), &control).ok();
                // A very short/VFR source can end after the last distinct timestamp.
                if preview.is_none() && !control.is_cancelled() {
                    preview = frame_preview(
                        tools,
                        &path,
                        (u128::from(total) * i as u128 / TILES as u128) as u64,
                        (160, 96),
                        &control,
                    )
                    .ok();
                }
                tiles.push(preview);
            }
            tiles
        });
        cx.spawn(async move |this, cx| {
            let tiles = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(work) = &mut this.range_editor.strip.tiles
                    && work.key == key
                    && !live.is_cancelled()
                {
                    work.value = Some(tiles);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn load_scrub_preview(
        &mut self,
        tools: &'static Tools,
        path: PathBuf,
        at: u64,
        cx: &mut Context<Self>,
    ) {
        let key = (path.clone(), at);
        let control = JobControl::default();
        let live = control.clone();
        if let Some(frame) = &mut self.range_editor.strip.frame
            && let Some(preview) = frame.value.take()
        {
            self.range_editor.strip.last_frame = Some((frame.key.1, preview));
        }
        self.range_editor.strip.frame = Some(Work {
            key: key.clone(),
            control: control.clone(),
            value: None,
        });
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(90)).await;
            control.check()?;
            frame_preview(tools, &path, at, (320, 200), &control)
        });
        cx.spawn(async move |this, cx| {
            let frame = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(work) = &mut this.range_editor.strip.frame
                    && work.key == key
                    && !live.is_cancelled()
                {
                    work.value = frame.ok();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn scrub_preview(&self) -> Option<(&Path, u64)> {
        let strip = &self.range_editor.strip;
        strip
            .frame
            .as_ref()
            .and_then(|work| Some((work.value.as_ref()?.path(), work.key.1 / 1000)))
            .or_else(|| {
                strip
                    .last_frame
                    .as_ref()
                    .map(|(last, preview)| (preview.path(), last / 1000))
            })
    }

    fn nominal_frame_us(&self) -> u64 {
        self.media
            .first()
            .and_then(|m| m.frame_rate)
            .filter(|fps| *fps >= 1.)
            .map_or(33_333, |fps| (1_000_000. / fps).round().max(1.) as u64)
    }

    fn pointer_time(&self, x: Pixels) -> Option<u64> {
        let bounds = self.range_editor.strip.bounds.get()?;
        let w = f32::from(bounds.size.width);
        if w <= 0. {
            return None;
        }
        let position = f64::from((f32::from(x - bounds.origin.x) / w).clamp(0., 1.));
        Some((self.total_video_us()? as f64 * position).round() as u64)
    }

    fn handle_time(&self, handle: Handle, cx: &App) -> u64 {
        let range = self
            .read_video_range(cx)
            .unwrap_or(self.range_editor.pending);
        match handle {
            Handle::Start => range.start_us,
            Handle::End => range
                .end_us
                .or_else(|| self.total_video_us())
                .unwrap_or(range.start_us),
            Handle::Playhead => self.range_editor.strip.playhead,
        }
    }

    fn set_handle(&mut self, handle: Handle, us: u64, exact: bool, cx: &mut Context<Self>) {
        let Some(total) = self.total_video_us() else {
            return;
        };
        let us = us.min(total);
        if matches!(handle, Handle::Playhead) {
            self.range_editor.strip.playhead = us;
            self.range_editor.strip.scrubbed = true;
            cx.notify();
            return;
        }
        let mut range = self
            .read_video_range(cx)
            .unwrap_or(self.range_editor.pending);
        let end = range.end_us.unwrap_or(total).min(total);
        if self.range_editor.mode == Mode::Frames
            && let Ok(index) = self.frame_index()
        {
            let first = index.nearest(range.start_us);
            let last = range.end_us.map_or(index.count(), |end| {
                index.nearest(end).saturating_sub(1).max(first)
            });
            let frame = index.nearest(us);
            let next = match handle {
                Handle::Start => index.range(frame.min(last), last),
                Handle::End => index.range(
                    first,
                    if us == total {
                        index.count()
                    } else {
                        frame.saturating_sub(1).max(first)
                    },
                ),
                _ => unreachable!(),
            };
            if let Ok(next) = next {
                self.write_range_from_strip(next, cx);
            }
            return;
        }
        // Dragging in Time follows the field's millisecond resolution. Indexed keyboard
        // positions keep FFmpeg's full timestamp precision.
        let minimum = if exact { 1 } else { 1000 };
        let us = if exact { us } else { (us / 1000) * 1000 };
        match handle {
            Handle::Start => range.start_us = us.min(end.saturating_sub(minimum)),
            Handle::End => {
                range.end_us = (us < total)
                    .then_some(us.max(range.start_us.saturating_add(minimum)).min(total))
            }
            _ => unreachable!(),
        }
        self.write_range_from_strip(range, cx);
    }

    pub(super) fn use_playhead(&mut self, start: bool, cx: &mut Context<Self>) {
        let mut at = self.range_editor.strip.playhead;
        // In Frames mode O includes the frame displayed at the playhead. The strip's right
        // handle itself is an exclusive boundary and can be moved to the following frame.
        if !start
            && self.range_editor.mode == Mode::Frames
            && let Ok(index) = self.frame_index()
        {
            at = index
                .timestamp(index.nearest(at) + 1)
                .or_else(|| self.total_video_us())
                .unwrap_or(at);
        }
        self.set_handle(
            if start { Handle::Start } else { Handle::End },
            at,
            false,
            cx,
        );
    }

    fn move_by_frames(&mut self, handle: Handle, now: u64, delta: i64, cx: &mut Context<Self>) {
        let Some(total) = self.total_video_us() else {
            return;
        };
        let at = if let Ok(index) = self.frame_index() {
            let last = index.count() + usize::from(matches!(handle, Handle::End));
            let frame = if matches!(handle, Handle::End) && now >= total {
                last
            } else {
                index.nearest(now)
            };
            let n = (frame as i64).saturating_add(delta).clamp(1, last as i64) as usize;
            index.timestamp(n).unwrap_or(total)
        } else {
            let width = self.nominal_frame_us();
            let frame = now.saturating_add(width / 2) / width;
            frame.saturating_add_signed(delta).saturating_mul(width)
        };
        self.set_handle(handle, at, true, cx);
    }

    pub(super) fn finish_pending_step(&mut self, cx: &mut Context<Self>) {
        if let Some((handle, from, delta)) = self.range_editor.strip.pending_step.take()
            && delta != 0
            && self.handle_time(handle, cx) == from
        {
            self.move_by_frames(handle, from, delta, cx);
        }
    }

    fn strip_key(&mut self, handle: Handle, key: &KeyDownEvent, cx: &mut Context<Self>) {
        let ks = &key.keystroke;
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            return;
        }
        match ks.key.as_str() {
            "i" => self.use_playhead(true, cx),
            "o" => self.use_playhead(false, cx),
            "left" | "right" => {
                let now = self.handle_time(handle, cx);
                let delta = if ks.key == "right" { 1i64 } else { -1 };
                if !ks.modifiers.shift {
                    self.set_handle(
                        handle,
                        now.saturating_add_signed(delta * 1_000_000),
                        true,
                        cx,
                    );
                } else if self.frame_index_finished() {
                    self.move_by_frames(handle, now, delta, cx);
                } else {
                    let pending = &mut self.range_editor.strip.pending_step;
                    let amount = pending
                        .filter(|(target, from, _)| (*target, *from) == (handle, now))
                        .map_or(delta, |(_, _, old)| old.saturating_add(delta));
                    *pending = Some((handle, now, amount));
                    self.load_frame_index(cx);
                    cx.notify();
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn timeline_handle(
        &self,
        handle: Handle,
        value: u64,
        ratio: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let p = palette(cx);
        let focuses = self
            .range_editor
            .strip
            .focus
            .as_ref()
            .expect("filmstrip focus configured");
        let focus = focuses[handle.slot()].clone();
        let is_playhead = matches!(handle, Handle::Playhead);
        div()
            .id(("convert-filmstrip-handle", handle.slot()))
            .role(Role::Slider)
            .aria_label(format!("{}, {}", handle.label(), time(value / 1000)))
            .track_focus(&focus)
            .absolute()
            .top_0()
            .left(relative(ratio))
            .ml(px(-5.))
            .h_full()
            .w(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeLeftRight)
            .focus(|style| style.border_1().border_color(p.text))
            .child(
                div()
                    .h_full()
                    .w(px(if is_playhead { 2. } else { 7. }))
                    .rounded(p.corner(2.))
                    .bg(if is_playhead { p.text } else { p.accent }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.range_editor.strip.drag.set(Some(handle));
                    window.focus(&focus, cx);
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                this.strip_key(handle, event, cx)
            }))
    }

    pub(super) fn render_filmstrip(&self, total: u64, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let points = |us: u64| (us.min(total) as f64 / total as f64) as f32;
        let start = self.handle_time(Handle::Start, cx);
        let end = self.handle_time(Handle::End, cx);
        let playhead = self.handle_time(Handle::Playhead, cx);
        let (l, r, play) = (points(start), points(end), points(playhead));
        let strip = &self.range_editor.strip;
        let tiles = strip.tiles.as_ref().and_then(|work| work.value.as_ref());
        let area = strip.bounds.clone();
        let drag = strip.drag.clone();
        let weak = cx.weak_entity();
        let shade = || {
            div()
                .absolute()
                .top_0()
                .h_full()
                .bg(p.background.opacity(0.67))
        };
        let controls = div()
            .id("convert-video-filmstrip")
            .relative()
            .h(px(46.))
            .w_full()
            .overflow_hidden()
            .rounded(p.corner(4.))
            .border_1()
            .border_color(p.border)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                    this.range_editor.strip.drag.set(Some(Handle::Playhead));
                    if let Some(focus) = &this.range_editor.strip.focus {
                        window.focus(&focus[Handle::Playhead.slot()], cx);
                    }
                    if let Some(at) = this.pointer_time(e.position.x) {
                        this.set_handle(Handle::Playhead, at, false, cx);
                    }
                    cx.stop_propagation();
                }),
            )
            .child(div().size_full().flex().children((0..TILES).map(|i| {
                let thumb = tiles
                    .and_then(|images| images.get(i))
                    .and_then(|thumb| thumb.as_ref());
                div()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .bg(p.surface)
                    .border_r_1()
                    .border_color(p.border)
                    .when_some(thumb, |d, preview| {
                        d.child(
                            img(preview.path().to_owned())
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        )
                    })
            })))
            .child(shade().left_0().w(relative(l)))
            .child(shade().right_0().w(relative(1. - r)))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .left(relative(l))
                    .w(relative((r - l).max(0.)))
                    .rounded(p.corner(3.))
                    .border_1()
                    .border_color(p.accent),
            )
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    canvas(
                        move |bounds, _, _| area.set(Some(bounds)),
                        move |_, _, window, _| {
                            let motion = weak.clone();
                            let dragging = drag.clone();
                            let release = drag.clone();
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && let Some(handle) = dragging.get()
                                {
                                    if e.pressed_button != Some(MouseButton::Left) {
                                        dragging.set(None);
                                    } else {
                                        let _ = motion.update(cx, |this, cx| {
                                            if let Some(at) = this.pointer_time(e.position.x) {
                                                this.set_handle(handle, at, false, cx);
                                            }
                                        });
                                    }
                                }
                            });
                            window.on_mouse_event(move |e: &MouseUpEvent, phase, _, _| {
                                if phase == DispatchPhase::Capture && e.button == MouseButton::Left
                                {
                                    release.set(None);
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
            )
            .child(self.timeline_handle(Handle::Playhead, playhead, play, cx))
            .child(self.timeline_handle(Handle::Start, start, l, cx))
            .child(self.timeline_handle(Handle::End, end, r, cx));
        div().flex().flex_col().gap(px(3.)).child(controls).child(
            div()
                .flex()
                .justify_between()
                .font_family(crate::theme::mono())
                .text_size(px(10.))
                .text_color(p.text_muted)
                .children((0..=5).map(|i| {
                    let ms = (u128::from(total) * i / 5000) as u64;
                    div().child(if total < 12_000_000 {
                        format!("{}.{:02}s", ms / 1000, (ms / 10) % 100)
                    } else {
                        xx_core::media::format_duration(ms)
                    })
                })),
        )
    }
}
