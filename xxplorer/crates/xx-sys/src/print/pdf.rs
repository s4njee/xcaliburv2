//! A small PDF writer for printing: a picture on one page, or plain text on as many pages as it
//! takes, in an embedded monospaced TrueType font (so any character the font has prints, and the
//! text can be searched and copied in a PDF printed to a file).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::PathBuf;

use anyhow::{Context as _, bail};
use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, metadata::Orientation};

/// A page in points (1/72 inch), with its margins: top, right, bottom, left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub margins: [f32; 4],
}

impl Page {
    pub const POINTS_PER_MM: f64 = 72.0 / 25.4;
    /// A4 with half-inch margins: what is used when the dialog doesn't say.
    pub const A4: Page = Page {
        width: 595.276,
        height: 841.89,
        margins: [36.0; 4],
    };

    /// Left, bottom, width and height of the printable area; never less than an inch square.
    fn area(&self) -> (f32, f32, f32, f32) {
        let [top, right, bottom, left] = self.margins;
        let width = (self.width - left - right).max(72.0);
        let height = (self.height - top - bottom).max(72.0);
        (left, self.height - top - height, width, height)
    }
}

/// Pixels of a picture with no resolution of its own are taken as 1/96 inch, as on screen.
const POINTS_PER_PIXEL: f32 = 0.75;

/// One page with the picture, upright, centred in the printable area and shrunk to fit it (never
/// enlarged). A JPEG goes in as it is; anything else is decoded, laid on white and compressed.
pub fn picture(bytes: &[u8], page: &Page, title: &str) -> anyhow::Result<Vec<u8>> {
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let format = reader.format();
    let mut decoder = reader
        .into_decoder()
        .context("it isn't a picture that can be printed")?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let colour = decoder.color_type();
    let as_is = format == Some(ImageFormat::Jpeg)
        && orientation == Orientation::NoTransforms
        && matches!(colour, ColorType::L8 | ColorType::Rgb8);
    let (width, height, data, encoding) = if as_is {
        let (width, height) = decoder.dimensions();
        let space = if colour == ColorType::L8 {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        (
            width,
            height,
            bytes.to_vec(),
            format!("/ColorSpace /{space} /BitsPerComponent 8 /Filter /DCTDecode"),
        )
    } else {
        let mut decoded =
            DynamicImage::from_decoder(decoder).context("the picture couldn't be read")?;
        decoded.apply_orientation(orientation);
        let rgb = on_white(&decoded);
        (
            rgb.width(),
            rgb.height(),
            deflate(rgb.as_raw()),
            "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode".to_owned(),
        )
    };
    let (natural_width, natural_height) = (
        width as f32 * POINTS_PER_PIXEL,
        height as f32 * POINTS_PER_PIXEL,
    );
    let (x, y, area_width, area_height) = page.area();
    let scale = 1f32
        .min(area_width / natural_width)
        .min(area_height / natural_height);
    let (drawn_width, drawn_height) = (natural_width * scale, natural_height * scale);
    let left = x + (area_width - drawn_width) / 2.0;
    let bottom = y + (area_height - drawn_height) / 2.0;

    let mut w = Writer::new();
    let image = w.id();
    w.stream_as_is(
        image,
        &format!("/Type /XObject /Subtype /Image /Width {width} /Height {height} {encoding}"),
        &data,
    );
    let content = w.id();
    w.stream(
        content,
        "",
        format!("q {drawn_width:.3} 0 0 {drawn_height:.3} {left:.3} {bottom:.3} cm /Im1 Do Q\n")
            .as_bytes(),
    );
    let resources = format!("<< /XObject << /Im1 {image} 0 R >> >>");
    Ok(w.document(page, &[content], &resources, title))
}

fn on_white(image: &DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

const TEXT_SIZE: f32 = 10.0;
const LEADING: f32 = 12.0;
const TAB: usize = 8;

enum Line {
    Glyphs(Vec<u16>),
    /// A form feed: what follows starts a page.
    Break,
}

/// The text in 10-point type in `font`, wrapped at the right margin and continued over as many
/// pages as it takes. Tabs are every eight columns; a form feed starts a new page. A character
/// the font lacks prints as its missing-glyph box.
pub fn text(text: &str, font: &[u8], page: &Page, title: &str) -> anyhow::Result<Vec<u8>> {
    let face = ttf_parser::Face::parse(font, 0).context("the font can't be read")?;
    if face.tables().glyf.is_none() {
        bail!("the font has no TrueType outlines");
    }
    let units = f32::from(face.units_per_em());
    let thousandths = |advance: u16| (f32::from(advance) * 1000.0 / units).round() as i32;
    let (x, y, area_width, area_height) = page.area();
    let per_page = ((area_height / LEADING) as usize).max(1);

    let mut widths = BTreeMap::<u16, i32>::new();
    let mut characters = BTreeMap::<u16, char>::new();
    let mut lines = Vec::new();
    let body = text.strip_suffix('\n').unwrap_or(text);
    for raw in body.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let (mut line, mut used, mut column) = (Vec::new(), 0f32, 0usize);
        for c in raw.chars() {
            let (c, count) = match c {
                '\t' => (' ', TAB - column % TAB),
                '\x0c' => {
                    lines.push(Line::Glyphs(std::mem::take(&mut line)));
                    lines.push(Line::Break);
                    (used, column) = (0.0, 0);
                    continue;
                }
                c if c.is_control() => continue,
                c => (c, 1),
            };
            let glyph = face.glyph_index(c).map_or(0, |g| g.0);
            let advance = face
                .glyph_hor_advance(ttf_parser::GlyphId(glyph))
                .unwrap_or(0);
            let width = f32::from(advance) * TEXT_SIZE / units;
            widths.insert(glyph, thousandths(advance));
            characters.entry(glyph).or_insert(c);
            for _ in 0..count {
                if used + width > area_width && !line.is_empty() {
                    lines.push(Line::Glyphs(std::mem::take(&mut line)));
                    used = 0.0;
                }
                line.push(glyph);
                used += width;
                column += 1;
            }
        }
        lines.push(Line::Glyphs(line));
    }
    // A form feed at the very end starts no empty page.
    while matches!(lines.last(), Some(Line::Break)) {
        lines.pop();
    }

    let mut pages: Vec<Vec<Vec<u16>>> = vec![Vec::new()];
    for line in lines {
        match line {
            Line::Break => pages.push(Vec::new()),
            Line::Glyphs(glyphs) => {
                if pages.last().is_some_and(|p| p.len() == per_page) {
                    pages.push(Vec::new());
                }
                pages.last_mut().unwrap().push(glyphs);
            }
        }
    }

    let ascent = f32::from(face.ascender()) * TEXT_SIZE / units;
    let first_baseline = y + area_height - ascent;
    let mut w = Writer::new();
    let font_id = embed_font(&mut w, &face, font, &widths, &characters, &thousandths);
    let mut contents = Vec::new();
    for lines in &pages {
        let mut stream =
            format!("BT /F1 {TEXT_SIZE} Tf {LEADING} TL {x:.3} {first_baseline:.3} Td\n");
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                stream.push_str("T* ");
            }
            if !line.is_empty() {
                stream.push('<');
                for glyph in line {
                    let _ = write!(stream, "{glyph:04X}");
                }
                stream.push_str("> Tj");
            }
            stream.push('\n');
        }
        stream.push_str("ET\n");
        let id = w.id();
        w.stream(id, "", stream.as_bytes());
        contents.push(id);
    }
    let resources = format!("<< /Font << /F1 {font_id} 0 R >> >>");
    Ok(w.document(page, &contents, &resources, title))
}

