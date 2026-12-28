//! Real selective image metadata round-trips. The fixture deliberately stores
//! coordinates in both Exif and XMP, and puts a private marker inside its preview.

use std::{
    fs::{self, File, FileTimes},
    io::Cursor,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use exif::{Field, In, Rational, Tag, Value, experimental::Writer};
use xx_convert::{
    Format, ImageJob, ImageMetadata, Job, Tools, execute, image_preset, preview_image,
};
use xx_ops::JobControl;

fn command(cmd: &mut Command) -> Vec<u8> {
    let result = cmd.output().expect("installed fixture tool");
    assert!(
        result.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn jpeg_segment(bytes: &mut Vec<u8>, marker: u8, payload: &[u8]) {
    bytes.extend([0xff, marker]);
    bytes.extend(u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
    bytes.extend(payload);
}

fn fixture(dir: &Path) -> PathBuf {
    command(Command::new("vips").current_dir(dir).args([
        "black",
        "pixels.png",
        "128",
        "96",
        "--bands=3",
    ]));
    command(Command::new("vips").current_dir(dir).args([
        "copy",
        "pixels.png",
        "seed.jpg[profile=srgb]",
    ]));
    let seed = fs::read(dir.join("seed.jpg")).unwrap();
    let mut thumb = vec![0xff, 0xd8];
    jpeg_segment(&mut thumb, 0xe1, b"SECRET-THUMBNAIL-GPS");
    thumb.extend_from_slice(&seed[2..]);

    let fields = [
        Field {
            tag: Tag::Make,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"Camera fixture".into()]),
        },
        Field {
            tag: Tag::LensModel,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"Lens fixture".into()]),
        },
        Field {
            tag: Tag::DateTimeOriginal,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"2020:08:03 01:02:03".into()]),
        },
        Field {
            tag: Tag::GPSLatitudeRef,
            ifd_num: In::PRIMARY,
            value: Value::Ascii(vec![b"N".into()]),
        },
        Field {
            tag: Tag::GPSLatitude,
            ifd_num: In::PRIMARY,
            value: Value::Rational(vec![
                Rational { num: 12, denom: 1 },
                Rational { num: 13, denom: 1 },
                Rational { num: 14, denom: 1 },
            ]),
        },
        Field {
            tag: Tag::Compression,
            ifd_num: In::THUMBNAIL,
            value: Value::Short(vec![6]),
        },
    ];
    let mut writer = Writer::new();
    for field in &fields {
        writer.push_field(field);
    }
    writer.set_jpeg(&thumb, In::THUMBNAIL);
    let mut raw = Cursor::new(Vec::new());
    writer.write(&mut raw, false).unwrap();
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend(raw.into_inner());
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    xmp.extend_from_slice(br#"<x:xmpmeta xmlns:x="adobe:ns:meta/">
<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<r:Description r:about="" xmlns:d="http://purl.org/dc/elements/1.1/"
    xmlns:p="http://ns.adobe.com/xap/1.0/" xmlns:g="http://ns.adobe.com/exif/1.0/"
    xmlns:h="http://ns.adobe.com/photoshop/1.0/" p:Rating="4" g:GPSLatitude="12,13.25N">
<d:description><r:Alt><r:li xml:lang="x-default">A caption &amp; title</r:li></r:Alt></d:description>
<d:subject><r:Bag><r:li>garden</r:li></r:Bag></d:subject>
<h:City>Secret city</h:City><p:Thumbnails>Secret preview</p:Thumbnails>
</r:Description></r:RDF></x:xmpmeta>"#);
    let mut jpg = vec![0xff, 0xd8];
    jpeg_segment(&mut jpg, 0xe1, &exif);
    jpeg_segment(&mut jpg, 0xe1, &xmp);
    jpg.extend_from_slice(&seed[2..]);
    let image = dir.join("source [with capture].jpg");
    fs::write(&image, jpg).unwrap();
    image
}

fn vips_field(path: &Path, field: &str) -> Option<Vec<u8>> {
    // vips treats brackets as syntax, so inspect every fixture through an alias.
    let link = tempfile::tempdir_in(path.parent().unwrap()).unwrap();
    let input = link.path().join("input");
    fs::copy(path, &input).unwrap();
    let out = Command::new("vipsheader")
        .arg("-f")
        .arg(field)
        .arg(input)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| STANDARD.decode(out.stdout.trim_ascii()).unwrap())
}

