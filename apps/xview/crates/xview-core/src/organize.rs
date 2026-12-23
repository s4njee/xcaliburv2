use serde::{Deserialize, Serialize};

pub const MAX_ORGANIZED_PAGES: usize = 10_000;
pub const MAX_IMPORTS: usize = 16;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OrganizedPage {
    /// Zero identifies the PDF that is already open. Other numbers index the added PDFs.
    pub source: usize,
    pub page: u32,
    pub quarter_turns: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImportedPdf {
    /// Linux paths can contain invalid UTF-8.
    pub path: Vec<u8>,
    pub item: [u64; 7],
}

#[cfg(target_os = "linux")]
pub fn file_revision(meta: &std::fs::Metadata) -> [u64; 7] {
    use std::os::unix::fs::MetadataExt;

    [
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}
