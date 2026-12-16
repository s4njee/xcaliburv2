//! Image resize controls and source-coordinate crop editing.
use std::{cell::Cell, path::PathBuf, rc::Rc};

use anyhow::Context as _;
use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, Pixels,
    Point, Styled, canvas, div, img, prelude::*, relative,
};
use mkit::button::{Button, Size, Variant};
use xx_convert::{
    BoxMode, CropRatio, CropRect, ImageCrop, ImageCropPreview, ImageGeometry, ImageHeader,
    ImageJob, ImageResize, PixelRect, Resample, Rotation, Sharpen,
};
use xx_ops::JobControl;

use super::{Convert, Kind, index_of, number};
use crate::{scale::px, theme::palette};

const RESIZE: &str = "Resize";
const LONGEST: &str = "Longest edge";
const WIDTH: &str = "Box width";
const HEIGHT: &str = "Box height";
const FIT: &str = "Fit";
const PERCENT: &str = "Scale %";
const KERNEL: &str = "Resample";
const NEVER: &str = "Never enlarge";
const SHARPEN: &str = "Sharpen after resize";
const CROP: &str = "Crop";
const ORIENTATION: &str = "Apply EXIF orientation";
const BOX_MODES: [BoxMode; 3] = [BoxMode::Fit, BoxMode::Fill, BoxMode::Stretch];

#[derive(Clone, Copy)]
struct Drag {
    from: (u32, u32),
    rect: PixelRect,
    draw: bool,
}

struct Reference {
    key: (PathBuf, bool, bool),
    control: JobControl,
    result: Option<anyhow::Result<(ImageHeader, Option<ImageCropPreview>)>>,
}

impl Drop for Reference {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

#[derive(Default)]
pub(super) struct ImageEditor {
    crop: ImageCrop,
    rotation: Rotation,
    flip: bool,
    reference: Option<Reference>,
    focus: Option<FocusHandle>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    drag: Rc<Cell<Option<Drag>>>,
}

impl Convert {
    pub(super) fn configure_image_geometry(&mut self, job: &ImageJob, cx: &mut Context<Self>) {
        let geometry = job.geometry();
        let (resize, edge, w, h, fit, percent) = match geometry.resize {
            ImageResize::Keep => (0, 2048, 1920, 1080, BoxMode::Fit, 50),
            ImageResize::Longest(edge) => (1, edge, 1920, 1080, BoxMode::Fit, 50),
            ImageResize::Box {
                width,
                height,
                mode,
            } => (2, 2048, width, height, mode, 50),
            ImageResize::Percent(pct) => (3, 2048, 1920, 1080, BoxMode::Fit, pct),
        };
        self.pick(
            RESIZE,
            ["Keep size", "Longest edge", "Fit in box", "Percent"],
            resize,
            cx,
        );
        self.text(LONGEST, &edge.to_string(), cx);
        self.text(WIDTH, &w.to_string(), cx);
        self.text(HEIGHT, &h.to_string(), cx);
        self.pick(
            FIT,
            ["Fit, keep aspect", "Fill and crop", "Stretch"],
            index_of(BOX_MODES, fit),
            cx,
        );
        self.text(PERCENT, &percent.to_string(), cx);
        self.pick(
            KERNEL,
            ["Lanczos3", "Mitchell", "Catmull-Rom", "Bilinear", "Nearest"],
            index_of(Resample::ALL, geometry.kernel),
            cx,
        );
        self.toggle(NEVER, geometry.never_enlarge, cx);
        self.pick(
            SHARPEN,
            ["Off", "Light", "Medium", "Strong"],
            index_of(Sharpen::ALL, geometry.sharpen),
            cx,
        );
        self.pick(
            CROP,
            ["None", "1:1", "4:5", "3:2", "16:9", "Free, draw on preview"],
            match geometry.crop {
                ImageCrop::None => 0,
                ImageCrop::Ratio { ratio, .. } => index_of(CropRatio::ALL, ratio) + 1,
                ImageCrop::Free(_) => 5,
            },
            cx,
        );
        self.toggle(ORIENTATION, geometry.apply_orientation, cx);
        self.image_editor = ImageEditor {
            crop: geometry.crop,
            rotation: geometry.rotation,
            flip: geometry.flip,
            focus: Some(cx.focus_handle()),
            ..Default::default()
        };
    }

