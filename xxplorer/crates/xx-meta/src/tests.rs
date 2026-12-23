use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use super::*;

#[test]
fn formats_from_mime_then_extension() {
    assert_eq!(format("a.bin", Some("image/jpeg")), Some(Format::Image));
    assert_eq!(format("a.svg", Some("image/svg+xml")), None);
    assert_eq!(format("a", Some("audio/flac")), Some(Format::Audio));
    assert_eq!(format("a", Some("video/x-matroska")), Some(Format::Video));
    assert_eq!(format("a", Some("application/pdf")), Some(Format::Pdf));
    assert_eq!(
        format(
            "a",
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        ),
        Some(Format::Office)
    );
    assert_eq!(
        format("a", Some("application/vnd.oasis.opendocument.text")),
        Some(Format::Office)
    );
    assert_eq!(format("Photo.JPG", None), Some(Format::Image));
    assert_eq!(
        format("x.mkv", Some("application/octet-stream")),
        Some(Format::Video)
    );
    assert_eq!(format("notes.txt", Some("text/plain")), None);
    assert_eq!(format("README", None), None);
}

#[test]
fn image_dimensions_from_the_header() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.png");
    ::image::RgbImage::new(7, 3).save(&p).unwrap();
    let m = read(&p, Format::Image);
    assert_eq!(m.dimensions, Some((7, 3)));
    assert_eq!(m.taken, None);
}

fn exif_with(fields: &[exif::Field]) -> exif::Exif {
    let mut w = exif::experimental::Writer::new();
    for f in fields {
        w.push_field(f);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    w.write(&mut buf, false).unwrap();
    exif::Reader::new().read_raw(buf.into_inner()).unwrap()
}

fn ascii(tag: exif::Tag, s: &str) -> exif::Field {
    exif::Field {
        tag,
        ifd_num: exif::In::PRIMARY,
        value: exif::Value::Ascii(vec![s.as_bytes().to_vec()]),
    }
}

#[test]
fn exif_date_camera_and_rotation() {
    let exif = exif_with(&[
        ascii(exif::Tag::Make, "Canon"),
        ascii(exif::Tag::Model, "Canon EOS R5"),
        ascii(exif::Tag::DateTimeOriginal, "2024:05:01 10:00:00"),
        ascii(exif::Tag::OffsetTimeOriginal, "+02:00"),
        exif::Field {
            tag: exif::Tag::Orientation,
            ifd_num: exif::In::PRIMARY,
            value: exif::Value::Short(vec![6]),
        },
    ]);
    let mut m = Media {
        dimensions: Some((4000, 3000)),
        ..Media::default()
    };
    image::apply_exif(&mut m, &exif, false);
    assert_eq!(m.camera.as_deref(), Some("Canon EOS R5"));
    // 2024-05-01 08:00:00 UTC.
    assert_eq!(m.taken, Some(1_714_550_400));
    assert_eq!(
        m.dimensions,
        Some((3000, 4000)),
        "orientation 6 is a quarter turn"
    );

    let mut heic = Media {
        dimensions: Some((4000, 3000)),
        ..Media::default()
    };
    image::apply_exif(&mut heic, &exif, true);
    assert_eq!(heic.dimensions, Some((4000, 3000)), "HEIF rotates by irot");
}

#[test]
fn camera_names() {
    let s = |x: &str| Some(x.to_string());
    let cam = |make, model| image::camera(make, model);
    assert_eq!(
        cam(s("NIKON CORPORATION"), s("NIKON D750")).as_deref(),
        Some("NIKON D750")
    );
    assert_eq!(
        cam(s("Apple"), s("iPhone 15")).as_deref(),
        Some("Apple iPhone 15")
    );
    assert_eq!(cam(s(" \0"), s("X100V\0")).as_deref(), Some("X100V"));
    assert_eq!(cam(s("Sony"), None).as_deref(), Some("Sony"));
    assert_eq!(cam(None, None), None);
}

/// One second of 8 kHz mono 16-bit silence: 128 kbit/s.
fn wav(path: &Path) {
    let rate: u32 = 8000;
    let data = vec![0u8; rate as usize * 2];
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(b"RIFF").unwrap();
    f.write_all(&(36 + data.len() as u32).to_le_bytes())
        .unwrap();
    f.write_all(b"WAVEfmt ").unwrap();
    f.write_all(&16u32.to_le_bytes()).unwrap();
    f.write_all(&1u16.to_le_bytes()).unwrap(); // PCM
    f.write_all(&1u16.to_le_bytes()).unwrap(); // mono
    f.write_all(&rate.to_le_bytes()).unwrap();
    f.write_all(&(rate * 2).to_le_bytes()).unwrap();
    f.write_all(&2u16.to_le_bytes()).unwrap();
    f.write_all(&16u16.to_le_bytes()).unwrap();
    f.write_all(b"data").unwrap();
    f.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
    f.write_all(&data).unwrap();
}

#[test]
fn audio_length_and_bit_rate() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("tone.wav");
    wav(&p);
    let m = read(&p, Format::Audio);
    assert_eq!(m.duration_ms, Some(1000));
    assert_eq!(m.bitrate, Some(128));
    assert_eq!(m.artist, None);
}

/// V21: Music folders sort by track number.
#[test]
fn audio_tags_with_a_track_number() {
    use lofty::config::WriteOptions;
    use lofty::prelude::*;
    use lofty::tag::{Tag, TagType};
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("song.wav");
    wav(&p);
    let mut tag = Tag::new(TagType::Id3v2);
    tag.set_artist("Band".into());
    tag.set_album("Record".into());
    tag.set_track(7);
    tag.save_to_path(&p, WriteOptions::default()).unwrap();
    let m = read(&p, Format::Audio);
    assert_eq!(m.artist.as_deref(), Some("Band"));
    assert_eq!(m.album.as_deref(), Some("Record"));
    assert_eq!(m.track, Some(7));
}

