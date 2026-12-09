//! Real container checks for image-format options. No test relies on a dialog
//! label to decide what an encoder actually wrote.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use xx_convert::{
    BitDepth, Chroma, ColourProfile, Format, IMAGE_PRESETS, ImageEncoding, ImageGeometry, ImageJob,
    ImageResize, Job, Tools, execute, image_preset, probe_image,
};
use xx_ops::JobControl;

fn run(cmd: &mut Command) -> Output {
    let output = cmd.output().expect("fixture tool must start");
    assert!(
        output.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn have(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok()
}

fn fixture(dir: &Path) -> PathBuf {
    let mut ppm = b"P6\n128 96\n255\n".to_vec();
    for y in 0..96u8 {
        for x in 0..128u8 {
            ppm.extend([2 * x, 2 * y, x ^ y]);
        }
    }
    let raw = dir.join("seed.ppm");
    fs::write(raw, ppm).unwrap();
    run(Command::new("vips")
        .current_dir(dir)
        .args(["copy", "seed.ppm", "rgb.png[keep=none]"]));
    dir.join("rgb.png")
}

fn rgba(dir: &Path) -> PathBuf {
    let _ = fixture(dir);
    run(Command::new("vips")
        .current_dir(dir)
        .args(["black", "blank.v", "128", "96"]));
    run(Command::new("vips")
        .current_dir(dir)
        .args(["linear", "blank.v", "alpha.v", "0", "129", "--uchar"]));
    run(Command::new("vips")
        .current_dir(dir)
        .args(["bandjoin", "rgb.png alpha.v", "joined.v"]));
    run(Command::new("vips").current_dir(dir).args([
        "copy",
        "joined.v",
        "rgba.png[keep=none]",
        "--interpretation=srgb",
    ]));
    dir.join("rgba.png")
}

fn encode(tools: &Tools, source: &Path, image: ImageJob) -> PathBuf {
    let format = image.format;
    execute(
        tools,
        &Job::Image(image),
        &[source.to_owned()],
        &JobControl::default(),
        |_| {},
    )
    .unwrap_or_else(|err| panic!("encoding {format:?}: {err:#}"))
    .outputs
    .remove(0)
}

fn sample(file: &Path, x: u32, y: u32) -> Vec<u32> {
    let output = run(Command::new("vips")
        .arg("getpoint")
        .arg(file)
        .args([x.to_string(), y.to_string()]));
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect()
}

fn png_ihdr(path: &Path) -> (u8, u8, u8) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[12..16], b"IHDR");
    (bytes[24], bytes[25], bytes[28])
}

fn jpeg_properties(path: &Path) -> (bool, u8, Vec<u8>) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..2], &[0xff, 0xd8]);
    let mut offset = 2;
    let mut frame = None;
    let mut huffman = vec![];
    while bytes[offset] == 0xff {
        let marker = bytes[offset + 1];
        if marker == 0xda {
            break;
        }
        let len = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
        let payload = &bytes[offset + 4..offset + 2 + len];
        match marker {
            0xc0 | 0xc2 => {
                assert_eq!(payload[5], 3);
                frame = Some((marker == 0xc2, payload[7]));
            }
            0xc4 => huffman.extend(payload),
            _ => (),
        }
        offset += len + 2;
    }
    let (progressive, sampling) = frame.expect("JPEG SOF marker");
    (progressive, sampling, huffman)
}

