//! Decoding and scaling. These run in the `xxplorer-thumbnailer` helper process, never in the
//! UI process: a hostile file can at worst crash or exhaust a short-lived, rlimit-capped child.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, bail};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage};
use xx_core::cloud;

/// Largest source the built-in decoders open (plan §6.3: "max file size, default 100 MB").
pub const MAX_BUILTIN_BYTES: u64 = 100 * 1000 * 1000;

/// The variable the app sets for the helper with `[previews]`'s limit (S26).
pub const MAX_BYTES_VAR: &str = "XXPLORER_THUMB_MAX_BYTES";

/// The size limit in effect: [`MAX_BYTES_VAR`] if the app set it, else [`MAX_BUILTIN_BYTES`].
pub fn max_builtin_bytes() -> u64 {
    std::env::var(MAX_BYTES_VAR)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(MAX_BUILTIN_BYTES)
}

const RASTER: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/apng",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/x-bmp",
    "image/tiff",
    "image/x-icon",
    "image/vnd.microsoft.icon",
    "image/qoi",
];

const FONTS: &[&str] = &[
    "font/ttf",
    "font/otf",
    "font/collection",
    "application/x-font-ttf",
    "application/x-font-otf",
    "application/vnd.ms-opentype",
    "font/sfnt",
];

pub const DIRECTORY: &str = "inode/directory";

pub fn builtin_supports(mime: &str) -> bool {
    RASTER.contains(&mime) || mime == "image/svg+xml" || FONTS.contains(&mime) || mime == DIRECTORY
}

/// A generated thumbnail and, when known, the original's pixel size.
#[derive(Debug, PartialEq)]
pub struct Thumb {
    pub image: RgbaImage,
    pub original: Option<(u32, u32)>,
}

pub(crate) fn limits() -> Limits {
    let mut l = Limits::default();
    l.max_image_width = Some(30_000);
    l.max_image_height = Some(30_000);
    l.max_alloc = Some(384 * 1024 * 1024);
    l
}

/// Decode `path` (of type `mime`) and scale it to fit `max`×`max`, never upscaling.
pub fn builtin(path: &Path, mime: &str, max: u32) -> anyhow::Result<RgbaImage> {
    Ok(Opened::open(path, mime)?.decode(max)?.image)
}

/// What a built-in decoder is about to read, opened, so that decoding needs no files itself.
pub struct Opened {
    mime: String,
    /// The file, or some of a folder's pictures.
    files: Vec<File>,
}

impl Opened {
    pub fn open(path: &Path, mime: &str) -> anyhow::Result<Self> {
        let files = if mime == DIRECTORY {
            pictures_in(path)?
        } else {
            if std::fs::metadata(path)?.len() > max_builtin_bytes() {
                bail!("File is larger than the thumbnail limit");
            }
            vec![File::open(path)?]
        };
        Ok(Self {
            mime: mime.into(),
            files,
        })
    }

    pub fn decode(mut self, max: u32) -> anyhow::Result<Thumb> {
        if self.mime == DIRECTORY {
            return Ok(Thumb {
                image: folder_preview(self.files, max)?,
                original: None,
            });
        }
        let mut file = self.files.pop().context("No file")?;
        let svg = self.mime == "image/svg+xml";
        if svg || FONTS.contains(&self.mime.as_str()) {
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            if svg {
                let (image, size) = svg_sized(&data, max)?;
                return Ok(Thumb {
                    image,
                    original: Some(size),
                });
            }
            return Ok(Thumb {
                image: font_sample(data, max)?,
                original: None,
            });
        }
        let mut reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
        reader.limits(limits());
        let mut decoder = reader.into_decoder().context("Unsupported image")?;
        let orientation = decoder.orientation()?;
        let mut img = DynamicImage::from_decoder(decoder)?;
        img.apply_orientation(orientation);
        let original = Some((img.width(), img.height()));
        Ok(Thumb {
            image: fit(img, max),
            original,
        })
    }
}

/// Image names a folder preview may use (by extension: the helper has no MIME database).
const PREVIEWABLE: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "avif",
];

/// How many of a folder's pictures are opened for its preview, which shows four: some may not
/// be readable.
const TRIED: usize = 16;

/// The folder's first pictures (name order, hidden files skipped).
fn pictures_in(dir: &Path) -> anyhow::Result<Vec<File>> {
    let mut names: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            let hidden = p
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'));
            !hidden
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| PREVIEWABLE.contains(&e.to_ascii_lowercase().as_str()))
        })
        .collect();
    names.sort();
    let mut elsewhere = false;
    let mut files = Vec::new();
    for p in names {
        if files.len() == TRIED {
            break;
        }
        if cloud::online_only(&p) {
            elsewhere = true;
            continue;
        }
        if std::fs::metadata(&p).map_or(true, |m| m.len() > max_builtin_bytes()) {
            continue;
        }
        files.extend(File::open(&p));
    }
    if files.is_empty() && elsewhere {
        return Err(std::io::Error::other(cloud::ONLINE_ONLY).into());
    }
    Ok(files)
}