    fn image_crop(&self, cx: &App) -> ImageCrop {
        let selected = self.choice(CROP, cx);
        match selected {
            0 => ImageCrop::None,
            5 => match self.image_editor.crop {
                ImageCrop::Free(rect) => ImageCrop::Free(rect),
                _ => ImageCrop::Free(CropRect::CENTERED),
            },
            n => {
                let ratio = CropRatio::ALL[n - 1];
                match self.image_editor.crop {
                    current @ ImageCrop::Ratio { ratio: old, .. } if old == ratio => current,
                    _ => ImageCrop::Ratio {
                        ratio,
                        anchor: (CropRect::UNIT / 2, CropRect::UNIT / 2),
                    },
                }
            }
        }
    }

    pub(super) fn read_image_geometry(&self, cx: &App) -> anyhow::Result<ImageGeometry> {
        let edge = |label| {
            number(self.string(label, cx), 1, 32768, label)?
                .with_context(|| format!("Enter {label} in pixels"))
        };
        let resize = match self.choice(RESIZE, cx) {
            1 => ImageResize::Longest(edge(LONGEST)?),
            2 => ImageResize::Box {
                width: edge(WIDTH)?,
                height: edge(HEIGHT)?,
                mode: BOX_MODES[self.choice(FIT, cx)],
            },
            3 => ImageResize::Percent(
                number(self.string(PERCENT, cx), 1, 400, PERCENT)?
                    .context("Enter a scale from 1–400%")? as u16,
            ),
            _ => ImageResize::Keep,
        };
        let geometry = ImageGeometry {
            resize,
            kernel: Resample::ALL[self.choice(KERNEL, cx)],
            never_enlarge: self.checked(NEVER),
            sharpen: Sharpen::ALL[self.choice(SHARPEN, cx)],
            crop: self.image_crop(cx),
            rotation: self.image_editor.rotation,
            flip: self.image_editor.flip,
            apply_orientation: self.checked(ORIENTATION),
        };
        if let Some(header) = self.image_reference().map(|(header, _)| *header) {
            geometry.plan(header)?;
        }
        Ok(geometry)
    }

    fn image_geometry_tab(&self, cx: &App) -> bool {
        self.kind == Kind::Images && self.tabs.read(cx).value() == Some("Size & crop")
    }

    pub(super) fn show_image_crop(&self, cx: &App) -> bool {
        self.image_geometry_tab(cx) && self.image_crop(cx) != ImageCrop::None
    }

