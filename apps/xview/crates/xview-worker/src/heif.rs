//! HEIC and AVIF through the system's libheif, loaded when a photo needs it. Distributions choose
//! which decoders to ship, so xview asks the library instead of assuming that a codec is there.
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
};

use image::RgbaImage;
use libloading::Library;
use xview_core::{MAX_EDGE, check_dimensions};

use crate::Result;

const HEVC: c_int = 1;
const AV1: c_int = 4;
const COLORSPACE_RGB: c_int = 1;
const CHROMA_INTERLEAVED_RGBA: c_int = 11;
const CHANNEL_INTERLEAVED: c_int = 10;
const MAX_IMAGES: usize = 10_000;

#[repr(C)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

impl HeifError {
    fn check(self) -> Result<()> {
        if self.code == 0 {
            return Ok(());
        }
        let detail = if self.message.is_null() {
            "unknown error".into()
        } else {
            // SAFETY: libheif documents the message as a C string that lives until its next call.
            unsafe { CStr::from_ptr(self.message) }.to_string_lossy()
        };
        Err(format!("Could not read this photo: {detail}").into())
    }
}

type Handle = *mut c_void;

/// The parts of libheif's stable C API that the viewer uses.
struct Api {
    init: Option<unsafe extern "C" fn(*const c_void) -> HeifError>,
    have_decoder: unsafe extern "C" fn(c_int) -> c_int,
    context_alloc: unsafe extern "C" fn() -> Handle,
    context_free: unsafe extern "C" fn(Handle),
    read: unsafe extern "C" fn(Handle, *const c_void, usize, *const c_void) -> HeifError,
    image_count: unsafe extern "C" fn(Handle) -> c_int,
    image_ids: unsafe extern "C" fn(Handle, *mut u32, c_int) -> c_int,
    primary_id: unsafe extern "C" fn(Handle, *mut u32) -> HeifError,
    image_handle: unsafe extern "C" fn(Handle, u32, *mut Handle) -> HeifError,
    handle_release: unsafe extern "C" fn(Handle),
    handle_width: unsafe extern "C" fn(Handle) -> c_int,
    handle_height: unsafe extern "C" fn(Handle) -> c_int,
    decode: unsafe extern "C" fn(Handle, *mut Handle, c_int, c_int, *const c_void) -> HeifError,
    image_release: unsafe extern "C" fn(Handle),
    image_width: unsafe extern "C" fn(Handle, c_int) -> c_int,
    image_height: unsafe extern "C" fn(Handle, c_int) -> c_int,
    plane: unsafe extern "C" fn(Handle, c_int, *mut c_int) -> *const u8,
    // Keeps the code behind the pointers above mapped.
    _library: Library,
}

impl Api {
    fn load() -> Result<Self> {
        // SAFETY: libheif's initializers have no requirements, and every signature here matches
        // its public headers, which keep these functions stable across the 1.x releases.
        unsafe {
            let library = Library::new("libheif.so.1").map_err(|_| {
                "HEIC and AVIF photos need libheif. Install your distribution's libheif package."
            })?;
            let api = Self {
                init: library.get(b"heif_init\0").ok().map(|f| *f),
                have_decoder: *library.get(b"heif_have_decoder_for_format\0")?,
                context_alloc: *library.get(b"heif_context_alloc\0")?,
                context_free: *library.get(b"heif_context_free\0")?,
                read: *library.get(b"heif_context_read_from_memory_without_copy\0")?,
                image_count: *library.get(b"heif_context_get_number_of_top_level_images\0")?,
                image_ids: *library.get(b"heif_context_get_list_of_top_level_image_IDs\0")?,
                primary_id: *library.get(b"heif_context_get_primary_image_ID\0")?,
                image_handle: *library.get(b"heif_context_get_image_handle\0")?,
                handle_release: *library.get(b"heif_image_handle_release\0")?,
                handle_width: *library.get(b"heif_image_handle_get_width\0")?,
                handle_height: *library.get(b"heif_image_handle_get_height\0")?,
                decode: *library.get(b"heif_decode_image\0")?,
                image_release: *library.get(b"heif_image_release\0")?,
                image_width: *library.get(b"heif_image_get_width\0")?,
                image_height: *library.get(b"heif_image_get_height\0")?,
                plane: *library.get(b"heif_image_get_plane_readonly\0")?,
                _library: library,
            };
            // Older releases load their decoder plugins without this call.
            if let Some(init) = api.init {
                init(ptr::null()).check()?;
            }
            Ok(api)
        }
    }

    fn decodes(&self, format: c_int) -> bool {
        // SAFETY: the function takes any format number.
        unsafe { (self.have_decoder)(format) != 0 }
    }
}

/// Runs its closure when dropped, so that every path releases the library's objects.
struct Release<F: FnMut()>(F);

