//! Archive choosers with format filters and a favorite-directory starting point.

#[cfg(target_os = "linux")]
use ashpd::desktop::file_chooser::{FileFilter, OpenFileRequest};
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use xt_core::caps::readable_path_hint;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::checksum_at;
#[cfg(windows)]
pub(crate) use windows::{destination_at, open_at, save_at, sources};

// These are filename hints only. The engine supplies the actual capability;
// keep an All files option because xc identifies archives by their contents.
fn archive_patterns() -> impl Iterator<Item = &'static str> {
    const HINTS: &[&str] = &[
        "*.zip",
        "*.7z",
        "*.rar",
        "*.tar",
        "*.tar.gz",
        "*.tgz",
        "*.tar.xz",
        "*.txz",
        "*.tar.bz2",
        "*.tbz2",
        "*.tbz",
        "*.tar.bz3",
        "*.tbz3",
        "*.tar.zst",
        "*.tar.zstd",
        "*.tzst",
        "*.gz",
        "*.bz2",
        "*.bz3",
        "*.xz",
        "*.zst",
        "*.zstd",
    ];
    HINTS
        .iter()
        .copied()
        .filter(|hint| readable_path_hint(Path::new(hint)))
}

#[cfg(target_os = "linux")]
pub async fn open_at(folder: Option<PathBuf>) -> Result<Vec<PathBuf>, ashpd::Error> {
    let filter = archive_patterns().fold(
        FileFilter::new("Archives and compressed files"),
        |filter, hint| filter.glob(hint).glob(&hint.to_ascii_uppercase()),
    );
    let request = OpenFileRequest::default()
        .title("Open archive")
        .accept_label("Open")
        .modal(true)
        .multiple(true)
        .directory(false)
        .filter(filter.clone())
        .filter(FileFilter::new("All files").glob("*"))
        .current_filter(filter)
        .current_folder::<PathBuf>(folder)?
        .send()
        .await?;
    match request.response() {
        Ok(files) => Ok(files
            .uris()
            .iter()
            .filter_map(|uri| url::Url::parse(uri.as_str()).ok())
            .filter_map(|uri| uri.to_file_path().ok())
            .collect()),
        Err(ashpd::Error::Response(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
pub async fn destination_at(folder: Option<PathBuf>) -> Result<Option<PathBuf>, ashpd::Error> {
    let request = OpenFileRequest::default()
        .title("Choose extraction folder")
        .accept_label("Select folder")
        .modal(true)
        .directory(true)
        .current_folder::<PathBuf>(folder)?
        .send()
        .await?;
    match request.response() {
        Ok(files) => Ok(files
            .uris()
            .iter()
            .find_map(|uri| url::Url::parse(uri.as_str()).ok()?.to_file_path().ok())),
        Err(ashpd::Error::Response(_)) => Ok(None),
        Err(error) => Err(error),
    }
}
