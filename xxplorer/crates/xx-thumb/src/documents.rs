//! Windows fallbacks for PDF pages and embedded Office previews.

use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use image::ImageReader;
use quick_xml::{NsReader, XmlVersion, events::Event, name::ResolveResult};
use zip::ZipArchive;

use crate::generate::{self, Thumb};

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Pdf,
    Office,
}

pub(crate) fn kind(path: &Path) -> Option<Kind> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some(Kind::Pdf),
        "docx" | "docm" | "dotx" | "dotm" | "xlsx" | "xlsm" | "xltx" | "xltm" | "pptx" | "pptm"
        | "potx" | "potm" | "ppsx" | "ppsm" => Some(Kind::Office),
        _ => None,
    }
}

pub(crate) fn draw(path: &Path, kind: Kind, max: u32, patience: Duration) -> anyhow::Result<Thumb> {
    xx_core::cloud::local(path)?;
    let file = xx_winapi::thumbnails::open_document(path)?;
    let limit = generate::max_builtin_bytes();
    ensure!(
        file.metadata()?.len() <= limit,
        "File is larger than the thumbnail limit"
    );
    let encoded = match kind {
        Kind::Pdf => xx_winapi::thumbnails::pdf_page(read_bounded(file, limit)?, max, patience)?,
        Kind::Office => embedded_thumbnail(BufReader::new(file))?,
    };
    let mut reader = ImageReader::new(Cursor::new(encoded)).with_guessed_format()?;
    reader.limits(generate::limits());
    let image = reader.decode()?;
    Ok(Thumb {
        image: generate::fit(image, max),
        original: None,
    })
}

const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const THUMBNAIL: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail";
const XML_BYTES: u64 = 64 * 1024;
const IMAGE_BYTES: u64 = 16 * 1024 * 1024;

fn embedded_thumbnail(file: impl Read + Seek) -> anyhow::Result<Vec<u8>> {
    let mut archive = ZipArchive::new(file)?;
    let xml = read_bounded(archive.by_name("_rels/.rels")?, XML_BYTES)?;
    let target = thumbnail_target(&xml)?.context("The Office file has no embedded thumbnail")?;
    read_bounded(archive.by_name(&target)?, IMAGE_BYTES)
}

fn thumbnail_target(xml: &[u8]) -> anyhow::Result<Option<String>> {
    let mut reader = NsReader::from_reader(xml);
    let mut depth = 0usize;
    loop {
        let (namespace, event) = reader.read_resolved_event()?;
        let in_package =
            matches!(namespace, ResolveResult::Bound(ns) if ns.as_ref() == RELATIONSHIPS);
        match event {
            Event::Start(ref tag) if depth == 0 => {
                ensure!(
                    in_package && tag.local_name().as_ref() == "Relationships",
                    "Invalid Office relationships"
                );
                depth = 1;
            }
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                if depth == 1 && in_package && tag.local_name().as_ref() == "Relationship" {
                    let mut is_thumbnail = false;
                    let mut internal = true;
                    let mut target = None;
                    for attr in tag.attributes() {
                        let attr = attr?;
                        match attr.key.as_ref() {
                            "Type" => {
                                is_thumbnail =
                                    attr.normalized_value(XmlVersion::Implicit1_0)? == THUMBNAIL
                            }
                            "TargetMode" => {
                                internal =
                                    attr.normalized_value(XmlVersion::Implicit1_0)? == "Internal"
                            }
                            "Target" => {
                                target = Some(
                                    attr.normalized_value(XmlVersion::Implicit1_0)?.into_owned(),
                                )
                            }
                            _ => (),
                        }
                    }
                    if is_thumbnail && internal {
                        return target.map(package_path).transpose();
                    }
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                }
            }
            Event::End(_) if depth == 1 => return Ok(None),
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::DocType(_) => bail!("Invalid Office relationships"),
            Event::Eof => return Ok(None),
            _ => (),
        }
    }
}

fn package_path(target: String) -> anyhow::Result<String> {
    let target = target.strip_prefix('/').unwrap_or(&target);
    let decoded = percent_encoding::percent_decode_str(target).decode_utf8()?;
    ensure!(
        !decoded.contains(['\\', ':', '?', '#', '\0'])
            && !decoded
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")),
        "Invalid Office thumbnail path"
    );
    Ok(decoded.into_owned())
}

