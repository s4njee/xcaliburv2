//! xxplorer's ImageIO helper (MAC-Z5): converts one image with macOS's own codecs, for a Mac
//! without libvips. xxplorer runs it as a child process, like libvips, so a file that crashes a
//! decoder can't take the app down.
//!
//! ```text
//! xx-imageio --formats
//! xx-imageio --probe SRC
//! xx-imageio --in SRC --out DEST --format jpg|heic|avif|png|tiff [--quality 0.80]
//!            [--longest PX] [--exif] [--gps] [--xmp] [--thumbnail]
//! ```
//!
//! Pixels are turned upright, so the copy's orientation tag is always 1. Metadata is dropped
//! unless asked for: `--exif` keeps the camera's EXIF and TIFF tags, `--gps` the location,
//! `--xmp` the IPTC captions and keywords, `--thumbnail` an embedded preview. The colour profile
//! always stays. `--probe` prints the size, orientation and dates under the names `vipsheader`
//! uses. Exit status 0 means DEST was written; anything else is explained on stderr.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("xx-imageio: macOS's ImageIO is only on macOS");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Err(message) = mac::run(&args) {
        eprintln!("xx-imageio: {message}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{OsStr, OsString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{self, NonNull};

    /// The largest side, as `VIPS_MAX_COORD` is for libvips.
    const MAX_SIDE: i64 = 32_768;
    /// ImageIO holds the whole picture in memory, at 4 bytes or more a pixel. The largest
    /// cameras make 200 megapixels.
    const MAX_PIXELS: i64 = 500_000_000;

    type CFTypeRef = *const c_void;
    type CFIndex = isize;

    #[repr(C)]
    struct CallBacks([u8; 0]);

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: CallBacks;
        static kCFTypeDictionaryValueCallBacks: CallBacks;
        static kCFBooleanTrue: CFTypeRef;
        fn CFRelease(cf: CFTypeRef);
        fn CFStringCreateWithBytes(
            alloc: CFTypeRef,
            bytes: *const u8,
            len: CFIndex,
            encoding: u32,
            external: bool,
        ) -> CFTypeRef;
        fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: CFIndex, encoding: u32)
        -> bool;
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: CFTypeRef,
            bytes: *const u8,
            len: CFIndex,
            directory: bool,
        ) -> CFTypeRef;
        fn CFDictionaryCreateMutable(
            alloc: CFTypeRef,
            capacity: CFIndex,
            keys: *const CallBacks,
            values: *const CallBacks,
        ) -> CFTypeRef;
        fn CFDictionarySetValue(dict: CFTypeRef, key: CFTypeRef, value: CFTypeRef);
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        fn CFNumberCreate(alloc: CFTypeRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
        fn CFNumberGetValue(number: CFTypeRef, kind: CFIndex, value: *mut c_void) -> bool;
        fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> CFTypeRef;
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        static kCGImageSourceCreateThumbnailFromImageAlways: CFTypeRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFTypeRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFTypeRef;
        static kCGImageDestinationLossyCompressionQuality: CFTypeRef;
        static kCGImageDestinationEmbedThumbnail: CFTypeRef;
        static kCGImagePropertyPixelWidth: CFTypeRef;
        static kCGImagePropertyPixelHeight: CFTypeRef;
        static kCGImagePropertyOrientation: CFTypeRef;
        static kCGImagePropertyDPIWidth: CFTypeRef;
        static kCGImagePropertyDPIHeight: CFTypeRef;
        static kCGImagePropertyExifDictionary: CFTypeRef;
        static kCGImagePropertyExifAuxDictionary: CFTypeRef;
        static kCGImagePropertyExifDateTimeOriginal: CFTypeRef;
        static kCGImagePropertyExifDateTimeDigitized: CFTypeRef;
        static kCGImagePropertyTIFFDateTime: CFTypeRef;
        static kCGImagePropertyTIFFDictionary: CFTypeRef;
        static kCGImagePropertyTIFFOrientation: CFTypeRef;
        static kCGImagePropertyGPSDictionary: CFTypeRef;
        static kCGImagePropertyIPTCDictionary: CFTypeRef;
        fn CGImageSourceCreateWithURL(url: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
        fn CGImageSourceGetCount(source: CFTypeRef) -> usize;
        fn CGImageSourceCopyPropertiesAtIndex(
            source: CFTypeRef,
            index: usize,
            options: CFTypeRef,
        ) -> CFTypeRef;
        fn CGImageSourceCreateImageAtIndex(
            source: CFTypeRef,
            index: usize,
            options: CFTypeRef,
        ) -> CFTypeRef;
        fn CGImageSourceCreateThumbnailAtIndex(
            source: CFTypeRef,
            index: usize,
            options: CFTypeRef,
        ) -> CFTypeRef;
        fn CGImageDestinationCopyTypeIdentifiers() -> CFTypeRef;
        fn CGImageDestinationCreateWithURL(
            url: CFTypeRef,
            kind: CFTypeRef,
            count: usize,
            options: CFTypeRef,
        ) -> CFTypeRef;
        fn CGImageDestinationAddImage(dest: CFTypeRef, image: CFTypeRef, properties: CFTypeRef);
        fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;
    }

    const UTF8: u32 = 0x0800_0100;
    const NUMBER_I64: CFIndex = 4;
    const NUMBER_F64: CFIndex = 13;

    /// The formats xxplorer names by extension, and ImageIO by type identifier.
    const TYPES: [(&str, &str); 5] = [
        ("jpg", "public.jpeg"),
        ("heic", "public.heic"),
        ("avif", "public.avif"),
        ("png", "public.png"),
        ("tiff", "public.tiff"),
    ];

    /// An owned Core Foundation object, released on drop.
    struct Cf(NonNull<c_void>);

    impl Cf {
        fn new(object: CFTypeRef) -> Option<Self> {
            NonNull::new(object.cast_mut()).map(Self)
        }
        fn get(&self) -> CFTypeRef {
            self.0.as_ptr()
        }
    }

    impl Drop for Cf {
        fn drop(&mut self) {
            // SAFETY: Cf holds the one reference it was created with.
            unsafe { CFRelease(self.get()) }
        }
    }

    fn string(text: &str) -> Cf {
        // SAFETY: the bytes and length describe valid UTF-8.
        let s = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                text.as_ptr(),
                text.len() as CFIndex,
                UTF8,
                false,
            )
        };
        Cf::new(s).expect("a CFString of valid UTF-8")
    }

    fn url(path: &Path) -> Result<Cf, String> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: the bytes and length describe the path.
        let url = unsafe {
            CFURLCreateFromFileSystemRepresentation(
                ptr::null(),
                bytes.as_ptr(),
                bytes.len() as CFIndex,
                false,
            )
        };
        Cf::new(url).ok_or_else(|| format!("bad path {}", path.display()))
    }

    fn dictionary() -> Cf {
        // SAFETY: the standard CFType callbacks retain keys and values.
        let dict = unsafe {
            CFDictionaryCreateMutable(
                ptr::null(),
                0,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        };
        Cf::new(dict).expect("a mutable dictionary")
    }

    fn set(dict: &Cf, key: CFTypeRef, value: CFTypeRef) {
        // SAFETY: dict is mutable; key and value are live CF objects, retained by the dict.
        unsafe { CFDictionarySetValue(dict.get(), key, value) }
    }

    fn lookup(dict: &Cf, key: CFTypeRef) -> Option<CFTypeRef> {
        // SAFETY: dict and key are live; the value is borrowed from dict.
        let value = unsafe { CFDictionaryGetValue(dict.get(), key) };
        (!value.is_null()).then_some(value)
    }

    fn integer(value: i64) -> Cf {
        // SAFETY: value points to an i64, as NUMBER_I64 says.
        Cf::new(unsafe { CFNumberCreate(ptr::null(), NUMBER_I64, (&raw const value).cast()) })
            .expect("a CFNumber")
    }

    fn real(value: f64) -> Cf {
        // SAFETY: value points to an f64, as NUMBER_F64 says.
        Cf::new(unsafe { CFNumberCreate(ptr::null(), NUMBER_F64, (&raw const value).cast()) })
            .expect("a CFNumber")
    }

    fn integer_of(number: CFTypeRef) -> Option<i64> {
        let mut value = 0i64;
        // SAFETY: number is a live CFNumber; value has room for an i64.
        unsafe { CFNumberGetValue(number, NUMBER_I64, (&raw mut value).cast()) }.then_some(value)
    }

    struct Request {
        input: PathBuf,
        output: PathBuf,
        kind: &'static str,
        quality: Option<f64>,
        longest: Option<i64>,
        exif: bool,
        gps: bool,
        xmp: bool,
        thumbnail: bool,
    }

    pub fn run(args: &[OsString]) -> Result<(), String> {
        if args.len() == 1 && args[0] == "--formats" {
            formats();
            return Ok(());
        }
        if let [flag, path] = args
            && flag == "--probe"
        {
            return probe(Path::new(path));
        }
        convert(&parse(args)?)
    }

    fn text_of(string: CFTypeRef) -> Option<String> {
        let mut buf = [0 as c_char; 128];
        // SAFETY: string is a live CFString; buf has room for the C string.
        let ok =
            unsafe { CFStringGetCString(string, buf.as_mut_ptr(), buf.len() as CFIndex, UTF8) };
        // SAFETY: CFStringGetCString wrote a NUL-terminated string.
        ok.then(|| unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) })
            .map(|text| text.to_string_lossy().into_owned())
    }

    /// The first image's properties. Nothing is decoded.
    fn open(path: &Path) -> Result<(Cf, Cf), String> {
        let input = url(path)?;
        // SAFETY: input is a live CFURL; no options.
        let source = Cf::new(unsafe { CGImageSourceCreateWithURL(input.get(), ptr::null()) })
            .ok_or("macOS can't read this file")?;
        // SAFETY: source is live.
        if unsafe { CGImageSourceGetCount(source.get()) } == 0 {
            return Err("macOS can't read an image in this file".into());
        }
        // SAFETY: source is live and holds image 0.
        let properties =
            Cf::new(unsafe { CGImageSourceCopyPropertiesAtIndex(source.get(), 0, ptr::null()) })
                .ok_or("this image has no properties")?;
        Ok((source, properties))
    }

    fn probe(path: &Path) -> Result<(), String> {
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        let (_source, properties) = open(&cwd.join(path))?;
        // SAFETY: framework constants, live for the process; the dictionaries are borrowed from
        // `properties`, which outlives them.
        unsafe {
            for (name, key) in [
                ("width", kCGImagePropertyPixelWidth),
                ("height", kCGImagePropertyPixelHeight),
                ("orientation", kCGImagePropertyOrientation),
            ] {
                if let Some(number) = lookup(&properties, key).and_then(integer_of) {
                    println!("{name}: {number}");
                }
            }
            for (name, group, key) in [
                (
                    "exif-ifd2-DateTimeOriginal",
                    kCGImagePropertyExifDictionary,
                    kCGImagePropertyExifDateTimeOriginal,
                ),
                (
                    "exif-ifd2-DateTimeDigitized",
                    kCGImagePropertyExifDictionary,
                    kCGImagePropertyExifDateTimeDigitized,
                ),
                (
                    "exif-ifd0-DateTime",
                    kCGImagePropertyTIFFDictionary,
                    kCGImagePropertyTIFFDateTime,
                ),
            ] {
                if let Some(date) = lookup(&properties, group)
                    .and_then(|group| lookup_raw(group, key))
                    .and_then(text_of)
                {
                    println!("{name}: {date}");
                }
            }
        }
        Ok(())
    }

    fn formats() {
        // SAFETY: returns a new array of CFStrings, or null.
        let Some(list) = Cf::new(unsafe { CGImageDestinationCopyTypeIdentifiers() }) else {
            return;
        };
        // SAFETY: list is a live CFArray.
        let count = unsafe { CFArrayGetCount(list.get()) };
        for index in 0..count {
            // SAFETY: index is in range.
            let uti = text_of(unsafe { CFArrayGetValueAtIndex(list.get(), index) });
            if let Some((extension, _)) = TYPES.iter().find(|(_, t)| uti.as_deref() == Some(t)) {
                println!("{extension}");
            }
        }
    }

    fn parse(args: &[OsString]) -> Result<Request, String> {
        let mut args = args.iter();
        let mut input = None;
        let mut output = None;
        let mut kind = None;
        let mut request = Request {
            input: PathBuf::new(),
            output: PathBuf::new(),
            kind: "",
            quality: None,
            longest: None,
            exif: false,
            gps: false,
            xmp: false,
            thumbnail: false,
        };
        let value = |name: &str, args: &mut std::slice::Iter<OsString>| {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--in") => input = Some(PathBuf::from(value("--in", &mut args)?)),
                Some("--out") => output = Some(PathBuf::from(value("--out", &mut args)?)),
                Some("--format") => {
                    let name = value("--format", &mut args)?;
                    kind = TYPES
                        .iter()
                        .find(|(e, _)| OsStr::new(e) == name)
                        .map(|(_, t)| *t);
                    if kind.is_none() {
                        return Err(format!("can't write {}", name.to_string_lossy()));
                    }
                }
                Some("--quality") => {
                    let q = value("--quality", &mut args)?;
                    request.quality = q
                        .to_str()
                        .and_then(|q| q.parse().ok())
                        .filter(|q| (0.0..=1.0).contains(q));
                    if request.quality.is_none() {
                        return Err("--quality runs from 0 to 1".into());
                    }
                }
                Some("--longest") => {
                    let edge = value("--longest", &mut args)?;
                    request.longest = edge
                        .to_str()
                        .and_then(|e| e.parse().ok())
                        .filter(|&e| e > 0);
                    if request.longest.is_none() {
                        return Err("--longest takes a size in pixels".into());
                    }
                }
                Some("--exif") => request.exif = true,
                Some("--gps") => request.gps = true,
                Some("--xmp") => request.xmp = true,
                Some("--thumbnail") => request.thumbnail = true,
                _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
            }
        }
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        request.input = cwd.join(input.ok_or("--in is required")?);
        request.output = cwd.join(output.ok_or("--out is required")?);
        request.kind = kind.ok_or("--format is required")?;
        Ok(request)
    }

    fn convert(request: &Request) -> Result<(), String> {
        let (source, properties) = open(&request.input)?;
        // SAFETY (all `kCG…` and `kCF…` statics below): framework constants, live for the process.
        let (width, height, orientation) = unsafe {
            (
                lookup(&properties, kCGImagePropertyPixelWidth).and_then(integer_of),
                lookup(&properties, kCGImagePropertyPixelHeight).and_then(integer_of),
                lookup(&properties, kCGImagePropertyOrientation)
                    .and_then(integer_of)
                    .unwrap_or(1),
            )
        };
        let (width, height) = width.zip(height).ok_or("this image has no size")?;
        // Checked before anything is decoded: a small file can claim any size (CV-1201).
        if width.max(height) > MAX_SIDE || width.saturating_mul(height) > MAX_PIXELS {
            return Err(format!(
                "this image says it is {width} × {height} pixels, which is too large to convert"
            ));
        }
        let full = width.max(height);
        let image = if request.longest.is_none_or(|edge| edge >= full) && orientation == 1 {
            // Already upright and wanted whole: decode it as it is, keeping its depth.
            // SAFETY: source is live and holds image 0.
            Cf::new(unsafe { CGImageSourceCreateImageAtIndex(source.get(), 0, ptr::null()) })
        } else {
            let options = dictionary();
            let edge = integer(request.longest.unwrap_or(full).min(full));
            unsafe {
                set(
                    &options,
                    kCGImageSourceCreateThumbnailFromImageAlways,
                    kCFBooleanTrue,
                );
                set(
                    &options,
                    kCGImageSourceCreateThumbnailWithTransform,
                    kCFBooleanTrue,
                );
                set(&options, kCGImageSourceThumbnailMaxPixelSize, edge.get());
            }
            // SAFETY: source is live; options is a dictionary of the keys above.
            Cf::new(unsafe { CGImageSourceCreateThumbnailAtIndex(source.get(), 0, options.get()) })
        }
        .ok_or("macOS couldn't decode this image")?;

        let written = dictionary();
        let one = integer(1);
        let quality = request.quality.map(real);
        unsafe {
            set(&written, kCGImagePropertyOrientation, one.get());
            if let Some(quality) = &quality {
                set(
                    &written,
                    kCGImageDestinationLossyCompressionQuality,
                    quality.get(),
                );
            }
            if request.thumbnail {
                set(&written, kCGImageDestinationEmbedThumbnail, kCFBooleanTrue);
            }
            for key in [kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight] {
                if let Some(value) = lookup(&properties, key) {
                    set(&written, key, value);
                }
            }
            let mut kept = Vec::new();
            if request.exif {
                kept.extend([
                    kCGImagePropertyExifDictionary,
                    kCGImagePropertyExifAuxDictionary,
                ]);
            }
            if request.gps {
                kept.push(kCGImagePropertyGPSDictionary);
            }
            if request.xmp {
                kept.push(kCGImagePropertyIPTCDictionary);
            }
            for key in kept {
                if let Some(value) = lookup(&properties, key) {
                    set(&written, key, value);
                }
            }
            // TIFF tags hold the camera make and model; the pixels are upright now.
            let tiff = dictionary();
            set(&tiff, kCGImagePropertyTIFFOrientation, one.get());
            if request.exif
                && let Some(source_tiff) = lookup(&properties, kCGImagePropertyTIFFDictionary)
            {
                for key in tiff_keys(source_tiff) {
                    if key != kCGImagePropertyTIFFOrientation
                        && let Some(value) = lookup_raw(source_tiff, key)
                    {
                        set(&tiff, key, value);
                    }
                }
            }
            set(&written, kCGImagePropertyTIFFDictionary, tiff.get());
        }

        let output = url(&request.output)?;
        let kind = string(request.kind);
        // SAFETY: output and kind are live; one image, no options.
        let destination = Cf::new(unsafe {
            CGImageDestinationCreateWithURL(output.get(), kind.get(), 1, ptr::null())
        })
        .ok_or_else(|| format!("macOS can't write {}", request.kind))?;
        // SAFETY: destination, image and written are live.
        unsafe { CGImageDestinationAddImage(destination.get(), image.get(), written.get()) };
        // SAFETY: destination is live and has its one image.
        if unsafe { CGImageDestinationFinalize(destination.get()) } {
            Ok(())
        } else {
            Err(format!("macOS couldn't encode {}", request.kind))
        }
    }

    fn lookup_raw(dict: CFTypeRef, key: CFTypeRef) -> Option<CFTypeRef> {
        // SAFETY: dict and key are live; the value is borrowed from dict.
        let value = unsafe { CFDictionaryGetValue(dict, key) };
        (!value.is_null()).then_some(value)
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryGetCount(dict: CFTypeRef) -> CFIndex;
        fn CFDictionaryGetKeysAndValues(
            dict: CFTypeRef,
            keys: *mut CFTypeRef,
            values: *mut CFTypeRef,
        );
    }

    /// The keys of a borrowed dictionary.
    fn tiff_keys(dict: CFTypeRef) -> Vec<CFTypeRef> {
        // SAFETY: dict is a live CFDictionary; keys has room for every key.
        unsafe {
            let count = usize::try_from(CFDictionaryGetCount(dict)).unwrap_or(0);
            let mut keys = vec![ptr::null(); count];
            CFDictionaryGetKeysAndValues(dict, keys.as_mut_ptr(), ptr::null_mut());
            keys
        }
    }
}
