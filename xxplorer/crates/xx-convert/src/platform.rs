//! What differs between systems. Converting isn't available on Windows yet: the settings, names
//! and queue are the same there, and [`Tools`](crate::Tools) finds no encoder.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// `link` for the tools, which take plain names, to `source`.
#[cfg(unix)]
pub(crate) fn symlink(source: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    std::os::unix::fs::symlink(source, link)
}

#[cfg(windows)]
pub(crate) fn symlink(source: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    // Links need a privilege there that people don't have.
    std::fs::hard_link(source, link)
}

pub(crate) fn is_program(metadata: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    metadata.is_file()
}

/// Open for reading without waiting for the other end of a pipe.
pub(crate) fn open_now(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

/// A path that isn't text, as saved: its own bytes, or on Windows `path_codec`'s.
#[cfg(unix)]
pub(crate) fn path_to_bytes(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(path.as_os_str().as_bytes().to_vec())
}

#[cfg(unix)]
pub(crate) fn path_from_bytes(bytes: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_vec(bytes).into())
}

#[cfg(windows)]
pub(crate) fn path_to_bytes(path: &Path) -> io::Result<Vec<u8>> {
    xx_core::path_codec::encode(path.as_os_str()).map_err(io::Error::other)
}

#[cfg(windows)]
pub(crate) fn path_from_bytes(bytes: Vec<u8>) -> io::Result<PathBuf> {
    let path = xx_core::path_codec::decode(&bytes).map_err(io::Error::other)?;
    Ok(path.into())
}
