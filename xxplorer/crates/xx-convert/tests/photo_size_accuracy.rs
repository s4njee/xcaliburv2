//! Reproducible photo-like fixture corpus for the batch size cards.
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use xx_convert::{
    BatchImage, Format, Job, Tools, estimate_image_batch, estimate_image_bytes, execute,
    image_preset, preview_image, probe_image,
};
use xx_ops::JobControl;

fn generate(dir: &Path, family: usize, index: usize, size: (u32, u32)) -> std::path::PathBuf {
    let (w, h) = size;
    let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
    let mut noise = (family as u32 + 64 * index as u32) ^ 0xa145_9165;
    let amplitude = [9., 14., 24., 39.][family];
    let phase = index as f64 * 0.2;
    for y in 0..h {
        for x in 0..w {
            let (x, y) = (f64::from(x), f64::from(y));
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let grain = (f64::from(noise & 255) / 128. - 1.) * amplitude;
            let waves =
                (x * 0.053 + y * 0.019 + phase).cos() + (y * 0.081 + x * 0.011 - phase).sin();
            let patch = ((x * 0.18 + phase).sin() * (y * 0.14).cos())
                * (0.5 + 0.5 * ((x + y) * 0.009).sin());
            let texture = waves * 30. + patch * (5. + family as f64 * 8.) + grain;
            ppm.extend(
                [113. + texture, 117. + texture * 0.92, 122. + texture * 0.86]
                    .map(|n| n.round().clamp(0., 255.) as u8),
            );
        }
    }
    let raw = dir.join(format!("seed-{family}-{index}.ppm"));
    let photo = dir.join(format!("photo-{family}-{index}.jpg"));
    fs::write(&raw, ppm).unwrap();
    let result = Command::new("vips")
        .current_dir(dir)
        .arg("copy")
        .arg(raw.file_name().unwrap())
        .arg(format!("photo-{family}-{index}.jpg[Q=92]"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    fs::remove_file(raw).unwrap();
    photo
}

#[test]
#[ignore = "measurement spike: generate and encode 20 photo-like fixtures"]
fn compare_batch_predictions_on_twenty_images() {
    let tools = Tools::cached();
    if !tools.image_available(Format::WebP)
        || Command::new("vipsheader")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_err()
    {
        eprintln!("Skipping photo sample spike: libvips with WebP and vipsheader is required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let control = JobControl::default();
    let mut image = image_preset(0);
    image.longest_edge = Some(540);
    let sizes = [(600, 400), (500, 360), (680, 480), (540, 380), (420, 320)];
    let mut samples = vec![];
    let mut batch = Vec::new();
    for family in 0..4 {
        let paths: Vec<_> = sizes
            .into_iter()
            .enumerate()
            .map(|(i, dims)| generate(dir.path(), family, i, dims))
            .collect();
        batch.extend(paths.iter().map(|path| BatchImage {
            path: path.clone(),
            bytes: fs::metadata(path).unwrap().len(),
            header: Some(probe_image(tools, path, &control).unwrap()),
        }));
        let preview = preview_image(tools, &paths[0], &image, &control).unwrap();
        let areas: Vec<_> = paths
            .iter()
            .map(|path| {
                let header = probe_image(tools, path, &control).unwrap();
                let (w, h) = image.geometry().plan(header).unwrap().output;
                u64::from(w) * u64::from(h)
            })
            .collect();
        let predicted = preview.sample_bytes
            + estimate_image_bytes(
                preview.sample_bytes,
                preview.region.area(),
                areas[1..].iter().sum(),
            )
            .unwrap();
        let actual = execute(tools, &Job::Image(image.clone()), &paths, &control, |_| {})
            .unwrap()
            .outputs
            .iter()
            .map(|out| fs::metadata(out).unwrap().len())
            .sum::<u64>();
        let error = (predicted as f64 / actual as f64 - 1.) * 100.;
        eprintln!(
            "five-photo batch {family} | estimated {predicted} bytes | actual {actual} | {error:+.1}%"
        );
        assert!(error.abs() <= 20., "same-scene batch exceeded ±20%");
        samples.push((
            preview.sample_bytes,
            preview.region.area(),
            areas.iter().sum::<u64>(),
            actual,
        ));
    }
    // A mixed batch shows how much the choice of reference photo matters.
    let total_area = samples.iter().map(|s| s.2).sum();
    let total_bytes = samples.iter().map(|s| s.3).sum::<u64>();
    for (i, &(bytes, area, _, _)) in samples.iter().enumerate() {
        let estimate = estimate_image_bytes(bytes, area, total_area).unwrap();
        eprintln!(
            "all 20 using batch {i}'s reference | {:+.1}%",
            (estimate as f64 / total_bytes as f64 - 1.) * 100.
        );
    }
    let mixed = estimate_image_batch(tools, &batch, &image, &control).unwrap();
    let error = (mixed.bytes as f64 / total_bytes as f64 - 1.) * 100.;
    eprintln!(
        "stratified batch | sampled {} / {} | estimated {} bytes | actual {total_bytes} | {error:+.1}%",
        mixed.measured_images, mixed.total_images, mixed.bytes
    );
    assert!(mixed.measured_images < mixed.total_images);
    assert!(error.abs() <= 20., "mixed batch exceeded ±20%");
    let exact = estimate_image_batch(tools, &batch[..5], &image, &control).unwrap();
    assert!(exact.is_measured());
    assert_eq!(exact.bytes, samples[0].3);
}
