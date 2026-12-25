//! The image worker runs in a child process with its own resource limits.
#![cfg(target_os = "linux")]
use std::{
    error::Error,
    fs::File,
    io::{self, BufReader, Read, Seek},
    path::Path,
};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, metadata::Orientation};
use rustix::{
    fs::{Mode, OFlags},
    process::{Resource, Rlimit, setrlimit},
};
use xview_core::image_edit::ImageEdit;
use xview_core::{MAX_EDGE, MAX_INPUT, Overview, PREVIEW_EDGE, Preview, Views, check_dimensions};

mod frames;
mod heif;
mod pages;
mod pdf;
mod raw;
mod word;
pub use pdf::run_pdf;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The common formats fit in this much memory at the largest size that xview accepts.
const MEMORY: u64 = 768 << 20;
/// libheif and LibRaw keep more copies of a photo while they work.
const PHOTO_MEMORY: u64 = 1536 << 20;

fn limit_process(parent: u32, cpu_seconds: u64, memory: u64) -> Result<()> {
    use rustix::process::{Signal, getppid, set_parent_process_death_signal};
    set_parent_process_death_signal(Some(Signal::KILL))?;
    if getppid().map(|pid| pid.as_raw_pid() as u32) != Some(parent) {
        return Err("Worker lost its parent".into());
    }
    for (resource, limit) in [
        (Resource::As, memory),
        (Resource::Cpu, cpu_seconds),
        (Resource::Fsize, 272 << 20),
        (Resource::Core, 0),
    ] {
        setrlimit(
            resource,
            Rlimit {
                current: Some(limit),
                maximum: Some(limit),
            },
        )?;
    }
    Ok(())
}

/// Decode one image for the viewer. `view` chooses the page, or the frame of an animation.
pub fn run(path: &Path, edit: ImageEdit, view: u32, parent: u32) -> Result<()> {
    let (cpu_seconds, memory) = if needs_photo_library(path) {
        (30, PHOTO_MEMORY)
    } else {
        (8, MEMORY)
    };
    limit_process(parent, cpu_seconds, memory)?;
    load(path, edit, view)?.write(io::stdout().lock())?;
    Ok(())
}

/// Send an animation's frames from `first` on.
pub fn run_frames(path: &Path, edit: ImageEdit, first: u32, parent: u32) -> Result<()> {
    limit_process(parent, 180, MEMORY)?;
    frames::stream(path, edit, first, io::stdout().lock())
}

/// The MIME types that depend on libraries of this computer, for the desktop entry.
pub fn photo_mime_types() -> String {
    let (heic, avif) = heif::available();
    let mut types = String::new();
    if heic {
        types.push_str("image/heic;image/heif;");
    }
    if avif {
        types.push_str("image/avif;");
    }
    types.push_str(raw::mime_types());
    types
}

fn open_regular(path: &Path, max_bytes: u64) -> Result<(File, u64)> {
    // Hold an inode reference without opening devices or blocking on named pipes.
    let handle = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    use std::os::fd::AsRawFd;
    let descriptor = format!("/proc/self/fd/{}", handle.as_raw_fd());
    let metadata = std::fs::metadata(&descriptor)?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(format!(
            "Choose a regular file no larger than {} MiB",
            max_bytes >> 20
        )
        .into());
    }
    Ok((File::open(descriptor)?, metadata.len()))
}

/// Never unload a photo library. Its own threads can still be running its code when a decode is
/// over, and the worker is about to exit anyway.
fn keep_loaded(library: libloading::Library) -> &'static libloading::Library {
    Box::leak(Box::new(library))
}

/// The start of the file, enough to recognize the photo formats that image doesn't.
fn read_head(input: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(64);
    input.rewind()?;
    input.take(64).read_to_end(&mut head)?;
    input.rewind()?;
    Ok(head)
}

/// Decides how much memory and time to allow, before anything parses the file.
fn needs_photo_library(path: &Path) -> bool {
    raw::has_extension(path)
        || open_regular(path, MAX_INPUT)
            .ok()
            .and_then(|(mut file, _)| read_head(&mut file).ok())
            .is_some_and(|head| heif::kind(&head).is_some())
}

fn image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(512 << 20);
    limits
}