fn encode(
    tools: &Tools,
    source: &Path,
    format: Format,
    policy: ImageMetadata,
    mtime: bool,
) -> PathBuf {
    let mut job = image_preset(0);
    job.colour = None;
    job.format = format;
    job.output.keep_mtime = mtime;
    job.metadata = Some(policy);
    execute(
        tools,
        &Job::Image(job),
        &[source.to_owned()],
        &JobControl::default(),
        |_| {},
    )
    .unwrap_or_else(|error| panic!("{format:?} {policy:?}: {error:#}"))
    .outputs
    .remove(0)
}

fn verify(output: &Path, policy: ImageMetadata) {
    let raw = vips_field(output, "exif-data");
    if policy.exif || policy.gps || policy.thumbnail {
        let raw = raw.unwrap_or_else(|| panic!("Missing selected EXIF in {output:?}"));
        let tiff = raw.strip_prefix(b"Exif\0\0").unwrap_or(&raw);
        let exif = exif::Reader::new().read_raw(tiff.to_vec()).unwrap();
        let field = |tag, ifd| exif.get_field(tag, ifd);
        for tag in [Tag::Make, Tag::DateTimeOriginal, Tag::LensModel] {
            assert_eq!(
                field(tag, In::PRIMARY).is_some(),
                policy.exif,
                "{tag:?} {output:?}"
            );
        }
        assert_eq!(
            field(Tag::GPSLatitude, In::PRIMARY).is_some(),
            policy.gps,
            "{output:?}"
        );
        assert_eq!(
            field(Tag::JPEGInterchangeFormat, In::THUMBNAIL).is_some(),
            policy.thumbnail,
            "{output:?}"
        );
        assert!(!raw.windows(20).any(|s| s == b"SECRET-THUMBNAIL-GPS"));
    } else if let Some(raw) = raw {
        // Some formats synthesize structural orientation/dimension EXIF.
        let tiff = raw.strip_prefix(b"Exif\0\0").unwrap_or(&raw);
        let exif = exif::Reader::new().read_raw(tiff.to_vec()).unwrap();
        assert!(exif.get_field(Tag::GPSLatitude, In::PRIMARY).is_none());
        assert!(exif.get_field(Tag::Make, In::PRIMARY).is_none());
        assert!(
            exif.get_field(Tag::JPEGInterchangeFormat, In::THUMBNAIL)
                .is_none()
        );
    }
    let xmp = vips_field(output, "xmp-data");
    assert_eq!(xmp.is_some(), policy.xmp, "{output:?}");
    if let Some(xmp) = xmp {
        let xml = String::from_utf8(xmp).unwrap();
        for value in ["<xmp:Rating>4", "A caption &amp; title", "<rdf:li>garden"] {
            assert!(xml.contains(value), "{value:?} not found in {xml}");
        }
        for private in ["GPSLatitude", "12,13.25N", "Secret city", "Secret preview"] {
            assert!(!xml.contains(private), "{private:?} in {xml}");
        }
    }
}