#[test]
fn jpeg_progression_huffman_and_all_available_subsampling_modes_reach_the_file() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Jpeg) || !tools.image_available(Format::Png) {
        eprintln!("Skipping JPEG format fixtures: libvips JPEG and PNG required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    let mut job = ImageJob {
        format: Format::Jpeg,
        longest_edge: None,
        quality: 92,
        encoding: ImageEncoding {
            chroma: Chroma::Cs420,
            progressive: Some(false),
            optimize_huffman: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let a = jpeg_properties(&encode(tools, &source, job.clone()));
    assert_eq!((a.0, a.1), (false, 0x22));
    job.encoding.optimize_huffman = true;
    let optimized = jpeg_properties(&encode(tools, &source, job.clone()));
    assert_ne!(a.2, optimized.2);
    job.encoding.chroma = Chroma::Cs444;
    job.encoding.progressive = Some(true);
    let b = jpeg_properties(&encode(tools, &source, job.clone()));
    assert_eq!((b.0, b.1), (true, 0x11));
    if tools.jpeg_422_available() {
        job.encoding.chroma = Chroma::Cs422;
        let c = jpeg_properties(&encode(tools, &source, job));
        assert_eq!((c.0, c.1), (true, 0x21));
    }
}

#[test]
fn heif_formats_write_the_selected_chroma_and_bitdepth() {
    let tools = Tools::cached();
    if !have("heif-info") || !tools.image_available(Format::Png) {
        eprintln!("Skipping HEIF format fixtures: libvips PNG and heif-info required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    for format in [Format::Avif, Format::Heic] {
        if !tools.image_available(format) {
            eprintln!("Skipping {format:?}: its libheif backend did not pass the real probe");
            continue;
        }
        let final_depth = if format == Format::Avif {
            BitDepth::Twelve
        } else {
            BitDepth::Ten
        };
        for (chroma, sampling, depth) in [
            (Chroma::Cs420, "4:2:0", BitDepth::Eight),
            (Chroma::Cs422, "4:2:2", BitDepth::Ten),
            (Chroma::Cs444, "4:4:4", final_depth),
        ] {
            let job = ImageJob {
                format,
                longest_edge: None,
                effort: 2,
                encoding: ImageEncoding {
                    depth,
                    chroma,
                    ..Default::default()
                },
                ..Default::default()
            };
            let path = encode(tools, &source, job);
            let output = run(Command::new("heif-info").arg(path));
            let info = String::from_utf8(output.stdout).unwrap();
            assert!(
                info.contains(sampling),
                "{format:?} expected {sampling}: {info}"
            );
            assert!(
                info.contains(&format!("bit depth: {}", depth.bits().unwrap())),
                "{info}"
            );
        }
    }
}

#[test]
fn alpha_depth_interlace_and_tiff_compression_are_real_output_properties() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Png) {
        eprintln!("Skipping PNG and transparency fixtures: libvips PNG required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = rgba(temp.path());
    let mut job = ImageJob {
        format: Format::Png,
        longest_edge: None,
        effort: 2,
        encoding: ImageEncoding {
            depth: BitDepth::Sixteen,
            progressive: Some(true),
            ..Default::default()
        },
        ..Default::default()
    };
    let png = encode(tools, &source, job.clone());
    assert_eq!(png_ihdr(&png), (16, 6, 1));
    assert_eq!(
        sample(&png, 37, 40),
        vec![74 * 257, 80 * 257, (37 ^ 40) * 257, 129 * 257]
    );
    job.encoding.keep_alpha = false;
    job.encoding.progressive = Some(false);
    job.encoding.depth = BitDepth::Eight;
    let opaque = encode(tools, &source, job.clone());
    assert_eq!(png_ihdr(&opaque), (8, 2, 0));
    assert!(sample(&opaque, 37, 40)[0] > 150);

    for format in [Format::WebP, Format::Avif] {
        if tools.image_available(format) {
            job.format = format;
            job.lossless = true;
            job.encoding.keep_alpha = true;
            let transparent = encode(tools, &source, job.clone());
            assert_eq!(sample(&transparent, 37, 40), sample(&source, 37, 40));
            job.encoding.keep_alpha = false;
            let flat = encode(tools, &source, job.clone());
            assert_eq!(sample(&flat, 37, 40).len(), 3);
        }
    }
    if tools.image_available(Format::Tiff) && have("tiffinfo") {
        job.format = Format::Tiff;
        job.encoding.depth = BitDepth::Sixteen;
        for deflate in [true, false] {
            job.encoding.tiff_deflate = deflate;
            let out = encode(tools, &source, job.clone());
            let info = String::from_utf8(run(Command::new("tiffinfo").arg(out)).stdout).unwrap();
            assert!(info.contains("Bits/Sample: 16"), "{info}");
            assert!(
                info.contains(if deflate {
                    "Compression Scheme: AdobeDeflate"
                } else {
                    "Compression Scheme: None"
                }),
                "{info}"
            );
        }
    }
}

#[test]
fn jpeg_xl_reversible_switch_depth_and_progression_change_the_actual_file() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Jxl)
        || !tools.image_available(Format::Png)
        || !tools.image_available(Format::Jpeg)
        || !have("djxl")
    {
        eprintln!("Skipping JPEG XL fixtures: libvips, cjxl and djxl required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    let original = temp.path().join("-captured [original].jpeg");
    run(Command::new("vips").current_dir(temp.path()).args([
        "copy",
        "rgb.png",
        "captured.jpg[interlace,Q=84,keep=none]",
    ]));
    fs::rename(temp.path().join("captured.jpg"), &original).unwrap();

    let mut archive = image_preset(4);
    let result = encode(tools, &original, archive.clone());
    let reconstruction = temp.path().join("reconstructed.jpg");
    run(Command::new("djxl")
        .arg(&result)
        .arg(&reconstruction)
        .arg("--reconstruct_jpeg"));
    assert_eq!(
        fs::read(&reconstruction).unwrap(),
        fs::read(&original).unwrap()
    );

    archive.encoding.recompress_jpeg = false;
    let result = encode(tools, &original, archive.clone());
    let not_reversible = Command::new("djxl")
        .arg(&result)
        .arg(temp.path().join("must-not-reconstruct.jpg"))
        .arg("--reconstruct_jpeg")
        .output()
        .unwrap();
    assert!(
        !not_reversible.status.success(),
        "unchecked reversible switch still embedded the original JPEG"
    );

    archive.encoding.recompress_jpeg = true;
    archive.geometry = Some(ImageGeometry {
        resize: ImageResize::Longest(64),
        ..Default::default()
    });
    let changed = encode(tools, &original, archive.clone());
    let decoded = temp.path().join("crop.png");
    run(Command::new("djxl").arg(&changed).arg(&decoded));
    assert_eq!(
        probe_image(tools, &decoded, &JobControl::default())
            .unwrap()
            .dimensions,
        (64, 48)
    );
    assert!(
        !Command::new("djxl")
            .arg(&changed)
            .arg(&reconstruction)
            .arg("--reconstruct_jpeg")
            .output()
            .unwrap()
            .status
            .success()
    );

    archive.geometry = None;
    archive.lossless = false;
    if have("jxlinfo") {
        for depth in [BitDepth::Eight, BitDepth::Ten, BitDepth::Sixteen] {
            archive.encoding.depth = depth;
            let result = encode(tools, &source, archive.clone());
            let info = run(Command::new("jxlinfo").arg(&result));
            assert!(String::from_utf8_lossy(&info.stdout).contains(depth.label()));
        }
    }
    archive.encoding.depth = BitDepth::Auto;
    archive.encoding.progressive = Some(false);
    let sequential = encode(tools, &source, archive.clone());
    archive.encoding.progressive = Some(true);
    let progressive = encode(tools, &source, archive);
    assert_ne!(
        fs::read(sequential).unwrap(),
        fs::read(progressive).unwrap()
    );
}

#[test]
fn all_image_builtins_convert_and_print_is_adobe_rgb_16_bit() {
    let tools = Tools::cached();
    if !tools.image_available(Format::Png)
        || !tools.image_metadata_available()
        || !tools.tiff_exif_available()
        || !(0..IMAGE_PRESETS.len()).all(|index| tools.image_available(image_preset(index).format))
    {
        eprintln!(
            "Skipping built-in image compatibility matrix: all preset encoders and metadata tools required"
        );
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let source = fixture(temp.path());
    for index in 0..IMAGE_PRESETS.len() {
        let job = image_preset(index);
        let path = encode(tools, &source, job.clone());
        assert!(fs::metadata(&path).unwrap().len() > 100);
        if job.format == Format::Tiff {
            let band = run(Command::new("vipsheader").args(["-f", "format"]).arg(&path));
            assert!(String::from_utf8_lossy(&band.stdout).contains("VIPS_FORMAT_USHORT"));
            let profile = run(Command::new("vipsheader")
                .args(["-f", "icc-profile-data"])
                .arg(&path));
            assert_eq!(
                STANDARD.decode(profile.stdout.trim_ascii()).unwrap(),
                ColourProfile::AdobeRgb.icc().unwrap().unwrap(),
            );
        }
    }
}
