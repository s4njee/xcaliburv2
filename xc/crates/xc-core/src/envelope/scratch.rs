//! A temporary file for text that must not reach the disk in the clear.

use super::payload::{Key, Opener, Sealer};
use crate::error::{Error, ErrorKind, Result};
use age_core::format::FileKey;
use ring::rand::{SecureRandom, SystemRandom};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};

/// Encrypts what is written to it, under a key that only this value has.
pub(crate) struct Scratch {
    file: Sealer<BufWriter<File>>,
    key: Key,
    written: u64,
}

impl Scratch {
    pub(crate) fn new() -> Result<Self> {
        let mut filled = Ok(());
        let secret = FileKey::init_with_mut(|key| filled = SystemRandom::new().fill(key));
        filled.map_err(|_| Error::new(ErrorKind::Other, "the system has no random numbers"))?;
        let key = Key::new(&secret, &[]);
        Ok(Self {
            file: Sealer::new(key.clone(), BufWriter::new(tempfile::tempfile()?)),
            key,
            written: 0,
        })
    }

    /// What was written, and its length.
    pub(crate) fn finish(self) -> Result<(impl Read, u64)> {
        let mut file = self
            .file
            .finish()?
            .into_inner()
            .map_err(|error| error.into_error())?;
        file.rewind()?;
        Ok((Opener::new(self.key, BufReader::new(file)), self.written))
    }
}

impl Write for Scratch {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.file.write(buf)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
