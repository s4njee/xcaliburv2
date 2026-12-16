//! Native Wayland clipboard for file lists and desktop actions that don't have window focus.
//! Text fields continue using the regular GPUI clipboard.

use std::collections::HashSet;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wl_clipboard_rs::copy::{MimeSource, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, MimeType, Seat};

const URI_LIST: &str = "text/uri-list";
const GNOME: &str = "x-special/gnome-copied-files";
const KDE_URIS: &str = "application/x-kde4-urilist";
const KDE_CUT: &str = "application/x-kde-cutselection";
const MAX_BYTES: usize = 16 * 1024 * 1024;
/// A pasted picture can be big (a screenshot of a 5K screen is ~30 MB as PNG).
const MAX_CONTENTS: usize = 256 * 1024 * 1024;
/// Text first, as on the Mac: a table or paragraph often comes with a picture of itself.
const TEXT: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const PICTURES: [(&str, &str); 7] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
    ("image/bmp", "bmp"),
    ("image/tiff", "tiff"),
];

/// The picture or the text on the clipboard (UI-30), to paste as a new file.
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

/// The picture or the text on the clipboard, when it holds no file list. Blocks for up to a
/// few seconds; not for the main thread.
pub fn read_contents() -> Option<Contents> {
    let offered = paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified).ok()?;
    let (format, extension) = contents_type(&offered)?;
    let bytes = read_bytes(format, MAX_CONTENTS).ok()?;
    if extension == "txt" && std::str::from_utf8(&bytes).is_err() {
        return None;
    }
    (!bytes.is_empty()).then_some(Contents { bytes, extension })
}

