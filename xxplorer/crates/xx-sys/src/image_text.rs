//! Reading the text in a picture with Vision (MAC-Q7), which works on this Mac alone: nothing is
//! sent anywhere. Takes up to a second, so not for the main thread. macOS only.

use std::path::Path;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSRange, NSRect, NSString, NSURL};
use xx_core::image_text::{Page, Place, Word};

use crate::quick_look::Picture;

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

/// Vision is this unsure of things that aren't text.
const SURE: f32 = 0.3;
/// A picture that is read again is this long at most, in pixels.
const LARGEST: u32 = 4096;

/// The words in the picture at `path`; `None` if there are none, or it isn't a picture.
pub fn read(path: &Path) -> Option<Page> {
    autoreleasepool(|_| {
        let photo = crate::media::photo(path)?;
        let (w, h) = photo.size?;
        // From 5 on, a picture is stored on its side.
        let size = match photo.orientation {
            Some(5..) => (h, w),
            _ => (w, h),
        };
        let url = NSURL::from_file_path(path)?;
        let options = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: the messages and their types are VNImageRequestHandler's.
        let handler: Option<Retained<AnyObject>> = unsafe {
            msg_send![
                msg_send![class!(VNImageRequestHandler), alloc],
                initWithURL: &*url,
                options: &*options
            ]
        };
        let mut words = words_in(&*handler?);
        if words.is_empty() && photo.alpha {
            // Vision puts what is see-through on black, where black text is lost.
            let picture = crate::quick_look::picture(path, LARGEST)?;
            let data = NSData::from_vec(on_white(&picture));
            // SAFETY: as above.
            let handler: Option<Retained<AnyObject>> = unsafe {
                msg_send![
                    msg_send![class!(VNImageRequestHandler), alloc],
                    initWithData: &*data,
                    options: &*options
                ]
            };
            words = words_in(&*handler?);
        }
        (!words.is_empty()).then_some(Page { size, words })
    })
}

fn words_in(handler: &AnyObject) -> Vec<Word> {
    let mut all = Vec::new();
    // SAFETY: messages of Vision's classes with the types they have there.
    unsafe {
        let request: Retained<AnyObject> = msg_send![class!(VNRecognizeTextRequest), new];
        let () = msg_send![&*request, setRecognitionLevel: 0_isize];
        let () = msg_send![&*request, setUsesLanguageCorrection: true];
        let () = msg_send![&*request, setAutomaticallyDetectsLanguage: true];
        let requests = NSArray::from_retained_slice(std::slice::from_ref(&request));
        let done: Result<(), Retained<NSError>> =
            msg_send![handler, performRequests: &*requests, error: _];
        if done.is_err() {
            return all;
        }
        let found: Option<Retained<NSArray<AnyObject>>> = msg_send![&*request, results];
        let mut line = 0;
        for found in found.iter().flat_map(|found| found.iter()) {
            let best: Retained<NSArray<AnyObject>> = msg_send![&*found, topCandidates: 1_usize];
            let Some(best) = best.firstObject() else {
                continue;
            };
            let confidence: f32 = msg_send![&*best, confidence];
            if confidence < SURE {
                continue;
            }
            let string: Retained<NSString> = msg_send![&*best, string];
            let string = string.to_string();
            let before = all.len();
            for (at, text) in words(&string) {
                let range = NSRange::new(at, text.encode_utf16().count());
                let area: Result<Retained<AnyObject>, Retained<NSError>> =
                    msg_send![&*best, boundingBoxForRange: range, error: _];
                let area: NSRect = match &area {
                    Ok(area) => msg_send![&**area, boundingBox],
                    Err(_) => msg_send![&*found, boundingBox],
                };
                all.push(Word {
                    text: text.to_owned(),
                    line,
                    place: place(area),
                });
            }
            line += usize::from(all.len() > before);
        }
    }
    all
}

