//! Camera RAW through the system's LibRaw, loaded when a photo needs it.
use std::{
    ffi::{CStr, OsStr, c_char, c_int, c_uint, c_void},
    io::Cursor,
    path::Path,
};

use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage, RgbaImage, metadata::Orientation};
use libloading::Library;
use tiff::{
    decoder::Decoder,
    tags::{IfdPointer, Tag},
};
use xview_core::{MAX_EDGE, check_dimensions};

use crate::{Result, image_limits};

/// The library's version number changes with each release series. The functions used here are the
/// same in all of these, from 0.20 on.
const LIBRARIES: [&str; 8] = [
    "libraw.so.24",
    "libraw.so.23",
    "libraw.so.22",
    "libraw.so.20",
    "libraw_r.so.24",
    "libraw_r.so.23",
    "libraw_r.so.22",
    "libraw_r.so.20",
];
const EXTENSIONS: [&str; 20] = [
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "iiq", "kdc", "mef", "mrw", "nef",
    "nrw", "orf", "pef", "raf", "rw2", "srw", "x3f",
];
const MIME_TYPES: &str = "image/x-adobe-dng;image/x-canon-cr2;image/x-canon-cr3;\
image/x-canon-crw;image/x-epson-erf;image/x-fuji-raf;image/x-kodak-dcr;image/x-kodak-kdc;\
image/x-minolta-mrw;image/x-nikon-nef;image/x-nikon-nrw;image/x-olympus-orf;\
image/x-panasonic-rw2;image/x-pentax-pef;image/x-samsung-srw;image/x-sigma-x3f;image/x-sony-arw;";

const JPEG: c_int = 1;
const BITMAP: c_int = 2;

/// `libraw_processed_image_t`. The pixels start at `data`.
#[repr(C)]
struct Processed {
    kind: c_int,
    height: u16,
    width: u16,
    colors: u16,
    bits: u16,
    data_size: c_uint,
    data: [u8; 1],
}

type Raw = *mut c_void;

/// The parts of LibRaw's C API that the viewer uses. It stays clear of the structure behind the
/// pointer, whose layout differs between releases.
struct Api {
    init: unsafe extern "C" fn(c_uint) -> Raw,
    close: unsafe extern "C" fn(Raw),
    open: unsafe extern "C" fn(Raw, *const c_void, usize) -> c_int,
    width: unsafe extern "C" fn(Raw) -> c_int,
    height: unsafe extern "C" fn(Raw) -> c_int,
    unpack: unsafe extern "C" fn(Raw) -> c_int,
    unpack_thumb: unsafe extern "C" fn(Raw) -> c_int,
    camera_balance: unsafe extern "C" fn(Raw, c_int) -> f32,
    set_balance: unsafe extern "C" fn(Raw, c_int, f32),
    set_gamma: unsafe extern "C" fn(Raw, c_int, f32),
    set_bits: unsafe extern "C" fn(Raw, c_int),
    process: unsafe extern "C" fn(Raw) -> c_int,
    make_image: unsafe extern "C" fn(Raw, *mut c_int) -> *mut Processed,
    make_thumb: unsafe extern "C" fn(Raw, *mut c_int) -> *mut Processed,
    free_image: unsafe extern "C" fn(*mut Processed),
    error_text: unsafe extern "C" fn(c_int) -> *const c_char,
    // Keeps the code behind the pointers above mapped.
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        // SAFETY: LibRaw's initializers have no requirements, and every signature here matches its
        // public header.
        unsafe {
            let library = LIBRARIES
                .iter()
                .find_map(|name| Library::new(name).ok())
                .ok_or(
                    "Camera RAW photos need LibRaw. Install your distribution's libraw package.",
                )?;
            Ok(Self {
                init: *library.get(b"libraw_init\0")?,
                close: *library.get(b"libraw_close\0")?,
                open: *library.get(b"libraw_open_buffer\0")?,
                width: *library.get(b"libraw_get_raw_width\0")?,
                height: *library.get(b"libraw_get_raw_height\0")?,
                unpack: *library.get(b"libraw_unpack\0")?,
                unpack_thumb: *library.get(b"libraw_unpack_thumb\0")?,
                camera_balance: *library.get(b"libraw_get_cam_mul\0")?,
                set_balance: *library.get(b"libraw_set_user_mul\0")?,
                set_gamma: *library.get(b"libraw_set_gamma\0")?,
                set_bits: *library.get(b"libraw_set_output_bps\0")?,
                process: *library.get(b"libraw_dcraw_process\0")?,
                make_image: *library.get(b"libraw_dcraw_make_mem_image\0")?,
                make_thumb: *library.get(b"libraw_dcraw_make_mem_thumb\0")?,
                free_image: *library.get(b"libraw_dcraw_clear_mem\0")?,
                error_text: *library.get(b"libraw_strerror\0")?,
                _library: library,
            })
        }
    }

    fn check(&self, code: c_int) -> Result<()> {
        if code == 0 {
            return Ok(());
        }
        // SAFETY: the function accepts any code and returns a static string.
        let text = unsafe { (self.error_text)(code) };
        let detail = if text.is_null() {
            "unknown error".into()
        } else {
            // SAFETY: as above.
            unsafe { CStr::from_ptr(text) }.to_string_lossy()
        };
        Err(format!("Could not read this RAW photo: {detail}").into())
    }

    fn open<'a>(&'a self, bytes: &'a [u8]) -> Result<Photo<'a>> {
        // SAFETY: the constructor takes option flags, and zero sets none.
        let raw = unsafe { (self.init)(0) };
        if raw.is_null() {
            return Err("Not enough memory for this photo".into());
        }
        let photo = Photo { api: self, raw };
        // SAFETY: `bytes` outlives the photo, which borrows it.
        self.check(unsafe { (self.open)(raw, bytes.as_ptr().cast(), bytes.len()) })?;
        Ok(photo)
    }
}

