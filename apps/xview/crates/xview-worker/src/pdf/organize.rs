use std::{collections::HashMap, ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};

use pdfium_render::prelude::*;
use xview_core::{
    organize::{ImportedPdf, MAX_IMPORTS, MAX_ORGANIZED_PAGES, OrganizedPage, file_revision},
    pdf::{Annotation, MAX_PDF_BYTES, Reply},
};

use super::{Result, annotate, print};

pub(super) fn assemble<'a>(
    pdfium: &'a Pdfium,
    original: &PdfDocument<'a>,
    imports: &[ImportedPdf],
    pages: &[OrganizedPage],
    edits: &[Annotation],
) -> Result<(Reply, Vec<u8>)> {
    print::require_unprotected(original)?;
    if pages.is_empty()
        || pages.len() > MAX_ORGANIZED_PAGES
        || imports.len() > MAX_IMPORTS
        || edits.len() > 128
    {
        return Err("The page arrangement is empty or exceeds xview's size limits".into());
    }
    let added = imports
        .iter()
        .map(|input| {
            let path = PathBuf::from(OsString::from_vec(input.path.clone()));
            if !path.is_absolute() {
                return Err("Choose an absolute path for the added PDF".into());
            }
            let (file, _) = crate::open_regular(&path, MAX_PDF_BYTES)?;
            if file_revision(&file.metadata()?) != input.item {
                return Err("An added PDF changed. Add the current version again.".into());
            }
            let document = pdfium.load_pdf_from_reader(file, None)?;
            print::require_unprotected(&document)?;
            Ok(document)
        })
        .collect::<Result<Vec<_>>>()?;
    let inputs: Vec<_> = std::iter::once(original).chain(added.iter()).collect();
    let mut output = pdfium.create_new_pdf()?;
    let mut destination = 0;
    for run in pages.chunk_by(|a, b| a.source == b.source) {
        let input = inputs.get(run[0].source).ok_or("An added PDF is missing")?;
        let count = u32::try_from(input.pages().len())?;
        if run
            .iter()
            .any(|page| page.page >= count || page.quarter_turns >= 4)
        {
            return Err("A page in the arrangement is no longer available".into());
        }
        let page_numbers = run
            .iter()
            .map(|page| (page.page + 1).to_string())
            .collect::<Vec<_>>()
            .join(",");
        output
            .pages_mut()
            .copy_pages_from_document(input, &page_numbers, destination)?;
        destination += run.len() as i32;
    }
    let mut by_page: HashMap<_, Vec<_>> = HashMap::new();
    for edit in edits {
        by_page.entry(edit.page).or_default().push(&edit.kind);
    }
    let rotations = [
        PdfPageRenderRotation::None,
        PdfPageRenderRotation::Degrees90,
        PdfPageRenderRotation::Degrees180,
        PdfPageRenderRotation::Degrees270,
    ];
    for (index, page) in pages.iter().enumerate() {
        let index = index as i32;
        if page.source == 0
            && let Some(marks) = by_page.get(&page.page)
        {
            for kind in marks {
                annotate::apply(&output, index, kind)?;
            }
        }
        if page.quarter_turns != 0 {
            let mut new_page = output.pages().get(index)?;
            let current = rotations
                .iter()
                .position(|rotation| Some(*rotation) == new_page.rotation().ok())
                .ok_or("Invalid page rotation")?;
            new_page
                .set_rotation(rotations[(current + page.quarter_turns as usize) % rotations.len()]);
        }
    }
    print::payload(&output)
}