/// The whole font as a CID font addressed by glyph number, with the widths and the characters
/// of the glyphs used. Returns the Type 0 font's object.
fn embed_font(
    w: &mut Writer,
    face: &ttf_parser::Face<'_>,
    font: &[u8],
    widths: &BTreeMap<u16, i32>,
    characters: &BTreeMap<u16, char>,
    thousandths: &dyn Fn(u16) -> i32,
) -> usize {
    let signed = |v: i16| (f32::from(v) * 1000.0 / f32::from(face.units_per_em())).round() as i32;
    let name: String = face
        .names()
        .into_iter()
        .find(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .and_then(|n| n.to_string())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let name = if name.is_empty() {
        "Monospace".to_owned()
    } else {
        name
    };
    let file = w.id();
    w.stream(file, &format!("/Length1 {}", font.len()), font);
    let bounds = face.global_bounding_box();
    let flags = if face.is_monospaced() { 1 + 32 } else { 32 };
    let descriptor = w.id();
    w.object(
        descriptor,
        &format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags {flags} /FontBBox [{} {} {} {}] \
             /ItalicAngle 0 /Ascent {} /Descent {} /CapHeight {} /StemV 80 /FontFile2 {file} 0 R >>",
            signed(bounds.x_min),
            signed(bounds.y_min),
            signed(bounds.x_max),
            signed(bounds.y_max),
            signed(face.ascender()),
            signed(face.descender()),
            signed(face.capital_height().unwrap_or(face.ascender())),
        ),
    );
    let default = face
        .glyph_index('0')
        .and_then(|g| face.glyph_hor_advance(g))
        .map_or(600, thousandths);
    let mut list = String::new();
    for (glyph, width) in widths {
        let _ = write!(list, "{glyph} [{width}] ");
    }
    let cid = w.id();
    w.object(
        cid,
        &format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor {descriptor} 0 R /DW {default} /W [{list}] /CIDToGIDMap /Identity >>"
        ),
    );
    let unicode = w.id();
    w.stream(unicode, "", to_unicode(characters).as_bytes());
    let type0 = w.id();
    w.object(
        type0,
        &format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H \
             /DescendantFonts [{cid} 0 R] /ToUnicode {unicode} 0 R >>"
        ),
    );
    type0
}

