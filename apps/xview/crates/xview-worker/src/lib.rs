//! The image worker runs in a child process with its own resource limits.
#![cfg(target_os = "linux")]
use std::{
    error::Error,
    fs::File,
    io::{self, BufReader, Seek},
    path::Path,
};

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs};
use rustix::{
    fs::{Mode, OFlags},
    process::{Resource, Rlimit, setrlimit},
};
use xview_core::image_edit::ImageEdit;
use xview_core::{MAX_EDGE, MAX_INPUT, Overview, PREVIEW_EDGE, Preview, check_dimensions};

mod pdf;
mod word;
pub use pdf::run_pdf;

fn limit_process(parent: u32, cpu_seconds: u64) -> Result<(), Box<dyn Error>> {
    use rustix::process::{Signal, getppid, set_parent_process_death_signal};
    set_parent_process_death_signal(Some(Signal::KILL))?;
    if getppid().map(|pid| pid.as_raw_pid() as u32) != Some(parent) {
        return Err("Worker lost its parent".into());
    }
    for (resource, limit) in [
        (Resource::As, 768 << 20),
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

pub fn run(path: &Path, edit: ImageEdit, parent: u32) -> Result<(), Box<dyn Error>> {
    limit_process(parent, 8)?;
    load(path, edit)?.write(io::stdout().lock())?;
    Ok(())
}

fn open_regular(path: &Path, max_bytes: u64) -> Result<(File, u64), Box<dyn Error>> {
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

fn load(path: &Path, edit: ImageEdit) -> Result<Preview, Box<dyn Error>> {
    let (file, file_bytes) = open_regular(path, MAX_INPUT)?;

    let mut input = BufReader::new(file);
    let probe = ImageReader::new(&mut input).with_guessed_format()?;
    let format = probe.format().ok_or("Unsupported file type")?;
    let kind = match format {
        ImageFormat::Bmp => "BMP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Png => "PNG",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::WebP => "WebP",
        _ => return Err("Unsupported file type".into()),
    };

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(512 << 20);

    let first_only = match format {
        // Always label GIF playback as first frame, including static GIFs.
        ImageFormat::Gif => true,
        ImageFormat::WebP => codecs::webp::WebPDecoder::new(&mut input)?.has_animation(),
        ImageFormat::Png => {
            codecs::png::PngDecoder::with_limits(&mut input, limits.clone())?.is_apng()?
        }
        ImageFormat::Tiff => tiff::decoder::Decoder::new(&mut input)?.more_images(),
        _ => false,
    };
    input.rewind()?;
    let mut reader = ImageReader::with_format(input, format);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, MAX_EDGE)?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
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
            first_only,
            file_bytes,
        },
        image,
    })
}