fn read_bounded(reader: impl Read, max: u64) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= max,
        "Document thumbnail input exceeds its size limit"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use image::{ImageFormat, Rgba, RgbaImage};
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::{cache::Flavor, helper};

    fn pdf_fixture() -> Vec<u8> {
        let stream = "1 0 0 rg 0 0 100 100 re f\n";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << >> /Contents 4 0 R >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            write!(pdf, "{} 0 obj\n{object}\nendobj\n", index + 1).unwrap();
        }
        let xref = pdf.len();
        write!(pdf, "xref\n0 5\n0000000000 65535 f \n").unwrap();
        for offset in offsets {
            writeln!(pdf, "{offset:010} 00000 n ").unwrap();
        }
        write!(
            pdf,
            "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .unwrap();
        pdf
    }

    fn office_fixture() -> Vec<u8> {
        let mut image = Cursor::new(Vec::new());
        RgbaImage::from_pixel(160, 80, Rgba([15, 70, 200, 255]))
            .write_to(&mut image, ImageFormat::Png)
            .unwrap();
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        archive.start_file("[Content_Types].xml", options).unwrap();
        archive.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#).unwrap();
        archive.start_file("_rels/.rels", options).unwrap();
        write!(archive, r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="{THUMBNAIL}" Target="/docProps/cover%20page.png"/></Relationships>"#).unwrap();
        archive.start_file("word/document.xml", options).unwrap();
        archive.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Thumbnail fixture</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
        archive
            .start_file("docProps/cover page.png", options)
            .unwrap();
        archive.write_all(&image.into_inner()).unwrap();
        archive.finish().unwrap().into_inner()
    }

    #[test]
    fn windows_renders_the_pdf_page_and_stores_its_thumbnail() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a 100% é.pdf");
        std::fs::write(&path, pdf_fixture()).unwrap();
        let image = draw(&path, Kind::Pdf, 128, helper::EXTERNAL_TIMEOUT)
            .unwrap()
            .image;
        assert_eq!(image.dimensions(), (128, 64));
        let [r, g, b, _] = image.get_pixel(20, 30).0;
        assert!(
            r > 230 && g < 25 && b < 25,
            "rendered the page's red rectangle"
        );
        let [r, g, b, _] = image.get_pixel(100, 30).0;
        assert!(
            r > 230 && g > 230 && b > 230,
            "rendered the page's white background"
        );
        assert!(helper::windows_supports(&path));
        let result = helper::generate(
            &root.path().join("cache"),
            Flavor::Normal,
            &["application/pdf".into()],
            &path,
        )
        .unwrap();
        assert!(matches!(result, helper::Outcome::Stored(file) if file.is_file()));
    }

    #[test]
    fn windows_reads_and_caches_an_embedded_office_thumbnail() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("document.docx");
        let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        std::fs::write(&path, office_fixture()).unwrap();
        let image = draw(&path, Kind::Office, 128, helper::EXTERNAL_TIMEOUT)
            .unwrap()
            .image;
        assert_eq!(image.dimensions(), (128, 64));
        assert_eq!(image.get_pixel(64, 32).0, [15, 70, 200, 255]);
        assert!(helper::windows_supports(&path));
        let result = helper::generate(
            &root.path().join("cache"),
            Flavor::Normal,
            &[mime.into()],
            &path,
        )
        .unwrap();
        assert!(matches!(result, helper::Outcome::Stored(file) if file.is_file()));
    }

    #[test]
    fn document_fallbacks_leave_cloud_placeholders_online_only() {
        let root = tempfile::tempdir().unwrap();
        let cloud = xx_winapi::test_cloud::Cloud::new(root.path()).unwrap();
        for (name, kind, data) in [
            ("online.pdf", Kind::Pdf, pdf_fixture()),
            ("online.docx", Kind::Office, office_fixture()),
        ] {
            let path = cloud.file(name, &data).unwrap();
            let err = draw(&path, kind, 128, helper::EXTERNAL_TIMEOUT).unwrap_err();
            assert_eq!(err.to_string(), xx_core::cloud::ONLINE_ONLY);
        }
        let local = cloud
            .local_placeholder("local.pdf", &pdf_fixture())
            .unwrap();
        let image = draw(&local, Kind::Pdf, 128, helper::EXTERNAL_TIMEOUT)
            .unwrap()
            .image;
        assert_eq!(image.dimensions(), (128, 64));
        assert_eq!((cloud.downloads(), cloud.listings()), (0, 0));
    }

    #[test]
    fn office_thumbnail_paths_stay_inside_the_package() {
        let external = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Type="{THUMBNAIL}" TargetMode="External" Target="https://example.invalid/preview.png"/></Relationships>"#
        );
        assert!(thumbnail_target(external.as_bytes()).unwrap().is_none());
        assert!(package_path("/%2e%2e/preview.png".into()).is_err());
        assert!(package_path("file%3a/preview.png".into()).is_err());
        assert!(read_bounded(&b"12345"[..], 4).is_err());
    }
}
