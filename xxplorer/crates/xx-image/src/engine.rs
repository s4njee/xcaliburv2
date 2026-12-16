//! The write engine (plan-imager.md §5): decode the image on one thread into a small pool of
//! aligned buffers, write them in order on the caller's thread, sync, then read the device
//! back and compare.
//!
//! The device is anything [`Device`]: in the app, the fd udisks2 hands over (opened with
//! `O_DIRECT`, so buffers are 4 KiB-aligned and the last one is padded to the device's block
//! size); in tests, a file or a fault-injecting stand-in.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use sha2::{Digest, Sha256};

use crate::detect::{Image, open_decoded};
use crate::sums::hex;

/// What the engine writes to and reads back from.
pub trait Device: Read + Write + Seek {
    /// Make everything written durable (`fsync`).
    fn sync(&mut self) -> io::Result<()>;
}

impl Device for std::fs::File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Bytes per write (spike I0: 16 MiB).
    pub block: usize,
    /// Buffer alignment and the size the last write is padded to (the device's logical block
    /// size under `O_DIRECT`; 1 for no padding).
    pub align: usize,
    pub verify: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            block: 16 << 20,
            align: 4096,
            verify: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Writing,
    Syncing,
    Verifying,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    /// Image bytes written (or read back) so far.
    pub done: u64,
    /// The image's size, when known (gzip and bzip2 don't say).
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Image bytes written (padding not counted).
    pub written: u64,
    /// SHA-256 of the image bytes written.
    pub sha256: String,
    /// Read back and matched.
    pub verified: bool,
}

