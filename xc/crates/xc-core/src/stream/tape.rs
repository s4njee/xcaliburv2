//! Reading and writing Linux tape drives, one tape file at a time.
//!
//! A tape holds files one after another, each ended by a filemark. A file consists of records, and a
//! drive reads and writes whole records only. [`Tape`] is an open drive, [`TapeWriter`] writes one
//! file in records of the size you choose, and [`TapeReader`] reads one back up to its filemark.
//!
//! Use the drive's non-rewinding device, such as `/dev/nst0`. The other one, `/dev/st0`, rewinds each
//! time it is closed, so the next file written would replace the first.
//!
//! **Writing anywhere on a tape gives up everything after that place.** To keep what a tape holds,
//! call [`Tape::go_to_end`] first.
//!
//! Drives are supported on Linux. Elsewhere [`Tape::open_read`] and [`Tape::open_write`] fail with
//! [`ErrorKind::Unsupported`]. Reads and writes stop when the job around them is cancelled
//! ([`cancel::scope`](crate::cancel::scope)), between two records.
//!
//! ```no_run
//! use std::io::{Read, Write};
//! use xc_core::stream::tape::{LastRecord, Tape};
//!
//! const RECORD: usize = 256 * 1024;
//! # fn main() -> std::io::Result<()> {
//! let mut tape = Tape::open_write("/dev/nst0".as_ref())?;
//! println!("fixed block size: {:?}", tape.block_size()?);
//! tape.go_to_end()?;
//! let file = tape.file_number()?;
//! let mut writer = tape.writer(RECORD)?;
//! writer.write_all(b"an archive")?;
//! let written = writer.finish(LastRecord::Pad)?;
//!
//! tape.close()?;
//!
//! // Compare what the tape holds.
//! let mut tape = Tape::open_read("/dev/nst0".as_ref())?;
//! tape.go_to_file(file)?;
//! let mut back = Vec::new();
//! tape.reader(RECORD)?.read_to_end(&mut back)?;
//! assert_eq!(back.len() as u64, written);
//! assert!(back.starts_with(b"an archive"));
//! tape.rewind()?;
//! tape.close()
//! # }
//! ```

use std::fs::File;
#[cfg(target_os = "linux")]
use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Read, Write};
#[cfg(target_os = "linux")]
use std::os::fd::IntoRawFd;
use std::path::Path;

/// An open tape drive.
///
/// Dropping it closes the drive without a word about errors; [`Tape::close`] reports them.
#[derive(Debug)]
pub struct Tape {
    file: File,
}

impl Tape {
    /// Open a drive for reading. The tape stays where it is.
    ///
    /// A path that is not a tape drive gives [`ErrorKind::InvalidInput`].
    pub fn open_read(path: &Path) -> io::Result<Self> {
        Self::open(path, false)
    }

    /// Open a drive for writing, and for reading back. The tape stays where it is, and nothing is
    /// written yet.
    ///
    /// A path that is not a tape drive gives [`ErrorKind::InvalidInput`]; no file is ever created.
    pub fn open_write(path: &Path) -> io::Result<Self> {
        Self::open(path, true)
    }

    #[cfg(target_os = "linux")]
    fn open(path: &Path, write: bool) -> io::Result<Self> {
        let not_a_drive = || {
            io::Error::new(
                ErrorKind::InvalidInput,
                format!("{} is not a tape drive", path.display()),
            )
        };
        // Opening a named pipe would wait, and some devices act on being opened.
        if !std::os::unix::fs::FileTypeExt::is_char_device(&std::fs::metadata(path)?.file_type()) {
            return Err(not_a_drive());
        }
        let file = OpenOptions::new().read(true).write(write).open(path)?;
        if !is_device(&file) {
            return Err(not_a_drive());
        }
        Ok(Self { file })
    }