struct Photo<'a> {
    api: &'a Api,
    raw: Raw,
}

impl Drop for Photo<'_> {
    fn drop(&mut self) {
        // SAFETY: the photo owns `raw` and is not used again.
        unsafe { (self.api.close)(self.raw) }
    }
}

impl Photo<'_> {
    /// Develop the sensor's data with the camera's white balance, turned the way it was held.
    fn develop(&self) -> Result<RgbImage> {
        let api = self.api;
        // SAFETY: the calls follow LibRaw's documented order on a photo that is open.
        unsafe {
            check_dimensions(
                u32::try_from((api.width)(self.raw))?,
                u32::try_from((api.height)(self.raw))?,
                MAX_EDGE,
            )?;
            api.check((api.unpack)(self.raw))?;
            let balance = [0, 1, 2, 3].map(|n| (api.camera_balance)(self.raw, n));
            if balance[..3].iter().all(|n| n.is_finite() && *n > 0.) {
                for (n, value) in balance.into_iter().enumerate() {
                    (api.set_balance)(self.raw, n as c_int, value);
                }
            }
            // The sRGB curve.
            (api.set_gamma)(self.raw, 0, 1. / 2.4);
            (api.set_gamma)(self.raw, 1, 12.92);
            (api.set_bits)(self.raw, 8);
            api.check((api.process)(self.raw))?;
        }
        let (kind, [width, height, colors], pixels) = self.take(api.make_image)?;
        let expected = usize::from(width) * usize::from(height) * usize::from(colors);
        if kind != BITMAP || pixels.len() < expected {
            return Err("LibRaw returned an unexpected image".into());
        }
        let (width, height) = (u32::from(width), u32::from(height));
        match colors {
            1 => image::GrayImage::from_raw(width, height, pixels)
                .map(|gray| DynamicImage::ImageLuma8(gray).into_rgb8()),
            3 => RgbImage::from_raw(width, height, pixels),
            _ => None,
        }
        .ok_or_else(|| "LibRaw returned an unexpected image".into())
    }

    /// The preview that the camera stored in the file.
    fn preview(&self, orientation: Orientation) -> Result<RgbaImage> {
        // SAFETY: the photo is open.
        self.api
            .check(unsafe { (self.api.unpack_thumb)(self.raw) })?;
        let (kind, _, bytes) = self.take(self.api.make_thumb)?;
        if kind != JPEG {
            return Err("This RAW photo has no preview that xview can show".into());
        }
        decode_preview(&bytes, orientation)
    }

    /// Copy one of LibRaw's results: its kind, its width, height and colors, and its bytes.
    fn take(
        &self,
        make: unsafe extern "C" fn(Raw, *mut c_int) -> *mut Processed,
    ) -> Result<(c_int, [u16; 3], Vec<u8>)> {
        let mut code = 0;
        // SAFETY: the photo is open, and `code` outlives the call.
        let made = unsafe { make(self.raw, &raw mut code) };
        if made.is_null() {
            self.api.check(code)?;
            return Err("LibRaw returned no image".into());
        }
        // SAFETY: LibRaw allocated `data_size` bytes from `data` on, and frees them only below.
        unsafe {
            let head = &*made;
            let details = (head.kind, head.bits, [head.width, head.height, head.colors]);
            let bytes = std::slice::from_raw_parts(
                (&raw const (*made).data).cast(),
                head.data_size as usize,
            )
            .to_vec();
            (self.api.free_image)(made);
            let (kind, bits, size) = details;
            if kind == BITMAP && bits != 8 {
                return Err("LibRaw returned an unexpected image".into());
            }
            Ok((kind, size, bytes))
        }
    }
}

