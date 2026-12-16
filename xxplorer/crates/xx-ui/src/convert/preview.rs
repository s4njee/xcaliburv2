//! Before/after comparison of an actual encode, with a pannable output-pixel viewport.
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels,
    Point, Styled, Subscription, Window, canvas, div, img, prelude::*,
};
use mkit::segmented_control::{Item, SegmentedControl};
use xx_convert::{
    BatchImage, CropRect, ImageBatchEstimate, ImageJob, ImagePreview, ImageViewport,
    estimate_image_batch, estimate_image_bytes,
};
use xx_ops::JobControl;

use super::Convert;
use crate::{scale::px, theme::palette};

const WIDTH: f32 = 296.;
const HEIGHT: f32 = 222.;
const UNIT: f32 = CropRect::UNIT as f32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Zoom {
    Fit,
    Actual,
    Double,
}

impl Zoom {
    fn factor(self) -> Option<f32> {
        match self {
            Self::Fit => None,
            Self::Actual => Some(1.),
            Self::Double => Some(2.),
        }
    }

    fn viewport(self, center: (u32, u32), scale: f32) -> Option<ImageViewport> {
        let logical = |n: f32| f32::from(px(n));
        let factor = self.factor()?;
        Some(ImageViewport {
            visible: (
                (logical(WIDTH) * scale / factor).round() as u32,
                (logical(HEIGHT) * scale / factor).round() as u32,
            ),
            center,
        })
    }
}

#[derive(Clone, PartialEq)]
struct Settings {
    path: PathBuf,
    job: ImageJob,
}

#[derive(Clone, PartialEq)]
struct Key {
    settings: Settings,
    viewport: Option<ImageViewport>,
    zoom: Zoom,
}

struct Work {
    key: Key,
    control: JobControl,
    status: Option<Result<(), String>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

struct BatchWork {
    job: ImageJob,
    sources: Vec<(PathBuf, u64, Option<std::time::SystemTime>)>,
    control: JobControl,
    result: Option<Result<ImageBatchEstimate, String>>,
}

impl Drop for BatchWork {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Divider,
    Pan {
        start: Point<Pixels>,
        center: (u32, u32),
        image: (u32, u32),
        zoom: Zoom,
        scale: f32,
    },
}

pub(super) struct Comparison {
    zoom: Entity<SegmentedControl>,
    _zoom_sub: Subscription,
    divider_focus: FocusHandle,
    pan_focus: FocusHandle,
    split: u8,
    center: (u32, u32),
    area: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Rc<Cell<Option<Drag>>>,
    work: Option<Work>,
    shown: Option<(Key, Arc<ImagePreview>)>,
    whole: Option<(Settings, Measurement)>,
    batch: Option<BatchWork>,
}

#[derive(Clone, Copy)]
struct Measurement {
    bytes: u64,
    pixels: u64,
    output: (u32, u32),
    entire: bool,
}

impl From<&ImagePreview> for Measurement {
    fn from(sample: &ImagePreview) -> Self {
        Self {
            bytes: sample.sample_bytes,
            pixels: sample.region.area(),
            output: sample.output,
            entire: sample.is_whole(),
        }
    }
}

impl Comparison {
    pub(super) fn new(cx: &mut Context<Convert>) -> Self {
        let zoom = cx.new(|_| {
            SegmentedControl::new(
                "Preview zoom",
                vec![
                    Item::new("fit", "Fit"),
                    Item::new("actual", "100%"),
                    Item::new("double", "200%"),
                ],
                Some("fit".into()),
            )
        });
        let sub = cx.observe(&zoom, |this, _, cx| {
            this.comparison.drag.set(None);
            cx.notify();
        });
        Self {
            zoom,
            _zoom_sub: sub,
            divider_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            pan_focus: cx.focus_handle().tab_index(0).tab_stop(true),
            split: 50,
            center: ImageViewport::CENTER,
            area: Default::default(),
            drag: Default::default(),
            work: None,
            shown: None,
            whole: None,
            batch: None,
        }
    }

