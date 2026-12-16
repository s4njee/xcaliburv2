//! File clipboard shared with Finder through its standard file URL type.

use std::path::PathBuf;

use anyhow::{Context, ensure};
use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSArray, NSDictionary, NSString};

const FILE_URL: &str = "public.file-url";
const CUT: &str = "dev.xxplorer.cut";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub fn publish(selection: &FileClipboard) -> anyhow::Result<()> {
    autoreleasepool(|_| write_files(&NSPasteboard::generalPasteboard(), selection))
}

fn write_files(pasteboard: &NSPasteboard, selection: &FileClipboard) -> anyhow::Result<()> {
    ensure!(!selection.paths.is_empty(), "No selected files");
    let file_url = NSString::from_str(FILE_URL);
    let cut = NSString::from_str(CUT);
    let mut items = Vec::with_capacity(selection.paths.len());
    for path in &selection.paths {
        let uri = url::Url::from_file_path(path)
            .map_err(|()| anyhow::anyhow!("Invalid clipboard path {}", path.display()))?;
        let item = NSPasteboardItem::new();
        ensure!(
            item.setString_forType(&NSString::from_str(uri.as_str()), &file_url),
            "Could not encode the file URL"
        );
        if selection.cut {
            ensure!(
                item.setString_forType(&NSString::from_str("1"), &cut),
                "Could not mark the file as cut"
            );
        }
        items.push(ProtocolObject::from_retained(item));
    }
    pasteboard.clearContents();
    ensure!(
        pasteboard.writeObjects(&NSArray::from_retained_slice(&items)),
        "Could not write to the clipboard"
    );
    Ok(())
}

pub fn publish_text(text: &str) -> anyhow::Result<()> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        ensure!(
            pasteboard.setString_forType(
                &NSString::from_str(text),
                &NSString::from_str("public.utf8-plain-text")
            ),
            "Could not write to the clipboard"
        );
        Ok(())
    })
}

pub fn read() -> anyhow::Result<FileClipboard> {
    autoreleasepool(|_| read_files(&NSPasteboard::generalPasteboard()))
}

fn read_files(pasteboard: &NSPasteboard) -> anyhow::Result<FileClipboard> {
    let change = pasteboard.changeCount();
    let items = pasteboard
        .pasteboardItems()
        .context("Clipboard contains no files")?;
    let file_url = NSString::from_str(FILE_URL);
    let cut_type = NSString::from_str(CUT);
    let mut paths = Vec::new();
    let mut cut = true;
    for item in items.iter() {
        if let Some(uri) = item.stringForType(&file_url) {
            let path = url::Url::parse(&uri.to_string())?
                .to_file_path()
                .map_err(|()| anyhow::anyhow!("Cannot paste a non-local file URL"))?;
            ensure!(
                !path.as_os_str().as_encoded_bytes().contains(&0),
                "Invalid clipboard filename"
            );
            paths.push(path);
            cut &= item
                .stringForType(&cut_type)
                .is_some_and(|value| value.to_string() == "1");
        }
    }
    ensure!(
        pasteboard.changeCount() == change,
        "Clipboard changed during paste"
    );
    ensure!(!paths.is_empty(), "Clipboard contains no files");
    Ok(FileClipboard { paths, cut })
}

/// Something copied that isn't a file but could be one (MAC-S12).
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

/// The picture or the text on the clipboard, from this Mac or by Universal Clipboard from an
/// iPhone. Text wins when there are both, as with a table or a paragraph that apps add a picture
/// of. May wait for the other device; not for the main thread.
pub fn read_contents() -> Option<Contents> {
    autoreleasepool(|_| contents(&NSPasteboard::generalPasteboard()))
}

fn contents(pasteboard: &NSPasteboard) -> Option<Contents> {
    let text = pasteboard.stringForType(&NSString::from_str("public.utf8-plain-text"));
    if let Some(text) = text.filter(|text| !text.is_empty()) {
        return Some(Contents {
            bytes: text.to_string().into_bytes(),
            extension: "txt",
        });
    }
    let data = |kind| pasteboard.dataForType(&NSString::from_str(kind));
    for (kind, extension) in [
        ("public.png", "png"),
        ("public.jpeg", "jpg"),
        ("public.heic", "heic"),
        ("com.adobe.pdf", "pdf"),
    ] {
        if let Some(data) = data(kind) {
            return Some(Contents {
                bytes: data.to_vec(),
                extension,
            });
        }
    }
    // Most apps offer only this one, which few others open.
    let tiff = data("public.tiff")?;
    let picture = NSBitmapImageRep::imageRepWithData(&tiff)?;
    // SAFETY: no properties, so none of a wrong type.
    let png = unsafe {
        picture
            .representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())?
    };
    Some(Contents {
        bytes: png.to_vec(),
        extension: "png",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_and_cut_marker_round_trip_on_a_private_pasteboard() {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::pasteboardWithUniqueName();
            for cut in [false, true] {
                let selection = FileClipboard {
                    paths: ["/tmp/é folder/A", "/tmp/B\nfile"]
                        .map(PathBuf::from)
                        .to_vec(),
                    cut,
                };
                write_files(&pasteboard, &selection).unwrap();
                assert_eq!(read_files(&pasteboard).unwrap(), selection);
            }
        });
    }

    #[test]
    fn pictures_and_text_that_are_not_files() {
        use objc2_foundation::NSData;
        /// One red pixel.
        const TIFF: &[u8] = &[
            0x4d, 0x4d, 0, 42, 0, 0, 0, 12, 255, 0, 0, 0, 0, 9, 1, 0, 0, 3, 0, 0, 0, 1, 0, 1, 0, 0,
            1, 1, 0, 3, 0, 0, 0, 1, 0, 1, 0, 0, 1, 2, 0, 3, 0, 0, 0, 3, 0, 0, 0, 126, 1, 3, 0, 3,
            0, 0, 0, 1, 0, 1, 0, 0, 1, 6, 0, 3, 0, 0, 0, 1, 0, 2, 0, 0, 1, 17, 0, 4, 0, 0, 0, 1, 0,
            0, 0, 8, 1, 21, 0, 3, 0, 0, 0, 1, 0, 3, 0, 0, 1, 22, 0, 3, 0, 0, 0, 1, 0, 1, 0, 0, 1,
            23, 0, 4, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 8, 0, 8, 0, 8,
        ];
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::pasteboardWithUniqueName();
            assert_eq!(contents(&pasteboard), None);
            pasteboard.clearContents();
            let kind = NSString::from_str("public.tiff");
            assert!(pasteboard.setData_forType(Some(&NSData::with_bytes(TIFF)), &kind));
            let picture = contents(&pasteboard).unwrap();
            assert_eq!(picture.extension, "png");
            assert!(picture.bytes.starts_with(b"\x89PNG"));
            let text = NSString::from_str("é 1\n2");
            let kind = NSString::from_str("public.utf8-plain-text");
            assert!(pasteboard.setString_forType(&text, &kind));
            let text = contents(&pasteboard).unwrap();
            assert!(text.is_text());
            assert_eq!(text.bytes, "é 1\n2".as_bytes());
        });
    }
}
