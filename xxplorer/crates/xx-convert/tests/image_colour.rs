//! Colour integration checks compare decoded output pixels and real gain maps.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use xx_convert::{
    ColourProfile, Format, GainCarrier, GainMapMode, ImageColour, ImageGeometry, ImageJob,
    ImageResize, Job, Matte, RenderingIntent, Tools, execute, gain_map_carrier, preview_image,
    probe_image,
};
use xx_ops::JobControl;

fn command(cmd: &mut Command) -> Output {
    let out = cmd.output().expect("installed fixture tool");
    assert!(
        out.status.success(),
        "{cmd:?}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn installed(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok()
}

fn ppm(dir: &Path, path: &str, pixel: impl Fn(u16, u16) -> [u16; 3], depth: u16) {
    let mut bytes = format!("P6\n128 96\n{depth}\n").into_bytes();
    for y in 0..96 {
        for x in 0..128 {
            for n in pixel(x, y) {
                if depth > 255 {
                    bytes.extend(n.to_be_bytes());
                } else {
                    bytes.push(n as u8);
                }
            }
        }
    }
    fs::write(dir.join(path), bytes).unwrap();
}

fn encode(tools: &Tools, source: &Path, job: &ImageJob) -> PathBuf {
    execute(
        tools,
        &Job::Image(job.clone()),
        &[source.to_owned()],
        &JobControl::default(),
        |_| {},
    )
    .unwrap_or_else(|err| panic!("{job:?}: {err:#}"))
    .outputs
    .remove(0)
}

fn values(cmd: &mut Command) -> Vec<f64> {
    String::from_utf8(command(cmd).stdout)
        .unwrap()
        .split_whitespace()
        .map(|n| n.parse::<f64>().unwrap())
        .collect()
}

fn point(path: &Path, x: u32, y: u32) -> Vec<f64> {
    values(
        Command::new("vips")
            .args(["getpoint"])
            .arg(path)
            .args([x.to_string(), y.to_string()]),
    )
}

fn icc(path: &Path) -> Vec<u8> {
    let out = command(
        Command::new("vipsheader")
            .args(["-f", "icc-profile-data"])
            .arg(path),
    );
    STANDARD.decode(out.stdout.trim_ascii()).unwrap()
}

fn ultra_hdr_fixture(dir: &Path, base: &[u8], map: &[u8]) -> PathBuf {
    fn marker(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, kind];
        out.extend(u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        out.extend(data);
        out
    }
    fn xmp(attributes: &str, body: &str) -> Vec<u8> {
        let xml = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0" {attributes}>{body}</rdf:Description></rdf:RDF></x:xmpmeta>"#
        );
        let mut data = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        data.extend(xml.bytes());
        marker(0xe1, &data)
    }
    let secondary = [
        &map[..2],
        &xmp(r#"hdrgm:GainMapMin="0.0" hdrgm:GainMapMax="2.0" hdrgm:Gamma="1.0" hdrgm:OffsetSDR="0.015625" hdrgm:OffsetHDR="0.015625" hdrgm:HDRCapacityMin="0.0" hdrgm:HDRCapacityMax="2.0" hdrgm:BaseRenditionIsHDR="False""#, ""),
        &map[2..],
    ].concat();
    let directory = format!(
        r#"<Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="GainMap" Item:Mime="image/jpeg" Item:Length="{}"/></rdf:li></rdf:Seq></Container:Directory>"#,
        secondary.len()
    );
    let directory = xmp(
        r#"xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="http://ns.google.com/photos/1.0/container/item/""#,
        &directory,
    );

    // An MPF index with the primary and secondary image offsets, measured
    // from the embedded TIFF header for the secondary.
    let mut mpf = b"MPF\0MM\0*\0\0\0\x08\0\x03".to_vec();
    for (tag, kind, count, value) in [
        (0xb000u16, 7u16, 4u32, *b"0100"),
        (0xb001, 4, 1, 2u32.to_be_bytes()),
        (0xb002, 7, 32, 50u32.to_be_bytes()),
    ] {
        mpf.extend(tag.to_be_bytes());
        mpf.extend(kind.to_be_bytes());
        mpf.extend(count.to_be_bytes());
        mpf.extend(value);
    }
    mpf.extend(0u32.to_be_bytes()); // next IFD
    let primary_size = (base.len() + directory.len() + mpf.len() + 32 + 4) as u32;
    let second_offset = primary_size - (2 + directory.len() as u32 + 8);
    for (attributes, size, offset) in [
        (0x2003_0000u32, primary_size, 0),
        (0, secondary.len() as u32, second_offset),
    ] {
        mpf.extend(attributes.to_be_bytes());
        mpf.extend(size.to_be_bytes());
        mpf.extend(offset.to_be_bytes());
        mpf.extend(0u32.to_be_bytes()); // dependent image identifiers
    }
    let output = dir.join("ultra [hdr].jpg");
    fs::write(
        &output,
        [
            &base[..2],
            &directory,
            &marker(0xe2, &mpf),
            &base[2..],
            &secondary,
        ]
        .concat(),
    )
    .unwrap();
    output
}

#[test]
fn real_p3_ten_bit_heic_to_srgb_matches_an_independent_reference() {
    let tools = Tools::cached();
    if ![Format::Heic, Format::WebP, Format::Png]
        .into_iter()
        .all(|f| tools.image_available(f))
        || !["heif-enc", "magick", "vipsheader"]
            .into_iter()
            .all(installed)
    {
        eprintln!("Skipping the P3 reference: libvips, heif-enc and ImageMagick are required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let p3 = ColourProfile::DisplayP3.icc().unwrap().unwrap();
    let srgb = ColourProfile::Srgb.icc().unwrap().unwrap();
    fs::write(dir.join("p3.icc"), &p3).unwrap();
    fs::write(dir.join("srgb.icc"), &srgb).unwrap();
    ppm(
        dir,
        "patches.ppm",
        |x, y| {
            [
                13000 + 290 * x,
                14500 + 290 * y,
                20200 + (290 * x + 160 * y) % 26000,
            ]
        },
        65535,
    );
    command(Command::new("vips").current_dir(dir).args([
        "copy",
        "patches.ppm",
        "patches.png[profile=p3.icc]",
    ]));
    command(Command::new("heif-enc").current_dir(dir).args([
        "-q",
        "95",
        "-b",
        "10",
        "--enable-two-colr-boxes",
        "--colour_primaries",
        "12",
        "--transfer_characteristic",
        "13",
        "patches.png",
        "-o",
        "p3.heic",
    ]));
    let input = dir.join("p3.heic");
    assert_eq!(icc(&input), p3);
    let bit_depth = command(
        Command::new("vipsheader")
            .args(["-f", "bits-per-sample"])
            .arg(&input),
    );
    assert_eq!(bit_depth.stdout.trim_ascii(), b"10");

    let mut job = ImageJob {
        format: Format::WebP,
        longest_edge: None,
        lossless: true,
        colour: Some(ImageColour {
            profile: ColourProfile::Srgb,
            intent: RenderingIntent::Relative,
            ..ImageColour::default()
        }),
        ..Default::default()
    };
    let converted = encode(tools, &input, &job);
    assert_eq!(icc(&converted), srgb);

    // Decode the exact compressed HEIC once for an independent ICC client
    // (ImageMagick). Compare at the 8-bit output precision in Lab/Delta E 2000.
    command(
        Command::new("vips")
            .current_dir(dir)
            .args(["copy", "p3.heic", "decoded.png"]),
    );
    command(Command::new("magick").current_dir(dir).args([
        "decoded.png",
        "-intent",
        "Relative",
        "-profile",
        "srgb.icc",
        "-depth",
        "8",
        "reference.png",
    ]));
    command(Command::new("vips").current_dir(dir).args([
        "colourspace",
        "reference.png",
        "ref-lab.v",
        "lab",
    ]));
    command(
        Command::new("vips")
            .current_dir(dir)
            .arg("colourspace")
            .arg(&converted)
            .args(["out-lab.v", "lab"]),
    );
    command(Command::new("vips").current_dir(dir).args([
        "dE00",
        "ref-lab.v",
        "out-lab.v",
        "delta.v",
    ]));
    let max = values(
        Command::new("vips")
            .current_dir(dir)
            .args(["max", "delta.v"]),
    )[0];
    eprintln!("P3 HEIC to sRGB WebP maximum ΔE00: {max:.4}");
    assert!(max <= 2., "max ΔE00 = {max}");

    for profile in [
        ColourProfile::Embedded,
        ColourProfile::DisplayP3,
        ColourProfile::AdobeRgb,
        ColourProfile::ProPhoto,
    ] {
        job.colour.as_mut().unwrap().profile = profile;
        job.colour.as_mut().unwrap().intent = RenderingIntent::RelativeWithBlackPoint;
        let output = encode(tools, &input, &job);
        assert_eq!(
            icc(&output),
            profile.icc().unwrap().unwrap_or_else(|| p3.clone())
        );
    }
    if tools.image_available(Format::Tiff) {
        job.format = Format::Tiff;
        job.colour.as_mut().unwrap().profile = ColourProfile::AdobeRgb;
        let print = encode(tools, &input, &job);
        let band_format = command(
            Command::new("vipsheader")
                .args(["-f", "format"])
                .arg(&print),
        );
        assert!(String::from_utf8_lossy(&band_format.stdout).contains("VIPS_FORMAT_USHORT"));
        assert_eq!(icc(&print), ColourProfile::AdobeRgb.icc().unwrap().unwrap());
        assert!(
            point(&print, 63, 45)
                .into_iter()
                .all(|component| component > 255.)
        );
        job.format = Format::WebP;
    }

    // A CICP-only HEIC must not be silently treated as already sRGB.
    command(Command::new("vips").current_dir(dir).args([
        "copy",
        "patches.ppm",
        "cicp.png[keep=none]",
    ]));
    command(Command::new("heif-enc").current_dir(dir).args([
        "-q",
        "95",
        "-b",
        "10",
        "--colour_primaries",
        "12",
        "--transfer_characteristic",
        "13",
        "cicp.png",
        "-o",
        "p3-nclx.heic",
    ]));
    let input = dir.join("p3-nclx.heic");
    assert!(
        !Command::new("vipsheader")
            .args(["-f", "icc-profile-data"])
            .arg(&input)
            .output()
            .unwrap()
            .status
            .success(),
        "Fixture should exercise CICP, not an embedded ICC profile"
    );
    job.colour.as_mut().unwrap().profile = ColourProfile::Srgb;
    job.colour.as_mut().unwrap().intent = RenderingIntent::Relative;
    let output = encode(tools, &input, &job);
    command(Command::new("vips").current_dir(dir).args([
        "copy",
        "p3-nclx.heic",
        "decoded-nclx.png[keep=none]",
    ]));
    command(Command::new("magick").current_dir(dir).args([
        "decoded-nclx.png",
        "-intent",
        "Relative",
        "-profile",
        "p3.icc",
        "-profile",
        "srgb.icc",
        "-depth",
        "8",
        "ref-nclx.png",
    ]));
    command(Command::new("vips").current_dir(dir).args([
        "colourspace",
        "ref-nclx.png",
        "ref-nclx.v",
        "lab",
    ]));
    command(
        Command::new("vips")
            .current_dir(dir)
            .arg("colourspace")
            .arg(&output)
            .args(["out-nclx.v", "lab"]),
    );
    command(Command::new("vips").current_dir(dir).args([
        "dE00",
        "ref-nclx.v",
        "out-nclx.v",
        "delta-nclx.v",
    ]));
    let max = values(
        Command::new("vips")
            .current_dir(dir)
            .args(["max", "delta-nclx.v"]),
    )[0];
    eprintln!("CICP Display P3 HEIC to sRGB WebP max ΔE00: {max:.4}");
    assert!(max <= 2., "CICP max ΔE00 = {max}");
}

#[test]
fn matte_greyscale_and_levels_change_pixels_and_respect_alpha() {
    let tools = Tools::cached();
    if ![Format::Jpeg, Format::Png]
        .into_iter()
        .all(|f| tools.image_available(f))
        || !installed("vipsheader")
    {
        eprintln!(
            "Skipping image adjustment round-trip: libvips JPEG/PNG loaders and savers are required"
        );
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    command(Command::new("vips").current_dir(dir).args([
        "black",
        "blank.v",
        "48",
        "32",
        "--bands=4",
    ]));
    command(Command::new("vips").current_dir(dir).args([
        "copy",
        "blank.v",
        "alpha.png",
        "--interpretation=srgb",
    ]));
    let mut job = ImageJob {
        longest_edge: None,
        format: Format::Jpeg,
        quality: 100,
        colour: Some(ImageColour {
            matte: Matte([36, 129, 218]),
            ..ImageColour::SHARING
        }),
        ..Default::default()
    };
    let jpeg = encode(tools, &dir.join("alpha.png"), &job);
    for (pixel, target) in point(&jpeg, 20, 20).iter().zip([36., 129., 218.]) {
        assert!(
            (pixel - target).abs() <= 2.,
            "flattened channel {pixel} != {target}"
        );
    }
    job.format = Format::Png;
    let png = encode(tools, &dir.join("alpha.png"), &job);
    assert_eq!(point(&png, 20, 20), vec![0., 0., 0., 0.]);

    ppm(
        dir,
        "colour.ppm",
        |x, y| [55 + x / 2, 85 + y / 2, 71 + x / 3],
        255,
    );
    command(
        Command::new("vips")
            .current_dir(dir)
            .args(["copy", "colour.ppm", "colour.png"]),
    );
    job.colour.as_mut().unwrap().grayscale = true;
    let gray = encode(tools, &dir.join("colour.png"), &job);
    let [r, g, b]: [_; 3] = point(&gray, 40, 40).try_into().unwrap();
    assert!((r - g).abs() <= 1. && (b - g).abs() <= 1., "{r}, {g}, {b}");
    job.colour.as_mut().unwrap().auto_levels = true;
    let leveled = encode(tools, &dir.join("colour.png"), &job);
    let dark = point(&leveled, 2, 3)[0];
    let light = point(&leveled, 124, 94)[0];
    eprintln!("Auto levels dark / light samples: {dark:.1} / {light:.1}");
    assert!(dark < 20., "Dark endpoint was {dark}");
    assert!(light > 235., "Light endpoint was {light}");
}

#[test]
fn avif_gain_map_is_kept_or_reconstructed_to_sdr_and_geometry_is_applied() {
    let tools = Tools::cached();
    if !tools.gain_map_available()
        || ![Format::Avif, Format::Png, Format::WebP]
            .into_iter()
            .all(|f| tools.image_available(f))
    {
        eprintln!("Skipping gain-map round-trip: avifgainmaputil and libvips AVIF are required");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    ppm(
        dir,
        "sdr.ppm",
        |x, y| [35 + x / 2, 48 + x / 3, 50 + y / 2],
        255,
    );
    ppm(
        dir,
        "hdr.ppm",
        |x, y| [125 + x / 2, 137 + x / 3, 150 + y / 3],
        255,
    );
    for name in ["sdr", "hdr"] {
        command(Command::new("vips").current_dir(dir).args([
            "copy",
            &format!("{name}.ppm"),
            &format!("{name}.png"),
        ]));
    }
    command(Command::new("avifgainmaputil").current_dir(dir).args([
        "combine",
        "sdr.png",
        "hdr.png",
        "gain.avif",
        "--cicp-base",
        "1/13/6",
        "--cicp-alternate",
        "9/16/9",
        "-j",
        "1",
        "-s",
        "9",
        "-q",
        "100",
    ]));
    command(Command::new("avifgainmaputil").current_dir(dir).args([
        "swapbase",
        "gain.avif",
        "hdr-first.avif",
        "-d",
        "12",
        "-q",
        "100",
        "-j",
        "1",
        "-s",
        "9",
    ]));
    let gain = dir.join("gain.avif");
    let hdr = dir.join("hdr-first.avif");
    assert_eq!(gain_map_carrier(&gain), GainCarrier::Avif);
    let mut job = ImageJob {
        format: Format::Avif,
        encoding: xx_convert::ImageEncoding {
            depth: xx_convert::BitDepth::Ten,
            chroma: xx_convert::Chroma::Cs422,
            ..Default::default()
        },
        longest_edge: None,
        geometry: Some(ImageGeometry {
            resize: ImageResize::Longest(64),
            ..Default::default()
        }),
        colour: Some(ImageColour {
            gain_map: GainMapMode::Keep,
            ..Default::default()
        }),
        ..Default::default()
    };
    let result = encode(tools, &gain, &job);
    assert_eq!(gain_map_carrier(&result), GainCarrier::Avif);
    if installed("heif-info") {
        let output = command(Command::new("heif-info").arg(&result));
        let info = String::from_utf8_lossy(&output.stdout);
        assert!(
            info.contains("4:2:2") && info.contains("bit depth: 10"),
            "{info}"
        );
    }
    let gain_info = command(
        Command::new("avifgainmaputil")
            .arg("printmetadata")
            .arg(&result),
    );
    assert!(String::from_utf8_lossy(&gain_info.stdout).contains("Alternate headroom"));
    assert_eq!(
        probe_image(tools, &result, &JobControl::default())
            .unwrap()
            .dimensions,
        (64, 48)
    );
    let preview = preview_image(tools, &gain, &job, &JobControl::default()).unwrap();
    assert_eq!(preview.sample_bytes, fs::metadata(result).unwrap().len());

    if tools.image_available(Format::Jpeg) {
        for name in ["sdr", "hdr"] {
            command(Command::new("vips").current_dir(dir).args([
                "copy",
                &format!("{name}.png"),
                &format!("{name}.jpg[keep=none]"),
            ]));
        }
        let source = ultra_hdr_fixture(
            dir,
            &fs::read(dir.join("sdr.jpg")).unwrap(),
            &fs::read(dir.join("hdr.jpg")).unwrap(),
        );
        assert_eq!(gain_map_carrier(&source), GainCarrier::Jpeg);
        let output = encode(tools, &source, &job);
        assert_eq!(gain_map_carrier(&output), GainCarrier::Avif);
        let info = command(
            Command::new("avifgainmaputil")
                .arg("printmetadata")
                .arg(&output),
        );
        let info = String::from_utf8_lossy(&info.stdout);
        let headroom: f64 = info
            .lines()
            .find_map(|line| {
                line.trim()
                    .strip_prefix("* Alternate headroom:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap();
        assert!(headroom > 1.5 && headroom <= 2.05, "{info}");
    }

    job.geometry = None;
    job.format = Format::Png;
    job.encoding = Default::default();
    job.colour = Some(ImageColour {
        gain_map: GainMapMode::ToneMap,
        ..ImageColour::SHARING
    });
    let sdr = encode(tools, &hdr, &job);
    assert_eq!(gain_map_carrier(&sdr), GainCarrier::None);
    command(Command::new("avifgainmaputil").current_dir(dir).args([
        "tonemap",
        "hdr-first.avif",
        "expected.png",
        "--headroom",
        "0",
        "--cicp-output",
        "1/13/6",
        "-d",
        "8",
        "-j",
        "1",
    ]));
    for (actual, expected) in
        point(&sdr, 63, 45)
            .into_iter()
            .zip(point(&dir.join("expected.png"), 63, 45))
    {
        assert!(
            (actual / 257. - expected).abs() <= 4.,
            "{actual} / 257 != {expected}"
        );
    }
    job.colour = Some(ImageColour {
        gain_map: GainMapMode::Drop,
        ..ImageColour::SHARING
    });
    let dropped = encode(tools, &gain, &job);
    assert_eq!(gain_map_carrier(&dropped), GainCarrier::None);
}
