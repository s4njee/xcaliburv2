//! OS clipboard adapters shared by the host and viewer.

use anyhow::{Result, ensure};
use streetlight_proto::control::{ClipboardAction, ClipboardContent, ClipboardReply};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "wayland.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod platform {
    use super::*;

    pub fn available() -> bool {
        false
    }

    pub fn read(_: bool) -> Result<Option<ClipboardContent>> {
        anyhow::bail!("no clipboard adapter for this platform")
    }

    pub fn write(_: &ClipboardContent) -> Result<()> {
        anyhow::bail!("no clipboard adapter for this platform")
    }
}

pub use platform::available;

pub fn read(rich: bool) -> Result<Option<ClipboardContent>> {
    Ok(platform::read(rich)?.filter(ClipboardContent::is_valid))
}

pub fn write(content: &ClipboardContent, allowed: impl FnOnce() -> bool) -> Result<()> {
    validate_write(content)?;
    ensure!(allowed(), "clipboard exchange ended");
    platform::write(content)
}

fn validate_write(content: &ClipboardContent) -> Result<()> {
    ensure!(
        content.is_valid(),
        "clipboard content is invalid or too large"
    );
    if let ClipboardContent::Png(bytes) = content {
        let mut png = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
        // Bound decoded storage as well as the transmitted payload.
        let size = png
            .output_buffer_size()
            .filter(|&size| size <= 64 * 1024 * 1024)
            .ok_or_else(|| anyhow::anyhow!("clipboard PNG exceeds the decoded size limit"))?;
        png.next_frame(&mut vec![0; size])?;
        png.finish()?;
    }
    Ok(())
}

pub fn exchange(action: ClipboardAction, allowed: impl Fn() -> bool) -> ClipboardReply {
    let write = |content: &ClipboardContent, invalid| {
        if validate_write(content).is_err() {
            return invalid;
        }
        if !allowed() {
            return ClipboardReply::Denied;
        }
        match platform::write(content) {
            Ok(()) => ClipboardReply::Written,
            Err(_) => ClipboardReply::Unavailable,
        }
    };
    match action {
        _ if !allowed() => ClipboardReply::Denied,
        ClipboardAction::Read => match read(false) {
            Ok(content) => ClipboardReply::Text(content.and_then(|value| match value {
                ClipboardContent::Text(text) => Some(text),
                _ => None,
            })),
            Err(_) => ClipboardReply::Unavailable,
        },
        ClipboardAction::ReadRich { known } => match read(true) {
            Ok(Some(content)) if known.is_some_and(|digest| digest == content.digest()) => {
                ClipboardReply::Unchanged
            }
            Ok(content) => ClipboardReply::Content(content),
            Err(_) => ClipboardReply::Unavailable,
        },
        ClipboardAction::Write(text) => {
            write(&ClipboardContent::Text(text), ClipboardReply::InvalidText)
        }
        ClipboardAction::WriteRich(content) => write(&content, ClipboardReply::InvalidContent),
    }
}
