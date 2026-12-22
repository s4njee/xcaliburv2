use std::io::Read;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use wl_clipboard_rs::copy::{self, MimeSource, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Error, MimeType, Seat};

use super::ClipboardContent;
use streetlight_proto::control::{MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_HTML, MAX_CLIPBOARD_PNG};

const HTML: &str = "text/html";
const PNG: &str = "image/png";
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

pub fn available() -> bool {
    matches!(
        paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified),
        Ok(_) | Err(Error::ClipboardEmpty)
    )
}

pub fn read(rich: bool) -> Result<Option<ClipboardContent>> {
    let formats = match paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(formats) => formats,
        Err(Error::ClipboardEmpty) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let text = || -> Result<Option<String>> {
        let Some(name) = TEXT_TYPES.iter().find(|&&name| formats.contains(name)) else {
            return Ok(None);
        };
        Ok(read_mime(MimeType::Specific(name), MAX_CLIPBOARD_BYTES)?
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|text| !text.contains('\0')))
    };
    if rich {
        if formats.contains(HTML)
            && let Some(bytes) = read_mime(MimeType::Specific(HTML), MAX_CLIPBOARD_HTML)?
            && let Ok(html) = String::from_utf8(bytes)
            && !html.contains('\0')
        {
            return Ok(Some(ClipboardContent::Html {
                html,
                plain_text: text()?,
            }));
        }
        if formats.contains(PNG)
            && let Some(png) = read_mime(MimeType::Specific(PNG), MAX_CLIPBOARD_PNG)?
        {
            let content = ClipboardContent::Png(png);
            if content.is_valid() {
                return Ok(Some(content));
            }
        }
    }
    Ok(text()?.map(ClipboardContent::Text))
}

fn read_mime(mime: MimeType<'_>, limit: usize) -> Result<Option<Vec<u8>>> {
    let (mut pipe, _) = match paste::get_contents(ClipboardType::Regular, Seat::Unspecified, mime) {
        Ok(result) => result,
        Err(Error::ClipboardEmpty | Error::NoMimeType) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut poll = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let until = Instant::now() + Duration::from_millis(300);
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let timeout = until.saturating_duration_since(Instant::now()).as_millis() as libc::c_int;
        if timeout == 0 {
            bail!("clipboard provider did not finish in time");
        }
        // The pipe owns this descriptor and has only one reader.
        let ready = unsafe { libc::poll(&mut poll, 1, timeout) };
        if ready == 0 {
            bail!("clipboard provider did not finish in time");
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        let count = pipe.read(&mut chunk)?;
        if count == 0 {
            return Ok(Some(bytes));
        }
        if bytes.len() + count > limit {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
}

pub fn write(content: &ClipboardContent) -> Result<()> {
    let source = |mime_type, bytes: &[u8]| MimeSource {
        mime_type,
        source: Source::Bytes(bytes.into()),
    };
    let mime = |name: &str| copy::MimeType::Specific(name.to_owned());
    let text = |value: &str| source(copy::MimeType::Text, value.as_bytes());
    let mut options = copy::Options::new();
    let sources = match content {
        ClipboardContent::Text(value) => vec![text(value)],
        ClipboardContent::Png(bytes) => vec![source(mime(PNG), bytes)],
        ClipboardContent::Html { html, plain_text } => {
            options.omit_additional_text_mime_types(plain_text.is_none());
            let mut sources = Vec::new();
            sources.extend(plain_text.as_deref().map(text));
            sources.push(source(mime(HTML), html.as_bytes()));
            sources
        }
    };
    Ok(options.copy_multi(sources)?)
}
