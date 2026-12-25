use std::{
    io::{self, BufReader, BufWriter, Write},
    path::Path,
};

use pdfium_render::prelude::*;
use xview_core::pdf::{
    Glyph, MAX_PAGES, MAX_PDF_BYTES, MAX_TEXT_GLYPHS, PageSize, REQUEST_LIMIT, Region, Reply,
    Request, SavedNote, read_message, write_message,
};
use zeroize::Zeroizing;

mod annotate;
mod organize;
mod print;

use crate::Result;

pub fn run_pdf(path: &Path, library: &Path, parent: u32) -> Result<()> {
    let memory = if xview_core::document::DocumentKind::from_path(path).is_none() {
        // The worker also prepares pictures for printing.
        super::PHOTO_MEMORY
    } else {
        super::MEMORY
    };
    super::limit_process(parent, 180, memory)?;
    let mut input = BufReader::new(io::stdin().lock());
    let mut output = BufWriter::new(io::stdout().lock());
    let pdfium = match Pdfium::bind_to_library(library) {
        Ok(bindings) => Pdfium::new(bindings),
        Err(_) => {
            write_message(
                &mut output,
                &Reply::Error("xview could not load its PDF renderer".into()),
            )?;
            output.flush()?;
            return Ok(());
        }
    };
    let mut document = None;
    while let Some(request) = read_message(&mut input, REQUEST_LIMIT)? {
        let result = match request {
            Request::Open { password } => {
                let password = password.map(Zeroizing::new);
                document = None;
                match open_pdf(&pdfium, path, password.as_deref().map(String::as_str)) {
                    Ok(Some((opened, pages))) => {
                        document = Some(opened);
                        Ok((Reply::Pages(pages), Vec::new()))
                    }
                    Ok(None) => Ok((Reply::PasswordRequired, Vec::new())),
                    Err(error) => Err(error),
                }
            }
            Request::Render(region) => document
                .as_ref()
                .ok_or_else(|| "PDF is closed".into())
                .and_then(|doc| render(doc, region)),
            Request::Text { page } => document
                .as_ref()
                .ok_or_else(|| "PDF is closed".into())
                .and_then(|doc| text(doc, page).map(|reply| (reply, Vec::new()))),
            Request::Print(plan) => document
                .as_ref()
                .ok_or_else(|| "PDF is closed".into())
                .and_then(|doc| print::document(&pdfium, doc, &plan)),
            Request::PrintImage { plan, edit, view } => {
                print::image(&pdfium, path, edit, view, &plan)
            }
            Request::Annotate(edits) => document
                .as_ref()
                .ok_or_else(|| "PDF is closed".into())
                .and_then(|doc| annotate::copy(&pdfium, doc, &edits)),
            Request::Organize {
                imports,
                order,
                edits,
            } => document
                .as_ref()
                .ok_or_else(|| "PDF is closed".into())
                .and_then(|doc| organize::assemble(&pdfium, doc, &imports, &order, &edits)),
        };
        let (message, payload) =
            result.unwrap_or_else(|error| (Reply::Error(error.to_string()), Vec::new()));
        write_message(&mut output, &message)?;
        output.write_all(&payload)?;
        output.flush()?;
    }
    Ok(())
}

fn open_pdf<'a>(
    pdfium: &'a Pdfium,
    path: &Path,
    password: Option<&str>,
) -> Result<Option<(PdfDocument<'a>, Vec<PageSize>)>> {
    if password.is_some_and(|p| p.contains('\0') || p.len() > 4096) {
        return Ok(None);
    }
    let file = if let Some(suffix) = xview_core::document::DocumentKind::from_path(path)
        .and_then(xview_core::document::DocumentKind::word_suffix)
    {
        super::word::convert(path, suffix)?
    } else {
        super::open_regular(path, MAX_PDF_BYTES)?.0
    };
    let document = match pdfium.load_pdf_from_reader(file, password) {
        Ok(doc) => doc,
        Err(PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)) => {
            return Ok(None);
        }
        Err(_) => return Err("Could not read this PDF".into()),
    };
    let count = document.pages().len();
    if count <= 0 || count as usize > MAX_PAGES {
        return Err("The PDF has an unsupported page count".into());
    }
    let pages = document
        .pages()
        .page_sizes()?
        .into_iter()
        .map(|page| {
            let width = page.width().value;
            let height = page.height().value;
            if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
                return Err("The PDF has an invalid page size".into());
            }
            Ok(PageSize { width, height })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some((document, pages)))
}

