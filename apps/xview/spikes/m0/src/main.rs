//! Exercise the planned loader without a window or a thumbnail cache.
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use std::{error::Error, path::Path, time::Instant};

fn decode(path: &Path) -> Result<RgbaImage, Box<dyn Error>> {
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image.into_rgba8())
}

fn main() -> Result<(), Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    if let Some(path) = std::env::args_os().nth(1) {
        let start = Instant::now();
        let image = decode(Path::new(&path))?;
        println!("{:?} decoded in {:?}", image.dimensions(), start.elapsed());
        let status = std::fs::read_to_string("/proc/self/status")?;
        println!(
            "{}",
            status.lines().find(|s| s.starts_with("VmHWM:")).unwrap()
        );
        return Ok(());
    }
    let reference = image::open(root.join("reference/chart.png"))?.into_rgba8();
    for ext in ["jpg", "png", "webp", "bmp", "tiff", "gif"] {
        let path = root.join(format!("chart.{ext}"));
        let start = Instant::now();
        let decoded = decode(&path)?;
        let elapsed = start.elapsed();
        assert_eq!(decoded.dimensions(), (160, 96));
        let mut worst = 0;
        for (x, y, pixel) in decoded.enumerate_pixels() {
            let mut expected = reference[(x, y)];
            if matches!(ext, "png" | "webp") && y == 10 {
                match x {
                    10 => expected[3] = 64,
                    11 => expected.0 = [0; 4],
                    _ => (),
                }
            }
            assert_eq!(pixel[3], expected[3], "{ext} alpha at {x},{y}");
            for i in 0..3 {
                worst = worst.max(expected[i].abs_diff(pixel[i]));
            }
        }
        println!("{ext}: {elapsed:?}, max channel error {worst}");
        assert!(worst <= if ext == "jpg" { 6 } else { 0 });
    }
    Ok(())
}
