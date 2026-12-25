#![cfg(target_os = "linux")]

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
};

use xview_core::{
    Views,
    frames::{Frame, Message},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn worker(kind: &str, path: &Path, rotation: u8, crop: [f32; 4], view: u32) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xview"))
        .arg(kind)
        .arg(std::process::id().to_string())
        .arg(rotation.to_string())
        .arg(path)
        .args(crop.map(|part| part.to_string()))
        .arg(view.to_string())
        .output()
        .unwrap()
}

const WHOLE: [f32; 4] = [0., 0., 1., 1.];

fn decode(path: &Path, rotation: u8) -> Output {
    worker("--image-worker", path, rotation, WHOLE, 0)
}

fn view(name: &str, index: u32) -> xview_core::Preview {
    preview(&worker("--image-worker", &fixture(name), 0, WHOLE, index))
}

/// The frames' delays and pixels, and how many times to play them.
fn frames(name: &str, rotation: u8, crop: [f32; 4], first: u32) -> (Vec<Frame>, Option<u32>) {
    let output = worker("--frame-worker", &fixture(name), rotation, crop, first);
    assert!(output.status.success());
    let mut input = output.stdout.as_slice();
    let mut frames = Vec::new();
    loop {
        match Message::read(&mut input).unwrap() {
            Message::Frame(frame) => frames.push(frame),
            Message::End { plays } => {
                assert!(input.is_empty());
                return (frames, plays);
            }
        }
    }
}

fn preview(output: &Output) -> xview_core::Preview {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    xview_core::Preview::read(output.stdout.as_slice()).unwrap()
}

#[test]
fn worker_decodes_each_image_and_applies_exif_before_user_rotation() {
    for ext in ["bmp", "gif", "jpg", "png", "tiff", "webp"] {
        let decoded = preview(&decode(&fixture(&format!("chart.{ext}")), 0));
        assert_eq!(decoded.image.dimensions(), (160, 96), "{ext}");
        assert_eq!(
            decoded.overview.views,
            match ext {
                "gif" => Views::Animation,
                "tiff" => Views::Pages(2),
                _ => Views::Single,
            },
            "{ext}"
        );
        let at = |x, y| decoded.image.get_pixel(x, y).0;
        assert!(at(0, 0)[0] > 210 && at(0, 0)[2] < 50, "{ext} orientation");
        if matches!(ext, "png" | "webp") {
            assert_eq!(at(10, 10)[3], 64);
            assert_eq!(at(11, 10)[3], 0);
        }
    }
    assert_eq!(
        preview(&decode(&fixture("chart.jpg"), 1))
            .image
            .dimensions(),
        (96, 160)
    );
}

