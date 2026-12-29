use crate::entry::{Destination, Entry, EntryContent, Kind};
use crate::error::Context;
use crate::platform;
use crate::questions::{Conflict, FileKind, FileState};
use crate::{Error, Result};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// The two bounded contents shown by an interactive conflict preview.
#[doc(hidden)]
pub type Comparison = (Vec<u8>, Vec<u8>);

/// Preserve the archive member when a comparison needs to consume it.
/// Everything that doesn't need a comparison uses the original reader.
pub(crate) struct Replay<'a> {
    original: &'a mut dyn EntryContent,
    staged: Option<File>,
}

impl<'a> Replay<'a> {
    pub(crate) fn new(original: &'a mut dyn EntryContent) -> Self {
        Self {
            original,
            staged: None,
        }
    }

    fn stage(&mut self, size: u64) -> Result<&mut File> {
        if self.staged.is_none() {
            let mut file =
                tempfile::tempfile().context("staging an archive member for comparison")?;
            if self.original.write_file(&mut file)? != size {
                return Err(Error::corrupt(
                    "incorrect member size while comparing files",
                ));
            }
            self.staged = Some(file);
        }
        let file = self.staged.as_mut().expect("a staged member");
        file.rewind()?;
        Ok(file)
    }

    pub(super) fn identical(&mut self, root: &Destination, conflict: &Conflict) -> Result<bool> {
        if !files(conflict) || conflict.existing.size != conflict.incoming.size {
            return Ok(false);
        }
        let Ok(mut existing) = root.open_for_comparison(&conflict.path) else {
            return Ok(false);
        };
        let Ok(before) = platform::file_metadata(&existing) else {
            return Ok(false);
        };
        let size = conflict.incoming.size;
        if before.len() != size {
            return Ok(false);
        }
        let staged = self.stage(size)?;
        let mut remaining = size;
        let mut a = [0; 64 * 1024];
        let mut b = [0; 64 * 1024];
        while remaining > 0 {
            crate::check_interrupt()?;
            let chunk = remaining.min(a.len() as u64) as usize;
            staged.read_exact(&mut a[..chunk])?;
            if existing.read_exact(&mut b[..chunk]).is_err() || a[..chunk] != b[..chunk] {
                return Ok(false);
            }
            remaining -= chunk as u64;
        }
        Ok(platform::file_metadata(&existing)
            .is_ok_and(|after| crate::entry::unchanged_file(&before, &after)))
    }

    pub(super) fn preview(
        &mut self,
        root: &Destination,
        conflict: &Conflict,
    ) -> Result<Option<Comparison>> {
        const LIMIT: u64 = 64 * 1024;
        if !files(conflict) || conflict.incoming.size > LIMIT || conflict.existing.size > LIMIT {
            return Ok(None);
        }
        let Ok(existing) = root.open_for_comparison(&conflict.path) else {
            return Ok(None);
        };
        let mut before = Vec::new();
        if existing.take(LIMIT + 1).read_to_end(&mut before).is_err() || before.len() as u64 > LIMIT
        {
            return Ok(None);
        }
        let mut incoming = Vec::new();
        self.stage(conflict.incoming.size)?
            .read_to_end(&mut incoming)?;
        Ok(Some((before, incoming)))
    }
}

fn files(conflict: &Conflict) -> bool {
    conflict.incoming.kind == FileKind::File && conflict.existing.kind == FileKind::File
}

impl Read for Replay<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.staged {
            Some(file) => file.read(buf),
            None => self.original.read(buf),
        }
    }
}

impl EntryContent for Replay<'_> {
    fn extras(&self) -> crate::entry::Extras {
        self.original.extras()
    }

    fn take_attributes(&mut self) -> crate::tarball::Pax {
        self.original.take_attributes()
    }

    fn extraction_digest(&self) -> Option<&crate::manifest::ExtractionDigest> {
        self.original.extraction_digest()
    }

    fn write_file_within(&mut self, output: &mut File, size: u64) -> io::Result<u64> {
        match &self.staged {
            None => self.original.write_file_within(output, size),
            // Staged whole already: refuse it before copying if it is too big.
            Some(file) if file.metadata()?.len() > size => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the member holds more bytes than its stated size",
            )),
            Some(_) => self.write_file(output),
        }
    }

    #[cfg(all(target_os = "macos", feature = "libarchive"))]
    fn take_macos_metadata(&mut self) -> Option<Vec<u8>> {
        self.original.take_macos_metadata()
    }

    fn write_file(&mut self, output: &mut File) -> io::Result<u64> {
        let Some(file) = &mut self.staged else {
            return self.original.write_file(output);
        };
        file.rewind()?;
        let metadata = file.metadata()?;
        #[cfg(unix)]
        if metadata.blocks().saturating_mul(512) >= metadata.len() {
            return crate::copy(file, output);
        }
        // A staged sparse member should not grow to its logical size on disk.
        let mut buffer = [0; 64 * 1024];
        let mut at = 0;
        while at < metadata.len() {
            crate::check_interrupt()?;
            let len = (metadata.len() - at).min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..len])?;
            if buffer[..len].iter().all(|&byte| byte == 0) {
                output.seek(SeekFrom::Current(len as i64))?;
            } else {
                output.write_all(&buffer[..len])?;
            }
            at += len as u64;
        }
        output.set_len(at)?;
        Ok(at)
    }
}

pub(super) fn file_state(entry: &Entry) -> FileState {
    FileState {
        kind: match entry.kind {
            Kind::File | Kind::Hardlink(_) => FileKind::File,
            Kind::Directory => FileKind::Directory,
            Kind::Symlink(_) => FileKind::Symlink,
            Kind::Unsupported => FileKind::Other,
        },
        size: entry.size,
        modified: entry.mtime.map(Into::into),
    }
}