#[test]
fn image_metadata_controls_written_packets_dates_and_file_tags() {
    let tools = Tools::cached();
    if !tools.image_metadata_available()
        || !tools.image_available(Format::WebP)
        || !tools.image_available(Format::Jpeg)
        || !tools.image_available(Format::Png)
    {
        eprintln!(
            "Skipping image metadata round-trip: libvips with JPEG, PNG, WebP and vipsedit is required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path());
    let original = fs::read(&source).unwrap();
    let stamp = UNIX_EPOCH + Duration::from_secs(946_684_800);
    (File::options().write(true).open(&source))
        .unwrap()
        .set_times(FileTimes::new().set_modified(stamp))
        .unwrap();
    // Files have no tags on Windows yet.
    let mut tags = vec!["xx-fixture".into()];
    if cfg!(windows) {
        tags.clear();
    } else {
        xx_core::tags::write(&source, &tags).unwrap();
    }
    let profile = vips_field(&source, "icc-profile-data").expect("fixture has ICC");
    for (policy, keep_mtime) in [
        (ImageMetadata::ALL, true),
        (ImageMetadata::SHARING, false),
        (
            ImageMetadata {
                gps: true,
                ..Default::default()
            },
            false,
        ),
        (
            ImageMetadata {
                thumbnail: true,
                ..Default::default()
            },
            false,
        ),
        (ImageMetadata::default(), true),
    ] {
        let output = encode(tools, &source, Format::WebP, policy, keep_mtime);
        verify(&output, policy);
        assert_eq!(
            xx_core::tags::read(&output),
            if policy.xmp { tags.clone() } else { vec![] }
        );
        assert_eq!(
            fs::metadata(&output).unwrap().modified().unwrap() == stamp,
            keep_mtime
        );
        assert_eq!(vips_field(&output, "icc-profile-data").unwrap(), profile);
    }
    let job = ImageJob {
        metadata: Some(ImageMetadata::SHARING),
        colour: None,
        ..image_preset(0)
    };
    let preview = preview_image(tools, &source, &job, &JobControl::default()).unwrap();
    let output = encode(tools, &source, Format::WebP, ImageMetadata::SHARING, true);
    assert_eq!(preview.sample_bytes, fs::metadata(output).unwrap().len());
    for format in [
        Format::Jpeg,
        Format::Png,
        Format::Avif,
        Format::Heic,
        Format::Jxl,
    ] {
        if tools.image_available(format) {
            let output = encode(tools, &source, format, ImageMetadata::SHARING, false);
            verify(&output, ImageMetadata::SHARING);
        }
    }
    let seed = fs::read(dir.path().join("seed.jpg")).unwrap();
    let mut jpg = vec![0xff, 0xd8];
    let mut xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    xmp.extend_from_slice(
        br#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description xmlns:geo="http://ns.adobe.com/exif/1.0/" xmlns:rating="http://ns.adobe.com/xap/1.0/"
    geo:GPSLatitude="12,13.25N" rating:Rating="2">
<geo:GPSLongitude>5,10E</geo:GPSLongitude>
</rdf:Description></rdf:RDF>"#,
    );
    jpeg_segment(&mut jpg, 0xe1, &xmp);
    jpg.extend_from_slice(&seed[2..]);
    let xmp_source = dir.path().join("xmp-gps.jpg");
    fs::write(&xmp_source, jpg).unwrap();
    let gps_only = encode(
        tools,
        &xmp_source,
        Format::WebP,
        ImageMetadata {
            gps: true,
            ..Default::default()
        },
        false,
    );
    let xmp = String::from_utf8(vips_field(&gps_only, "xmp-data").unwrap()).unwrap();
    assert!(xmp.contains("<exif:GPSLatitude>12,13.25N</exif:GPSLatitude>"));
    assert!(xmp.contains("<exif:GPSLongitude>5,10E</exif:GPSLongitude>"));
    assert!(!xmp.contains("Rating"));
    let xmp_only = encode(
        tools,
        &xmp_source,
        Format::WebP,
        ImageMetadata::SHARING,
        false,
    );
    let xmp = String::from_utf8(vips_field(&xmp_only, "xmp-data").unwrap()).unwrap();
    assert!(xmp.contains("<xmp:Rating>2</xmp:Rating>"));
    assert!(!xmp.contains("GPSLatitude") && !xmp.contains("GPSLongitude"));
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), stamp);
    assert_eq!(xx_core::tags::read(&source), tags);
}