#[derive(Debug)]
pub enum Error {
    /// Stopped by the user; the drive holds this much of the image and is unusable.
    Cancelled { written: u64 },
    /// The image couldn't be read or decompressed at this offset (of the decompressed data).
    Image { offset: u64, error: io::Error },
    /// Writing failed at this device offset.
    Write { offset: u64, error: io::Error },
    /// The image is larger than the device.
    TooLarge { written: u64 },
    /// Reading back failed at this offset.
    ReadBack { offset: u64, error: io::Error },
    /// The device returned different data from this offset (the start of the first bad block).
    Mismatch { offset: u64 },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Cancelled { .. } => write!(f, "Cancelled; the drive was only partly written"),
            Error::Image { offset, error } => {
                write!(f, "Couldn't read the image at {offset}: {error}")
            }
            Error::Write { offset, error } => {
                write!(f, "Writing to the drive failed at {offset}: {error}")
            }
            Error::TooLarge { written } => {
                write!(
                    f,
                    "The image is larger than the drive (filled at {written})"
                )
            }
            Error::ReadBack { offset, error } => {
                write!(f, "Reading the drive back failed at {offset}: {error}")
            }
            Error::Mismatch { offset } => {
                write!(f, "The drive returned different data at {offset}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// A buffer aligned for `O_DIRECT`.
pub struct Aligned {
    ptr: std::ptr::NonNull<u8>,
    len: usize,
    align: usize,
}

// SAFETY: the buffer is owned memory with no interior sharing.
unsafe impl Send for Aligned {}

impl Aligned {
    pub fn new(len: usize, align: usize) -> Self {
        let align = align.max(1).next_power_of_two();
        let layout = std::alloc::Layout::from_size_align(len.max(1), align).expect("layout");
        // SAFETY: non-zero size and a valid power-of-two alignment; freed in Drop.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        let ptr =
            std::ptr::NonNull::new(ptr).unwrap_or_else(|| std::alloc::handle_alloc_error(layout));
        Self { ptr, len, align }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` is valid for `len` bytes for the buffer's lifetime.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        let layout =
            std::alloc::Layout::from_size_align(self.len.max(1), self.align).expect("layout");
        // SAFETY: allocated in `new` with this layout.
        unsafe { std::alloc::dealloc(self.ptr.as_ptr(), layout) };
    }
}

enum Msg {
    Data(Aligned, usize),
    Failed(u64, io::Error),
}

/// Buffers in flight: one being decoded, one being written, two spare.
const POOL: usize = 4;

fn round_up(n: usize, align: usize) -> usize {
    n.div_ceil(align.max(1)) * align.max(1)
}

fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn is_full(e: &io::Error) -> bool {
    // ENOSPC at the end of a block device; a zero-length write likewise.
    e.raw_os_error() == Some(28) || e.kind() == io::ErrorKind::WriteZero
}

/// Write `image` to `device` from its start, then (with `verify`) read it back and compare.
pub fn write(
    image: &Image,
    device: &mut dyn Device,
    options: &Options,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Report, Error> {
    let path = image.path.clone();
    let format = image.format;
    let entry = image.entry;
    write_from(
        move || open_decoded(&path, format, entry),
        image.size,
        device,
        options,
        cancel,
        progress,
    )
}

/// Use the same write, sync and readback pipeline with a caller-supplied decoder.
/// The reader is created on the decoder thread, so it need not implement Send.
pub fn write_from<R: Read>(
    open: impl FnOnce() -> io::Result<R> + Send + 'static,
    total: Option<u64>,
    device: &mut dyn Device,
    options: &Options,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Report, Error> {
    let block = round_up(
        options.block.max(options.align.max(1)),
        options.align.max(1),
    );
    let (free_tx, free_rx) = mpsc::channel::<Aligned>();
    let (full_tx, full_rx) = mpsc::sync_channel::<Msg>(POOL);
    for _ in 0..POOL {
        let _ = free_tx.send(Aligned::new(block, options.align));
    }
    let decoder = std::thread::Builder::new()
        .name("xx-image-decode".into())
        .spawn(move || {
            let mut reader = match open() {
                Ok(reader) => reader,
                Err(error) => {
                    let _ = full_tx.send(Msg::Failed(0, error));
                    return;
                }
            };
            let mut offset = 0u64;
            while let Ok(mut buf) = free_rx.recv() {
                match read_full(&mut reader, &mut buf.bytes_mut()[..block]) {
                    Ok(0) => break,
                    Ok(n) => {
                        offset += n as u64;
                        let last = n < block;
                        if full_tx.send(Msg::Data(buf, n)).is_err() || last {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = full_tx.send(Msg::Failed(offset, e));
                        break;
                    }
                }
            }
        })
        .map_err(|error| Error::Image { offset: 0, error })?;

    let result = write_stream(
        device, &full_rx, &free_tx, block, options, total, cancel, progress,
    );
    // Stop the decoder whatever happened: it sees its channels close.
    drop(full_rx);
    drop(free_tx);
    let decoded = decoder.join();
    let (written, sha256, crcs) = result?;
    decoded.map_err(|_| Error::Image {
        offset: written,
        error: io::Error::other("image decoder panicked"),
    })?;

    progress(Progress {
        phase: Phase::Syncing,
        done: written,
        total,
    });
    device.sync().map_err(|error| Error::Write {
        offset: written,
        error,
    })?;

    if options.verify {
        verify(
            device, written, &sha256, &crcs, block, options, total, cancel, progress,
        )?;
    }
    Ok(Report {
        written,
        sha256,
        verified: options.verify,
    })
}

#[allow(clippy::too_many_arguments)]
fn write_stream(
    device: &mut dyn Device,
    full: &mpsc::Receiver<Msg>,
    free: &mpsc::Sender<Aligned>,
    block: usize,
    options: &Options,
    total: Option<u64>,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<(u64, String, Vec<u32>), Error> {
    device
        .seek(SeekFrom::Start(0))
        .map_err(|error| Error::Write { offset: 0, error })?;
    let mut hasher = Sha256::new();
    let mut crcs = Vec::new();
    let mut written = 0u64;
    while let Ok(msg) = full.recv() {
        let (mut buf, n) = match msg {
            Msg::Data(buf, n) => (buf, n),
            Msg::Failed(offset, error) => return Err(Error::Image { offset, error }),
        };
        if cancel.load(Ordering::Relaxed) {
            let _ = device.sync();
            return Err(Error::Cancelled { written });
        }
        let len = if n < block {
            round_up(n, options.align)
        } else {
            n
        };
        let data = buf.bytes_mut();
        data[n..len].fill(0); // the last block's padding: zeros, not stale bytes
        if let Err(error) = device.write_all(&data[..len]) {
            return Err(if is_full(&error) {
                Error::TooLarge { written }
            } else {
                Error::Write {
                    offset: written,
                    error,
                }
            });
        }
        hasher.update(&data[..n]);
        crcs.push(crc32fast::hash(&data[..n]));
        written += n as u64;
        progress(Progress {
            phase: Phase::Writing,
            done: written,
            total,
        });
        let _ = free.send(buf);
    }
    Ok((written, hex(&hasher.finalize()), crcs))
}

#[allow(clippy::too_many_arguments)]
fn verify(
    device: &mut dyn Device,
    written: u64,
    sha256: &str,
    crcs: &[u32],
    block: usize,
    options: &Options,
    total: Option<u64>,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<(), Error> {
    device
        .seek(SeekFrom::Start(0))
        .map_err(|error| Error::ReadBack { offset: 0, error })?;
    let mut buf = Aligned::new(block, options.align);
    let mut hasher = Sha256::new();
    let mut done = 0u64;
    for crc in crcs {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled { written });
        }
        let n = (written - done).min(block as u64) as usize;
        let len = round_up(n, options.align);
        let data = &mut buf.bytes_mut()[..len];
        device.read_exact(data).map_err(|error| Error::ReadBack {
            offset: done,
            error,
        })?;
        if crc32fast::hash(&data[..n]) != *crc {
            return Err(Error::Mismatch { offset: done });
        }
        hasher.update(&data[..n]);
        done += n as u64;
        progress(Progress {
            phase: Phase::Verifying,
            done,
            total,
        });
    }
    if hex(&hasher.finalize()) != sha256 {
        return Err(Error::Mismatch { offset: 0 });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::{Format, Kind, inspect};
    use std::io::Cursor;
    use std::path::Path;
    use std::sync::Mutex;

    /// A device in memory that can fail on cue.
    #[derive(Default)]
    struct Faulty {
        data: Cursor<Vec<u8>>,
        capacity: usize,
        /// Fail writes reaching this offset, with this errno.
        fail_at: Option<(u64, i32)>,
        /// Accept at most this many bytes per write call.
        short: Option<usize>,
        /// Flip a byte at this offset when it is read back.
        corrupt: Option<u64>,
        synced: bool,
    }

    impl Faulty {
        fn new(capacity: usize) -> Self {
            Self {
                capacity,
                ..Default::default()
            }
        }
    }

    impl Write for Faulty {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let pos = self.data.position();
            if let Some((at, errno)) = self.fail_at
                && pos + buf.len() as u64 > at
            {
                return Err(io::Error::from_raw_os_error(errno));
            }
            if pos as usize >= self.capacity {
                return Err(io::Error::from_raw_os_error(28)); // ENOSPC
            }
            let room = self.capacity - pos as usize;
            let n = buf.len().min(room).min(self.short.unwrap_or(usize::MAX));
            self.data.write(&buf[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Read for Faulty {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let pos = self.data.position();
            let n = self.data.read(buf)?;
            if let Some(at) = self.corrupt
                && at >= pos
                && at < pos + n as u64
            {
                buf[(at - pos) as usize] ^= 0xff;
            }
            Ok(n)
        }
    }

    impl Seek for Faulty {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.data.seek(pos)
        }
    }

    impl Device for Faulty {
        fn sync(&mut self) -> io::Result<()> {
            self.synced = true;
            Ok(())
        }
    }

    /// Image bytes that differ in every block, so a misplaced block is caught.
    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 4096) as u8).collect()
    }

    fn image_file(dir: &Path, name: &str, bytes: &[u8]) -> Image {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        inspect(&path).unwrap()
    }

    fn small() -> Options {
        Options {
            block: 64 * 1024,
            align: 4096,
            verify: true,
        }
    }

    fn no_progress() -> impl Fn(Progress) + Sync {
        |_| {}
    }

    #[test]
    fn writes_pads_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(300_000); // not a multiple of the block or of 4096
        let image = image_file(dir.path(), "x.img", &bytes);
        let mut dev = Faulty::new(1 << 20);
        let seen = Mutex::new(Vec::new());
        let report = write(
            &image,
            &mut dev,
            &small(),
            &AtomicBool::new(false),
            &|p: Progress| seen.lock().unwrap().push(p.phase),
        )
        .unwrap();
        assert_eq!(report.written, bytes.len() as u64);
        assert!(report.verified && dev.synced);
        let data = dev.data.into_inner();
        assert_eq!(&data[..bytes.len()], &bytes[..]);
        let padded = round_up(bytes.len(), 4096);
        assert_eq!(data.len(), padded, "the last block is padded to 4 KiB");
        assert!(data[bytes.len()..].iter().all(|&b| b == 0), "with zeros");
        let phases = seen.into_inner().unwrap();
        assert_eq!(phases.first(), Some(&Phase::Writing));
        assert!(phases.contains(&Phase::Syncing));
        assert_eq!(phases.last(), Some(&Phase::Verifying));
        assert_eq!(report.sha256, crate::sums::hex(&Sha256::digest(&bytes)));
    }

    #[test]
    fn compressed_images_write_their_decompressed_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(500_000);
        let mut xz = Vec::new();
        {
            let mut w =
                lzma_rust2::XzWriter::new(&mut xz, lzma_rust2::XzOptions::default()).unwrap();
            w.write_all(&bytes).unwrap();
            w.finish().unwrap();
        }
        let image = image_file(dir.path(), "x.img.xz", &xz);
        assert_eq!(image.format, Format::Xz);
        let mut dev = Faulty::new(1 << 20);
        let report = write(
            &image,
            &mut dev,
            &small(),
            &AtomicBool::new(false),
            &no_progress(),
        )
        .unwrap();
        assert_eq!(report.written, bytes.len() as u64);
        assert_eq!(&dev.data.into_inner()[..bytes.len()], &bytes[..]);
    }

    #[test]
    fn short_writes_are_finished() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(200_000);
        let image = image_file(dir.path(), "x.img", &bytes);
        let mut dev = Faulty::new(1 << 20);
        dev.short = Some(777);
        write(
            &image,
            &mut dev,
            &small(),
            &AtomicBool::new(false),
            &no_progress(),
        )
        .unwrap();
        assert_eq!(&dev.data.into_inner()[..bytes.len()], &bytes[..]);
    }

    #[test]
    fn write_errors_name_their_offset() {
        let dir = tempfile::tempdir().unwrap();
        let image = image_file(dir.path(), "x.img", &pattern(400_000));
        for errno in [5, 19] {
            // EIO, and ENODEV (the stick pulled out)
            let mut dev = Faulty::new(1 << 20);
            dev.fail_at = Some((200_000, errno));
            match write(
                &image,
                &mut dev,
                &small(),
                &AtomicBool::new(false),
                &no_progress(),
            ) {
                Err(Error::Write { offset, error }) => {
                    assert_eq!(offset, 196_608, "the start of the block that failed");
                    assert_eq!(error.raw_os_error(), Some(errno));
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn an_image_larger_than_the_drive_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let image = image_file(dir.path(), "x.img", &pattern(400_000));
        let mut dev = Faulty::new(256 * 1024);
        assert!(matches!(
            write(
                &image,
                &mut dev,
                &small(),
                &AtomicBool::new(false),
                &no_progress()
            ),
            Err(Error::TooLarge { written: 262_144 })
        ));
    }

    #[test]
    fn a_bad_read_back_names_the_block() {
        let dir = tempfile::tempdir().unwrap();
        let image = image_file(dir.path(), "x.img", &pattern(400_000));
        let mut dev = Faulty::new(1 << 20);
        dev.corrupt = Some(300_001);
        match write(
            &image,
            &mut dev,
            &small(),
            &AtomicBool::new(false),
            &no_progress(),
        ) {
            Err(Error::Mismatch { offset }) => assert_eq!(offset, 262_144),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn cancel_stops_writing_and_says_how_far_it_got() {
        let dir = tempfile::tempdir().unwrap();
        let image = image_file(dir.path(), "x.img", &pattern(1_000_000));
        let mut dev = Faulty::new(2 << 20);
        let cancel = AtomicBool::new(false);
        let result = write(&image, &mut dev, &small(), &cancel, &|p: Progress| {
            if p.done >= 196_608 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        match result {
            Err(Error::Cancelled { written }) => assert_eq!(written, 196_608),
            other => panic!("{other:?}"),
        }
        assert!(dev.synced, "what was written is synced before stopping");
    }

    #[test]
    fn a_damaged_image_stops_with_where() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(2_000_000);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&bytes).unwrap();
        let mut gz = gz.finish().unwrap();
        gz.truncate(gz.len() / 2);
        let image = image_file(dir.path(), "x.img.gz", &gz);
        let mut dev = Faulty::new(4 << 20);
        match write(
            &image,
            &mut dev,
            &small(),
            &AtomicBool::new(false),
            &no_progress(),
        ) {
            Err(Error::Image { offset, .. }) => assert!(offset > 0),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unpadded_writes_for_buffered_devices() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(10_001);
        let image = image_file(dir.path(), "x.iso", &bytes);
        assert!(matches!(image.kind, Kind::Unknown));
        let mut dev = Faulty::new(1 << 20);
        let options = Options {
            align: 1,
            ..small()
        };
        write(
            &image,
            &mut dev,
            &options,
            &AtomicBool::new(false),
            &no_progress(),
        )
        .unwrap();
        assert_eq!(dev.data.into_inner(), bytes, "no padding when unaligned");
    }

    #[test]
    fn writes_to_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = pattern(150_000);
        let image = image_file(dir.path(), "x.img", &bytes);
        let mut out = std::fs::File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.path().join("disk"))
            .unwrap();
        let report = write(
            &image,
            &mut out,
            &small(),
            &AtomicBool::new(false),
            &no_progress(),
        )
        .unwrap();
        assert!(report.verified);
        assert_eq!(
            &std::fs::read(dir.path().join("disk")).unwrap()[..bytes.len()],
            &bytes[..]
        );
    }
}
