//! Identify candidates for document readers. Workers validate the actual file contents.
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentKind {
    Pdf,
    Doc,
    Docx,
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
        } else {
            None
        }
    }

    pub fn word_suffix(self) -> Option<&'static str> {
        match self {
            Self::Doc => Some("doc"),
            Self::Docx => Some("docx"),
            Self::Pdf => None,
        }
    }
}
