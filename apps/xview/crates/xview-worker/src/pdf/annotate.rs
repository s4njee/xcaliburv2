use std::io::Seek;

use pdfium_render::prelude::*;
use xview_core::pdf::{Annotation, AnnotationKind, Reply};

use super::{Result, print};

pub(super) fn copy(
    pdfium: &Pdfium,
    source: &PdfDocument<'_>,
    edits: &[Annotation],
) -> Result<(Reply, Vec<u8>)> {
    print::require_unprotected(source)?;
    if edits.len() > 128 {
        return Err("This copy has too many annotations".into());
    }
    let mut file = tempfile::tempfile()?;
    source.save_to_writer(&mut file)?;
    file.rewind()?;
    let copy = pdfium.load_pdf_from_reader(file, None)?;
    for edit in edits {
        apply(&copy, i32::try_from(edit.page)?, &edit.kind)?;
    }
    print::payload(&copy)
}

pub(super) fn apply(document: &PdfDocument<'_>, index: i32, kind: &AnnotationKind) -> Result<()> {
    let mut page = document.pages().get(index)?;
    match kind {
        AnnotationKind::Highlight(boxes) => highlight(&mut page, boxes),
        AnnotationKind::Ink(points) => ink(document, &mut page, points),
        AnnotationKind::Note { at, text } => note(&mut page, *at, text),
    }
}

fn point(page: &PdfPage<'_>, [x, y]: [f32; 2]) -> Result<(PdfPoints, PdfPoints)> {
    const GRID: i32 = 8192;
    if !(0. ..=1.).contains(&x) || !(0. ..=1.).contains(&y) {
        return Err("Invalid annotation position".into());
    }
    let config = PdfRenderConfig::new().set_fixed_size(GRID, GRID);
    Ok(page.pixels_to_points(
        (x * GRID as f32).round() as i32,
        (y * GRID as f32).round() as i32,
        &config,
    )?)
}

fn bounds(points: &[(PdfPoints, PdfPoints)], padding: f32) -> PdfRect {
    let (mut left, mut bottom, mut right, mut top) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for (x, y) in points {
        left = left.min(x.value);
        right = right.max(x.value);
        bottom = bottom.min(y.value);
        top = top.max(y.value);
    }
    PdfRect::new(
        PdfPoints::new(bottom - padding),
        PdfPoints::new(left - padding),
        PdfPoints::new(top + padding),
        PdfPoints::new(right + padding),
    )
}

fn highlight(page: &mut PdfPage<'_>, boxes: &[[f32; 4]]) -> Result<()> {
    if boxes.is_empty() || boxes.len() > 512 {
        return Err("Choose up to 512 characters for a highlight".into());
    }
    let mut corners = Vec::with_capacity(boxes.len() * 4);
    for &[left, top, right, bottom] in boxes {
        for at in [[left, top], [right, top], [left, bottom], [right, bottom]] {
            corners.push(point(page, at)?);
        }
    }
    let mut annotation = page.annotations_mut().create_highlight_annotation()?;
    annotation.set_bounds(bounds(&corners, 0.))?;
    annotation.set_stroke_color(PdfColor::new(255, 213, 45, 140))?;
    for [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] in corners.as_chunks::<4>().0 {
        annotation
            .attachment_points_mut()
            .create_attachment_point_at_end(PdfQuadPoints::new(
                *x0, *y0, *x1, *y1, *x2, *y2, *x3, *y3,
            ))?;
    }
    Ok(())
}

fn ink<'a>(document: &PdfDocument<'a>, page: &mut PdfPage<'a>, points: &[[f32; 2]]) -> Result<()> {
    if !(2..=512).contains(&points.len()) {
        return Err("An ink stroke must contain 2 to 512 points".into());
    }
    let coordinates = points
        .iter()
        .map(|&at| point(page, at))
        .collect::<Result<Vec<_>>>()?;
    let (x, y) = coordinates[0];
    let mut path = PdfPagePathObject::new(
        document,
        x,
        y,
        Some(PdfColor::new(37, 99, 235, 255)),
        Some(PdfPoints::new(2.5)),
        None,
    )?;
    for &(x, y) in &coordinates[1..] {
        path.line_to(x, y)?;
    }
    let mut annotation = page.annotations_mut().create_ink_annotation()?;
    annotation.set_bounds(bounds(&coordinates, 3.))?;
    annotation.objects_mut().add_path_object(path)?;
    Ok(())
}

fn note(page: &mut PdfPage<'_>, at: [f32; 2], text: &str) -> Result<()> {
    if text.trim().is_empty() || text.len() > 2048 || text.contains('\0') {
        return Err("Enter a note up to 2,048 bytes long".into());
    }
    let (x, y) = point(page, at)?;
    let place = bounds(&[(x, y)], 8.);
    let mut annotation = page.annotations_mut().create_text_annotation(text)?;
    annotation.set_bounds(place)?;
    Ok(())
}
