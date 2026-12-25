use std::io::{self, Cursor, Write};
use std::path::Path;

use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder};
use pdfium_render::prelude::*;
use xview_core::{
    image_edit::ImageEdit,
    pdf::Reply,
    print::{MAX_OUTPUT_BYTES, PrintPlan},
};

use super::Result;

pub(super) fn require_unprotected(source: &PdfDocument<'_>) -> Result<()> {
    if !matches!(
        source.permissions().security_handler_revision(),
        Ok(PdfSecurityHandlerRevision::Unprotected)
    ) {
        return Err("This operation is unavailable for protected PDFs".into());
    }
    Ok(())
}

pub(super) fn document<'a>(
    pdfium: &'a Pdfium,
    source: &PdfDocument<'a>,
    plan: &PrintPlan,
) -> Result<(Reply, Vec<u8>)> {
    require_unprotected(source)?;
    let pages = plan.pages(u32::try_from(source.pages().len())?)?;
    let mut output = pdfium.create_new_pdf()?;
    // Import the selected pages as vectors. PDFium uses one-based page numbers in this list.
    let selected = pages
        .iter()
        .map(|index| (index + 1).to_string())
        .collect::<Vec<_>>()
        .join(",");
    output
        .pages_mut()
        .copy_pages_from_document(source, &selected, 0)?;
    let [width, height] = plan.paper;
    let paper = rect(0., 0., width, height);
    let [left, bottom, wide, tall] = plan.printable()?;
    for index in 0..output.pages().len() {
        let mut page = output.pages().get(index)?;
        page.flatten()?;
        let box_ = page.boundaries().bounding()?.bounds;
        let (page_width, page_height) = (page.width().value, page.height().value);
        let [s, x, y] = plan.placement(page_width, page_height)?;
        let (l, b, r, t) = (
            box_.left().value,
            box_.bottom().value,
            box_.right().value,
            box_.top().value,
        );
        let matrix = match page.rotation()? {
            PdfPageRenderRotation::None => PdfMatrix::new(s, 0., 0., s, x - l * s, y - b * s),
            PdfPageRenderRotation::Degrees90 => PdfMatrix::new(0., -s, s, 0., x - b * s, y + r * s),
            PdfPageRenderRotation::Degrees180 => {
                PdfMatrix::new(-s, 0., 0., -s, x + r * s, y + t * s)
            }
            PdfPageRenderRotation::Degrees270 => {
                PdfMatrix::new(0., s, -s, 0., x + t * s, y - l * s)
            }
        };
        page.set_rotation(PdfPageRenderRotation::None);
        page.boundaries_mut().set_media(paper)?;
        page.boundaries_mut().set_crop(paper)?;
        let clip = rect(
            x.max(left),
            y.max(bottom),
            (x + s * page_width).min(left + wide),
            (y + s * page_height).min(bottom + tall),
        );
        page.apply_matrix_with_clip(matrix, clip)?;
    }
    payload(&output)
}

pub(super) fn image(
    pdfium: &Pdfium,
    path: &Path,
    edit: ImageEdit,
    view: u32,
    plan: &PrintPlan,
) -> Result<(Reply, Vec<u8>)> {
    plan.pages(1)?;
    let preview = crate::load(path, edit, view)?;
    let input = if preview.image.width().max(preview.image.height()) > 3300 {
        image::DynamicImage::ImageRgba8(preview.image)
            .resize(3300, 3300, image::imageops::FilterType::Triangle)
            .into_rgba8()
    } else {
        preview.image
    };
    let rgb = RgbImage::from_fn(input.width(), input.height(), |x, y| {
        let [r, g, b, a] = input.get_pixel(x, y).0;
        let over = |c| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        Rgb([over(r), over(g), over(b)])
    });
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 92).encode_image(&rgb)?;
    let [width, height] = plan.paper;
    let [scale, x, y] = plan.placement(rgb.width() as f32, rgb.height() as f32)?;
    let mut output = pdfium.create_new_pdf()?;
    let mut object = PdfPageImageObject::new_from_jpeg_reader(&output, Cursor::new(bytes))?;
    object.scale(scale * rgb.width() as f32, scale * rgb.height() as f32)?;
    object.translate(PdfPoints::new(x), PdfPoints::new(y))?;
    let size = PdfPagePaperSize::new_custom(PdfPoints::new(width), PdfPoints::new(height));
    let mut page = output.pages_mut().create_page_at_end(size)?;
    page.objects_mut().add_image_object(object)?;
    let [left, bottom, width, height] = plan.printable()?;
    page.apply_matrix_with_clip(
        PdfMatrix::IDENTITY,
        rect(left, bottom, left + width, bottom + height),
    )?;
    drop(page);
    payload(&output)
}

fn rect(left: f32, bottom: f32, right: f32, top: f32) -> PdfRect {
    PdfRect::new(
        PdfPoints::new(bottom),
        PdfPoints::new(left),
        PdfPoints::new(top),
        PdfPoints::new(right),
    )
}

pub(super) fn payload(document: &PdfDocument<'_>) -> Result<(Reply, Vec<u8>)> {
    let mut output = DocumentBytes(Vec::new());
    document.save_to_writer(&mut output)?;
    let bytes = output.0;
    Ok((
        Reply::File {
            bytes: bytes.len() as u64,
        },
        bytes,
    ))
}

struct DocumentBytes(Vec<u8>);

impl Write for DocumentBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) as u64 > MAX_OUTPUT_BYTES {
            return Err(io::Error::other("The output PDF exceeded its size limit"));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
