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

/// The text on the clipboard, to paste as a new file. Pictures can't be pasted yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub bytes: Vec<u8>,
    pub extension: &'static str,
}

impl Contents {
    pub fn is_text(&self) -> bool {
        self.extension == "txt"
    }
}

/// None for a list of files, which pastes as files.
pub fn read_contents() -> Option<Contents> {
    if clipboard::files().ok()?.is_some() {
        return None;
    }
    let text = clipboard::text().ok()??;
    (!text.is_empty()).then(|| Contents {
        bytes: text.into_bytes(),
        extension: "txt",
    })
}
