//! WIN-S02: parse native launcher arguments in the calling process.
//! The pipe receives only resolved paths and the requested window/tab intent.

use crate::windows_instance::{OpenRequest, OpenTarget};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};
use xx_core::{windows_listing::start_folder, windows_path::resolve_folder_argument};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Locations,
    Open(OpenRequest),
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<Command> {
    let mut args = args.into_iter().peekable();
    if args.peek().is_some_and(|a| a == "--locations") {
        args.next();
        if args.next().is_some() {
            return Err(invalid("--locations accepts no paths or options"));
        }
        return Ok(Command::Locations);
    }
    let mut paths = Vec::new();
    let mut select = false;
    let mut target = OpenTarget::Current;
    let mut flags = true;
    for arg in args {
        match arg.as_encoded_bytes() {
            b"--select" if flags => select = true,
            b"--new-window" if flags => target = OpenTarget::Window,
            b"--new-tab" if flags => target = OpenTarget::Tab,
            b"--" if flags => flags = false,
            other if flags && other.starts_with(b"-") => {
                return Err(invalid(
                    "Unknown Windows launcher option (use -- before a dashed filename)",
                ));
            }
            _ => paths.push(resolve_open_argument(&arg)?),
        }
    }
    if paths.is_empty() {
        if select {
            return Err(invalid("--select requires an item path"));
        }
        paths.push(start_folder()?);
    }
    if select && paths.iter().any(|path| path.file_name().is_none()) {
        return Err(invalid(
            "A filesystem root cannot be selected as a child item",
        ));
    }
    Ok(Command::Open(OpenRequest {
        target,
        paths,
        select,
        disk_usage: None,
    }))
}

/// Resolve a shell argument as a native path or an absolute file URI.
pub fn resolve_open_argument(arg: &OsStr) -> io::Result<PathBuf> {
    if !arg
        .as_encoded_bytes()
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"file:"))
    {
        return resolve_folder_argument(Path::new(arg));
    }
    let error = || invalid("expected a local drive or UNC file URI, without query or fragment");
    let text = arg.to_str().ok_or_else(error)?;
    let hierarchy = text
        .get(5..)
        .and_then(|s| s.strip_prefix("//"))
        .ok_or_else(error)?;
    if text.trim_ascii() != text
        || text.bytes().any(|b| b.is_ascii_control() || b == b'\\')
        || hierarchy
            .split_once('/')
            .is_none_or(|(_, path)| path.is_empty())
    {
        return Err(error());
    }

    // Check the original spelling before the URL parser normalizes dot segments.
    // Decoding one escape must not introduce another path component or namespace.
    for part in hierarchy.split('/') {
        let mut bytes = part.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'%'
                && !(bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                    && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()))
            {
                return Err(error());
            }
        }
        let decoded = percent_encoding::percent_decode_str(part)
            .decode_utf8()
            .map_err(|_| error())?;
        if matches!(decoded.as_ref(), "." | "..")
            || decoded
                .bytes()
                .any(|b| b.is_ascii_control() || matches!(b, b'/' | b'\\'))
        {
            return Err(error());
        }
    }

    let uri = url::Url::parse(text).map_err(|_| error())?;
    if uri.query().is_some() || uri.fragment().is_some() {
        return Err(error());
    }
    let mut segments = uri.path_segments().ok_or_else(error)?;
    if segments.next().is_none_or(str::is_empty)
        || (uri.host().is_none() && segments.next().is_none())
    {
        return Err(error());
    }
    let path = uri.to_file_path().map_err(|()| error())?;
    resolve_folder_argument(&path)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_file_uris_preserve_drive_and_share_destinations() -> io::Result<()> {
        for (uri, expected) in [
            ("file:///C:/", r"\\?\C:\"),
            ("file:///C:/a%20b/%E9%9B%AA%23x", r"\\?\C:\a b\雪#x"),
            ("FILE://localhost/C:/Images", r"\\?\C:\Images"),
            ("file://HOST/share", r"\\?\UNC\host\share"),
            (
                "file://host/a%20share/100%25.txt",
                r"\\?\UNC\host\a share\100%.txt",
            ),
            ("file:///C:/once%252F", r"\\?\C:\once%2F"),
        ] {
            assert_eq!(
                resolve_open_argument(OsStr::new(uri))?.as_os_str(),
                expected,
                "{uri}"
            );
        }
        for uri in [
            "file:relative",
            "file:///home/alice",
            "file://host",
            "file://host/",
            "file:///C:",
            "file:///C:/a?query",
            "file:///C:/a#part",
            "file:///C:/a%2fsub",
            "file:///C:/a%5Csub",
            "file:///C:/a%3Astream",
            "file:///C:/a%ZZ",
            "file:///C:/a%00",
            "file:///C:/a%FF",
            "file:///C:/NUL",
            "file:///C:/name%2e",
            "file://./C$/Windows",
            "file://host/share/%2E%2E/other",
            "file://user@host/share",
            r"file:///C:/folder\child",
        ] {
            assert_eq!(
                resolve_open_argument(OsStr::new(uri)).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{uri}"
            );
        }
        Ok(())
    }
}