    fn zoom(&self, cx: &App) -> Zoom {
        match self.zoom.read(cx).value() {
            Some("actual") => Zoom::Actual,
            Some("double") => Zoom::Double,
            _ => Zoom::Fit,
        }
    }
}

fn pan_center(center: (u32, u32), image: (u32, u32), dx: f32, dy: f32) -> (u32, u32) {
    let axis = |at: u32, pixels: u32, delta: f32| {
        (at as f32 + delta * UNIT / pixels as f32)
            .round()
            .clamp(0., UNIT) as u32
    };
    (axis(center.0, image.0, dx), axis(center.1, image.1, dy))
}

impl Convert {
    pub(super) fn sync_image_preview(
        &mut self,
        job: Option<ImageJob>,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let Some((tools, mut job)) = self.tools.zip(job) else {
            self.comparison.work = None;
            if !self.show_image_crop(cx) {
                self.comparison.shown = None;
                self.comparison.whole = None;
            }
            return;
        };
        if job.uses_dimension_tokens() {
            job.geometry = Some(job.geometry());
        }
        job.output = Default::default();
        job.trash_originals = false;
        let settings = Settings {
            path: self.sources[self.current].path.clone(),
            job,
        };
        let previous = self
            .comparison
            .work
            .as_ref()
            .map(|w| &w.key.settings)
            .or_else(|| self.comparison.shown.as_ref().map(|(key, _)| &key.settings));
        if previous.is_some_and(|other| other.path != settings.path) {
            self.comparison.center = ImageViewport::CENTER;
            self.comparison.drag.set(None);
        }
        if self
            .comparison
            .shown
            .as_ref()
            .is_some_and(|(key, _)| key.settings != settings)
        {
            self.comparison.shown = None;
        }
        if self
            .comparison
            .whole
            .as_ref()
            .is_some_and(|(key, _)| *key != settings)
        {
            self.comparison.whole = None;
        }
        let zoom = self.comparison.zoom(cx);
        let key = Key {
            settings,
            viewport: zoom.viewport(self.comparison.center, scale),
            zoom,
        };
        if self
            .comparison
            .work
            .as_ref()
            .is_some_and(|old| old.key == key)
        {
            return;
        }
        if self
            .comparison
            .shown
            .as_ref()
            .is_some_and(|(old, _)| *old == key)
        {
            self.comparison.work = None;
            return;
        }
        let control = JobControl::default();
        self.comparison.work = Some(Work {
            key: key.clone(),
            control: control.clone(),
            status: None,
        });
        let worker_key = key.clone();
        let worker_control = control.clone();
        let executor = cx.background_executor().clone();
        let task = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(300)).await;
            worker_control.check()?;
            xx_convert::preview_image_region(
                tools,
                &worker_key.settings.path,
                &worker_key.settings.job,
                worker_key.viewport,
                &worker_control,
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(work) = &mut this.comparison.work
                    && work.key == key
                {
                    match result {
                        Ok(sample) => {
                            if sample.is_whole() {
                                this.comparison.whole =
                                    Some((key.settings.clone(), Measurement::from(&sample)));
                            }
                            this.comparison.shown = Some((key, Arc::new(sample)));
                            work.status = Some(Ok(()));
                        }
                        Err(error) => work.status = Some(Err(error.to_string())),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn sync_image_batch(&mut self, job: Option<&ImageJob>, cx: &mut Context<Self>) {
        let Some((tools, job)) = self.tools.zip(job).filter(|_| self.sources.len() > 1) else {
            self.comparison.batch = None;
            return;
        };
        let mut job = job.clone();
        if job.uses_dimension_tokens() {
            job.geometry = Some(job.geometry());
        }
        job.output = Default::default();
        job.trash_originals = false;
        if self.comparison.batch.as_ref().is_some_and(|work| {
            work.job == job
                && work.sources.len() == self.sources.len()
                && work
                    .sources
                    .iter()
                    .zip(&self.sources)
                    .all(|((path, size, modified), entry)| {
                        *path == entry.path && *size == entry.size && *modified == entry.modified
                    })
        }) {
            return;
        }
        let control = JobControl::default();
        let sources = self
            .sources
            .iter()
            .map(|entry| (entry.path.clone(), entry.size, entry.modified))
            .collect();
        self.comparison.batch = Some(BatchWork {
            job: job.clone(),
            sources,
            control: control.clone(),
            result: None,
        });
        let photos = self
            .sources
            .iter()
            .enumerate()
            .map(|(i, entry)| BatchImage {
                path: entry.path.clone(),
                bytes: entry.size,
                header: self.image_headers.get(i).copied().flatten(),
            })
            .collect::<Vec<_>>();
        let worker_control = control.clone();
        let executor = cx.background_executor().clone();
        let work = cx.background_spawn(async move {
            executor.timer(Duration::from_millis(650)).await;
            worker_control.check()?;
            estimate_image_batch(tools, &photos, &job, &worker_control)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(work) = &mut this.comparison.batch
                {
                    work.result = Some(result.map_err(|error| format!("{error:#}")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn change_divider(&mut self, x: Pixels, cx: &mut Context<Self>) {
        if let Some(area) = self.comparison.area.get() {
            let p: f32 = (x - area.origin.x) / area.size.width;
            let split = (p.clamp(0., 1.) * 100.).round() as u8;
            if split != self.comparison.split {
                self.comparison.split = split;
                cx.notify();
            }
        }
    }

    fn change_pan(
        &mut self,
        center: (u32, u32),
        zoom: Zoom,
        scale: f32,
        image: (u32, u32),
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = zoom.viewport(center, scale) {
            let clamped = view.actual_center(image);
            if self.comparison.center != clamped {
                self.comparison.center = clamped;
                cx.notify();
            }
        }
    }

    fn image_size_cards(&self, cx: &App) -> impl IntoElement {
        let p = palette(cx);
        let selected_bytes = self.sources[self.current].size;
        let total_bytes = self
            .sources
            .iter()
            .fold(0u64, |total, entry| total.saturating_add(entry.size));
        let measured = self
            .comparison
            .whole
            .as_ref()
            .map(|(_, measure)| *measure)
            .or_else(|| {
                self.comparison
                    .shown
                    .as_ref()
                    .map(|(_, sample)| Measurement::from(sample.as_ref()))
            });
        let (image, approximate) = measured.map_or((None, true), |measure| {
            let image_area = u64::from(measure.output.0) * u64::from(measure.output.1);
            (
                estimate_image_bytes(measure.bytes, measure.pixels, image_area),
                !measure.entire,
            )
        });
        let count = self.sources.len();
        let batch = self
            .comparison
            .batch
            .as_ref()
            .and_then(|work| work.result.as_ref());
        let (total, total_approximate) = if count == 1 {
            (image, approximate)
        } else if let Some(Ok(estimate)) = batch {
            (Some(estimate.bytes), !estimate.is_measured())
        } else {
            (None, true)
        };
        let text = |bytes, approx| match bytes {
            Some(n) if approx => format!("≈ {}", xx_core::format_size(n)),
            Some(n) => xx_core::format_size(n),
            None => "—".into(),
        };
        let comparison = |before: u64, after: u64| {
            if before == 0 || before == after {
                format!("was {}", xx_core::format_size(before))
            } else {
                let percent = 100. * before.abs_diff(after) as f64 / before as f64;
                let percent = if percent < 1. {
                    "<1".into()
                } else {
                    format!("{percent:.0}")
                };
                format!(
                    "{percent}% {} than {}",
                    if after < before { "smaller" } else { "larger" },
                    xx_core::format_size(before)
                )
            }
        };
        let card = |label: String, amount: String, details: String| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(8.))
                .flex_1()
                .min_w_0()
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .rounded(p.corner(4.))
                .child(div().text_size(px(11.)).child(label))
                .child(div().text_size(px(17.)).text_color(p.text).child(amount))
                .child(div().text_size(px(11.)).child(details))
        };
        let note = match batch {
            Some(Ok(estimate)) if estimate.is_measured() => {
                "Measured every image in the batch.".into()
            }
            Some(Ok(estimate)) => format!(
                "Batch estimate from {} of {} images, sampled across formats and detail.",
                estimate.measured_images, estimate.total_images
            ),
            Some(Err(error)) => format!("Batch estimate unavailable. {error}"),
            None if self.comparison.batch.is_some() => "Measuring images for the batch…".into(),
            None if image.is_none() => {
                "Sizes are estimates until the preview finishes encoding.".into()
            }
            None if approximate => {
                "Estimated from the visible region. Fit measures the entire image.".into()
            }
            None => "Measured from the whole-image encode.".into(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(card(
                        "This image".into(),
                        text(image, approximate),
                        format!("was {}", xx_core::format_size(selected_bytes)),
                    ))
                    .child(card(
                        format!("All {count}"),
                        text(total, total_approximate),
                        total.map_or_else(
                            || format!("was {}", xx_core::format_size(total_bytes)),
                            |bytes| comparison(total_bytes, bytes),
                        ),
                    )),
            )
            .child(div().min_h(px(25.)).text_size(px(11.)).child(note))
    }

    pub(super) fn render_image_preview(&self, scale: f32, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let state = &self.comparison;
        let zoom = state.zoom(cx);
        let split = f32::from(state.split) / 100.;
        let (width, height) = (px(WIDTH), px(HEIGHT));
        let sample = state.shown.as_ref();
        let image = sample.map(|(_, sample)| sample.output);
        let ready = sample.is_some();
        let area = state.area.clone();
        let dragging = state.drag.clone();
        let release = state.drag.clone();
        let weak = cx.weak_entity();
        let pan_focus = state.pan_focus.clone();
        let divider_focus = state.divider_focus.clone();
        let viewport = div()
            .id("convert-image-preview")
            .track_focus(&pan_focus)
            .role(gpui::Role::Group)
            .aria_label("Comparison preview. Drag or use arrows to pan when zoomed.")
            .relative()
            .overflow_hidden()
            .w(width)
            .h(height)
            .rounded(p.corner(4.))
            .bg(p.surface)
            .when(zoom != Zoom::Fit, |d| d.cursor(CursorStyle::OpenHand))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    if let Some(image) = image
                        && let Some(view) = zoom.viewport(this.comparison.center, scale)
                    {
                        this.comparison.drag.set(Some(Drag::Pan {
                            start: event.position,
                            center: view.actual_center(image),
                            image,
                            zoom,
                            scale,
                        }));
                        window.focus(&pan_focus, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.comparison.divider_focus.is_focused(window) {
                    let n = if event.keystroke.modifiers.shift {
                        10
                    } else {
                        1
                    };
                    let split = this.comparison.split;
                    this.comparison.split = match event.keystroke.key.as_str() {
                        "left" => split.saturating_sub(n),
                        "right" => split.saturating_add(n).min(100),
                        "home" => 0,
                        "end" => 100,
                        _ => return,
                    };
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let Some(image) = image else { return };
                let Some(view) = zoom.viewport(this.comparison.center, scale) else {
                    return;
                };
                let n = if event.keystroke.modifiers.shift {
                    64.
                } else {
                    16.
                };
                let (dx, dy) = match event.keystroke.key.as_str() {
                    "left" => (-n, 0.),
                    "right" => (n, 0.),
                    "up" => (0., -n),
                    "down" => (0., n),
                    _ => return,
                };
                this.change_pan(
                    pan_center(view.actual_center(image), image, dx, dy),
                    zoom,
                    scale,
                    image,
                    cx,
                );
                cx.stop_propagation();
            }))
            .when_none(&sample, |d| {
                d.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.thumb(self.current, WIDTH, HEIGHT, cx)),
                )
            })
            .when_some(sample, |d, (key, sample)| {
                let (w, h) = if let Some(factor) = key.zoom.factor() {
                    (
                        (gpui::px(sample.region.width as f32 * factor / scale)).min(width),
                        (gpui::px(sample.region.height as f32 * factor / scale)).min(height),
                    )
                } else {
                    (width, height)
                };
                let whole = |path| {
                    div()
                        .absolute()
                        .left((width - w) / 2.)
                        .top((height - h) / 2.)
                        .child(img(path).w(w).h(h).object_fit(ObjectFit::Contain))
                };
                d.child(whole(sample.after()))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .w(width * split)
                            .h_full()
                            .overflow_hidden()
                            .child(whole(sample.before())),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(width * split)
                            .top_0()
                            .h_full()
                            .w(px(2.))
                            .bg(p.accent),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(5.))
                            .top(px(5.))
                            .px(px(5.))
                            .rounded(p.corner(2.))
                            .text_size(px(10.))
                            .bg(p.background)
                            .text_color(p.text)
                            .child("Original"),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(5.))
                            .top(px(5.))
                            .px(px(5.))
                            .rounded(p.corner(2.))
                            .text_size(px(10.))
                            .bg(p.background)
                            .text_color(p.text)
                            .child(key.settings.job.format.label()),
                    )
            })
            .child(
                div().absolute().left_0().top_0().size_full().child(
                    canvas(
                        move |bounds, _, _| area.set(Some(bounds)),
                        move |_, _, window: &mut Window, _| {
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase != DispatchPhase::Capture {
                                    return;
                                }
                                if event.pressed_button != Some(MouseButton::Left) {
                                    dragging.set(None);
                                    return;
                                }
                                if let Some(drag) = dragging.get() {
                                    let _ = weak.update(cx, |this, cx| match drag {
                                        Drag::Divider => this.change_divider(event.position.x, cx),
                                        Drag::Pan {
                                            start,
                                            center,
                                            image,
                                            zoom,
                                            scale,
                                        } => {
                                            let factor = scale / zoom.factor().unwrap_or(1.);
                                            let dx = f32::from(start.x - event.position.x) * factor;
                                            let dy = f32::from(start.y - event.position.y) * factor;
                                            this.change_pan(
                                                pan_center(center, image, dx, dy),
                                                zoom,
                                                scale,
                                                image,
                                                cx,
                                            );
                                        }
                                    });
                                }
                            });
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    release.set(None)
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
            )
            .when(ready, |d| {
                d.child(
                    div()
                        .id("convert-comparison-divider")
                        .absolute()
                        .left((width * split - px(6.)).clamp(px(0.), width - px(12.)))
                        .top_0()
                        .h_full()
                        .w(px(12.))
                        .role(gpui::Role::Slider)
                        .aria_label("Comparison divider")
                        .aria_value(format!("{} percent", state.split))
                        .track_focus(&divider_focus)
                        .cursor(CursorStyle::ResizeLeftRight)
                        .focus(|d| d.border_1().border_color(p.accent))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                                this.comparison.drag.set(Some(Drag::Divider));
                                window.focus(&divider_focus, cx);
                                this.change_divider(event.position.x, cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
            });
        let badge = match (state.work.as_ref(), sample) {
            (Some(work), _) if work.status.is_none() => "Encoding preview…".into(),
            (Some(work), _) if let Some(Err(error)) = &work.status => {
                let reason = error
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or(error)
                    .chars()
                    .take(90)
                    .collect::<String>();
                format!("Preview unavailable · {reason}")
            }
            (_, Some((key, sample))) => format!(
                "{} · {} · {} {}",
                key.settings.job.format.label(),
                if key.settings.job.lossless || key.settings.job.format.lossless_only() {
                    "Lossless".into()
                } else {
                    format!("Quality {}", key.settings.job.quality)
                },
                xx_core::format_size(sample.sample_bytes),
                if sample.is_whole() {
                    "encode"
                } else {
                    "sample"
                },
            ),
            _ => "Preview unavailable".into(),
        };
        div()
            .flex_none()
            .w(width)
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_color(p.text_muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child("Preview")
                    .child(state.zoom.clone()),
            )
            .child(viewport)
            .child(div().min_h(px(16.)).text_size(px(11.)).child(badge))
            .child(self.image_size_cards(cx))
    }
}
