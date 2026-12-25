//! Private protocol between the viewer and the PDF worker.
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use zeroize::Zeroizing;

use crate::{
    image_edit::ImageEdit,
    organize::{ImportedPdf, OrganizedPage},
    print::PrintPlan,
};

pub const MAX_PDF_BYTES: u64 = 512 << 20;
pub const MAX_PAGES: usize = 100_000;
pub const MAX_TEXT_GLYPHS: usize = 100_000;
pub const MAX_TILE_EDGE: u32 = 2048;
pub const MAX_RASTER_EDGE: u32 = 65_536;
pub const REQUEST_LIMIT: usize = 1 << 20;
pub const REPLY_LIMIT: usize = 16 << 20;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Region {
    pub page: u32,
    pub page_width: u32,
    pub page_height: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    pub fn validate(self) -> io::Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_TILE_EDGE
            || self.height > MAX_TILE_EDGE
            || self.page_width > MAX_RASTER_EDGE
            || self.page_height > MAX_RASTER_EDGE
            || self.x.saturating_add(self.width) > self.page_width
            || self.y.saturating_add(self.height) > self.page_height
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid page region",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Glyph {
    pub character: char,
    /// Rectangle in the displayed, rotated page, normalized to the page size.
    pub bounds: Option<[f32; 4]>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SavedNote {
    pub at: [f32; 2],
    pub text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Annotation {
    pub page: u32,
    pub kind: AnnotationKind,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum AnnotationKind {
    Highlight(Vec<[f32; 4]>),
    Ink(Vec<[f32; 2]>),
    Note { at: [f32; 2], text: String },
}

// An open command may contain a password. Keep requests out of logs and use only the pipe.
#[derive(Deserialize, Serialize)]
pub enum Request {
    Open {
        password: Option<String>,
    },
    Render(Region),
    Text {
        page: u32,
    },
    Print(PrintPlan),
    PrintImage {
        plan: PrintPlan,
        edit: ImageEdit,
        /// The page or frame of the picture.
        view: u32,
    },
    Annotate(Vec<Annotation>),
    Organize {
        imports: Vec<ImportedPdf>,
        order: Vec<OrganizedPage>,
        edits: Vec<Annotation>,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub enum Reply {
    Pages(Vec<PageSize>),
    PasswordRequired,
    /// A tightly packed RGBA payload follows the message.
    Bitmap {
        width: u32,
        height: u32,
    },
    Text {
        glyphs: Vec<Glyph>,
        notes: Vec<SavedNote>,
    },
    /// An opaque, length-limited PDF payload follows the message.
    File {
        bytes: u64,
    },
    Error(String),
}

pub fn write_message(out: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(value).map_err(io::Error::other)?);
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(&bytes)
}

pub fn read_message<T: DeserializeOwned>(
    input: &mut impl Read,
    limit: usize,
) -> io::Result<Option<T>> {
    let mut size = [0_u8; 4];
    match input.read(&mut size[..1])? {
        0 => return Ok(None),
        1 => input.read_exact(&mut size[1..])?,
        _ => unreachable!(),
    }
    let len = u32::from_le_bytes(size) as usize;
    if len > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PDF worker message too large",
        ));
    }
    let mut bytes = Zeroizing::new(vec![0; len]);
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}

pub const PAGE_GAP: f32 = 16.;

#[derive(Clone, Copy)]
pub struct ReadingPosition {
    pub page: usize,
    pub fraction: f32,
    pub zoom: f32,
}

impl Default for ReadingPosition {
    fn default() -> Self {
        Self {
            page: 0,
            fraction: 0.,
            zoom: 1.,
        }
    }
}

/// One scale for the whole document. Page offsets include constant gutters.
pub struct PageLayout {
    starts: Vec<f32>,
    scale: f32,
    full_height: f32,
}

impl PageLayout {
    pub fn new(pages: &[PageSize], viewport_width: f32, zoom: f32) -> Self {
        let max_width = pages.iter().map(|page| page.width).fold(1., f32::max);
        let scale = (viewport_width - 2. * PAGE_GAP).max(1.) / max_width * zoom;
        let mut start = PAGE_GAP;
        let starts = pages
            .iter()
            .map(|page| {
                let current = start;
                start += page.height * scale + PAGE_GAP;
                current
            })
            .collect();
        Self {
            starts,
            scale,
            full_height: start,
        }
    }

    pub fn dimensions(&self, page: PageSize) -> [f32; 2] {
        [page.width * self.scale, page.height * self.scale]
    }

    pub fn top(&self, page: usize) -> f32 {
        self.starts[page]
    }

    pub fn page_at(&self, y: f32) -> usize {
        self.starts
            .partition_point(|&start| start <= y)
            .saturating_sub(1)
    }

    pub fn position(&self, pages: &[PageSize], y: f32, zoom: f32) -> ReadingPosition {
        let page = self.page_at(y);
        let fraction = ((y - self.top(page)) / self.dimensions(pages[page])[1]).clamp(0., 1.);
        ReadingPosition {
            page,
            fraction,
            zoom,
        }
    }

    pub fn scroll_to(&self, pages: &[PageSize], position: ReadingPosition) -> f32 {
        let page = position.page.min(pages.len() - 1);
        self.top(page) - PAGE_GAP + position.fraction * self.dimensions(pages[page])[1]
    }

    pub fn max_scroll(&self, viewport_height: f32) -> f32 {
        (self.full_height - viewport_height).max(0.)
    }
}

/// Locate non-overlapping, case-insensitive matches in the PDF text stream.
/// PDFium emits line endings as glyphs. Treat whitespace runs as single spaces.
pub fn find(glyphs: &[Glyph], query: &str) -> Vec<std::ops::Range<usize>> {
    let query: String = query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut text = String::new();
    let mut indices = Vec::new();
    for (index, glyph) in glyphs.iter().enumerate() {
        if glyph.character.is_whitespace() {
            if !text.ends_with(' ') {
                text.push(' ');
                indices.push(index);
            }
        } else {
            for lower in glyph.character.to_lowercase() {
                text.push(lower);
                indices.extend(std::iter::repeat_n(index, lower.len_utf8()));
            }
        }
    }
    text.match_indices(query.as_str())
        .map(|(start, _)| indices[start]..indices[start + query.len() - 1] + 1)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_anchors_to_the_same_page_and_proportional_position() {
        let pages = [
            PageSize {
                width: 500.,
                height: 700.,
            },
            PageSize {
                width: 700.,
                height: 350.,
            },
            PageSize {
                width: 600.,
                height: 800.,
            },
        ];
        let before = PageLayout::new(&pages, 840., 1.);
        let y = before.top(1) + before.dimensions(pages[1])[1] * 0.3;
        let view = before.position(&pages, y, 1.);
        let after = PageLayout::new(&pages, 950., 2.);
        let restored = after.scroll_to(&pages, view);
        assert_eq!(after.page_at(restored + PAGE_GAP), 1);
        assert!((after.position(&pages, restored + PAGE_GAP, 2.).fraction - 0.3).abs() < 0.001);
    }

    #[test]
    fn find_keeps_glyph_indices_across_case_and_line_breaks() {
        let text: Vec<_> = "North\r\nmarsh / north marsh"
            .chars()
            .map(|character| Glyph {
                character,
                bounds: None,
            })
            .collect();
        assert_eq!(find(&text, "NORTH MARSH"), [0..12, 15..26]);
        assert!(find(&text, "sighting").is_empty());
    }
}
