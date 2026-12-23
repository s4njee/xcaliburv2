use anyhow::{Result, ensure};

pub const LIMIT: usize = 16 * 1024 * 1024;
const TEXT: &str = "text/plain;charset=utf-8";
const IMAGES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "image/bmp",
    "image/tiff",
];

pub fn validate(mime: &str, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= LIMIT, "clipboard is larger than 16 MiB");
    ensure!(
        mime == TEXT || IMAGES.contains(&mime),
        "unsupported clipboard format"
    );
    if mime == TEXT {
        std::str::from_utf8(bytes)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn read() -> Result<(String, Vec<u8>)> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{self, ClipboardType, MimeType, Seat};

    let offered = paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified)?;
    let format = IMAGES
        .iter()
        .copied()
        .find(|format| offered.contains(*format));
    let mime = format.unwrap_or(TEXT);
    let (pipe, _) = paste::get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        format.map_or(MimeType::Text, MimeType::Specific),
    )?;
    let mut bytes = Vec::new();
    pipe.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    validate(mime, &bytes)?;
    Ok((mime.to_owned(), bytes))
}

#[cfg(target_os = "linux")]
pub fn write(mime: String, bytes: Vec<u8>) -> Result<()> {
    use wl_clipboard_rs::copy::{MimeType, Options, Source};

    validate(&mime, &bytes)?;
    let mime = if mime == TEXT {
        MimeType::Text
    } else {
        MimeType::Specific(mime)
    };
    Options::new().copy(Source::Bytes(bytes.into_boxed_slice()), mime)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn read() -> Result<(String, Vec<u8>)> {
    anyhow::bail!("clipboard transfers require a Wayland session")
}

#[cfg(not(target_os = "linux"))]
pub fn write(_mime: String, _bytes: Vec<u8>) -> Result<()> {
    anyhow::bail!("clipboard transfers require a Wayland session")
}