/// The CMap that turns glyph numbers back into characters, for searching and copying.
fn to_unicode(characters: &BTreeMap<u16, char>) -> String {
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<_> = characters
        .iter()
        .filter(|(glyph, _)| **glyph != 0)
        .collect();
    for chunk in entries.chunks(100) {
        let _ = writeln!(map, "{} beginbfchar", chunk.len());
        for (glyph, c) in chunk {
            let mut units = [0u16; 2];
            let hex: String = c
                .encode_utf16(&mut units)
                .iter()
                .map(|u| format!("{u:04X}"))
                .collect();
            let _ = writeln!(map, "<{glyph:04X}> <{hex}>");
        }
        map.push_str("endbfchar\n");
    }
    map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    map
}

/// The system's monospaced font, as a TrueType file: fontconfig's choice, else a common one.
pub fn monospace_font() -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt;
    let chosen = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", "monospace"])
        .output()
        .ok()
        .filter(|out| out.status.success() && !out.stdout.is_empty())
        .map(|out| PathBuf::from(std::ffi::OsString::from_vec(out.stdout)));
    let common = [
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    ];
    chosen
        .into_iter()
        .chain(common.map(PathBuf::from))
        .find_map(|path| {
            let bytes = std::fs::read(path).ok()?;
            embeddable(&bytes).then_some(bytes)
        })
}

/// A single TrueType font (not a collection, not CFF outlines): what a PDF embeds as FontFile2.
fn embeddable(bytes: &[u8]) -> bool {
    ttf_parser::fonts_in_collection(bytes).is_none()
        && ttf_parser::Face::parse(bytes, 0).is_ok_and(|face| face.tables().glyf.is_some())
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(data);
    encoder.finish().unwrap_or_default()
}

/// Objects numbered from 1, written in any order; the cross-reference table at the end.
struct Writer {
    out: Vec<u8>,
    offsets: Vec<usize>,
}

impl Writer {
    fn new() -> Self {
        Self {
            out: b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec(),
            offsets: Vec::new(),
        }
    }

    fn id(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }

    fn object(&mut self, id: usize, body: &str) {
        self.offsets[id - 1] = self.out.len();
        let _ = write!(self.out, "{id} 0 obj\n{body}\nendobj\n");
    }