    #[cfg(not(target_os = "linux"))]
    fn open(_: &Path, _: bool) -> io::Result<Self> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "tape drives are supported on Linux only",
        ))
    }

    /// The drive's fixed block size, or `None` if it takes records of any size. Records must be a
    /// multiple of it.
    pub fn block_size(&self) -> io::Result<Option<usize>> {
        Ok(match device::block_size(&self.file)? {
            0 => None,
            size => Some(size as usize),
        })
    }

    /// The number of the file the tape is at, counted from 0. Fails with
    /// [`ErrorKind::NotSeekable`] if the tape is inside a file, or if the drive does not know.
    pub fn file_number(&self) -> io::Result<u32> {
        // A drive that does not know says -1, which `file_start` refuses.
        device::file_start(&self.file).map(|number| number as u32)
    }

    /// Go to the start of the tape.
    pub fn rewind(&mut self) -> io::Result<()> {
        self.go_to_file(0)
    }

    /// Go to the start of a file, by its number. The tape is rewound first, and the drive has to
    /// confirm that it got there.
    pub fn go_to_file(&mut self, number: u32) -> io::Result<()> {
        let number = i32::try_from(number)
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "tape file number too large"))?;
        crate::check_interrupt()?;
        device::seek_file(&self.file, number)
    }

    /// Go behind the last file, where the next one can be written without replacing any.
    pub fn go_to_end(&mut self) -> io::Result<()> {
        crate::check_interrupt()?;
        device::end_of_data(&self.file)
    }

    /// Write one file, in records of `record_size` bytes.
    ///
    /// Everything from here to the end of the tape is given up as soon as the first record is
    /// written. A size that the drive cannot take gives [`ErrorKind::InvalidInput`]; the largest
    /// size depends on the drive and on the system.
    pub fn writer(&mut self, record_size: usize) -> io::Result<TapeWriter<'_>> {
        let block = self.check_record(record_size)?;
        Ok(TapeWriter {
            records: RecordWriter::new(&self.file, record_size)?,
            block,
        })
    }

    /// Read one file up to its filemark. `record_size` must be at least the size of the records on
    /// the tape; a larger one is fine.
    ///
    /// After the end was reached the tape is at the start of the next file, and a new reader reads
    /// that one.
    pub fn reader(&mut self, record_size: usize) -> io::Result<TapeReader<'_>> {
        self.check_record(record_size)?;
        let mut record = reserve(record_size)?;
        record.resize(record_size, 0);
        Ok(TapeReader {
            file: &self.file,
            record,
            next: 0,
            end: 0,
            state: State::Reading,
        })
    }

    /// Close the drive, and say if that failed.
    pub fn close(self) -> io::Result<()> {
        close(self.file)
    }

    fn check_record(&self, size: usize) -> io::Result<Option<usize>> {
        let block = self.block_size()?;
        check_record(size, block)?;
        Ok(block)
    }
}

fn check_record(size: usize, block: Option<usize>) -> io::Result<()> {
    if size == 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "a tape record cannot be empty",
        ));
    }
    match block {
        Some(block) if !size.is_multiple_of(block) => Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!(
                "a tape record of {size} bytes is not a multiple of the drive's block size, {block}"
            ),
        )),
        _ => Ok(()),
    }
}

/// What to do with a last record that is not full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastRecord {
    /// Fill it with zeros. A tar may end in zeros; most other formats may not.
    Pad,
    /// Write it as it is. A drive with a fixed block size takes it only if it is a multiple of that
    /// size, and otherwise [`TapeWriter::finish`] fails with [`ErrorKind::InvalidInput`].
    Short,
}

/// Writes one file on a tape. Made by [`Tape::writer`].
///
/// The file is complete once [`TapeWriter::finish`] has returned. If the writer is dropped before,
/// the system still puts a filemark behind the records already written when the drive is closed, so
/// the tape then holds a cut-off file that looks like any other.
///
/// The end of the tape gives [`ErrorKind::StorageFull`]. After any error the writer refuses more.
#[derive(Debug)]
pub struct TapeWriter<'a> {
    records: RecordWriter<&'a File>,
    block: Option<usize>,
}

impl TapeWriter<'_> {
    /// Write the last record and the filemark. Returns the size of the file on the tape, with any
    /// padding.
    pub fn finish(mut self, last: LastRecord) -> io::Result<u64> {
        if self.records.pending() != 0 {
            match last {
                LastRecord::Pad => self.records.pad()?,
                LastRecord::Short => {
                    check_record(self.records.pending(), self.block)?;
                    self.records.send()?;
                }
            }
        }
        self.records.usable()?;
        crate::check_interrupt()?;
        device::write_filemark(self.records.file)?;
        Ok(self.records.written)
    }
}

