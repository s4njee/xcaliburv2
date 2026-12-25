use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use blackbird::Palette;
use gpui::{
    AnyElement, Bounds, ObjectFit, RenderImage, Window, canvas, div, fill, img, point, prelude::*,
    px, size,
};
use image::{Frame, RgbaImage};
use xview_core::{Overview, PREVIEW_EDGE, Viewport};

const TILE: u32 = 512;
const MAX_VISIBLE_TILES: usize = 110;

pub struct Picture {
    pub info: Overview,
    pub detail: Option<Arc<RgbaImage>>,
    overview: Arc<RenderImage>,
    tiles: HashMap<(u32, u32), Arc<RenderImage>>,
    /// The overview has every pixel, as it does while an animation plays.
    is_exact: bool,
}

impl Picture {
    pub fn new(mut info: Overview) -> Self {
        let overview = render_image(std::mem::take(&mut info.bitmap));
        Self {
            info,
            detail: None,
            overview,
            tiles: HashMap::new(),
            is_exact: false,
        }
    }

    pub fn dimensions(&self) -> [f32; 2] {
        let (width, height) = self.info.dimensions;
        [width as f32, height as f32]
    }

    /// Show another frame of the same size.
    pub fn replace(&mut self, image: Arc<RgbaImage>, window: &mut Window) {
        let (width, height) = image.dimensions();
        self.is_exact = width.max(height) <= PREVIEW_EDGE;
        let bitmap = if self.is_exact {
            image.as_ref().clone()
        } else {
            let scale = PREVIEW_EDGE as f32 / width.max(height) as f32;
            image::imageops::thumbnail(
                image.as_ref(),
                ((width as f32 * scale) as u32).max(1),
                ((height as f32 * scale) as u32).max(1),
            )
        };
        let previous = std::mem::replace(&mut self.overview, render_image(bitmap));
        let _ = window.drop_image(previous);
        for (_, tile) in self.tiles.drain() {
            let _ = window.drop_image(tile);
        }
        self.info.dimensions = (width, height);
        self.detail = Some(image);
    }

    pub fn release(self, window: &mut Window) {
        let _ = window.drop_image(self.overview);
        for tile in self.tiles.into_values() {
            let _ = window.drop_image(tile);
        }
    }

    pub fn geometry(&self, canvas: [f32; 2], view: Viewport, window: &Window) -> ([f32; 4], f32) {
        let source = self.dimensions();
        let scale = view.scale(canvas, source);
        let width = source[0] * scale;
        let height = source[1] * scale;
        let snap = |position: f32| {
            let device_scale = window.scale_factor();
            (position * device_scale).round() / device_scale
        };
        let left = snap((canvas[0] - width) * 0.5 + view.offset[0]);
        let top = snap((canvas[1] - height) * 0.5 + view.offset[1]);
        ([left, top, width, height], scale)
    }

    pub fn render(
        &mut self,
        canvas_size: [f32; 2],
        view: Viewport,
        window: &mut Window,
        palette: Palette,
    ) -> Vec<AnyElement> {
        let ([left, top, width, height], scale) = self.geometry(canvas_size, view, window);
        let right = left + width;
        let bottom = top + height;

        let mut elements = vec![
            checker(left, top, right, bottom, canvas_size, palette),
            placed(self.overview.clone(), left, top, width, height),
        ];

        let first_x = (-left / scale).max(0.) as u32 / TILE;
        let first_y = (-top / scale).max(0.) as u32 / TILE;
        let end_x = (((canvas_size[0] - left) / scale).ceil() as u32)
            .min(self.info.dimensions.0)
            .div_ceil(TILE);
        let end_y = (((canvas_size[1] - top) / scale).ceil() as u32)
            .min(self.info.dimensions.1)
            .div_ceil(TILE);
        let mut visible = HashSet::new();
        let native = scale * window.scale_factor();
        // Fit uses the overview when the full image is larger than the display.
        // At 100% we use the source pixels. Limit atlas growth on very large displays.
        if !self.is_exact
            && let Some(bitmap) = &self.detail
            && native >= 0.5
            && (end_x.saturating_sub(first_x) * end_y.saturating_sub(first_y)) as usize
                <= MAX_VISIBLE_TILES
        {
            for ty in first_y..end_y {
                for tx in first_x..end_x {
                    let x = tx * TILE;
                    let y = ty * TILE;
                    let w = TILE.min(bitmap.width() - x);
                    let h = TILE.min(bitmap.height() - y);
                    let tile = self.tiles.entry((tx, ty)).or_insert_with(|| {
                        render_image(
                            image::imageops::crop_imm(bitmap.as_ref(), x, y, w, h).to_image(),
                        )
                    });
                    visible.insert((tx, ty));
                    elements.push(placed(
                        tile.clone(),
                        left + x as f32 * scale,
                        top + y as f32 * scale,
                        w as f32 * scale,
                        h as f32 * scale,
                    ));
                }
            }
            // The tiles have their own alpha. Remove the overview underneath them.
            elements.remove(1);
        }
        self.tiles.retain(|key, image| {
            let keep = visible.contains(key);
            if !keep {
                let _ = window.drop_image(image.clone());
            }
            keep
        });
        if !visible.is_empty() {
            let _ = window.drop_image(self.overview.clone());
        }
        elements
    }
}

pub(crate) fn render_image(mut image: RgbaImage) -> Arc<RenderImage> {
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(image)]))
}

pub(crate) fn placed(image: Arc<RenderImage>, x: f32, y: f32, w: f32, h: f32) -> AnyElement {
    img(image)
        .object_fit(ObjectFit::Fill)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .into_any_element()
}

fn checker(
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    canvas_size: [f32; 2],
    palette: Palette,
) -> AnyElement {
    let x = left.max(0.);
    let y = top.max(0.);
    let w = (right.min(canvas_size[0]) - x).max(0.);
    let h = (bottom.min(canvas_size[1]) - y).max(0.);
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .h(px(h))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    window.paint_quad(fill(bounds, palette.bg_row_alt));
                    for row in 0..(h / 12.).ceil() as u32 {
                        for col in (row % 2..(w / 12.).ceil() as u32).step_by(2) {
                            let dx = col as f32 * 12.;
                            let dy = row as f32 * 12.;
                            let cell = Bounds::new(
                                bounds.origin + point(px(dx), px(dy)),
                                size(px((w - dx).min(12.)), px((h - dy).min(12.))),
                            );
                            window.paint_quad(fill(cell, palette.bg_elevated));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}
