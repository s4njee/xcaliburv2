use gpui::{Context, Pixels, Point, Window, div, prelude::*, px};
use xview_core::image_edit::ImageEdit;

use crate::{Viewer, picture::Picture};

gpui::actions!(xview_image_edit, [Crop, Undo, Redo, SaveImage]);

#[derive(Default)]
pub struct ImageHistory {
    pub current: ImageEdit,
    undo: Vec<ImageEdit>,
    redo: Vec<ImageEdit>,
}

impl ImageHistory {
    fn apply(&mut self, edit: ImageEdit) {
        if self.undo.len() == 64 {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(&mut self.current, edit));
        self.redo.clear();
    }

    fn step(&mut self, undo: bool) -> bool {
        let (from, to) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        if let Some(edit) = from.pop() {
            to.push(std::mem::replace(&mut self.current, edit));
            return true;
        }
        false
    }
}

#[derive(Default)]
pub struct CropDrag {
    pub active: bool,
    points: Option<([f32; 2], [f32; 2])>,
}

impl CropDrag {
    pub fn overlay(&self, box_: [f32; 4], palette: blackbird::Palette) -> Option<impl IntoElement> {
        let ([x0, y0], [x1, y1]) = self.points?;
        let [left, top, width, height] = box_;
        Some(
            div()
                .absolute()
                .left(px(left + x0.min(x1) * width))
                .top(px(top + y0.min(y1) * height))
                .w(px((x1 - x0).abs() * width))
                .h(px((y1 - y0).abs() * height))
                .border_2()
                .border_color(palette.focus),
        )
    }
}

impl Viewer {
    pub(super) fn toggle_crop(&mut self, cx: &mut Context<Self>) {
        if self.picture.as_ref().is_some_and(|p| p.detail.is_some()) {
            // Crop what is on the screen, not a moving picture.
            self.pause(cx);
            self.crop = CropDrag {
                active: !self.crop.active,
                points: None,
            };
            cx.notify();
        }
    }

    pub(super) fn rotate_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picture.is_some() {
            let mut edit = self.entries[self.active].edits().current;
            edit.rotation = (edit.rotation + 1) % 4;
            self.apply_edit(edit, window, cx);
        }
    }

    pub(super) fn image_history(
        &mut self,
        undo: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.entries.get_mut(self.active)
            && entry.edits().step(undo)
        {
            self.refresh_edit(window, cx);
        }
    }

    pub(super) fn start_crop(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(point) = self.crop_point(position, window, false) {
            self.crop.points = Some((point, point));
            cx.notify();
        }
    }

    pub(super) fn move_crop(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(point) = self.crop_point(position, window, true)
            && let Some((_, end)) = &mut self.crop.points
        {
            *end = point;
            cx.notify();
        }
    }

    pub(super) fn finish_crop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((first, last)) = self.crop.points.take()
            && let Some(picture) = &self.picture
        {
            let [width, height] = picture.dimensions();
            if (first[0] - last[0]).abs() * width >= 2. && (first[1] - last[1]).abs() * height >= 2.
            {
                let edit = self.entries[self.active]
                    .edits()
                    .current
                    .crop_to(first, last);
                self.apply_edit(edit, window, cx);
            }
            cx.notify();
        }
    }

    fn crop_point(
        &self,
        position: Point<Pixels>,
        window: &Window,
        clamp: bool,
    ) -> Option<[f32; 2]> {
        let picture = self.picture.as_ref()?;
        let canvas = self.canvas_size(window);
        let viewport = window.viewport_size();
        let view = self.entries[self.active].view;
        let ([left, top, width, height], _) = picture.geometry(canvas, view, window);
        let x = (f32::from(position.x - viewport.width) + canvas[0] - left) / width;
        let y = (f32::from(position.y - viewport.height) + canvas[1] - top) / height;
        if clamp || ((0. ..=1.).contains(&x) && (0. ..=1.).contains(&y)) {
            return Some([x.clamp(0., 1.), y.clamp(0., 1.)]);
        }
        None
    }

    fn apply_edit(&mut self, edit: ImageEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.entries[self.active].edits().apply(edit);
        self.refresh_edit(window, cx);
    }

    fn refresh_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.entries[self.active].view.offset = [0.; 2];
        self.select(self.active, window, cx);
    }

    #[cfg(target_os = "linux")]
    pub(super) fn save_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use image::ImageEncoder;

        let Some(image) = self
            .picture
            .as_ref()
            .and_then(|picture: &Picture| picture.detail.clone())
        else {
            return;
        };
        let source = self.entries[self.active].path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = crate::save_copy::save(&source, "png", cx, move |file| {
                image::codecs::png::PngEncoder::new(file)
                    .write_image(
                        image.as_raw(),
                        image.width(),
                        image.height(),
                        image::ExtendedColorType::Rgba8,
                    )
                    .map_err(std::io::Error::other)
            })
            .await;
            let _ = this.update_in(cx, |viewer, window, cx| {
                viewer.restore_focus(window, cx);
                if let Err(error) = result {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not save the image",
                        Some(&error),
                        &["OK"],
                        cx,
                    ));
                }
            });
        })
        .detach();
    }
}