#[test]
fn worker_rejects_a_device_and_unsupported_documents() {
    for path in [
        PathBuf::from("/dev/zero"),
        fixture("field.pdf"),
        fixture("missing.png"),
    ] {
        let output = decode(&path, 0);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

const RED: [u8; 4] = [218, 53, 45, 255];
const GREEN: [u8; 4] = [36, 156, 99, 255];
const BLUE: [u8; 4] = [34, 97, 196, 255];
const WHITE: [u8; 4] = [255; 4];

#[test]
fn animations_send_every_frame_with_its_delay() {
    for (name, plays) in [
        ("frames.gif", Some(2)),
        ("frames.png", None),
        ("frames.webp", None),
    ] {
        assert_eq!(view(name, 0).overview.views, Views::Animation, "{name}");
        // One frame on its own, as after a crop or a rotation of a paused animation.
        assert_eq!(view(name, 2).image.get_pixel(40, 20).0, BLUE, "{name}");

        let (all, times) = frames(name, 0, WHOLE, 0);
        assert_eq!(times, plays, "{name}");
        assert_eq!(
            all.iter().map(|f| f.delay_ms).collect::<Vec<_>>(),
            [50, 120, 0],
            "{name}"
        );
        for (frame, color) in all.iter().zip([RED, GREEN, BLUE]) {
            assert_eq!(frame.image.dimensions(), (48, 32), "{name}");
            assert_eq!(frame.image.get_pixel(40, 20).0, color, "{name}");
            assert_eq!(frame.image.get_pixel(2, 2).0, WHITE, "{name}");
        }
        assert_eq!(frames(name, 0, WHOLE, 2).0.len(), 1, "{name}");

        // The left half, turned clockwise: the mark moves from the top left to the top right.
        let (turned, _) = frames(name, 1, [0., 0., 0.5, 1.], 1);
        assert_eq!(turned[0].image.dimensions(), (32, 24), "{name}");
        assert_eq!(turned[0].image.get_pixel(29, 2).0, WHITE, "{name}");
        assert_eq!(turned[0].image.get_pixel(2, 2).0, GREEN, "{name}");
    }
    assert_eq!(view("still.gif", 0).overview.views, Views::Single);
}

#[test]
fn a_cut_animation_plays_up_to_its_last_whole_frame() {
    let bytes = std::fs::read(fixture("frames.gif")).unwrap();
    let cut = tempfile::Builder::new().suffix(".gif").tempfile().unwrap();
    std::fs::write(cut.path(), &bytes[..bytes.len() - 20]).unwrap();
    let output = worker("--frame-worker", cut.path(), 0, WHOLE, 0);
    assert!(output.status.success());
    let mut input = output.stdout.as_slice();
    let mut count = 0;
    while let Message::Frame(_) = Message::read(&mut input).unwrap() {
        count += 1;
    }
    assert_eq!(count, 2);
}

#[test]
fn every_tiff_page_opens_the_right_way_up() {
    for name in ["pages.tiff", "pages-big.tiff"] {
        let first = view(name, 0);
        assert_eq!(first.overview.views, Views::Pages(3), "{name}");
        assert_eq!(first.image.dimensions(), (160, 96), "{name}");
        // Stored as 60 x 90 with an orientation of its own.
        let second = view(name, 1);
        assert_eq!(second.image.dimensions(), (90, 60), "{name}");
        assert_eq!(second.image.get_pixel(5, 5).0, GREEN, "{name}");
        assert_eq!(second.image.get_pixel(85, 5).0, WHITE, "{name}");
        let third = view(name, 2);
        assert_eq!(third.image.dimensions(), (50, 40), "{name}");
        assert_eq!(
            third.image.get_pixel(9, 9).0,
            [128, 128, 128, 255],
            "{name}"
        );
        let past = worker("--image-worker", &fixture(name), 0, WHOLE, 3);
        assert!(!past.status.success(), "{name}");
    }
}

/// Compare with the upright chart away from the edges between its colors.
fn assert_chart(image: &image::RgbaImage, scale: u32, tolerance: u8, name: &str) {
    assert_eq!(image.dimensions(), (160 * scale, 96 * scale), "{name}");
    let quarters = [
        ((20, 20), RED),
        ((140, 20), GREEN),
        ((20, 80), BLUE),
        ((140, 80), [241, 191, 54, 255]),
    ];
    for ((x, y), expected) in quarters {
        let pixel = image.get_pixel(x * scale, y * scale).0;
        assert!(
            pixel
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= tolerance),
            "{name} at {x},{y}: {pixel:?} instead of {expected:?}"
        );
    }
}

#[test]
#[ignore = "requires libheif with its HEVC and AV1 decoders"]
fn heic_and_avif_photos_open_the_right_way_up() {
    for (name, kind) in [("chart.heic", "HEIC"), ("chart.avif", "AVIF")] {
        let photo = view(name, 0);
        assert_eq!(photo.overview.kind, kind);
        assert_eq!(photo.overview.views, Views::Single);
        assert_chart(&photo.image, 1, 6, name);
    }
    // The content decides, not the name.
    let renamed = tempfile::Builder::new().suffix(".jpg").tempfile().unwrap();
    std::fs::copy(fixture("chart.heic"), renamed.path()).unwrap();
    assert_eq!(preview(&decode(renamed.path(), 0)).overview.kind, "HEIC");

    let bytes = std::fs::read(fixture("chart.heic")).unwrap();
    std::fs::write(renamed.path(), &bytes[..bytes.len() / 2]).unwrap();
    let damaged = decode(renamed.path(), 0);
    assert!(!damaged.status.success() && damaged.stdout.is_empty());
}

#[test]
#[ignore = "requires LibRaw"]
fn raw_photos_develop_and_unknown_ones_show_the_cameras_preview() {
    let photo = view("chart.dng", 0);
    assert_eq!(photo.overview.kind, "RAW");
    assert_chart(&photo.image, 2, 40, "chart.dng");
    let photo = view("unknown.dng", 0);
    assert_eq!(photo.overview.kind, "RAW · Camera's preview");
    assert_chart(&photo.image, 1, 6, "unknown.dng");
}