/// Which of the `offered` types to paste as a file, and its extension. None for a file list,
/// which pastes as files (or fails to, with its own error).
fn contents_type(offered: &HashSet<String>) -> Option<(&'static str, &'static str)> {
    if [GNOME, URI_LIST, KDE_URIS]
        .iter()
        .any(|t| offered.contains(*t))
    {
        return None;
    }
    TEXT.into_iter()
        .find(|t| offered.contains(*t))
        .map(|t| (t, "txt"))
        .or_else(|| PICTURES.into_iter().find(|(t, _)| offered.contains(*t)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub fn publish(selection: &FileClipboard) -> anyhow::Result<()> {
    let offers = encode(selection)?
        .into_iter()
        .map(|(format, bytes)| MimeSource {
            source: Source::Bytes(bytes.into_boxed_slice()),
            mime_type: wl_clipboard_rs::copy::MimeType::Specific(format.into()),
        })
        .collect();
    Options::new().copy_multi(offers)?;
    Ok(())
}

/// Publish text from a desktop action, where GPUI may have no focused seat or input serial.
pub fn publish_text(text: &str) -> anyhow::Result<()> {
    Options::new().copy(
        Source::Bytes(text.as_bytes().into()),
        wl_clipboard_rs::copy::MimeType::Text,
    )?;
    Ok(())
}

fn encode(selection: &FileClipboard) -> anyhow::Result<Vec<(&'static str, Vec<u8>)>> {
    ensure!(!selection.paths.is_empty(), "No selected files");
    let mut uris = String::new();
    let mut gnome = String::from(if selection.cut { "cut\n" } else { "copy\n" });
    for path in &selection.paths {
        let uri = url::Url::from_file_path(path)
            .map_err(|()| anyhow::anyhow!("Invalid clipboard path {}", path.display()))?;
        uris.push_str(uri.as_str());
        uris.push_str("\r\n");
        gnome.push_str(uri.as_str());
        gnome.push('\n');
    }
    let plain = selection
        .paths
        .iter()
        .map(|path| path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n");
    let mut formats = vec![
        (URI_LIST, uris.as_bytes().to_vec()),
        (KDE_URIS, uris.into_bytes()),
        (GNOME, gnome.into_bytes()),
        ("text/plain", plain.as_bytes().to_vec()),
        ("text/plain;charset=utf-8", plain.into_bytes()),
    ];
    if selection.cut {
        formats.push((KDE_CUT, b"1".to_vec()));
    }
    Ok(formats)
}

pub fn read() -> anyhow::Result<FileClipboard> {
    let offered = paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified)?;
    if offered.contains(GNOME) {
        let payload = read_type(GNOME)?;
        let (mode, contents) = payload.split_once('\n').context("Invalid file clipboard")?;
        let cut = match mode.trim_end_matches('\r') {
            "cut" => true,
            "copy" => false,
            _ => anyhow::bail!("Invalid file clipboard operation"),
        };
        return parse_paths(contents, cut);
    }
    let uri_type = [URI_LIST, KDE_URIS]
        .into_iter()
        .find(|format| offered.contains(*format))
        .context("Clipboard contains no file list")?;
    let contents = read_type(uri_type)?;
    let cut = if offered.contains(KDE_CUT) {
        let cut = read_type(KDE_CUT)?.trim() == "1";
        // wl-clipboard-rs consumes each representation via a fresh Wayland connection.
        // Recheck the file list so a cut flag from a new offer can't move an old file list.
        ensure!(
            read_type(uri_type)? == contents,
            "Clipboard changed during paste"
        );
        cut
    } else {
        false
    };
    parse_paths(&contents, cut)
}

fn read_type(format: &str) -> anyhow::Result<String> {
    String::from_utf8(read_bytes(format, MAX_BYTES)?).context("Invalid clipboard URI text")
}

fn read_bytes(format: &str, max: usize) -> anyhow::Result<Vec<u8>> {
    let (mut pipe, _) = paste::get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific(format),
    )?;
    let end = Instant::now() + Duration::from_secs(3);
    let mut payload = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let remaining = end
            .checked_duration_since(Instant::now())
            .context("Clipboard timed out")?;
        let timeout = Timespec {
            tv_sec: remaining.as_secs() as i64,
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        let mut fds = [PollFd::new(&pipe, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            Ok(0) => anyhow::bail!("Clipboard timed out"),
            other => {
                other?;
            }
        }
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                ensure!(payload.len() + n <= max, "Clipboard is too large");
                payload.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(payload)
}

fn parse_paths(contents: &str, cut: bool) -> anyhow::Result<FileClipboard> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for uri in contents
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let path = url::Url::parse(uri)
            .ok()
            .and_then(|uri| uri.to_file_path().ok())
            .with_context(|| format!("Cannot paste a non-local URI {uri}"))?;
        ensure!(
            !path.as_os_str().as_bytes().contains(&0),
            "Invalid clipboard filename"
        );
        if seen.insert(path.clone()) {
            paths.push(path);
        }
    }
    ensure!(!paths.is_empty(), "Clipboard contains no files");
    Ok(FileClipboard { paths, cut })
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_or_a_picture_pastes_as_a_file_but_a_file_list_does_not() {
        let offer = |types: &[&str]| types.iter().map(|t| t.to_string()).collect();
        assert_eq!(
            super::contents_type(&offer(&["image/png", "text/html"])),
            Some(("image/png", "png"))
        );
        assert_eq!(
            super::contents_type(&offer(&["image/png", "UTF8_STRING", "text/plain"])),
            Some(("UTF8_STRING", "txt"))
        );
        assert_eq!(
            super::contents_type(&offer(&["text/uri-list", "text/plain"])),
            None
        );
        assert_eq!(super::contents_type(&offer(&["text/html"])), None);
    }

    use std::ffi::OsStr;

    use super::*;

    #[test]
    fn kde_and_gnome_encodings_round_trip_byte_names() {
        let source = FileClipboard {
            paths: vec![PathBuf::from(OsStr::from_bytes(b"/tmp/\xff-a\n.txt"))],
            cut: true,
        };
        let offers = encode(&source).unwrap();
        let (_, payload) = offers.iter().find(|(mime, _)| *mime == GNOME).unwrap();
        let (mode, body) = std::str::from_utf8(payload)
            .unwrap()
            .split_once('\n')
            .unwrap();
        assert_eq!(mode, "cut");
        assert_eq!(parse_paths(body, true).unwrap(), source);
        let (_, uri) = offers.iter().find(|(mime, _)| *mime == KDE_URIS).unwrap();
        assert_eq!(
            parse_paths(std::str::from_utf8(uri).unwrap(), true).unwrap(),
            source
        );
        assert!(
            offers
                .iter()
                .any(|(mime, data)| *mime == KDE_CUT && data == b"1")
        );
    }

    #[test]
    fn rejects_nonlocal_paths_and_deduplicates_uri_list() {
        let clip = parse_paths("# comment\r\nfile:///tmp/a\r\nfile:///tmp/a\r\n", false).unwrap();
        assert_eq!(clip.paths, [PathBuf::from("/tmp/a")]);
        assert!(parse_paths("file:///tmp/a\nfile://mars/tmp/b\n", true).is_err());
        assert!(parse_paths("file:///tmp/a%00b", true).is_err());
    }
}
