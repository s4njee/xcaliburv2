//! Identify candidates for document readers. Workers validate the actual file contents.
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentKind {
    Pdf,
    Doc,
    Docx,
    Markdown,
}

impl DocumentKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let suffix = path.extension()?;
        if suffix.eq_ignore_ascii_case("pdf") {
            Some(Self::Pdf)
        } else if suffix.eq_ignore_ascii_case("doc") {
            Some(Self::Doc)
        } else if suffix.eq_ignore_ascii_case("docx") {
            Some(Self::Docx)
        } else if ["md", "markdown", "mdown", "mkd", "mkdn"]
            .iter()
            .any(|name| suffix.eq_ignore_ascii_case(name))
        {
            Some(Self::Markdown)
        } else {
            None
        }
    }

    pub fn word_suffix(self) -> Option<&'static str> {
        match self {
            Self::Doc => Some("doc"),
            Self::Docx => Some("docx"),
            Self::Pdf | Self::Markdown => None,
        }
    }
}

/// Pictures that xview can show, by name. RAW photos are left out because few links name one.
pub fn is_picture(path: &Path) -> bool {
    let names = [
        "jpg", "jpeg", "png", "apng", "webp", "gif", "bmp", "tif", "tiff", "heic", "heif", "avif",
    ];
    path.extension()
        .is_some_and(|suffix| names.iter().any(|name| suffix.eq_ignore_ascii_case(name)))
}
