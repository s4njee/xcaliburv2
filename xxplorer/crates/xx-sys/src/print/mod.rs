//! Print… (V16): PDFs, pictures and plain text, through the desktop portal's print dialog
//! (`org.freedesktop.portal.Print`). Nothing here talks to CUPS.
//!
//! The portal hands the bytes it is given to the printer (or, for "Print to File", writes them
//! as they are), so they must already be a PDF. A PDF goes as it is; a picture or text is laid
//! out on the page size and margins chosen in the dialog first ([`pdf`]).

pub mod pdf;
pub mod portal;

use std::path::Path;

use anyhow::{Context as _, bail};

pub use pdf::Page;

/// What can be printed, by MIME type: a PDF as it is, a picture or plain text laid out first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Printable {
    Pdf,
    Picture,
    Text,
}

impl Printable {
    /// `inherits`: the type and its ancestors (text/x-rust → text/plain).
    pub fn of(mime: &str, inherits: &[String]) -> Option<Self> {
        match mime {
            "application/pdf" => Some(Self::Pdf),
            "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/bmp"
            | "image/tiff" => Some(Self::Picture),
            _ if mime == "text/plain" || inherits.iter().any(|m| m == "text/plain") => {
                Some(Self::Text)
            }
            _ => None,
        }
    }
}

/// Text longer than this is refused rather than laid out (about 2,500 pages).
pub const TEXT_LIMIT: u64 = 8 << 20;

/// The file as a PDF for `page`.
pub fn render(path: &Path, kind: Printable, page: &Page) -> anyhow::Result<Vec<u8>> {
    let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let title = title.as_deref().unwrap_or("");
    match kind {
        Printable::Pdf => {
            let bytes = std::fs::read(path)?;
            if !bytes[..bytes.len().min(1024)]
                .windows(5)
                .any(|w| w == b"%PDF-")
            {
                bail!("it isn't a PDF inside");
            }
            Ok(bytes)
        }
        Printable::Picture => pdf::picture(&std::fs::read(path)?, page, title),
        Printable::Text => {
            if std::fs::metadata(path)?.len() > TEXT_LIMIT {
                bail!("it is too long to print as text (over 8 MB)");
            }
            let text = std::fs::read(path)?;
            let font = pdf::monospace_font().context("no monospaced TrueType font found")?;
            pdf::text(&String::from_utf8_lossy(&text), &font, page, title)
        }
    }
}

/// Shows the print dialog for `path`, then prints it on what was chosen. `Ok(false)` when the
/// dialog was cancelled. Blocks while the dialog is open.
pub fn print(path: &Path, kind: Printable) -> anyhow::Result<bool> {
    let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let title = title.unwrap_or_default();
    let Some((token, page)) = portal::prepare(&title)? else {
        return Ok(false);
    };
    let document = render(path, kind, &page)?;
    portal::print(&title, token, &document)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfs_pictures_and_text_kinds_are_printable() {
        let none: [String; 0] = [];
        assert_eq!(
            Printable::of("application/pdf", &none),
            Some(Printable::Pdf)
        );
        assert_eq!(Printable::of("image/png", &none), Some(Printable::Picture));
        assert_eq!(Printable::of("text/plain", &none), Some(Printable::Text));
        assert_eq!(
            Printable::of("text/x-rust", &["text/plain".into()]),
            Some(Printable::Text)
        );
        assert_eq!(
            Printable::of("image/svg+xml", &["application/xml".into()]),
            None
        );
        assert_eq!(Printable::of("application/zip", &none), None);
    }

    #[test]
    fn a_pdf_goes_as_it_is_and_a_mislabelled_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("a.pdf");
        std::fs::write(&real, b"%PDF-1.7\n%...\n").unwrap();
        assert_eq!(
            render(&real, Printable::Pdf, &Page::A4).unwrap(),
            b"%PDF-1.7\n%...\n"
        );
        let fake = dir.path().join("b.pdf");
        std::fs::write(&fake, b"<html>").unwrap();
        let said = render(&fake, Printable::Pdf, &Page::A4)
            .unwrap_err()
            .to_string();
        assert!(said.contains("isn't a PDF"), "{said}");
    }
}
