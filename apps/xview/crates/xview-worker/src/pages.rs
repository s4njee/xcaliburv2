//! Multi-page TIFF. The image codec reads the first page of a file, so to read another one the
//! file is presented to it with that page's directory as the first.
use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
};

use tiff::decoder::Decoder;
use xview_core::MAX_VIEWS;

use crate::Result;

/// The page's place in the file, and how many pages there are.
pub fn find(input: &mut BufReader<File>, page: u32) -> Result<(u64, u32)> {
    input.rewind()?;
    let mut decoder = Decoder::new(input)?;
    let mut count = 1;
    let mut found = decoder.ifd_pointer().filter(|_| page == 0);
    while decoder.more_images() && count < MAX_VIEWS {
        // Pages before a damaged one can still be read.
        if decoder.next_image().is_err() {
            break;
        }
        if count == page {
            found = decoder.ifd_pointer();
        }
        count += 1;
    }
    Ok((found.ok_or("This file has no such page")?.0, count))
}

pub struct Page {
    input: BufReader<File>,
    header: [u8; 16],
    /// The classic header has 8 bytes and BigTIFF's has 16.
    header_len: u64,
    position: u64,
}

impl Page {
    pub fn new(mut input: BufReader<File>, directory: u64) -> Result<Self> {
        input.rewind()?;
        let mut header = [0; 16];
        input.read_exact(&mut header[..8])?;
        let little = header[0] == b'I';
        let is_big = header[2..4].contains(&43);
        if is_big {
            input.read_exact(&mut header[8..])?;
            let at = if little {
                directory.to_le_bytes()
            } else {
                directory.to_be_bytes()
            };
            header[8..].copy_from_slice(&at);
        } else {
            let at = u32::try_from(directory)?;
            let at = if little {
                at.to_le_bytes()
            } else {
                at.to_be_bytes()
            };
            header[4..8].copy_from_slice(&at);
        }
        input.rewind()?;
        Ok(Self {
            input,
            header,
            header_len: if is_big { 16 } else { 8 },
            position: 0,
        })
    }
}

impl Read for Page {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.position < self.header_len {
            let mut rest = &self.header[self.position as usize..self.header_len as usize];
            let read = rest.read(buffer)?;
            self.position += read as u64;
            if self.position == self.header_len {
                self.input.seek(SeekFrom::Start(self.position))?;
            }
            return Ok(read);
        }
        let read = self.input.read(buffer)?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for Page {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            // The buffered reader keeps what it has read when the target is close.
            SeekFrom::Current(delta) if self.position >= self.header_len => {
                let target = self
                    .position
                    .checked_add_signed(delta)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                if target >= self.header_len {
                    self.input.seek_relative(delta)?;
                    self.position = target;
                    return Ok(target);
                }
                SeekFrom::Start(target)
            }
            SeekFrom::Current(delta) => SeekFrom::Start(
                self.position
                    .checked_add_signed(delta)
                    .ok_or(io::ErrorKind::InvalidInput)?,
            ),
            other => other,
        };
        self.position = self.input.seek(to)?;
        Ok(self.position)
    }
}