fn render(document: &PdfDocument<'_>, region: Region) -> Result<(Reply, Vec<u8>)> {
    region.validate()?;
    let page = document.pages().get(i32::try_from(region.page)?)?;
    let mut buffer = vec![255; region.width as usize * region.height as usize * 4];
    let mut bitmap = PdfBitmap::from_bytes(
        region.width as i32,
        region.height as i32,
        PdfBitmapFormat::BGRA,
        &mut buffer,
    )?;
    // The matrix rendering path does not draw interactive forms. Set its scale
    // and translation explicitly since set_origin only affects the other path.
    let config = PdfRenderConfig::new()
        .set_fixed_size(region.width as i32, region.height as i32)
        .clear_before_rendering(false)
        .clip(0, 0, region.width as i32, region.height as i32)
        .reset_matrix(PdfMatrix::new(
            region.page_width as f32 / page.width().value,
            0.,
            0.,
            region.page_height as f32 / page.height().value,
            -(region.x as f32),
            -(region.y as f32),
        ))?;
    page.render_into_bitmap_with_config(&mut bitmap, &config)?;
    Ok((
        Reply::Bitmap {
            width: region.width,
            height: region.height,
        },
        bitmap.as_rgba_bytes(),
    ))
}

fn text(document: &PdfDocument<'_>, index: u32) -> Result<Reply> {
    // A high-resolution mapping preserves sub-point glyph bounds through page rotation.
    const GRID: i32 = 8192;
    let page = document.pages().get(i32::try_from(index)?)?;
    let text = page.text()?;
    let config = PdfRenderConfig::new().set_fixed_size(GRID, GRID);
    let normalize = |point: i32| point as f32 / GRID as f32;
    let chars = text.chars();
    if chars.len() > MAX_TEXT_GLYPHS {
        return Err("This page has too much text to inspect".into());
    }
    let glyphs = chars
        .iter()
        .filter_map(|glyph| {
            let character = glyph.unicode_char()?;
            let bounds = glyph.tight_bounds().ok().and_then(|rect| {
                let (x0, y0) = page
                    .points_to_pixels(rect.left(), rect.bottom(), &config)
                    .ok()?;
                let (x1, y1) = page
                    .points_to_pixels(rect.right(), rect.top(), &config)
                    .ok()?;
                if x0 == x1 || y0 == y1 {
                    return None;
                }
                Some([
                    normalize(x0.min(x1)),
                    normalize(y0.min(y1)),
                    normalize(x0.max(x1)),
                    normalize(y0.max(y1)),
                ])
            });
            Some(Glyph { character, bounds })
        })
        .collect();
    let notes = page
        .annotations()
        .iter()
        .take(1024)
        .filter_map(|annotation| {
            let PdfPageAnnotation::Text(annotation) = &annotation else {
                return None;
            };
            let text = annotation.contents()?;
            if text.len() > 2048 || text.trim().is_empty() {
                return None;
            }
            let bounds = annotation.bounds().ok()?;
            let (x, y) = page
                .points_to_pixels(
                    (bounds.left() + bounds.right()) / 2.,
                    (bounds.top() + bounds.bottom()) / 2.,
                    &config,
                )
                .ok()?;
            let at = [normalize(x), normalize(y)];
            at.iter()
                .all(|v| (0. ..=1.).contains(v))
                .then_some(SavedNote { at, text })
        })
        .take(128)
        .collect();
    Ok(Reply::Text { glyphs, notes })
}
