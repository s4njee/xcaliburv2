//! Build the app icon's files from the owner's picture, `assets/icons/app-icon-source.jpeg`.
//!
//! Every system gets the picture as a rounded square. On the Mac it keeps to Apple's 1024 px grid,
//! with room around it, because macOS 26 puts a grey tile behind any other shape. Elsewhere it
//! fills the canvas. Small sizes show less of the background, so that the folder stays readable.
//!
//! The files it writes are committed, so a build doesn't run it:
//! `cargo run -p xx-thumb --example make_icons`

use std::path::Path;

use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};

const NAME: &str = "dev.xxplorer.Xxplorer.png";
/// Where the folder is in the picture: its middle and its width.
const MIDDLE: (f64, f64) = (1028.0, 1024.0);
const WIDTH: f64 = 1244.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icons");
    let picture = image::open(icons.join("app-icon-source.jpeg"))?.to_rgba8();
    for size in [16, 22, 24, 32, 48, 64, 128, 256, 512] {
        let folder = if size < 48 { 0.84 } else { 0.72 };
        tile(&picture, size, folder)
            .save(icons.join(format!("hicolor/{size}x{size}/apps/{NAME}")))?;
    }
    let mut mac = RgbaImage::new(1024, 1024);
    imageops::replace(&mut mac, &tile(&picture, 824, 0.70), 100, 100);
    mac.save(icons.join("macos").join(NAME))?;
    Ok(())
}

/// The picture as a rounded square of `size`, in which the folder is `folder` of the width.
fn tile(picture: &RgbaImage, size: u32, folder: f64) -> RgbaImage {
    let side = WIDTH / folder;
    let corner = |middle: f64| (middle - side / 2.0).round() as u32;
    let (left, top) = (corner(MIDDLE.0), corner(MIDDLE.1));
    let side = side.round() as u32;
    let part = imageops::crop_imm(picture, left, top, side, side).to_image();
    let mut out = imageops::resize(&part, size, size, FilterType::Lanczos3);
    for (x, y, Rgba([.., alpha])) in out.enumerate_pixels_mut() {
        *alpha = (inside(x, y, size) * 255.0).round() as u8;
    }
    out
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
