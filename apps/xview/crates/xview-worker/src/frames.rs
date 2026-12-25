//! Animated GIF, PNG and WebP. One worker sends the frames of one pass and then exits. It waits on
//! the pipe while the viewer is showing the frames it has, so memory use doesn't grow with length.
use std::{
    fs::File,
    io::{BufReader, BufWriter, Seek, Write},
    path::Path,
};

use image::{
    AnimationDecoder, Frames, ImageDecoder, ImageFormat, codecs,
    metadata::{LoopCount, Orientation},
};
use xview_core::{MAX_EDGE, MAX_INPUT, check_dimensions, frames::Frame, image_edit::ImageEdit};

use crate::{Result, image_limits, transform};

pub struct Animation<'a> {
    pub frames: Frames<'a>,
    pub orientation: Orientation,
    /// How many times to play the frames. None repeats them forever.
    pub plays: Option<u32>,
}

/// None for a format or a file without animation. A single frame doesn't count as one.
pub fn open(input: &mut BufReader<File>, format: ImageFormat) -> Result<Option<Animation<'_>>> {
    if has_two_frames(input, format)? {
        start(input, format)
    } else {
        Ok(None)
    }
}

fn has_two_frames(input: &mut BufReader<File>, format: ImageFormat) -> Result<bool> {
    Ok(start(input, format)?.is_some_and(|animation| {
        let first = animation.frames.take(2);
        first.filter(std::result::Result::is_ok).count() == 2
    }))
}

fn start(input: &mut BufReader<File>, format: ImageFormat) -> Result<Option<Animation<'_>>> {
    input.rewind()?;
    Ok(match format {
        ImageFormat::Gif => {
            let mut decoder = codecs::gif::GifDecoder::new(input)?;
            decoder.set_limits(image_limits())?;
            let mut animation = animation(decoder)?;
            // GIF counts the repeats after the first time.
            animation.plays = animation.plays.map(|repeats| repeats.saturating_add(1));
            Some(animation)
        }
        ImageFormat::WebP => {
            let decoder = codecs::webp::WebPDecoder::new(input)?;
            if decoder.has_animation() {
                Some(animation(decoder)?)
            } else {
                None
            }
        }
        ImageFormat::Png => {
            let mut decoder = codecs::png::PngDecoder::with_limits(input, image_limits())?;
            if decoder.is_apng()? {
                let orientation = decoder.orientation()?;
                let (width, height) = decoder.dimensions();
                check_dimensions(width, height, MAX_EDGE)?;
                let decoder = decoder.apng()?;
                Some(Animation {
                    plays: plays(decoder.loop_count()),
                    orientation,
                    frames: decoder.into_frames(),
                })
            } else {
                None
            }
        }
        _ => None,
    })
}

fn animation<'a>(mut decoder: impl ImageDecoder + AnimationDecoder<'a>) -> Result<Animation<'a>> {
    let (width, height) = decoder.dimensions();
    check_dimensions(width, height, MAX_EDGE)?;
    Ok(Animation {
        orientation: decoder.orientation()?,
        plays: plays(decoder.loop_count()),
        frames: decoder.into_frames(),
    })
}

fn plays(count: LoopCount) -> Option<u32> {
    match count {
        LoopCount::Infinite => None,
        LoopCount::Finite(times) => Some(times.get()),
    }
}

/// Send the frames from `first` to the end of the animation.
pub fn stream(path: &Path, edit: ImageEdit, first: u32, out: impl Write) -> Result<()> {
    let (file, _) = crate::open_regular(path, MAX_INPUT)?;
    let mut input = BufReader::new(file);
    let format = image::ImageReader::new(&mut input)
        .with_guessed_format()?
        .format()
        .ok_or("Unsupported file type")?;
    let animation = start(&mut input, format)?.ok_or("This file has no animation")?;
    let mut out = BufWriter::with_capacity(1 << 20, out);
    for frame in animation.frames.skip(first as usize) {
        // A file cut short plays up to its last complete frame.
        let Ok(frame) = frame else { break };
        let (numerator, denominator) = frame.delay().numer_denom_ms();
        let image = transform(frame.into_buffer().into(), animation.orientation, edit)?;
        Frame {
            delay_ms: numerator / denominator.max(1),
            image,
        }
        .write(&mut out)?;
        out.flush()?;
    }
    Frame::write_end(&mut out, animation.plays)?;
    out.flush()?;
    Ok(())
}