/// Up to four of a folder's pictures tiled 2×2, each cropped to fill its cell. Errors if there
/// are none.
fn folder_preview(files: Vec<File>, max: u32) -> anyhow::Result<RgbaImage> {
    let cell = (max / 2).saturating_sub(1).max(1);
    let mut tiles = Vec::new();
    for file in files {
        if tiles.len() == 4 {
            break;
        }
        // One unreadable image shouldn't spoil the preview.
        let Ok(mut reader) = ImageReader::new(BufReader::new(file)).with_guessed_format() else {
            continue;
        };
        reader.limits(limits());
        if let Ok(img) = reader.decode() {
            tiles.push(img.resize_to_fill(cell, cell, image::imageops::FilterType::Triangle));
        }
    }
    if tiles.is_empty() {
        bail!("No images in the folder");
    }
    let mut canvas = RgbaImage::new(max, max);
    for (i, t) in tiles.iter().enumerate() {
        let (x, y) = ((i as u32 % 2) * (cell + 2), (i as u32 / 2) * (cell + 2));
        image::imageops::overlay(&mut canvas, &t.to_rgba8(), x as i64, y as i64);
    }
    Ok(canvas)
}

/// "Aa" in the font itself (a specimen with a pangram and digits at Quick Look sizes),
/// rendered by resvg with only that font loaded.
pub fn font_sample(data: Vec<u8>, max: u32) -> anyhow::Result<RgbaImage> {
    use resvg::usvg;
    let mut db = usvg::fontdb::Database::new();
    db.load_font_data(data);
    let family = db
        .faces()
        .next()
        .and_then(|f| f.families.first())
        .map(|(name, _)| name.clone())
        .context("Not a font")?;
    let family = family
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;");
    let doc = if max >= 512 {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300">
<rect width="400" height="300" rx="8" fill="#ffffff"/>
<g font-family="{family}" fill="#0a0a0a">
<text x="24" y="118" font-size="108">Aa</text>
<text x="24" y="172" font-size="22">The quick brown fox</text>
<text x="24" y="202" font-size="22">jumps over the lazy dog</text>
<text x="24" y="250" font-size="22">0123456789 !?&amp;</text>
</g></svg>"##
        )
    } else {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
<rect width="100" height="100" rx="8" fill="#ffffff"/>
<text x="50" y="66" font-size="46" text-anchor="middle" font-family="{family}" fill="#0a0a0a">Aa</text>
</svg>"##
        )
    };
    let options = usvg::Options {
        fontdb: std::sync::Arc::new(db),
        ..svg_options()
    };
    render_svg(&usvg::Tree::from_data(doc.as_bytes(), &options)?, max)
}

/// A font's waterfall for the preview pane (`compact`) or Quick Look: one line of sample text
/// at each of several sizes, in the font itself, drawn in `ink` on a transparent background at
/// twice the size for sharp text. With the font's details: family, style, weight, width, and
/// how many faces a collection holds.
pub fn font_waterfall(
    data: Vec<u8>,
    compact: bool,
    ink: [u8; 3],
) -> anyhow::Result<(RgbaImage, Vec<(&'static str, String)>)> {
    use resvg::usvg;
    let mut db = usvg::fontdb::Database::new();
    db.load_font_data(data);
    let face = db.faces().next().context("Not a font")?;
    let family = face
        .families
        .first()
        .map(|(name, _)| name.clone())
        .context("Not a font")?;
    let mut info = vec![("Family", family.clone())];
    info.push((
        "Style",
        match face.style {
            usvg::fontdb::Style::Normal => "Regular",
            usvg::fontdb::Style::Italic => "Italic",
            usvg::fontdb::Style::Oblique => "Oblique",
        }
        .to_owned(),
    ));
    let weight = face.weight.0;
    info.push((
        "Weight",
        format!(
            "{weight} ({})",
            match weight {
                0..=150 => "Thin",
                151..=250 => "Extra light",
                251..=350 => "Light",
                351..=450 => "Regular",
                451..=550 => "Medium",
                551..=650 => "Semibold",
                651..=750 => "Bold",
                751..=850 => "Extra bold",
                _ => "Black",
            }
        ),
    ));
    if face.stretch != usvg::fontdb::Stretch::Normal {
        info.push(("Width", format!("{:?}", face.stretch)));
    }
    if face.monospaced {
        info.push(("Spacing", "Monospaced".into()));
    }
    let faces = db.len();
    if faces > 1 {
        info.push(("Faces", format!("{faces} in this collection")));
    }
    if !face.post_script_name.is_empty() {
        info.push(("PostScript name", face.post_script_name.clone()));
    }
    let esc = |t: &str| {
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
    };
    let family = esc(&family);
    let (width, sizes, sample): (f32, &[f32], &str) = if compact {
        (
            300.,
            &[12., 16., 22., 30., 42.],
            "Aa Bb Cc Gg Qq 0123456789",
        )
    } else {
        (
            720.,
            &[10., 12., 14., 18., 24., 32., 48., 64., 96.],
            "The quick brown fox jumps over the lazy dog. 0123456789",
        )
    };
    let fill = format!("#{:02x}{:02x}{:02x}", ink[0], ink[1], ink[2]);
    let mut body = String::new();
    let mut y = 8.;
    for &size in sizes {
        y += size * 1.25;
        body.push_str(&format!(
            r#"<text x="0" y="{y:.1}" font-size="9" opacity="0.55">{size}</text><text x="28" y="{y:.1}" font-size="{size}">{}</text>"#,
            esc(sample)
        ));
    }
    let height = y + 12.;
    let doc = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height:.0}"><g font-family="{family}" fill="{fill}">{body}</g></svg>"##
    );
    let options = usvg::Options {
        fontdb: std::sync::Arc::new(db),
        ..svg_options()
    };
    let tree = usvg::Tree::from_data(doc.as_bytes(), &options)?;
    let image = render_svg(&tree, (width.max(height) * 2.) as u32)?;
    Ok((image, info))
}