fn load(path: &Path, edit: ImageEdit, view: u32) -> Result<Preview> {
    let (file, file_bytes) = open_regular(path, MAX_INPUT)?;
    let mut input = BufReader::new(file);
    let head = read_head(&mut input)?;
    let format = match head.get(..4) {
        // BigTIFF, which image reads but doesn't recognize.
        Some(b"II+\0" | b"MM\0+") => Some(ImageFormat::Tiff),
        _ => image::guess_format(&head).ok(),
    };

    let (image, kind, views) = if let Some(kind) = heif::kind(&head) {
        let (image, count) = heif::decode(&read_all(input, file_bytes)?, kind, view)?;
        (
            transform(image.into(), Orientation::NoTransforms, edit)?,
            kind,
            Views::from_number(count),
        )
    } else if raw::has_extension(path) && matches!(format, None | Some(ImageFormat::Tiff)) {
        // Many cameras write RAW files that look like TIFF. Only the name tells them apart.
        let (image, kind) = raw::decode(&read_all(input, file_bytes)?)?;
        (
            transform(image.into(), Orientation::NoTransforms, edit)?,
            kind,
            Views::Single,
        )
    } else {
        decode_common(input, format.ok_or("Unsupported file type")?, edit, view)?
    };

    let scale = (PREVIEW_EDGE as f64 / image.width().max(image.height()) as f64).min(1.);
    let overview = image::imageops::thumbnail(
        &image,
        (f64::from(image.width()) * scale).round().max(1.) as u32,
        (f64::from(image.height()) * scale).round().max(1.) as u32,
    );
    Ok(Preview {
        overview: Overview {
            bitmap: overview,
            dimensions: image.dimensions(),
            kind: kind.into(),
            views,
            file_bytes,
        },
        image,
    })
}

fn read_all(input: BufReader<File>, length: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(length as usize);
    input.take(MAX_INPUT).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn decode_common(
    mut input: BufReader<File>,
    format: ImageFormat,
    edit: ImageEdit,
    view: u32,
) -> Result<(image::RgbaImage, &'static str, Views)> {
    let kind = match format {
        ImageFormat::Bmp => "BMP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Png => "PNG",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::WebP => "WebP",
        _ => return Err("Unsupported file type".into()),
    };
    if let Some(mut animation) = frames::open(&mut input, format)? {
        let frame = animation
            .frames
            .nth(view as usize)
            .ok_or("This animation has no such frame")??;
        let image = transform(frame.into_buffer().into(), animation.orientation, edit)?;
        return Ok((image, kind, Views::Animation));
    }
    if format == ImageFormat::Tiff {
        let (directory, count) = pages::find(&mut input, view)?;
        let page = BufReader::new(pages::Page::new(input, directory)?);
        return Ok((decode(page, format, edit)?, kind, Views::from_number(count)));
    }
    input.rewind()?;
    Ok((decode(input, format, edit)?, kind, Views::Single))
}

fn decode(
    input: impl io::BufRead + Seek,
    format: ImageFormat,
    edit: ImageEdit,
) -> Result<image::RgbaImage> {
    let mut reader = ImageReader::with_format(input, format);
    reader.limits(image_limits());
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, MAX_EDGE)?;
    let orientation = decoder.orientation()?;
    transform(DynamicImage::from_decoder(decoder)?, orientation, edit)
}

/// Turn the image the way its file asks for, then apply the user's crop and rotation.
fn transform(
    mut image: DynamicImage,
    orientation: Orientation,
    edit: ImageEdit,
) -> Result<image::RgbaImage> {
    image.apply_orientation(orientation);
    let [left, top, width, height] = edit
        .pixel_crop(image.width(), image.height())
        .ok_or("Invalid image crop or rotation")?;
    if [width, height] != [image.width(), image.height()] {
        image = image.crop_imm(left, top, width, height);
    }
    // Convert to RGBA after orientation and use an in-place 180° rotation when possible.
    let mut image = image.into_rgba8();
    match edit.rotation {
        0 => {}
        1 => image = image::imageops::rotate90(&image),
        2 => image::imageops::rotate180_in_place(&mut image),
        3 => image = image::imageops::rotate270(&image),
        _ => return Err("Invalid rotation".into()),
    }
    Ok(image)
}
