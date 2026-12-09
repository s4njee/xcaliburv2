//! Write an image to a file through the engine and verify it (plan-imager.md I1's exit check):
//!
//!   cargo run --release -p xx-image --example write -- IMAGE OUTPUT
//!   cargo run --release -p xx-image --example write -- IMAGE        (inspect only)
//!
//! OUTPUT must not exist (this never writes to a device).
use std::sync::atomic::AtomicBool;

fn main() -> anyhow::Result<()> {
    let args: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    let (image, output) = match args.as_slice() {
        [image] => (image, None),
        [image, output] => (image, Some(output)),
        _ => anyhow::bail!("usage: write IMAGE [OUTPUT]"),
    };
    let image = xx_image::inspect(image)?;
    println!(
        "{}: {:?}, {} bytes on disk, {} decompressed, {}{}",
        image.path.display(),
        image.format,
        image.file_size,
        image.size.map_or("unknown".into(), |s| s.to_string()),
        image.kind.describe(),
        image
            .label
            .as_deref()
            .map(|l| format!(", “{l}”"))
            .unwrap_or_default()
    );
    if let Some(expected) = xx_image::sums::find(&image.path) {
        println!(
            "expected SHA-256 {} from {}",
            expected.sha256,
            expected.file.display()
        );
    }
    let Some(output) = output else {
        return Ok(());
    };
    let mut out = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(output)?;
    let start = std::time::Instant::now();
    let last = std::sync::Mutex::new(xx_image::Phase::Writing);
    let report = xx_image::write(
        &image,
        &mut out,
        &xx_image::Options {
            align: 1,
            ..Default::default()
        },
        &AtomicBool::new(false),
        &|p| {
            let mut last = last.lock().unwrap();
            if *last != p.phase {
                println!("  {:?} at {:.1} s", p.phase, start.elapsed().as_secs_f64());
                *last = p.phase;
            }
        },
    )?;
    println!(
        "wrote {} bytes in {:.1} s, verified: {}, SHA-256 {}",
        report.written,
        start.elapsed().as_secs_f64(),
        report.verified,
        report.sha256
    );
    Ok(())
}