#[test]
fn tiff_metadata_is_lossless_and_used_on_reimport() {
    let tools = Tools::cached();
    if !tools.image_metadata_available()
        || !tools.tiff_exif_available()
        || ![Format::Jpeg, Format::Png, Format::Tiff, Format::WebP]
            .into_iter()
            .all(|format| tools.image_available(format))
    {
        eprintln!("Skipping TIFF EXIF round-trip: libvips and exiv2 are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path());
    let tiff = encode(tools, &source, Format::Tiff, ImageMetadata::ALL, false);
    let printed = command(Command::new("exiv2").arg("-pa").arg(&tiff));
    let printed = String::from_utf8(printed).unwrap();
    for key in [
        "Exif.Image.Make",
        "Exif.Photo.LensModel",
        "Exif.Photo.DateTimeOriginal",
        "Exif.GPSInfo.GPSLatitude",
        "Exif.Thumbnail.JPEGInterchangeFormat",
        "Xmp.dc.subject",
    ] {
        assert!(printed.contains(key), "{key} missing in {printed}");
    }
    assert!(
        !fs::read(&tiff)
            .unwrap()
            .windows(20)
            .any(|s| s == b"SECRET-THUMBNAIL-GPS")
    );
    let header = xx_convert::probe_image(tools, &tiff, &JobControl::default()).unwrap();
    assert_eq!(header.dimensions, (128, 96));
    assert_eq!(
        vips_field(&tiff, "icc-profile-data"),
        vips_field(&source, "icc-profile-data")
    );
    let converted = encode(tools, &tiff, Format::WebP, ImageMetadata::SHARING, false);
    verify(&converted, ImageMetadata::SHARING);
}

#[test]
fn malformed_selected_metadata_never_reaches_a_destination() {
    let tools = Tools::cached();
    if !tools.image_metadata_available()
        || ![Format::Jpeg, Format::Png, Format::WebP]
            .into_iter()
            .all(|format| tools.image_available(format))
    {
        eprintln!("Skipping malformed metadata round-trip: libvips and vipsedit are required");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let _ = fixture(dir.path());
    let seed = fs::read(dir.path().join("seed.jpg")).unwrap();
    let mut corrupt = vec![0xff, 0xd8];
    jpeg_segment(
        &mut corrupt,
        0xe1,
        b"http://ns.adobe.com/xap/1.0/\0<a>incomplete XMP",
    );
    corrupt.extend_from_slice(&seed[2..]);
    let source = dir.path().join("broken.jpg");
    fs::write(&source, &corrupt).unwrap();
    let destination = dir.path().join("converted");
    fs::create_dir(&destination).unwrap();
    let existing = destination.join("broken.webp");
    fs::write(&existing, b"already there").unwrap();
    let result = execute(
        tools,
        &Job::Image(image_preset(0)),
        std::slice::from_ref(&source),
        &JobControl::default(),
        |_| {},
    );
    assert!(
        result.is_err(),
        "A malformed selected XMP packet was exported"
    );
    assert_eq!(fs::read(&existing).unwrap(), b"already there");
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
    assert_eq!(fs::read(&source).unwrap(), corrupt);
}

#[test]
fn native_heif_thumbnail_is_kept_without_creating_a_missing_one() {
    let tools = Tools::cached();
    if !tools.image_metadata_available()
        || ![Format::Png, Format::Heic, Format::WebP]
            .into_iter()
            .all(|format| tools.image_available(format))
        || ["heif-enc", "heif-info"]
            .into_iter()
            .any(|tool| Command::new(tool).arg("--version").output().is_err())
    {
        eprintln!(
            "Skipping native thumbnail round-trip: libvips and libheif command-line tools are required"
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    command(Command::new("vips").current_dir(dir.path()).args([
        "black",
        "pixels.png",
        "160",
        "120",
        "--bands=3",
    ]));
    for (name, have_thumb) in [("has-thumb.heic", true), ("no-thumb.heic", false)] {
        let path = dir.path().join(name);
        let mut encoder = Command::new("heif-enc");
        encoder.current_dir(dir.path());
        if have_thumb {
            encoder.args(["-t", "48"]);
        }
        command(encoder.args(["pixels.png", "-o", name]));
        for format in [Format::WebP, Format::Heic] {
            let policy = ImageMetadata {
                thumbnail: true,
                ..Default::default()
            };
            let output = encode(tools, &path, format, policy, false);
            let thumb = vips_field(&output, "jpeg-thumbnail-data");
            assert_eq!(thumb.is_some(), have_thumb, "{output:?}");
            if let Some(thumb) = thumb {
                let preview = dir.path().join("thumbnail.jpg");
                fs::write(&preview, thumb).unwrap();
                assert_eq!(
                    xx_convert::probe_image(tools, &preview, &JobControl::default())
                        .unwrap()
                        .dimensions,
                    (48, 36)
                );
            }
        }
        let stripped = encode(tools, &path, Format::WebP, ImageMetadata::default(), false);
        assert!(vips_field(&stripped, "jpeg-thumbnail-data").is_none());
    }
}