impl Write for TapeWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.records.write(data)
    }

    /// Does nothing: a record is written when it is full.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Reading,
    Filemark,
    Failed,
}

/// Reads one file on a tape, up to its filemark. Made by [`Tape::reader`].
///
/// Dropped before the end, it leaves the tape inside the file; [`Tape::go_to_file`] gets out.
#[derive(Debug)]
pub struct TapeReader<'a> {
    file: &'a File,
    record: Vec<u8>,
    next: usize,
    end: usize,
    state: State,
}

impl Read for TapeReader<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.next == self.end {
            match self.state {
                State::Reading => {}
                State::Filemark => return Ok(0),
                State::Failed => return Err(io::Error::other("reading the tape already failed")),
            }
            crate::check_interrupt()?;
            self.next = 0;
            self.end = 0;
            // Always ask for a whole record: what a smaller buffer has no room for would be lost.
            self.end = match self.file.read(&mut self.record) {
                Ok(size) => size,
                Err(error) if error.kind() == ErrorKind::Interrupted => return Err(error),
                Err(error) => {
                    self.state = State::Failed;
                    if error.raw_os_error() == Some(libc::ENOMEM) {
                        return Err(io::Error::new(
                            ErrorKind::InvalidInput,
                            format!(
                                "the tape has a record of more than {} bytes",
                                self.record.len()
                            ),
                        ));
                    }
                    return Err(error);
                }
            };
            if self.end == 0 {
                self.state = State::Filemark;
                return Ok(0);
            }
        }
        let size = output.len().min(self.end - self.next);
        output[..size].copy_from_slice(&self.record[self.next..self.next + size]);
        self.next += size;
        Ok(size)
    }
}

fn reserve(size: usize) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(size).map_err(io::Error::other)?;
    Ok(buffer)
}

// The items below are for `xct` only: outside the supported API (docs/api-stability.md).

/// Collects what is written into records of one size, and sends each with one write.
#[doc(hidden)]
#[derive(Debug)]
pub struct RecordWriter<W> {
    pub file: W,
    record: Vec<u8>,
    size: usize,
    pub written: u64,
    failed: bool,
}

#[doc(hidden)]
#[allow(missing_docs)]
impl<W: Write> RecordWriter<W> {
    pub fn new(file: W, record_size: usize) -> io::Result<Self> {
        Ok(Self {
            file,
            record: reserve(record_size)?,
            size: record_size,
            written: 0,
            failed: false,
        })
    }

    /// The bytes in the record that is not written yet.
    pub fn pending(&self) -> usize {
        self.record.len()
    }

    /// Fill the record with zeros and send it.
    pub fn pad(&mut self) -> io::Result<()> {
        self.record.resize(self.size, 0);
        self.send()
    }

    fn usable(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("tape write already failed"));
        }
        Ok(())
    }

    /// Send the record as it is.
    pub fn send(&mut self) -> io::Result<()> {
        self.usable()?;
        let written = loop {
            crate::check_interrupt()?;
            match self.file.write(&self.record) {
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                result => break result,
            }
        }
        .inspect_err(|_| self.failed = true)?;
        if written != self.record.len() {
            self.failed = true;
            return Err(io::Error::new(
                ErrorKind::WriteZero,
                "short tape record write",
            ));
        }
        self.written += written as u64;
        self.record.clear();
        Ok(())
    }
}

impl<W: Write> Write for RecordWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.usable()?;
        // A full record stays here if the job was cancelled before it was sent.
        if self.record.len() == self.size {
            self.send()?;
        }
        let size = data.len().min(self.size - self.record.len());
        self.record.extend_from_slice(&data[..size]);
        if self.record.len() == self.size {
            self.send()?;
        }
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        // Codec flushes are not tape record boundaries.
        Ok(())
    }
}

#[doc(hidden)]
pub fn is_device(file: &File) -> bool {
    device::is_device(file)
}

