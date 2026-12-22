//! Image transport and viewport geometry shared by the viewer and worker.
use std::io::{self, Read, Write};

use image::RgbaImage;
pub mod document;
pub mod image_edit;
pub mod organize;
pub mod pdf;
pub mod print;

pub const MAX_PIXELS: u64 = 64_000_000;
pub const MAX_EDGE: u32 = 32_768;
pub const MAX_INPUT: u64 = 128 << 20;
pub const PREVIEW_EDGE: u32 = 2048;

pub struct Preview {
    pub image: RgbaImage,
    pub overview: Overview,
}

pub struct Overview {
    pub bitmap: RgbaImage,
    pub dimensions: (u32, u32),
    pub kind: String,
    pub first_only: bool,
    pub file_bytes: u64,
}

impl Preview {
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        let overview = &self.overview;
        out.write_all(&overview.file_bytes.to_le_bytes())?;
        out.write_all(&[overview.kind.len() as u8, u8::from(overview.first_only)])?;
        out.write_all(overview.kind.as_bytes())?;
        out.write_all(&overview.dimensions.0.to_le_bytes())?;
        out.write_all(&overview.dimensions.1.to_le_bytes())?;
        out.write_all(&overview.bitmap.width().to_le_bytes())?;
        out.write_all(&overview.bitmap.height().to_le_bytes())?;
        out.write_all(overview.bitmap.as_raw())?;
        out.write_all(self.image.as_raw())
    }

    pub fn read(mut input: impl Read) -> io::Result<Self> {
        let overview = Overview::read(&mut input)?;
        let image = Overview::read_detail(input, overview.dimensions)?;
        Ok(Self { image, overview })
    }
}

impl Overview {
    pub fn read(mut input: impl Read) -> io::Result<Self> {
        let mut bytes = [0; 8];
        input.read_exact(&mut bytes)?;
        let file_bytes = u64::from_le_bytes(bytes);
        let mut metadata = [0; 2];
        input.read_exact(&mut metadata)?;
        let mut kind = vec![0; metadata[0] as usize];
        input.read_exact(&mut kind)?;
        let kind = String::from_utf8(kind).map_err(io::Error::other)?;
        let dimensions = read_dimensions(&mut input, MAX_EDGE)?;
        let (width, height) = read_dimensions(&mut input, PREVIEW_EDGE)?;
        Ok(Self {
            dimensions,
            bitmap: read_bitmap(&mut input, width, height)?,
            kind,
            first_only: metadata[1] != 0,
            file_bytes,
        })
    }

    pub fn read_detail(input: impl Read, dimensions: (u32, u32)) -> io::Result<RgbaImage> {
        check_dimensions(dimensions.0, dimensions.1, MAX_EDGE)?;
        read_bitmap(input, dimensions.0, dimensions.1)
    }
}

pub fn check_dimensions(width: u32, height: u32, max_edge: u32) -> io::Result<()> {
    if width == 0
        || height == 0
        || width > max_edge
        || height > max_edge
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Image exceeds xview's size limit",
        ));
    }
    Ok(())
}

fn read_dimensions(input: &mut impl Read, max_edge: u32) -> io::Result<(u32, u32)> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    let width = u32::from_le_bytes(bytes);
    input.read_exact(&mut bytes)?;
    let height = u32::from_le_bytes(bytes);
    check_dimensions(width, height, max_edge)?;
    Ok((width, height))
}

fn read_bitmap(mut input: impl Read, width: u32, height: u32) -> io::Result<RgbaImage> {
    let mut pixels = vec![0; width as usize * height as usize * 4];
    input.read_exact(&mut pixels)?;
    RgbaImage::from_raw(width, height, pixels).ok_or_else(|| io::Error::other("Invalid bitmap"))
}

#[derive(Clone, Copy, Default)]
pub struct Viewport {
    /// Logical pixels per source pixel. None follows the fit scale.
    pub zoom: Option<f32>,
    pub offset: [f32; 2],
}

impl Viewport {
    pub fn scale(self, canvas: [f32; 2], source: [f32; 2]) -> f32 {
        self.zoom
            .unwrap_or_else(|| (canvas[0] / source[0]).min(canvas[1] / source[1]))
    }

    pub fn center_on_zoom(&mut self, current: f32, next: f32, anchor: [f32; 2]) {
        for (pan, at) in self.offset.iter_mut().zip(anchor) {
            *pan = at - (at - *pan) * (next / current);
        }
        self.zoom = Some(next);
    }

    pub fn clamp_pan(&mut self, canvas: [f32; 2], source: [f32; 2]) {
        let scale = self.scale(canvas, source);
        for axis in 0..2 {
            let limit = ((source[axis] * scale - canvas[axis]) * 0.5).max(0.);
            self.offset[axis] = self.offset[axis].clamp(-limit, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_zoom_preserves_source_coordinate() {
        let mut view = Viewport {
            offset: [12., -35.],
            ..Viewport::default()
        };
        view.center_on_zoom(2., 4., [70., 21.]);
        assert_eq!(view.offset, [-46., -91.]);
    }

    #[test]
    fn damaged_transport_is_rejected() {
        let mut header = vec![0; 10];
        header.extend(u32::MAX.to_le_bytes());
        header.extend(4_u32.to_le_bytes());
        assert!(Preview::read(header.as_slice()).is_err());
    }
}