/// The picture on white paper, as a BMP: the one kind that is easy to write.
fn on_white(picture: &Picture) -> Vec<u8> {
    let (w, h) = (picture.width as i32, picture.height as i32);
    let mut file = b"BM".to_vec();
    for number in [54 + w * h * 4, 0, 54, 40, w, -h] {
        file.extend(number.to_le_bytes());
    }
    file.extend([1, 0, 32, 0]);
    file.extend([0; 24]);
    for pixel in picture.rgba.as_chunks::<4>().0 {
        let alpha = u32::from(pixel[3]);
        let mix = |colour: u8| ((u32::from(colour) * alpha + 255 * (255 - alpha)) / 255) as u8;
        file.extend([mix(pixel[2]), mix(pixel[1]), mix(pixel[0]), 255]);
    }
    file
}

/// Vision counts from the bottom.
fn place(area: NSRect) -> Place {
    Place {
        x: area.origin.x as f32,
        y: (1. - area.origin.y - area.size.height) as f32,
        w: area.size.width as f32,
        h: area.size.height as f32,
    }
}

/// The words of a line and where each starts, counted as the system does.
fn words(line: &str) -> Vec<(usize, &str)> {
    let start = |word: &str| word.as_ptr() as usize - line.as_ptr() as usize;
    line.split_whitespace()
        .map(|word| (line[..start(word)].encode_utf16().count(), word))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_start_where_the_system_says() {
        assert_eq!(words("😀 hé  you"), [(0, "😀"), (3, "hé"), (7, "you")]);
        assert!(words(" ").is_empty());
    }

    /// As a plain TIFF, which keeps what is see-through.
    fn see_through(picture: &Picture) -> Vec<u8> {
        let (w, h) = (picture.width, picture.height);
        let bytes = w * h * 4;
        let tags: [[u32; 4]; 11] = [
            [256, 4, 1, w],
            [257, 4, 1, h],
            [258, 3, 4, 8 + 2 + 11 * 12 + 4],
            [259, 3, 1, 1],
            [262, 3, 1, 2],
            [273, 4, 1, 8 + 2 + 11 * 12 + 4 + 8],
            [277, 3, 1, 4],
            [278, 4, 1, h],
            [279, 4, 1, bytes],
            [284, 3, 1, 1],
            [338, 3, 1, 2],
        ];
        let mut file = b"II*\0\x08\0\0\0\x0b\0".to_vec();
        for [tag, kind, count, value] in tags {
            file.extend((tag as u16).to_le_bytes());
            file.extend((kind as u16).to_le_bytes());
            file.extend(count.to_le_bytes());
            file.extend(value.to_le_bytes());
        }
        file.extend([0; 4]);
        file.extend([8, 0, 8, 0, 8, 0, 8, 0]);
        file.extend(&picture.rgba);
        file
    }

    #[test]
    fn a_picture_of_text_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let text = folder.path().join("a.rtf");
        let words = r"{\rtf1{\fonttbl\f0 Helvetica;}\f0\fs72 Hello world\par Second line}";
        std::fs::write(&text, words).unwrap();
        let picture = crate::quick_look::thumbnail(&text, 1024).expect("a picture");
        let file = folder.path().join("ü.bmp");
        std::fs::write(&file, on_white(&picture)).unwrap();
        let page = read(&file).expect("some text");
        assert_eq!(page.size, (picture.width, picture.height));
        assert_eq!(
            page.text((0, page.words.len() - 1)),
            "Hello world\nSecond line"
        );
        let (hello, world, second) = (&page.words[0], &page.words[1], &page.words[2]);
        assert!(hello.place.x < world.place.x, "{page:?}");
        assert!(hello.place.y < second.place.y, "{page:?}");
        assert!(read(&text).is_none(), "not a picture");
        // Black on nothing: what Vision takes for a black picture.
        let mut clear = picture;
        for pixel in clear.rgba.as_chunks_mut::<4>().0 {
            let ink = if pixel[3] == 255 {
                255 - pixel[0]
            } else {
                pixel[3]
            };
            *pixel = [0, 0, 0, ink];
        }
        let file = folder.path().join("clear.tiff");
        std::fs::write(&file, see_through(&clear)).unwrap();
        assert!(crate::media::photo(&file).unwrap().alpha);
        let page = read(&file).expect("the same text");
        assert_eq!(page.words[0].text, "Hello");
    }
}
