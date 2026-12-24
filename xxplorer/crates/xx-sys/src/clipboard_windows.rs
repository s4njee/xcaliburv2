//! File clipboard shared with Explorer.

use std::path::PathBuf;

use anyhow::{Context, ensure};
use xx_winapi::clipboard;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub fn publish(selection: &FileClipboard) -> anyhow::Result<()> {
    ensure!(!selection.paths.is_empty(), "No selected files");
    clipboard::put_files(&selection.paths, selection.cut)
        .context("Could not write to the clipboard")
}

pub fn publish_text(text: &str) -> anyhow::Result<()> {
    clipboard::put_text(text).context("Could not write to the clipboard")
}

pub fn read() -> anyhow::Result<FileClipboard> {
    let files = clipboard::files().context("Could not read the clipboard")?;
    let (paths, cut) = files.context("Clipboard contains no files")?;
    ensure!(
        paths.iter().all(|path| path.is_absolute()),
        "Invalid clipboard filename"
    );
    Ok(FileClipboard { paths, cut })
}
