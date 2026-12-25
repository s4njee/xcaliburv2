//! Animation frames on their way from the worker to the viewer.
use std::io::{self, Read, Write};

use image::RgbaImage;

use crate::{MAX_EDGE, check_dimensions};

pub struct Frame {
    pub delay_ms: u32,
    pub image: RgbaImage,
}

pub enum Message {
    Frame(Frame),
    /// The pass is over. The number says how many times to play the frames, None is forever.
    End {
        plays: Option<u32>,
    },
}

impl Frame {
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        for number in [self.delay_ms, self.image.width(), self.image.height()] {
            out.write_all(&number.to_le_bytes())?;
        }
        out.write_all(self.image.as_raw())
    }

    pub fn write_end(out: &mut impl Write, plays: Option<u32>) -> io::Result<()> {
        // No frame is zero pixels wide. The first number holds the count, where 0 is forever.
        for number in [plays.unwrap_or(0), 0, 0] {
            out.write_all(&number.to_le_bytes())?;
        }
        Ok(())
    }
}

impl Message {
    pub fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut numbers = [0; 3];
        for number in &mut numbers {
            let mut bytes = [0; 4];
            input.read_exact(&mut bytes)?;
            *number = u32::from_le_bytes(bytes);
        }
        let [first, width, height] = numbers;
        if (width, height) == (0, 0) {
            return Ok(Self::End {
                plays: (first > 0).then_some(first),
            });
        }
        check_dimensions(width, height, MAX_EDGE)?;
        Ok(Self::Frame(Frame {
            delay_ms: first,
            image: crate::read_bitmap(input, width, height)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_the_end_survive_the_pipe_and_a_cut_stream_does_not() {
        let image = RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let mut bytes = Vec::new();
        Frame {
            delay_ms: 40,
            image: image.clone(),
        }
        .write(&mut bytes)
        .unwrap();
        Frame::write_end(&mut bytes, Some(3)).unwrap();
        Frame::write_end(&mut bytes, None).unwrap();

        let mut input = bytes.as_slice();
        assert!(
            matches!(Message::read(&mut input), Ok(Message::Frame(f)) if f.delay_ms == 40 && f.image == image)
        );
        assert!(matches!(
            Message::read(&mut input),
            Ok(Message::End { plays: Some(3) })
        ));
        assert!(matches!(
            Message::read(&mut input),
            Ok(Message::End { plays: None })
        ));
        assert!(Message::read(&mut input).is_err());
        assert!(Message::read(&mut &bytes[..20]).is_err());
    }
}
