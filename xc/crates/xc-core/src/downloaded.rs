//! Quarantine on macOS and the Mark of the Web on Windows (backlog EXT-8). Files that come out
//! of a marked archive inherit it so the system applies its usual checks.

use crate::error::Result;
use std::fs::File;
use std::path::Path;

/// The attribute that holds the mark.
#[cfg(target_os = "macos")]
pub(crate) const ATTRIBUTE: &str = "com.apple.quarantine";

/// The mark of one downloaded file.
#[derive(Clone)]
pub(crate) struct Mark {
    #[cfg(any(target_os = "macos", windows))]
    value: Vec<u8>,
}

#[cfg(target_os = "macos")]
impl Mark {
    /// The mark on the archive `path`, which may be open as `file`. An archive inside another has
    /// a path that goes on past the outer file, and a private copy for `file`: the outer one's
    /// mark counts then. None for standard input.
    pub(crate) fn read(path: &Path, file: Option<&File>) -> Result<Option<Self>> {
        use xattr::FileExt;
        if let Some(file) = file
            && let Some(mark) = Self::found(file.get_xattr(ATTRIBUTE), path)?
        {
            return Ok(Some(mark));
        }
        match path.ancestors().find(|path| path.is_file()) {
            Some(outer) => Self::found(xattr::get_deref(outer, ATTRIBUTE), outer),
            None => Ok(None),
        }
    }

    fn found(value: std::io::Result<Option<Vec<u8>>>, path: &Path) -> Result<Option<Self>> {
        use crate::error::Context;
        match value {
            Ok(value) => Ok(value.map(|value| Self { value })),
            // A pipe, or a file system without attributes.
            Err(error)
                if error.kind() == std::io::ErrorKind::Unsupported
                    || error.raw_os_error() == Some(libc::EPERM) =>
            {
                Ok(None)
            }
            Err(error) => Err(error)
                .with_context(|| format!("reading the downloaded mark of {}", path.display())),
        }
    }

    /// Put the mark on `file`, which is not published yet.
    pub(crate) fn put(&self, file: &File) -> Result<()> {
        use crate::error::Context;
        use std::fs::Permissions;
        use std::io::{self, ErrorKind};
        use std::os::unix::fs::PermissionsExt;
        use xattr::FileExt;
        let put = || file.set_xattr(ATTRIBUTE, &self.value);
        let read_only = || -> io::Result<()> {
            // macOS goes by the file's mode, although it is open for writing.
            let mode = file.metadata()?.permissions();
            file.set_permissions(Permissions::from_mode(mode.mode() | 0o200))?;
            let result = put();
            file.set_permissions(mode)?;
            result
        };
        match put() {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => read_only(),
            result => result,
        }
        .or_else(|error| match error.kind() {
            ErrorKind::Unsupported => Ok(()),
            _ => Err(error),
        })
        .context("marking an extracted file as downloaded")
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
impl Mark {
    pub(crate) fn read(_: &Path, _: Option<&File>) -> Result<Option<Self>> {
        Ok(None)
    }

    pub(crate) fn put(&self, _: &File) -> Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
impl Mark {
    pub(crate) fn read(path: &Path, file: Option<&File>) -> Result<Option<Self>> {
        use crate::error::Context;
        use std::io::{ErrorKind, Read};

        let opened = file.and_then(|file| xx_winapi::file_identity::path_of(file).ok());
        for source in opened
            .iter()
            .map(|path| path.as_path())
            .chain(path.ancestors())
        {
            if !source.is_file() {
                continue;
            }
            let input = match File::open(Self::stream(source)) {
                Ok(input) => input,
                Err(error) if error.kind() == ErrorKind::NotFound || Self::no_streams(&error) => {
                    continue;
                }
                Err(error) => return Err(error).context("reading the archive's Mark of the Web"),
            };
            const LIMIT: u64 = 64 * 1024;
            let mut value = Vec::new();
            input.take(LIMIT + 1).read_to_end(&mut value)?;
            if value.len() as u64 > LIMIT {
                return Err(crate::Error::invalid_request(
                    "the archive's Mark of the Web is too large",
                ));
            }
            if !value.is_empty() {
                return Ok(Some(Self { value }));
            }
        }
        Ok(None)
    }

    pub(crate) fn put(&self, file: &File) -> Result<()> {
        use crate::error::Context;
        let path = xx_winapi::file_identity::path_of(file)?;
        match std::fs::write(Self::stream(&path), &self.value) {
            Err(error) if Self::no_streams(&error) => {
                crate::diagnostics::warn(crate::diagnostics::Warning::AttributeNotStored {
                    path,
                    name: "Zone.Identifier".into(),
                    reason: error.to_string(),
                });
                Ok(())
            }
            result => result.context("marking an extracted file as downloaded"),
        }
    }

    fn stream(path: &Path) -> std::path::PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name.into()
    }

    fn no_streams(error: &std::io::Error) -> bool {
        use windows_sys::Win32::Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
            ERROR_NOT_SUPPORTED,
        };
        error.raw_os_error().is_some_and(|code| {
            matches!(
                code as u32,
                ERROR_INVALID_FUNCTION
                    | ERROR_INVALID_NAME
                    | ERROR_INVALID_PARAMETER
                    | ERROR_NOT_SUPPORTED
            )
        })
    }
}