    pub(super) fn sync_image_reference(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = self.tools.filter(|_| self.image_geometry_tab(cx)) else {
            return;
        };
        let key = (
            self.sources[self.current].path.clone(),
            self.checked(ORIENTATION),
            self.show_image_crop(cx),
        );
        if self
            .image_editor
            .reference
            .as_ref()
            .is_some_and(|work| work.key == key)
        {
            return;
        }
        self.image_editor.drag.set(None);
        self.image_editor.bounds.set(None);
        let control = JobControl::default();
        self.image_editor.reference = Some(Reference {
            key: key.clone(),
            control: control.clone(),
            result: None,
        });
        let worker = control.clone();
        let task = cx.background_spawn(async move {
            if key.2 {
                let preview = xx_convert::image_crop_preview(tools, &key.0, key.1, &worker)?;
                Ok((preview.header, Some(preview)))
            } else {
                xx_convert::probe_image(tools, &key.0, &worker).map(|header| (header, None))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !control.is_cancelled()
                    && let Some(reference) = &mut this.image_editor.reference
                {
                    reference.result = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn image_reference(&self) -> Option<&(ImageHeader, Option<ImageCropPreview>)> {
        let reference = self.image_editor.reference.as_ref()?;
        if reference.key.0 != self.sources[self.current].path {
            return None;
        }
        reference.result.as_ref()?.as_ref().ok()
    }

    pub(super) fn render_image_geometry(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let output = self
            .image_reference()
            .and_then(|(header, _)| self.read_image_geometry(cx).ok()?.plan(*header).ok())
            .map_or("Reading image dimensions…".into(), |plan| {
                format!("This image → {} × {}", plan.output.0, plan.output.1)
            });
        let crop = self.image_crop(cx);
        let angle = match self.image_editor.rotation {
            Rotation::None => "0°",
            Rotation::Clockwise90 => "90°",
            Rotation::Clockwise180 => "180°",
            Rotation::Clockwise270 => "270°",
        };
        let rotate = |label, name, id, turn| {
            Button::new(label)
                .aria_label(name)
                .id(id)
                .size(Size::Small)
                .variant(Variant::Ghost)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let i = index_of(Rotation::ALL, this.image_editor.rotation);
                    this.image_editor.rotation = Rotation::ALL[(i + turn) % 4];
                    cx.notify();
                }))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.pick_row(RESIZE, cx))
            .when(self.choice(RESIZE, cx) == 1, |d| {
                d.child(self.text_row(LONGEST, cx))
            })
            .when(self.choice(RESIZE, cx) == 2, |d| {
                d.child(
                    self.row(
                        "Fit inside",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.fields.texts[WIDTH].clone()),
                            )
                            .child("×")
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.fields.texts[HEIGHT].clone()),
                            ),
                        cx,
                    ),
                )
                .child(self.pick_row(FIT, cx))
            })
            .when(self.choice(RESIZE, cx) == 3, |d| {
                d.child(self.text_row(PERCENT, cx))
            })
            .child(
                self.row(
                    KERNEL,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(div().w(px(142.)).child(self.fields.picks[KERNEL].clone()))
                        .child(self.check(NEVER)),
                    cx,
                ),
            )
            .child(self.pick_row(SHARPEN, cx))
            .child(self.pick_row(CROP, cx))
            .when(crop != ImageCrop::None, |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_muted)
                        .child("The crop is applied before rotation and resizing."),
                )
            })
            .child(
                self.row(
                    "Orientation",
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(5.))
                        .child(rotate("↺", "Rotate left", 85611, 3))
                        .child(rotate("↻", "Rotate right", 85612, 1))
                        .child(
                            Button::new("⇋")
                                .aria_label("Flip horizontally")
                                .id(85613)
                                .size(Size::Small)
                                .variant(if self.image_editor.flip {
                                    Variant::Default
                                } else {
                                    Variant::Ghost
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.image_editor.flip = !this.image_editor.flip;
                                    cx.notify();
                                })),
                        )
                        .child(angle)
                        .child(self.check(ORIENTATION)),
                    cx,
                ),
            )
            .child(div().text_color(p.text_muted).child(output))
    }

    fn crop_point(&self, at: Point<Pixels>, size: (u32, u32)) -> Option<(u32, u32)> {
        let area = self.image_editor.bounds.get()?;
        let fraction = |position: Pixels, offset, length| (position - offset) / length;
        let x: f32 = fraction(at.x, area.origin.x, area.size.width);
        let y: f32 = fraction(at.y, area.origin.y, area.size.height);
        Some((
            (x.clamp(0., 1.) * size.0 as f32).round() as u32,
            (y.clamp(0., 1.) * size.1 as f32).round() as u32,
        ))
    }

    fn move_image_crop(
        &mut self,
        drag: Drag,
        point: Point<Pixels>,
        size: (u32, u32),
        cx: &mut Context<Self>,
    ) {
        let Some((x, y)) = self.crop_point(point, size) else {
            return;
        };
        let (sx, sy) = drag.from;
        let rect = if drag.draw {
            let left = x.min(sx).min(size.0 - 1);
            let top = y.min(sy).min(size.1 - 1);
            PixelRect {
                x: left,
                y: top,
                width: (x.max(sx) - left).max(1),
                height: (y.max(sy) - top).max(1),
            }
        } else {
            drag.rect
                .offset(x as i32 - sx as i32, y as i32 - sy as i32, size)
        };
        let next = self.image_crop(cx).place(rect, size);
        if self.image_editor.crop != next {
            self.image_editor.crop = next;
            cx.notify();
        }
    }

    pub(super) fn render_image_crop(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let crop = self.image_crop(cx);
        let ready = self.image_reference().and_then(|(header, source)| {
            let size = header.oriented(self.checked(ORIENTATION));
            Some((source.as_ref()?.path(), size, crop.pixels(size).ok()??))
        });
        let panel = div()
            .flex_none()
            .w(px(246.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().text_color(p.text_muted).child("Crop preview"));
        let Some((path, size, rect)) = ready else {
            let text = self
                .image_editor
                .reference
                .as_ref()
                .and_then(|r| r.result.as_ref())
                .and_then(|r| r.as_ref().err())
                .map_or("Preparing preview…".into(), ToString::to_string);
            return panel
                .child(self.thumb(self.current, 246., 182., cx))
                .child(text);
        };
        let scale = (246. / size.0 as f32).min(182. / size.1 as f32);
        let (left, top, wd, ht) = (
            rect.x as f32 / size.0 as f32,
            rect.y as f32 / size.1 as f32,
            rect.width as f32 / size.0 as f32,
            rect.height as f32 / size.1 as f32,
        );
        let shade = || div().absolute().bg(p.background.opacity(0.68));
        let focus = self
            .image_editor
            .focus
            .as_ref()
            .expect("configured image editor")
            .clone();
        let bounds = self.image_editor.bounds.clone();
        let dragging = self.image_editor.drag.clone();
        let release = self.image_editor.drag.clone();
        let weak = cx.weak_entity();
        let preview = div()
            .id("convert-image-crop")
            .relative()
            .overflow_hidden()
            .track_focus(&focus)
            .role(gpui::Role::Group)
            .aria_label(format!(
                "Image crop, x {}, y {}, {} by {} pixels. Arrow keys move it.",
                rect.x, rect.y, rect.width, rect.height
            ))
            .w(px(size.0 as f32 * scale))
            .h(px(size.1 as f32 * scale))
            .cursor(CursorStyle::Crosshair)
            .child(img(path).size_full().object_fit(ObjectFit::Fill))
            .child(shade().top_0().left_0().w_full().h(relative(top)))
            .child(
                shade()
                    .top(relative(top + ht))
                    .left_0()
                    .w_full()
                    .h(relative((1. - top - ht).max(0.))),
            )
            .child(
                shade()
                    .top(relative(top))
                    .left_0()
                    .w(relative(left))
                    .h(relative(ht)),
            )
            .child(
                shade()
                    .top(relative(top))
                    .left(relative(left + wd))
                    .w(relative((1. - left - wd).max(0.)))
                    .h(relative(ht)),
            )
            .child(
                div()
                    .absolute()
                    .top(relative(top))
                    .left(relative(left))
                    .w(relative(wd))
                    .h(relative(ht))
                    .border_1()
                    .border_color(p.accent),
            )
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    canvas(
                        move |area, _, _| bounds.set(Some(area)),
                        move |_, _, window, _| {
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && let Some(drag) = dragging.get()
                                {
                                    if event.pressed_button == Some(MouseButton::Left) {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.move_image_crop(drag, event.position, size, cx)
                                        });
                                    } else {
                                        dragging.set(None);
                                    }
                                }
                            });
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    release.set(None);
                                }
                            });
                        },
                    )
                    .size_full(),
                ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    let Some((x, y)) = this.crop_point(event.position, size) else {
                        return;
                    };
                    let inside = x >= rect.x
                        && x < rect.x + rect.width
                        && y >= rect.y
                        && y < rect.y + rect.height;
                    let draw =
                        matches!(crop, ImageCrop::Free(_)) && (!inside || event.modifiers.shift);
                    this.image_editor.drag.set(Some(Drag {
                        from: (x, y),
                        rect,
                        draw,
                    }));
                    window.focus(&focus, cx);
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let step = if event.keystroke.modifiers.shift {
                    10
                } else {
                    1
                };
                let (dx, dy) = match event.keystroke.key.as_str() {
                    "left" => (-step, 0),
                    "right" => (step, 0),
                    "up" => (0, -step),
                    "down" => (0, step),
                    _ => return,
                };
                this.image_editor.crop = crop.place(rect.offset(dx, dy, size), size);
                cx.notify();
                cx.stop_propagation();
            }));
        panel
            .child(
                div()
                    .h(px(182.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(p.corner(4.))
                    .bg(p.surface)
                    .child(preview),
            )
            .child(div().text_size(px(11.)).text_color(p.text_muted).child(
                if matches!(crop, ImageCrop::Free(_)) {
                    "Drag inside to move. Shift+drag to draw a new box."
                } else {
                    "Drag the box or use the arrow keys to move it."
                },
            ))
    }
}
