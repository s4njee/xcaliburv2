use std::io::Cursor;
use std::sync::Mutex;

use anyhow::{Result, ensure};
use image::{ImageFormat, ImageReader, Limits};
use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardType, NSPasteboardTypeHTML, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSArray, NSData, NSString};

use super::ClipboardContent;
use streetlight_proto::control::{
    MAX_CLIPBOARD_BYTES, MAX_CLIPBOARD_HTML, MAX_CLIPBOARD_PIXELS, MAX_CLIPBOARD_PNG,
};

struct Snapshot {
    revision: isize,
    rich: bool,
    content: Option<ClipboardContent>,
}

static ACCESS: Mutex<Option<Snapshot>> = Mutex::new(None);

pub fn available() -> bool {
    true
}

pub fn read(rich: bool) -> Result<Option<ClipboardContent>> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let mut cache = ACCESS.lock().unwrap();
        let revision = pasteboard.changeCount();
        if let Some(snapshot) = cache
            .as_ref()
            .filter(|s| s.revision == revision && s.rich == rich)
        {
            return Ok(snapshot.content.clone());
        }
        let content = read_selection(&pasteboard, rich);
        ensure!(
            revision == pasteboard.changeCount(),
            "clipboard changed while reading"
        );
        *cache = Some(Snapshot {
            revision,
            rich,
            content: content.clone(),
        });
        Ok(content)
    })
}

fn read_selection(pasteboard: &NSPasteboard, rich: bool) -> Option<ClipboardContent> {
    let read = |kind: &NSPasteboardType, limit| {
        let data = pasteboard.dataForType(kind)?;
        (data.len() <= limit).then(|| data.to_vec())
    };
    // These are immutable AppKit pasteboard type constants.
    let (plain, html, png) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypeHTML,
            NSPasteboardTypePNG,
        )
    };
    let text = || {
        read(plain, MAX_CLIPBOARD_BYTES)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|text| !text.contains('\0'))
    };
    if rich {
        if let Some(html) = read(html, MAX_CLIPBOARD_HTML)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|html| !html.contains('\0'))
        {
            return Some(ClipboardContent::Html {
                html,
                plain_text: text(),
            });
        }
        if let Some(bytes) = read(png, MAX_CLIPBOARD_PNG) {
            let content = ClipboardContent::Png(bytes);
            if content.is_valid() {
                return Some(content);
            }
        }
        // AppKit often offers native screenshots as TIFF.
        if let Some(bytes) = read(unsafe { NSPasteboardTypeTIFF }, 32 * 1024 * 1024)
            && let Ok(content) = convert_tiff(bytes)
        {
            return Some(content);
        }
    }
    text().map(ClipboardContent::Text)
}

fn convert_tiff(bytes: Vec<u8>) -> Result<ClipboardContent> {
    let read = || ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Tiff);
    let (width, height) = read().into_dimensions()?;
    ensure!(
        (1..=8192).contains(&width)
            && (1..=8192).contains(&height)
            && width as usize * height as usize <= MAX_CLIPBOARD_PIXELS,
        "clipboard image is too large"
    );
    let mut reader = read();
    let mut limits = Limits::default();
    limits.max_image_width = Some(width);
    limits.max_image_height = Some(height);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut png = Cursor::new(Vec::new());
    reader.decode()?.write_to(&mut png, ImageFormat::Png)?;
    let content = ClipboardContent::Png(png.into_inner());
    ensure!(content.is_valid(), "converted clipboard PNG is too large");
    Ok(content)
}

pub fn write(content: &ClipboardContent) -> Result<()> {
    autoreleasepool(|_| {
        let item = NSPasteboardItem::new();
        // These are immutable AppKit pasteboard type constants.
        let (plain, html_type, png) = unsafe {
            (
                NSPasteboardTypeString,
                NSPasteboardTypeHTML,
                NSPasteboardTypePNG,
            )
        };
        let text = |value: &str| item.setString_forType(&NSString::from_str(value), plain);
        let data = |bytes, kind| item.setData_forType(&NSData::with_bytes(bytes), kind);
        let valid = match content {
            ClipboardContent::Text(value) => text(value),
            ClipboardContent::Png(bytes) => data(bytes, png),
            ClipboardContent::Html { html, plain_text } => {
                data(html.as_bytes(), html_type) && plain_text.as_deref().is_none_or(text)
            }
        };
        ensure!(valid, "could not create pasteboard item");
        let items = NSArray::from_slice(&[ProtocolObject::from_ref(&*item)]);
        let _guard = ACCESS.lock().unwrap();
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        ensure!(
            pasteboard.writeObjects(&items),
            "could not write to pasteboard"
        );
        Ok(())
    })
}
