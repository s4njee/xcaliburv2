use anyhow::{Context, Result};
use clipboard_win::{Clipboard, formats, options::NoClear, raw};

use super::ClipboardContent;
use streetlight_proto::control::{MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_HTML, MAX_CLIPBOARD_PNG};

pub fn available() -> bool {
    true
}

pub fn read(rich: bool) -> Result<Option<ClipboardContent>> {
    let _clipboard = Clipboard::new_attempts(5)?;
    let fits = |format, limit| {
        raw::is_format_avail(format) && raw::size(format).is_some_and(|size| size.get() <= limit)
    };
    let text = || -> Result<Option<String>> {
        if !fits(formats::CF_UNICODETEXT, 2 * MAX_CLIPBOARD_BYTES + 2) {
            return Ok(None);
        }
        let plain: String = clipboard_win::get(formats::Unicode)?;
        Ok(streetlight_proto::control::valid_clipboard_text(&plain).then_some(plain))
    };
    if rich {
        if let Some(html_format) = formats::Html::new()
            && fits(html_format.code(), MAX_CLIPBOARD_HTML + 4096)
        {
            let bytes: Vec<u8> = clipboard_win::get(html_format)?;
            if let Ok(html) = String::from_utf8(bytes)
                && html.len() <= MAX_CLIPBOARD_HTML
                && !html.contains('\0')
            {
                return Ok(Some(ClipboardContent::Html {
                    html,
                    plain_text: text()?,
                }));
            }
        }
        if let Some(png_format) = raw::register_format("PNG")
            && fits(png_format.get(), MAX_CLIPBOARD_PNG)
        {
            let mut png: Vec<u8> = clipboard_win::get(formats::RawData(png_format.get()))?;
            // Win32 may round the allocation up and leave zeroes after the IEND chunk.
            if let Some(end) = png.iter().rposition(|&byte| byte != 0) {
                png.truncate(end + 1);
            }
            let content = ClipboardContent::Png(png);
            if content.is_valid() {
                return Ok(Some(content));
            }
        }
    }
    Ok(text()?.map(ClipboardContent::Text))
}

pub fn write(content: &ClipboardContent) -> Result<()> {
    let _clipboard = Clipboard::new_attempts(5)?;
    match content {
        ClipboardContent::Text(value) => raw::set_string(value)?,
        ClipboardContent::Png(bytes) => {
            let format = raw::register_format("PNG").context("could not register PNG")?;
            clipboard_win::set(formats::RawData(format.get()), bytes.as_slice())?;
        }
        ClipboardContent::Html { html, plain_text } => {
            let format = formats::Html::new().context("could not register HTML Format")?;
            clipboard_win::set(format, html)?;
            if let Some(text) = plain_text {
                raw::set_string_with(text, NoClear)?;
            }
        }
    }
    Ok(())
}