impl<F: FnMut()> Drop for Release<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// Whether the photos' formats, HEIC and AVIF, can be decoded on this computer.
pub fn available() -> (bool, bool) {
    Api::load().map_or((false, false), |api| (api.decodes(HEVC), api.decodes(AV1)))
}

/// The still formats' brands, from the start of the file.
pub fn kind(head: &[u8]) -> Option<&'static str> {
    if head.get(4..8)? != b"ftyp" {
        return None;
    }
    match head.get(8..12)? {
        b"avif" | b"avis" => Some("AVIF"),
        b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" => Some("HEIC"),
        // A generic brand. The compatible brands after it say which codec to expect.
        b"mif1" | b"msf1" | b"miaf" => {
            let compatible = head.get(16..).unwrap_or_default();
            let is_avif = compatible.as_chunks::<4>().0.iter().any(|b| b == b"avif");
            Some(if is_avif { "AVIF" } else { "HEIC" })
        }
        _ => None,
    }
}

/// Decode one of the file's images, the primary one first, and say how many there are. libheif
/// applies the rotation and mirroring that the file asks for, so EXIF orientation doesn't apply.
pub fn decode(bytes: &[u8], kind: &str, view: u32) -> Result<(RgbaImage, u32)> {
    let api = Api::load()?;
    if !api.decodes(if kind == "AVIF" { AV1 } else { HEVC }) {
        return Err(format!(
            "The installed libheif cannot decode {kind} photos. Install its {} decoder.",
            if kind == "AVIF" { "AV1" } else { "HEVC" }
        )
        .into());
    }
    // SAFETY: the calls follow libheif's documented ownership rules. `bytes` outlives the context,
    // and each object is released once, after its last use.
    unsafe {
        let context = (api.context_alloc)();
        if context.is_null() {
            return Err("Not enough memory for this photo".into());
        }
        let _context = Release(|| (api.context_free)(context));
        (api.read)(context, bytes.as_ptr().cast(), bytes.len(), ptr::null()).check()?;

        let count = (api.image_count)(context).max(0) as usize;
        let mut ids = vec![0_u32; count.min(MAX_IMAGES)];
        let filled = (api.image_ids)(context, ids.as_mut_ptr(), ids.len() as c_int);
        ids.truncate(filled.max(0) as usize);
        let mut primary = 0;
        (api.primary_id)(context, &raw mut primary).check()?;
        ids.retain(|id| *id != primary);
        ids.insert(0, primary);
        let id = *ids
            .get(view as usize)
            .ok_or("This photo has no such image")?;

        let mut handle = ptr::null_mut();
        (api.image_handle)(context, id, &raw mut handle).check()?;
        let _handle = Release(|| (api.handle_release)(handle));
        // The declared size, to refuse a huge photo before decoding it.
        check_dimensions(
            u32::try_from((api.handle_width)(handle))?,
            u32::try_from((api.handle_height)(handle))?,
            MAX_EDGE,
        )?;

        let mut decoded = ptr::null_mut();
        (api.decode)(
            handle,
            &raw mut decoded,
            COLORSPACE_RGB,
            CHROMA_INTERLEAVED_RGBA,
            ptr::null(),
        )
        .check()?;
        let _decoded = Release(|| (api.image_release)(decoded));
        // The decoded plane can differ from the declared size. Only its own size is safe to read.
        let width = u32::try_from((api.image_width)(decoded, CHANNEL_INTERLEAVED))?;
        let height = u32::try_from((api.image_height)(decoded, CHANNEL_INTERLEAVED))?;
        check_dimensions(width, height, MAX_EDGE)?;
        let mut stride = 0;
        let plane = (api.plane)(decoded, CHANNEL_INTERLEAVED, &raw mut stride);
        let row = width as usize * 4;
        let stride = usize::try_from(stride)?;
        if plane.is_null() || stride < row {
            return Err("libheif returned an unexpected image".into());
        }
        let mut pixels = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            pixels.extend_from_slice(std::slice::from_raw_parts(plane.add(y * stride), row));
        }
        let image = RgbaImage::from_raw(width, height, pixels).ok_or("Invalid photo size")?;
        Ok((image, ids.len() as u32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brands_separate_photos_from_other_iso_media() {
        assert_eq!(kind(b"\0\0\0\x18ftypheic\0\0\0\0mif1heic"), Some("HEIC"));
        assert_eq!(kind(b"\0\0\0\x1cftypavif\0\0\0\0avifmif1"), Some("AVIF"));
        assert_eq!(kind(b"\0\0\0\x1cftypmif1\0\0\0\0mif1avif"), Some("AVIF"));
        assert_eq!(kind(b"\0\0\0\x1cftypmif1\0\0\0\0mif1heic"), Some("HEIC"));
        assert_eq!(kind(b"\0\0\0\x18ftypcrx \0\0\0\x01crx isom"), None);
        assert_eq!(kind(b"\0\0\0\x18ftypisom\0\0\x02\0isommp42"), None);
        assert_eq!(kind(b"\0\0\0\x18fty"), None);
    }
}
