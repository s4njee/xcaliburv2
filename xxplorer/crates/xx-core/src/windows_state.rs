//! Shared Windows-only helpers for text stores with a tagged path format.

use crate::{path_codec, windows_path::validate_persisted_path};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, value};

const FORMAT: &str = "xxp1-windows";

pub(crate) fn invalid(detail: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

pub(crate) fn encode_path(path: &Path) -> io::Result<String> {
    validate_persisted_path(path)?;
    path_codec::encode_text(path.as_os_str())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

pub(crate) fn decode_path(text: &str) -> io::Result<PathBuf> {
    let path: PathBuf = path_codec::decode_text(text)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
        .into();
    validate_persisted_path(&path)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(path)
}

pub(crate) fn read_text(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match std::fs::symlink_metadata(path) {
                // A dangling link is not a missing store and must not be overwritten.
                Ok(_) => Err(error),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn read_toml(path: &Path) -> io::Result<Option<DocumentMut>> {
    let Some(data) = read_text(path)? else {
        return Ok(None);
    };
    let doc: DocumentMut = data
        .parse()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if doc.get("path_format").and_then(Item::as_str) != Some(FORMAT) {
        return Err(invalid("Unrecognized Windows state path format"));
    }
    Ok(Some(doc))
}

pub(crate) fn new_toml() -> DocumentMut {
    let mut doc = DocumentMut::new();
    doc.insert("path_format", value(FORMAT));
    doc
}

pub(crate) fn replace(path: &Path, data: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