#[test]
fn video_dates_survive_mp4_metadata_tag_duplicates() {
    let media =
        crate::video::parse("TAG:creation_time=2025-01-02T09:00:00.000000Z;2025-01-02T09:00:00Z");
    assert_eq!(media.taken, Some(1_735_808_400));
    let media =
        crate::video::parse("TAG:COM.APPLE.QUICKTIME.CREATIONDATE=2025-01-02T04:00:00-0500");
    assert_eq!(media.taken, Some(1_735_808_400));
}

#[test]
fn ffprobe_output() {
    let out = "width=1920\nheight=1080\nTAG:rotate=90\nduration=12.345000\n\
               bit_rate=4500000\nTAG:creation_time=2024-05-01T08:00:00.000000Z\n";
    let m = video::parse(out);
    assert_eq!(m.dimensions, Some((1080, 1920)));
    assert_eq!(m.duration_ms, Some(12_345));
    assert_eq!(m.bitrate, Some(4500));
    assert_eq!(m.taken, Some(1_714_550_400));

    let side = video::parse("width=640\nheight=480\nrotation=-90\nduration=N/A\nbit_rate=N/A\n");
    assert_eq!(side.dimensions, Some((480, 640)));
    assert_eq!(side.duration_ms, None);
    assert_eq!(side.bitrate, None);
    let epoch = video::parse("TAG:creation_time=1970-01-01T00:00:00.000000Z\n");
    assert_eq!(epoch.taken, None, "the epoch means no date");
}

#[test]
fn pdf_pages_title_and_author() {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for _ in 0..3 {
        let content = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(Object::from(page));
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => 3,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    let info = doc.add_object(dictionary! {
        "Title" => Object::string_literal("Annual report"),
        "Author" => Object::string_literal("A. Writer"),
    });
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("r.pdf");
    doc.save(&p).unwrap();

    let m = read(&p, Format::Pdf);
    assert_eq!(m.pages, Some(3));
    assert_eq!(m.title.as_deref(), Some("Annual report"));
    assert_eq!(m.authors.as_deref(), Some("A. Writer"));

    std::fs::write(d.path().join("bad.pdf"), b"%PDF-1.4 not really").unwrap();
    assert!(read(&d.path().join("bad.pdf"), Format::Pdf).is_empty());
}

#[test]
fn pdfinfo_output() {
    let m = parse_pdfinfo(
        "Title:           Physical: Organic\nAuthor:          \nPages:           1136\n\
         Encrypted:       no\n",
    );
    assert_eq!(m.title.as_deref(), Some("Physical: Organic"));
    assert_eq!(m.authors, None);
    assert_eq!(m.pages, Some(1136));
}

fn zip_with(path: &Path, parts: &[(&str, &str)]) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, text) in parts {
        z.start_file(*name, opts).unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn opendocument_meta() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.odt");
    zip_with(
        &p,
        &[(
            "meta.xml",
            r#"<?xml version="1.0"?><office:document-meta
                xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
                xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0"
                xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta>
                <dc:title>Plans &amp; notes</dc:title>
                <meta:initial-creator>Ada</meta:initial-creator>
                <dc:creator>Last Editor</dc:creator>
                <meta:document-statistic meta:page-count="12" meta:word-count="3000"/>
            </office:meta></office:document-meta>"#,
        )],
    );
    let m = read(&p, Format::Office);
    assert_eq!(m.title.as_deref(), Some("Plans & notes"));
    assert_eq!(m.authors.as_deref(), Some("Ada"));
    assert_eq!(m.pages, Some(12));
}

#[test]
fn office_open_xml_props() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.docx");
    zip_with(
        &p,
        &[
            (
                "docProps/core.xml",
                r#"<cp:coreProperties
                    xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                    xmlns:dc="http://purl.org/dc/elements/1.1/">
                    <dc:title>Budget</dc:title><dc:creator>Grace</dc:creator>
                </cp:coreProperties>"#,
            ),
            (
                "docProps/app.xml",
                r#"<Properties><Pages>4</Pages><Words>900</Words></Properties>"#,
            ),
        ],
    );
    let m = read(&p, Format::Office);
    assert_eq!(m.title.as_deref(), Some("Budget"));
    assert_eq!(m.authors.as_deref(), Some("Grace"));
    assert_eq!(m.pages, Some(4));

    assert_eq!(
        office::ooxml_pages("<Properties><Slides>20</Slides></Properties>"),
        Some(20)
    );
    let junk = d.path().join("junk.docx");
    std::fs::write(&junk, b"not a zip").unwrap();
    assert_eq!(read(&junk, Format::Office), Media::default());
}

#[test]
fn cache_reads_each_version_once() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.png");
    ::image::RgbImage::new(2, 2).save(&p).unwrap();
    let cache = Cache::default();
    let first = cache.get(&p, Format::Image).unwrap();
    let again = cache.get(&p, Format::Image).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(cache.len(), 1);

    // A new version (new size and mtime) is read again.
    std::fs::remove_file(&p).unwrap();
    ::image::RgbImage::new(5, 4).save(&p).unwrap();
    let changed = cache.get(&p, Format::Image).unwrap();
    assert_eq!(changed.dimensions, Some((5, 4)));
    assert!(
        cache
            .get(&d.path().join("gone.png"), Format::Image)
            .is_none()
    );
}
