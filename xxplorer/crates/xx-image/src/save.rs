//! The way back (plan-imager.md §13, I5): what is on a drive, saved to a file. The same
//! pipeline as a write, with the drive as the image and the file as the device.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::AtomicBool;

use crate::engine::{Device, Error, Options, Progress, Report, write_from};

/// Runs of zeros this long aren't written, where the filesystem has files with holes.
const HOLE: usize = 1 << 20;

/// The image being made. A drive is mostly empty, and what was never written on it reads as
/// zeros: those become holes, which take no space.
struct Sparse {
    file: File,
    at: u64,
}

impl Read for Sparse {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Seek for Sparse {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.at = self.file.seek(to)?;
        Ok(self.at)
    }
}

impl Write for Sparse {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for part in buf.chunks(HOLE) {
            if part.iter().all(|byte| *byte == 0) {
                self.file.seek_relative(part.len() as i64)?;
            } else {
                self.file.write_all(part)?;
            }
            self.at += part.len() as u64;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Device for Sparse {
    fn sync(&mut self) -> io::Result<()> {
        // It may end in a hole.
        self.file.set_len(self.at)?;
        self.file.sync_all()
    }
}

/// Copy the `size` bytes of `drive` to `file`, which is new and empty. In an [`Error::Image`]
/// it is the drive that couldn't be read, and in an [`Error::TooLarge`] the file's disk that is
/// full. `align` is the drive's block size.
pub fn save<R: Read + Send + 'static>(
    drive: R,
    size: u64,
    file: File,
    align: usize,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Report, Error> {
    let options = Options {
        align,
        verify: false,
        ..Options::default()
    };
    let report = write_from(
        move || Ok(drive.take(size)),
        Some(size),
        &mut Sparse { file, at: 0 },
        &options,
        cancel,
        progress,
    )?;
    if report.written < size {
        return Err(Error::Image {
            offset: report.written,
            error: io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the drive ended before its size",
            ),
        });
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    const SIZE: usize = (40 << 20) + 512;

    /// A drive with something at its start, in its middle and nothing after.
    fn drive() -> Vec<u8> {
        let mut data = vec![0u8; SIZE];
        data[..5000].fill(7);
        data[20 << 20] = 9;
        data
    }

    fn quiet(_: Progress) {}

    #[test]
    fn a_drive_is_saved_byte_for_byte_with_holes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.img");
        // What follows the drive's size isn't its own.
        let mut longer = drive();
        longer.extend([1; 512]);
        let file = File::create_new(&path).unwrap();
        let go = AtomicBool::new(false);
        let report = save(io::Cursor::new(longer), SIZE as u64, file, 512, &go, &quiet).unwrap();
        assert_eq!(report.written, SIZE as u64);
        assert!(std::fs::read(&path).unwrap() == drive());
        // Windows keeps holes only in files marked sparse, which this one isn't yet.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let taken = std::fs::metadata(&path).unwrap().blocks() * 512;
            assert!(taken < 24 << 20, "{taken} bytes on disk");
        }
    }

    #[test]
    fn a_drive_that_fails_or_ends_early_is_an_error() {
        struct Bad(u64);
        impl Read for Bad {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 >= 32 << 20 {
                    return Err(io::Error::from_raw_os_error(5));
                }
                buf.fill(1);
                self.0 += buf.len() as u64;
                Ok(buf.len())
            }
        }
        let go = AtomicBool::new(false);
        let file = || tempfile::tempfile().unwrap();
        let bad = save(Bad(0), 64 << 20, file(), 512, &go, &quiet).unwrap_err();
        assert!(
            matches!(bad, Error::Image { offset, .. } if offset == 32 << 20),
            "{bad}"
        );
        let half = io::Cursor::new(vec![1u8; 1000]);
        let short = save(half, 2000, file(), 1, &go, &quiet).unwrap_err();
        assert!(
            matches!(short, Error::Image { offset: 1000, .. }),
            "{short}"
        );
    }

    #[test]
    fn it_can_be_cancelled() {
        let stop = AtomicBool::new(false);
        let file = tempfile::tempfile().unwrap();
        let after_one = |_| stop.store(true, Ordering::Relaxed);
        let drive = io::Cursor::new(drive());
        let end = save(drive, SIZE as u64, file, 512, &stop, &after_one).unwrap_err();
        assert!(matches!(end, Error::Cancelled { .. }), "{end}");
    }
}