    /// `dict` already names the stream's filter.
    fn stream_as_is(&mut self, id: usize, dict: &str, data: &[u8]) {
        self.offsets[id - 1] = self.out.len();
        let _ = write!(
            self.out,
            "{id} 0 obj\n<< {dict} /Length {} >>\nstream\n",
            data.len()
        );
        self.out.extend_from_slice(data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) {
        self.stream_as_is(id, &format!("{dict} /Filter /FlateDecode"), &deflate(data));
    }

    /// The pages, one per content stream, sharing `resources`; then the catalog and trailer.
    fn document(
        mut self,
        page: &Page,
        contents: &[usize],
        resources: &str,
        title: &str,
    ) -> Vec<u8> {
        let pages = self.id();
        let mut kids = String::new();
        for content in contents {
            let id = self.id();
            self.object(
                id,
                &format!(
                    "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 {:.3} {:.3}] \
                     /Resources {resources} /Contents {content} 0 R >>",
                    page.width, page.height
                ),
            );
            let _ = write!(kids, "{id} 0 R ");
        }
        self.object(
            pages,
            &format!(
                "<< /Type /Pages /Kids [{kids}] /Count {} >>",
                contents.len()
            ),
        );
        let catalog = self.id();
        self.object(catalog, &format!("<< /Type /Catalog /Pages {pages} 0 R >>"));
        let info = self.id();
        let title: String = std::iter::once(0xFEFF)
            .chain(title.encode_utf16())
            .map(|u| format!("{u:04X}"))
            .collect();
        self.object(
            info,
            &format!("<< /Title <{title}> /Producer (xxplorer) >>"),
        );
        let table = self.out.len();
        let _ = write!(
            self.out,
            "xref\n0 {}\n0000000000 65535 f \n",
            self.offsets.len() + 1
        );
        for offset in &self.offsets {
            let _ = writeln!(self.out, "{offset:010} 00000 n ");
        }
        let _ = write!(
            self.out,
            "trailer\n<< /Size {} /Root {catalog} 0 R /Info {info} 0 R >>\nstartxref\n{table}\n%%EOF\n",
            self.offsets.len() + 1
        );
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{Document, Object};

    fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// The page's content and its image XObject.
    fn only_page(pdf: &[u8]) -> (Document, String, lopdf::Stream) {
        let doc = Document::load_mem(pdf).unwrap();
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 1);
        let page = pages[&1];
        let content = String::from_utf8(doc.get_page_content(page)).unwrap();
        let (resources, _) = doc.get_page_resources(page).unwrap();
        let xobjects = resources
            .unwrap()
            .get(b"XObject")
            .unwrap()
            .as_dict()
            .unwrap();
        let image = xobjects.get(b"Im1").unwrap().as_reference().unwrap();
        let image = doc.get_object(image).unwrap().as_stream().unwrap().clone();
        (doc, content, image)
    }

    #[test]
    fn a_small_picture_is_centred_at_its_size_and_a_large_one_shrinks_to_fit() {
        let small = DynamicImage::new_rgb8(400, 300);
        let (_, content, image) =
            only_page(&picture(&encoded(&small, ImageFormat::Png), &Page::A4, "s").unwrap());
        assert_eq!(image.dict.get(b"Width").unwrap().as_i64().unwrap(), 400);
        // 400 × 300 px at 96 per inch is 300 × 225 pt, centred on A4.
        assert!(
            content.starts_with("q 300.000 0 0 225.000 147.638 308.445 cm"),
            "{content}"
        );

        let wide = DynamicImage::new_rgb8(4000, 1000);
        let (_, content, _) =
            only_page(&picture(&encoded(&wide, ImageFormat::Png), &Page::A4, "w").unwrap());
        // As wide as the area between the margins: 595.276 − 72.
        assert!(
            content.starts_with("q 523.276 0 0 130.819 36.000"),
            "{content}"
        );
    }

    #[test]
    fn a_jpeg_goes_in_as_it_is_and_transparency_prints_on_white() {
        let photo = encoded(&DynamicImage::new_rgb8(64, 48), ImageFormat::Jpeg);
        let (_, _, image) = only_page(&picture(&photo, &Page::A4, "p").unwrap());
        assert_eq!(
            image.dict.get(b"Filter").unwrap(),
            &Object::Name(b"DCTDecode".to_vec())
        );
        assert_eq!(image.content, photo);

        let clear = DynamicImage::new_rgba8(2, 2);
        let (_, _, image) =
            only_page(&picture(&encoded(&clear, ImageFormat::Png), &Page::A4, "c").unwrap());
        assert_eq!(image.decompressed_content().unwrap(), vec![255; 12]);
    }

    #[test]
    fn something_else_is_not_taken_for_a_picture() {
        let said = picture(b"plain words", &Page::A4, "t")
            .unwrap_err()
            .to_string();
        assert!(said.contains("isn't a picture"), "{said}");
    }

    #[test]
    fn text_wraps_runs_over_pages_and_reads_back() {
        let Some(font) = monospace_font() else {
            eprintln!("no monospaced TrueType font here; skipped");
            return;
        };
        let mut words = String::from("hello\twörld €\n");
        words.push_str(&"x".repeat(200));
        words.push_str("\n\x0cnext page\n");
        for line in 0..70 {
            let _ = writeln!(words, "line {line}");
        }
        let pdf = text(&words, &font, &Page::A4, "notes.txt").unwrap();
        let doc = Document::load_mem(&pdf).unwrap();
        // The first page, then a form feed, then 71 lines: 64 fit on an A4 page.
        assert_eq!(doc.get_pages().len(), 3);
        let first = doc.extract_text(&[1]).unwrap();
        assert!(first.contains("hello"), "{first}");
        assert!(first.contains("wörld €"), "{first}");
        let second = doc.extract_text(&[2]).unwrap();
        assert!(
            second.contains("next page") && second.contains("line 62"),
            "{second}"
        );
        assert!(!second.contains("line 63"), "{second}");
        assert!(doc.extract_text(&[3]).unwrap().contains("line 69"));
        // 200 x's wrap: the first page has more lines than the two written.
        let content = doc.get_page_content(doc.get_pages()[&1]);
        let lines = String::from_utf8(content).unwrap().matches("Tj").count();
        assert!(lines >= 4, "{lines}");
    }

    #[test]
    fn an_empty_file_prints_one_blank_page() {
        let Some(font) = monospace_font() else {
            return;
        };
        let doc = Document::load_mem(&text("", &font, &Page::A4, "").unwrap()).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
    }
}