pub fn has_extension(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| EXTENSIONS.iter().any(|raw| ext.eq_ignore_ascii_case(raw)))
}

/// The types to register for, empty without LibRaw.
pub fn mime_types() -> &'static str {
    if Api::load().is_ok() { MIME_TYPES } else { "" }
}

/// Returns the photo and the name of what is shown. A photo that LibRaw can't develop, such as one
/// from a newer camera, still has the preview that the camera stored.
pub fn decode(bytes: &[u8]) -> Result<(RgbaImage, &'static str)> {
    let api = Api::load()?;
    match api.open(bytes).and_then(|photo| photo.develop()) {
        Ok(image) => Ok((DynamicImage::ImageRgb8(image).into_rgba8(), "RAW")),
        Err(error) => {
            let (orientation, stored) =
                read_container(bytes).unwrap_or((Orientation::NoTransforms, None));
            api.open(bytes)
                .and_then(|photo| photo.preview(orientation))
                .or_else(|_| decode_preview(stored.ok_or("No preview")?, orientation))
                .map(|image| (image, "RAW · Camera's preview"))
                .map_err(|_| error)
        }
    }
}

fn decode_preview(jpeg: &[u8], orientation: Orientation) -> Result<RgbaImage> {
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), image::ImageFormat::Jpeg);
    reader.limits(image_limits());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, MAX_EDGE)?;
    let own = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(if own == Orientation::NoTransforms {
        orientation
    } else {
        own
    });
    Ok(image.into_rgba8())
}

/// Most RAW formats are TIFF files. The first directory says how the camera was held, and in a DNG
/// it or the ones below it hold the previews. Returns the largest JPEG among them.
fn read_container(bytes: &[u8]) -> Option<(Orientation, Option<&[u8]>)> {
    let mut tiff = Decoder::new(Cursor::new(bytes)).ok()?;
    let orientation = tiff
        .find_tag_unsigned::<u8>(Tag::Orientation)
        .ok()?
        .and_then(Orientation::from_exif)
        .unwrap_or(Orientation::NoTransforms);
    let below = tiff.find_tag_unsigned_vec::<u64>(Tag::SubIfd).ok()?;
    let directories = tiff
        .ifd_pointer()
        .into_iter()
        .chain(below.into_iter().flatten().take(16).map(IfdPointer));
    let mut largest: Option<&[u8]> = None;
    for pointer in directories {
        let Ok(directory) = tiff.read_directory(pointer) else {
            continue;
        };
        let mut tags = tiff.read_directory_tags(&directory);
        let mut number = |tag| tags.find_tag_unsigned::<u64>(tag).ok().flatten();
        // Sensor data can be JPEG compressed too, but isn't YCbCr.
        if number(Tag::Compression) != Some(7) || number(Tag::PhotometricInterpretation) != Some(6)
        {
            continue;
        }
        let place = number(Tag::StripOffsets).zip(number(Tag::StripByteCounts));
        let jpeg = place.and_then(|(at, length)| {
            let at = usize::try_from(at).ok()?;
            bytes.get(at..at.checked_add(usize::try_from(length).ok()?)?)
        });
        if jpeg.map_or(0, <[u8]>::len) > largest.map_or(0, <[u8]>::len) {
            largest = jpeg;
        }
    }
    Some((orientation, largest))
}

// The layout that LibRaw documents, with the pixels right after the sizes.
const _: () = assert!(std::mem::offset_of!(Processed, data) == 16);
