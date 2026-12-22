use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct ImageEdit {
    /// Crop in the EXIF-oriented image before any user rotation.
    pub crop: [f32; 4],
    pub rotation: u8,
}

impl Default for ImageEdit {
    fn default() -> Self {
        Self {
            crop: [0., 0., 1., 1.],
            rotation: 0,
        }
    }
}

impl ImageEdit {
    pub fn crop_to(self, first: [f32; 2], last: [f32; 2]) -> Self {
        let unrotate = |[x, y]: [f32; 2]| match self.rotation {
            1 => [y, 1. - x],
            2 => [1. - x, 1. - y],
            3 => [1. - y, x],
            _ => [x, y],
        };
        let [x0, y0] = unrotate(first);
        let [x1, y1] = unrotate(last);
        let [left, top, right, bottom] = self.crop;
        let x = |fraction| left + (right - left) * fraction;
        let y = |fraction| top + (bottom - top) * fraction;
        Self {
            crop: [x(x0.min(x1)), y(y0.min(y1)), x(x0.max(x1)), y(y0.max(y1))],
            ..self
        }
    }

    pub fn pixel_crop(self, width: u32, height: u32) -> Option<[u32; 4]> {
        let [x0, y0, x1, y1] = self.crop;
        if width == 0
            || height == 0
            || self.rotation >= 4
            || !self.crop.into_iter().all(|n| (0. ..=1.).contains(&n))
            || x0 >= x1
            || y0 >= y1
        {
            return None;
        }
        let left = ((x0 * width as f32).round() as u32).min(width - 1);
        let top = ((y0 * height as f32).round() as u32).min(height - 1);
        let right = (x1 * width as f32).round() as u32;
        let bottom = (y1 * height as f32).round() as u32;
        Some([
            left,
            top,
            right.max(left + 1) - left,
            bottom.max(top + 1) - top,
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_compose_in_source_space_after_rotation() {
        let edit = ImageEdit {
            rotation: 1,
            crop: [0.25, 0., 0.75, 1.],
        };
        let crop = edit.crop_to([0.25, 0.], [0.75, 0.5]);
        assert_eq!(crop.pixel_crop(200, 120), Some([50, 30, 50, 60]));
    }
}
