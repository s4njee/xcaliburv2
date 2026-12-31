//! Build the app icon's files from the owner's picture, `assets/icons/app-icon-source.jpeg`: a
//! folder and its shadow on white.
//!
//! On Linux and Windows the icon is the folder itself, cut out of the white. On the Mac it is the
//! picture as a rounded square that keeps to Apple's 1024 px grid, because macOS 26 puts a grey
//! tile behind any other shape.
//!
//! The files it writes are committed, so a build doesn't run it:
//! `cargo run -p xx-thumb --example make_icons`

use std::path::Path;

use image::imageops::{self, FilterType};
use image::{Rgba, Rgba32FImage, RgbaImage};

const NAME: &str = "dev.xxplorer.Xxplorer.png";
/// Where the folder is in the picture: its middle and its width.
const MIDDLE: (f64, f64) = (704.5, 703.0);
const WIDTH: f64 = 1049.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
    let picture = image::open(icons.join("app-icon-source.jpeg"))?.to_rgba8();
    let folder = cut_out(&picture);
    for size in [16, 22, 24, 32, 48, 64, 128, 256, 512] {
        let share = if size < 48 { 1.0 } else { 0.92 };
        scaled(&folder, size, share)
            .save(icons.join(format!("hicolor/{size}x{size}/apps/{NAME}")))?;
    }
    let mut mac = RgbaImage::new(1024, 1024);
    imageops::replace(&mut mac, &tile(&picture, 824, 0.76), 100, 100);
    mac.save(icons.join("macos").join(NAME))?;
    Ok(())
}

/// The folder and its shadow without the white behind them, with premultiplied alpha.
fn cut_out(picture: &RgbaImage) -> Rgba32FImage {
    let (width, height) = picture.dimensions();
    // The folder is coloured; the white and the shadow are grey.
    let folder = |x: u32, y: u32| {
        let [r, g, b, _] = picture.get_pixel(x, y).0;
        r.max(g).max(b) - r.min(g).min(b) > 40
    };
    let around = |x: u32, y: u32| {
        (y.saturating_sub(1)..=(y + 1).min(height - 1))
            .flat_map(move |v| (x.saturating_sub(1)..=(x + 1).min(width - 1)).map(move |u| (u, v)))
    };
    let inner = |x: u32, y: u32| around(x, y).all(|(u, v)| folder(u, v));
    Rgba32FImage::from_fn(width, height, |x, y| {
        let colour = |x: u32, y: u32| picture.get_pixel(x, y).0.map(|c| f32::from(c) / 255.0);
        if inner(x, y) {
            return Rgba(colour(x, y));
        }
        if folder(x, y) {
            // The edge has some of the white in it, so it takes the colour just inside, half solid.
            let near: Vec<_> = around(x, y).filter(|&(u, v)| inner(u, v)).collect();
            let mut sum = [0.0; 4];
            for &(u, v) in &near {
                for (total, c) in sum.iter_mut().zip(colour(u, v)) {
                    *total += c;
                }
            }
            return Rgba(sum.map(|c| c / near.len().max(1) as f32 * 0.5));
        }
        // The shadow is black that lets the white through. The white itself isn't quite even.
        let [r, g, b, _] = colour(x, y);
        let dark = 1.0 - r.max(g).max(b);
        Rgba([0.0, 0.0, 0.0, ((dark - 0.03) / 0.97).max(0.0)])
    })
}

/// The cut-out folder on a square of `size`, in which it is `share` of the width.
fn scaled(folder: &Rgba32FImage, size: u32, share: f64) -> RgbaImage {
    let small = imageops::resize(&part(folder, share), size, size, FilterType::Lanczos3);
    RgbaImage::from_fn(size, size, |x, y| {
        let [r, g, b, a] = small.get_pixel(x, y).0;
        let alpha = a.clamp(0.0, 1.0);
        if alpha < 0.5 / 255.0 {
            return Rgba([0; 4]);
        }
        let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        Rgba([
            byte(r / alpha),
            byte(g / alpha),
            byte(b / alpha),
            byte(alpha),
        ])
    })
}

/// The picture as a rounded square of `size`, in which the folder is `share` of the width.
fn tile(picture: &RgbaImage, size: u32, share: f64) -> RgbaImage {
    let mut out = imageops::resize(&part(picture, share), size, size, FilterType::Lanczos3);
    for (x, y, Rgba([.., alpha])) in out.enumerate_pixels_mut() {
        *alpha = (inside(x, y, size) * 255.0).round() as u8;
    }
    out
}

/// The square around the folder in which the folder is `share` of the width.
fn part<P>(
    picture: &image::ImageBuffer<P, Vec<P::Subpixel>>,
    share: f64,
) -> image::ImageBuffer<P, Vec<P::Subpixel>>
where
    P: image::Pixel + 'static,
{
    let side = WIDTH / share;
    let corner = |middle: f64| (middle - side / 2.0).round() as u32;
    let (left, top) = (corner(MIDDLE.0), corner(MIDDLE.1));
    let side = side.round() as u32;
    imageops::crop_imm(picture, left, top, side, side).to_image()
}

/// How much of a pixel is inside the rounded square, |x|⁵ + |y|⁵ ≤ 1.
fn inside(x: u32, y: u32, size: u32) -> f64 {
    const STEPS: u32 = 16;
    let place = |pixel: u32, step: u32| {
        let at = f64::from(pixel) + (f64::from(step) + 0.5) / f64::from(STEPS);
        (at * 2.0 / f64::from(size) - 1.0).abs().powi(5)
    };
    let hits = (0..STEPS * STEPS)
        .filter(|step| place(x, step / STEPS) + place(y, step % STEPS) <= 1.0)
        .count();
    hits as f64 / f64::from(STEPS * STEPS)
}