/// Decode a PNG written by an external thumbnailer and fit it to `max`.
pub fn load_png(data: &[u8], max: u32) -> anyhow::Result<RgbaImage> {
    let mut reader = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    reader.limits(limits());
    Ok(fit(reader.decode()?, max))
}

pub fn fit(img: DynamicImage, max: u32) -> RgbaImage {
    if img.width() <= max && img.height() <= max {
        img.to_rgba8()
    } else {
        img.thumbnail(max, max).to_rgba8()
    }
}

/// SVG through resvg with no access to other files: `xlink:href` to a path or URL is refused;
/// only embedded `data:` images render. Text needs fonts and is left out.
fn svg_options() -> resvg::usvg::Options<'static> {
    use resvg::usvg;
    usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

#[cfg(test)]
fn svg(data: &[u8], max: u32) -> anyhow::Result<RgbaImage> {
    Ok(svg_sized(data, max)?.0)
}

fn svg_sized(data: &[u8], max: u32) -> anyhow::Result<(RgbaImage, (u32, u32))> {
    let tree = resvg::usvg::Tree::from_data(data, &svg_options())?;
    let size = tree.size();
    let original = (size.width().round() as u32, size.height().round() as u32);
    Ok((render_svg(&tree, max)?, original))
}

fn render_svg(tree: &resvg::usvg::Tree, max: u32) -> anyhow::Result<RgbaImage> {
    let size = tree.size();
    let scale = (max as f32 / size.width().max(size.height())).min(4.0);
    let (w, h) = (
        ((size.width() * scale).ceil() as u32).clamp(1, max),
        ((size.height() * scale).ceil() as u32).clamp(1, max),
    );
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).context("Empty SVG")?;
    resvg::render(
        tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // tiny-skia stores premultiplied RGBA; thumbnails are straight alpha.
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for p in pixmap.pixels() {
        let c = p.demultiply();
        rgba.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
    }
    RgbaImage::from_raw(w, h, rgba).context("SVG buffer size")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb(path: &Path, mime: &str, max: u32) -> anyhow::Result<Thumb> {
        Opened::open(path, mime)?.decode(max)
    }

    #[test]
    fn scales_down_keeps_aspect_and_never_upscales() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("wide.png");
        RgbaImage::from_pixel(400, 100, image::Rgba([10, 20, 30, 255]))
            .save(&p)
            .unwrap();
        let t = builtin(&p, "image/png", 128).unwrap();
        assert_eq!((t.width(), t.height()), (128, 32));
        let small = builtin(&p, "image/png", 1024).unwrap();
        assert_eq!((small.width(), small.height()), (400, 100));
    }

    #[test]
    fn jpeg_with_exif_rotation_is_upright() {
        // A 4×2 JPEG tagged "rotate 90° CW" (orientation 6) must come out 2×4.
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("r.jpg");
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[128u8; 4 * 2 * 3], 4, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        // Insert an APP1 Exif segment with Orientation=6 right after SOI.
        let tiff: Vec<u8> = [
            b"MM\0\x2a\0\0\0\x08".as_slice(),
            &[0, 1],                                     // one IFD entry
            &[0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0], // Orientation SHORT 1 = 6
            &[0, 0, 0, 0],                               // no next IFD
        ]
        .concat();
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(((app1.len() + 2) as u16).to_be_bytes());
        out.extend(&app1);
        out.extend(&jpeg[2..]);
        std::fs::write(&p, out).unwrap();
        let t = builtin(&p, "image/jpeg", 128).unwrap();
        assert_eq!((t.width(), t.height()), (2, 4));
    }

    #[test]
    fn svg_renders_and_cannot_read_local_files() {
        let d = tempfile::tempdir().unwrap();
        let secret = d.path().join("secret.png");
        RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .save(&secret)
            .unwrap();
        let doc = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="200" height="100">
                 <rect width="200" height="100" fill="#00ff00"/>
                 <image x="0" y="0" width="200" height="100" xlink:href="{}"/>
               </svg>"##,
            secret.display()
        );
        let t = svg(doc.as_bytes(), 128).unwrap();
        assert_eq!((t.width(), t.height()), (128, 64));
        // Green, not the red of the referenced local file.
        assert_eq!(t.get_pixel(64, 32).0, [0, 255, 0, 255]);
    }

    #[test]
    fn folder_previews_tile_up_to_four_images() {
        let d = tempfile::tempdir().unwrap();
        let names = ["b.png", "a.jpg", ".hidden.png", "c.gif", "d.png", "e.png"];
        for (i, name) in names.iter().enumerate() {
            let shade = (i * 40) as u8;
            image::RgbImage::from_pixel(50, 30, image::Rgb([shade, 100, 200]))
                .save(d.path().join(name))
                .unwrap();
        }
        std::fs::write(d.path().join("notes.txt"), "x").unwrap();
        let t = thumb(d.path(), DIRECTORY, 128).unwrap();
        assert_eq!((t.image.width(), t.image.height()), (128, 128));
        // Four cells are filled (opaque), the gaps between them transparent.
        assert_eq!(t.image.get_pixel(10, 10).0[3], 255);
        assert_eq!(t.image.get_pixel(100, 100).0[3], 255);
        assert_eq!(t.image.get_pixel(64, 10).0[3], 0);
        let empty = tempfile::tempdir().unwrap();
        assert!(thumb(empty.path(), DIRECTORY, 128).is_err());
    }

    fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.extend(walk(&p));
                } else {
                    out.push(p);
                }
            }
        }
        out
    }

    #[test]
    fn fonts_render_a_sample_in_the_font() {
        // Any installed TrueType font will do; skip where there is none.
        let Some(font) = ["/usr/share/fonts", "/usr/local/share/fonts"]
            .iter()
            .flat_map(|d| walk(Path::new(d)))
            .find(|p| p.extension().is_some_and(|e| e == "ttf"))
        else {
            return;
        };
        let img = font_sample(std::fs::read(&font).unwrap(), 128).unwrap();
        assert_eq!((img.width(), img.height()), (128, 128));
        // Dark glyph pixels on the white card.
        assert!(img.pixels().any(|p| p.0[0] < 80 && p.0[3] == 255));
        assert!(font_sample(b"not a font".to_vec(), 128).is_err());
    }

    #[test]
    fn font_waterfalls() {
        let Some(font) = ["/usr/share/fonts", "/usr/local/share/fonts"]
            .iter()
            .flat_map(|d| walk(Path::new(d)))
            .find(|p| p.extension().is_some_and(|e| e == "ttf"))
        else {
            return;
        };
        let data = std::fs::read(&font).unwrap();
        let (img, info) = font_waterfall(data.clone(), false, [255, 255, 255]).unwrap();
        assert_eq!(img.width(), 1440, "drawn at twice its width");
        assert!(img.height() > 400);
        // Ink on a transparent background.
        assert!(img.pixels().any(|p| p.0 == [255, 255, 255, 255]));
        assert!(img.pixels().any(|p| p.0[3] == 0));
        assert_eq!(info[0].0, "Family");
        assert!(info.iter().any(|(k, _)| *k == "Weight"));
        let (small, _) = font_waterfall(data, true, [0, 0, 0]).unwrap();
        assert_eq!(small.width(), 600);
        assert!(font_waterfall(b"nope".to_vec(), true, [0, 0, 0]).is_err());
    }

    #[test]
    fn raster_reports_original_size() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("big.png");
        RgbaImage::from_pixel(900, 300, image::Rgba([1, 2, 3, 255]))
            .save(&p)
            .unwrap();
        let t = thumb(&p, "image/png", 128).unwrap();
        assert_eq!(t.original, Some((900, 300)));
    }

    #[test]
    fn garbage_and_oversize_fail_cleanly() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bad.png");
        std::fs::write(&p, b"\x89PNG\r\n\x1a\nnot really").unwrap();
        assert!(builtin(&p, "image/png", 128).is_err());
        let big = d.path().join("big.png");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_BUILTIN_BYTES + 1)
            .unwrap();
        assert!(builtin(&big, "image/png", 128).is_err());
    }
}