#[doc(hidden)]
pub fn close(file: File) -> io::Result<()> {
    // SAFETY: into_raw_fd gives up the owner, so this descriptor is closed once. Linux lets go of
    // the descriptor even when close reports EINTR.
    #[cfg(target_os = "linux")]
    if unsafe { libc::close(file.into_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(not(target_os = "linux"))]
    drop(file);
    Ok(())
}

#[doc(hidden)]
pub use device::{backspace_records, block_size, file_start, seek_file};

#[cfg(target_os = "linux")]
#[allow(missing_docs)]
mod device {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    // <linux/mtio.h> and <linux/major.h>
    #[repr(C)]
    struct Operation {
        op: libc::c_short,
        count: libc::c_int,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Status {
        kind: libc::c_long,
        residual: libc::c_long,
        drive: libc::c_long,
        general: libc::c_long,
        error: libc::c_long,
        file: libc::c_int,
        block: libc::c_int,
    }

    const SCSI_TAPE_MAJOR: libc::c_uint = 9;
    const FORWARD_FILES: libc::c_short = 1;
    const BACK_RECORDS: libc::c_short = 4;
    const FILEMARK: libc::c_short = 5;
    const REWIND: libc::c_short = 6;
    const END_OF_DATA: libc::c_short = 12;
    const BLOCK_SIZE: libc::c_long = 0xff_ffff;
    const AT_END_OF_DATA: libc::c_long = 0x0800_0000;

    fn status(file: &File) -> io::Result<Status> {
        let mut status = Status::default();
        // SAFETY: MTIOCGET fills one `Status`, which outlives the call; the descriptor is open.
        let result = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                libc::_IOR::<Status>(u32::from(b'm'), 2),
                &raw mut status,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(status)
    }

    fn operate(file: &File, op: libc::c_short, count: libc::c_int) -> io::Result<()> {
        let operation = Operation { op, count };
        // SAFETY: MTIOCTOP reads one `Operation`, which outlives the call; the descriptor is open.
        let result = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                libc::_IOW::<Operation>(u32::from(b'm'), 1),
                &raw const operation,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn is_device(file: &File) -> bool {
        file.metadata().is_ok_and(|meta| {
            meta.file_type().is_char_device()
                // The SCSI tape major also covers a drive that is empty or offline.
                && (libc::major(meta.rdev()) == SCSI_TAPE_MAJOR || status(file).is_ok())
        })
    }

    pub fn file_start(file: &File) -> io::Result<i32> {
        let status = status(file)?;
        // Behind the last file the driver knows the file but not the block, and says -1. It says that
        // after some errors too, but then not that this is the end.
        let at_end = status.block == -1 && status.general & AT_END_OF_DATA != 0;
        if status.file < 0 || !(status.block == 0 || at_end) {
            return Err(io::Error::from_raw_os_error(libc::ESPIPE));
        }
        Ok(status.file)
    }

    pub fn seek_file(file: &File, number: i32) -> io::Result<()> {
        operate(file, REWIND, 1)?;
        if number != 0 {
            operate(file, FORWARD_FILES, number)?;
        }
        if file_start(file)? != number {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        Ok(())
    }

    /// The fixed block size, or 0 if records can have any size.
    pub fn block_size(file: &File) -> io::Result<u32> {
        Ok((status(file)?.drive & BLOCK_SIZE) as u32)
    }

    // Do not retry a failed one: the drive may have moved by a part of the count.
    pub fn backspace_records(file: &File, count: i32) -> io::Result<()> {
        operate(file, BACK_RECORDS, count)
    }

    pub fn write_filemark(file: &File) -> io::Result<()> {
        operate(file, FILEMARK, 1)
    }

    pub fn end_of_data(file: &File) -> io::Result<()> {
        operate(file, END_OF_DATA, 1)
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(missing_docs)]
mod device {
    use super::*;

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::from_raw_os_error(libc::ENOTSUP))
    }

    pub fn is_device(_: &File) -> bool {
        false
    }

    pub fn file_start(_: &File) -> io::Result<i32> {
        unsupported()
    }

    pub fn seek_file(_: &File, _: i32) -> io::Result<()> {
        unsupported()
    }

    pub fn block_size(_: &File) -> io::Result<u32> {
        unsupported()
    }

    pub fn backspace_records(_: &File, _: i32) -> io::Result<()> {
        unsupported()
    }

    pub fn write_filemark(_: &File) -> io::Result<()> {
        unsupported()
    }

    pub fn end_of_data(_: &File) -> io::Result<()> {
        unsupported()
    }
}
