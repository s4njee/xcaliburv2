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

/// A picture of one of three kinds: a photo with grain, a smooth photo (sky, out of focus) or a
/// screenshot with flat areas and rows of "text".
fn scene(kind: usize, index: usize, (w, h): (u32, u32)) -> Vec<u8> {
    let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
    let mut noise = (index as u32 + 1).wrapping_mul(0x9e37_79b9) | 1;
    let phase = index as f64 * 0.7;
    // From a clean studio shot to a dark room at high ISO.
    let grain = [18., 2., 0.][kind] * (0.4 + (index % 5) as f64 * 0.3);
    for y in 0..h {
        for x in 0..w {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let (fx, fy) = (f64::from(x), f64::from(y));
            let rgb = if kind == 2 {
                let text = y % 22 > 8 && y % 22 < 19 && x > w / 5 && x % 640 < 420;
                let seed = (x / 3).wrapping_mul(73) ^ (y / 3).wrapping_mul(151 + index as u32);
                if x < w / 5 {
                    [232., 234., 238.]
                } else if text && seed.wrapping_mul(0x9e37_79b9) >> 30 == 0 {
                    [38., 40., 46.]
                } else {
                    [252., 252., 252.]
                }
            } else {
                let waves = (fx * 0.006 + phase).cos() * 40. + (fy * 0.009 - phase).sin() * 35.;
                let detail = if kind == 0 {
                    (fx * 0.31 + phase).sin() * (fy * 0.23).cos() * 16.
                } else {
                    0.
                };
                let n = (f64::from(noise & 255) / 128. - 1.) * grain;
                [
                    120. + waves + detail + n,
                    126. + waves * 0.8 + detail + n,
                    132. - waves * 0.4 + n,
                ]
            };
            ppm.extend(rgb.map(|n: f64| n.round().clamp(0., 255.) as u8));
        }
    }
    ppm
}

/// CV-804: a folder that mixes input formats, sizes and kinds of picture. Runs with whichever
/// image tools are installed.
#[test]
#[ignore = "measurement: encodes 40 pictures into each format"]
fn estimates_for_a_mixed_folder_are_within_a_fifth() {
    // The ImageIO helper isn't beside a test binary; libvips comes first where it is installed.
    let helper = Path::new(env!("CARGO_BIN_EXE_xx-imageio"))
        .parent()
        .unwrap();
    let mut path = helper.as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let tools = &Tools::detect_in(&path);
    let control = JobControl::default();
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("Skipping: ffmpeg makes the pictures");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let sizes = [(800, 600), (600, 800), (640, 360), (320, 240), (1200, 675)];
    let mut heic = image_preset(0);
    heic.format = Format::Heic;
    // Changing the colour profile needs libvips.
    heic.colour = None;
    heic.output.subfolder = Some("made".into());
    let mut paths = Vec::new();
    for index in 0..40 {
        // Half are grainy photos; the rest are smooth photos and screenshots.
        let kind = [0, 1, 0, 2][index % 4];
        let raw = dir.path().join("raw.ppm");
        fs::write(&raw, scene(kind, index, sizes[index % 5])).unwrap();
        let suffix = match (kind, index % 3) {
            (2, _) => "png",
            (_, 0) if tools.image_available(Format::Heic) => "heic",
            (0, 1) if index % 8 == 0 => "tiff",
            _ => "jpg",
        };
        let made = dir.path().join(format!(
            "{index}.{}",
            if suffix == "heic" { "jpg" } else { suffix }
        ));
        let quality = ["2", "4", "9"][index / 4 % 3];
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&raw)
            .args(["-q:v", quality])
            .arg(&made)
            .status()
            .unwrap();
        assert!(status.success());
        paths.push(if suffix == "heic" {
            let job = Job::Image(heic.clone());
            let done = execute(tools, &job, &[made], &control, |_| {}).unwrap();
            done.outputs[0].clone()
        } else {
            made
        });
    }
    let batch: Vec<_> = paths
        .iter()
        .map(|path| BatchImage {
            path: path.clone(),
            bytes: fs::metadata(path).unwrap().len(),
            header: Some(probe_image(tools, path, &control).unwrap()),
        })
        .collect();
    let mut wrong = Vec::new();
    for format in Format::ALL {
        if !tools.image_available(format) {
            eprintln!("{format:?} | not available here");
            continue;
        }
        for edge in [None, Some(500)] {
            let mut job = image_preset(0);
            job.format = format;
            job.colour = None;
            job.lossless = matches!(format, Format::Png | Format::Tiff);
            job.longest_edge = edge;
            job.output.subfolder = Some(format!("{format:?}-{edge:?}"));
            let sizes: Vec<u64> =
                execute(tools, &Job::Image(job.clone()), &paths, &control, |_| {})
                    .unwrap()
                    .outputs
                    .iter()
                    .map(|out| fs::metadata(out).unwrap().len())
                    .collect();
            assert_eq!(sizes.len(), paths.len());
            // The whole folder, and parts of it, so that one lucky total doesn't decide.
            for (name, skip, step) in [("all", 0, 1), ("half", 0, 2), ("last 25", 15, 1)] {
                let some: Vec<_> = batch.iter().skip(skip).step_by(step).cloned().collect();
                let actual: u64 = sizes.iter().skip(skip).step_by(step).sum();
                let found = estimate_image_batch(tools, &some, &job, &control).unwrap();
                let error = (found.bytes as f64 / actual as f64 - 1.) * 100.;
                eprintln!(
                    "{format:?} {edge:?} {name} | {} of {} | {} for {actual} | {error:+.1}%",
                    found.measured_images, found.total_images, found.bytes
                );
                if error.abs() > 20. {
                    wrong.push(format!("{format:?} {edge:?} {name}: {error:+.1}%"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "off by more than ±20%: {wrong:?}");
}
