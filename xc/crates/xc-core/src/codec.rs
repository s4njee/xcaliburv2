//! Byte-stream compression filters for tar archives: detection by
//! signature or file name, and the levels each takes.

use crate::ErrorKind;
use crate::error::{Result, fail};
use crate::resources::Frames;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;

pub(crate) mod blocks;
#[cfg(feature = "experimental-bzip3")]
mod bzip3;
mod estimate;
mod lz4;
pub(crate) mod ordered;
pub(crate) mod seekable;
pub use estimate::{Choice, Estimate, Throughput, calibrate, looks_incompressible};
pub(crate) use estimate::{estimate, fit};
#[doc(hidden)]
pub use seekable::ZstdSeekIndex;

const BZIP3_MAGIC: &[u8; 5] = b"BZ3v1";
pub(crate) const BZIP3_MAX_BLOCK_MIB: u32 = 511;
const BZIP3_DISABLED: &str = "bzip3 is experimental. Rebuild with --features experimental-bzip3";

#[derive(Clone, Copy, Default)]
pub(crate) struct ArchiveCompression {
    pub dictionary_bytes: Option<u32>,
    pub threads: Option<usize>,
}

/// A byte-stream compression filter around a tar archive.
///
/// What each takes in this build is [`Filter::levels`] and
/// [`Format::support`](crate::archive::Format::support).
///
/// # Example
///
/// ```
/// use std::io::Read;
/// use std::path::Path;
/// use xc_core::codec::Filter;
///
/// let filter = Filter::from_suffix(Path::new("log.gz")).unwrap();
/// assert_eq!(filter, Filter::Gzip);
/// assert!(filter.suffixes().contains(&".gz"));
/// filter.check_available()?;
/// assert!(filter.check_level(Some(9)).is_ok() && filter.check_level(Some(10)).is_err());
///
/// let compressed = zstd::encode_all(&b"text"[..], 3)?;
/// let mut text = String::new();
/// Filter::detect(&compressed).reader(&compressed[..])?.read_to_string(&mut text)?;
/// assert_eq!(text, "text");
/// # Ok::<(), xc_core::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
    /// No compression.
    None,
    /// gzip (`.gz`, `.tgz`).
    Gzip,
    /// bzip2 (`.bz2`, `.tbz2`, `.tbz`).
    Bzip2,
    /// bzip3 (`.bz3`, `.tbz3`). Experimental: only in builds with the
    /// `experimental-bzip3` feature.
    Bzip3,
    /// xz (`.xz`, `.txz`).
    Xz,
    /// Zstandard (`.zst`, `.zstd`, `.tzst`).
    Zstd,
    /// LZ4 (`.lz4`, `.tlz4`). It takes no level.
    Lz4,
}

/// Marks an error reading the compressed input, so that [`Decoded`] can tell
/// it from an error the decoder raised about the data.
#[derive(Debug)]
struct FromSource(io::Error);

impl fmt::Display for FromSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for FromSource {}

/// The compressed input of a decoder.
pub(crate) struct Source<R>(pub R);

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0
            .read(buf)
            .map_err(|error| io::Error::new(error.kind(), FromSource(error)))
    }
}

/// A decoder's output, with its errors sorted into input and data errors.
///
/// After an error each read fails with it again. What decoders do then differs: some go on with
/// other data, or report the end.
pub(crate) struct Decoded<D> {
    pub decoder: D,
    failed: Option<(io::ErrorKind, String)>,
}

impl<D: Read> Decoded<D> {
    pub(crate) fn new(decoder: D) -> Self {
        Self {
            decoder,
            failed: None,
        }
    }

    fn sorted(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.decoder.read(buf).map_err(|error| {
            if error
                .get_ref()
                .is_some_and(|inner| inner.is::<FromSource>())
            {
                let inner = error.into_inner().expect("checked above");
                return inner.downcast::<FromSource>().expect("checked above").0;
            }
            match error.kind() {
                io::ErrorKind::UnexpectedEof
                | io::ErrorKind::InvalidData
                | io::ErrorKind::Interrupted => error,
                _ => io::Error::new(io::ErrorKind::InvalidData, error),
            }
        })
    }
}

impl<D: Read> Read for Decoded<D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some((kind, message)) = &self.failed {
            return Err(io::Error::new(*kind, message.clone()));
        }
        self.sorted(buf).inspect_err(|error| {
            if error.kind() != io::ErrorKind::Interrupted {
                self.failed = Some((error.kind(), error.to_string()));
            }
        })
    }
}

/// A decoder of any filter, which can go to another thread when its input can.
pub(crate) enum Decoder<R: Read> {
    None(R),
    Gzip(flate2::read::MultiGzDecoder<R>),
    Bzip2(bzip2::read::MultiBzDecoder<R>),
    #[cfg(feature = "experimental-bzip3")]
    Bzip3(bzip3::Reader<R>),
    Xz(xz2::read::XzDecoder<R>),
    Zstd(zstd::stream::read::Decoder<'static, io::BufReader<R>>),
    Lz4(lz4::Reader<io::BufReader<R>>),
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::None(reader) => reader.read(buf),
            Self::Gzip(reader) => reader.read(buf),
            Self::Bzip2(reader) => reader.read(buf),
            #[cfg(feature = "experimental-bzip3")]
            Self::Bzip3(reader) => reader.read(buf),
            Self::Xz(reader) => reader.read(buf),
            Self::Zstd(reader) => reader.read(buf),
            Self::Lz4(reader) => reader.read(buf),
        }
    }
}

impl Filter {
    /// Compression codecs for raw streams, excluding uncompressed input.
    pub const STREAMS: [Self; 6] = [
        Self::Gzip,
        Self::Bzip2,
        Self::Bzip3,
        Self::Xz,
        Self::Zstd,
        Self::Lz4,
    ];

    /// The filter whose signature `prefix` starts with; [`Filter::None`]
    /// when none matches. Eight bytes are enough.
    pub fn detect(prefix: &[u8]) -> Self {
        if prefix.starts_with(b"\x1f\x8b") {
            Self::Gzip
        } else if prefix.starts_with(b"BZh") {
            Self::Bzip2
        } else if prefix.starts_with(BZIP3_MAGIC) {
            Self::Bzip3
        } else if prefix.starts_with(b"\xfd7zXZ\0") {
            Self::Xz
        } else if prefix.starts_with(b"\x28\xb5\x2f\xfd")
            || (prefix.len() >= 4
                && (prefix[0] & 0xf0) == 0x50
                && prefix[1..4] == [0x2a, 0x4d, 0x18])
        {
            Self::Zstd
        } else if prefix.starts_with(&lz4::MAGIC) || prefix.starts_with(&lz4::LEGACY) {
            Self::Lz4
        } else {
            Self::None
        }
    }

    /// The filter a file name's extension names, ignoring case; None when
    /// it names no compression.
    pub fn from_suffix(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        Self::STREAMS.into_iter().find(|filter| {
            filter
                .suffixes()
                .iter()
                .any(|suffix| name.ends_with(suffix))
        })
    }

    /// The output suffixes that select this stream codec, most common first.
    pub const fn suffixes(self) -> &'static [&'static str] {
        match self {
            Self::None => &[],
            Self::Gzip => &[".gz", ".tgz"],
            Self::Bzip2 => &[".bz2", ".tbz", ".tbz2"],
            Self::Bzip3 => &[".bz3", ".tbz3"],
            Self::Xz => &[".xz", ".txz"],
            Self::Zstd => &[".zst", ".zstd", ".tzst"],
            Self::Lz4 => &[".lz4", ".tlz4"],
        }
    }

    /// A reader of the decompressed stream. An error reading `reader` comes
    /// back unchanged; an error the decoder raises about the data is
    /// `InvalidData`, or `UnexpectedEof` when the stream ends early.
    pub fn reader<'a, R: Read + 'a>(self, reader: R) -> Result<Box<dyn Read + 'a>> {
        if self == Self::None {
            return Ok(Box::new(reader));
        }
        Ok(Box::new(Decoded::new(self.decoder(Source(reader))?)))
    }

    pub(crate) fn decoder<R: Read>(self, reader: R) -> Result<Decoder<R>> {
        Ok(match self {
            Self::None => Decoder::None(reader),
            Self::Gzip => Decoder::Gzip(flate2::read::MultiGzDecoder::new(reader)),
            Self::Bzip2 => Decoder::Bzip2(bzip2::read::MultiBzDecoder::new(reader)),
            Self::Bzip3 => {
                #[cfg(feature = "experimental-bzip3")]
                {
                    Decoder::Bzip3(bzip3::Reader::new(reader)?)
                }
                #[cfg(not(feature = "experimental-bzip3"))]
                fail!(ErrorKind::UnsupportedFormat, "{BZIP3_DISABLED}")
            }
            Self::Xz => {
                let stream = xz2::stream::Stream::new_stream_decoder(
                    crate::job::DECODER_MEMORY,
                    xz2::stream::CONCATENATED,
                )?;
                Decoder::Xz(xz2::read::XzDecoder::new_stream(reader, stream))
            }
            Self::Zstd => {
                let mut decoder = zstd::stream::read::Decoder::new(reader)?;
                decoder.window_log_max(LONG_WINDOW)?;
                Decoder::Zstd(decoder)
            }
            Self::Lz4 => Decoder::Lz4(lz4::Reader::new(io::BufReader::new(reader))),
        })
    }

    #[doc(hidden)]
    pub fn encode<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        payload: impl FnOnce(&mut dyn Write) -> Result<()>,
        finalizing: impl FnOnce(),
    ) -> Result<()> {
        if self == Self::Zstd {
            self.check_level(level)?;
            let level = level.unwrap_or(3);
            let plan = crate::resources::zstd_plan(level);
            let mut writer =
                seekable::Writer::new(output, level as i32, plan.frame_size, plan.threads)?;
            payload(&mut writer)?;
            finalizing();
            writer.finish_stream()?.flush()?;
            return Ok(());
        }
        let mut encoder = self.encoder(output, level)?;
        payload(&mut encoder)?;
        finalizing();
        encoder.finish()?.flush()?;
        Ok(())
    }

    /// [`encode`](Self::encode) for a whole tar archive. zstd is written
    /// in the seekable format: independent frames, compressed on several
    /// threads, then a seek table that lets a reader decode any member
    /// without the ones before it. Plain zstd decoders read it as one
    /// stream.
    #[doc(hidden)]
    pub fn encode_archive<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        payload: impl FnOnce(&mut dyn Write) -> Result<()>,
        finalizing: impl FnOnce(),
    ) -> Result<()> {
        self.encode_archive_with_index(output, level, payload, finalizing)?;
        Ok(())
    }

    /// Encode a tar archive and return its index when the filter is zstd.
    #[doc(hidden)]
    pub fn encode_archive_with_index<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        payload: impl FnOnce(&mut dyn Write) -> Result<()>,
        finalizing: impl FnOnce(),
    ) -> Result<Option<ZstdSeekIndex>> {
        self.encode_archive_with_plan(output, level, None, payload, finalizing)
    }

    /// Encode using a seekable zstd plan computed alongside other archive work.
    #[doc(hidden)]
    pub fn encode_archive_with_plan<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        plan: Option<crate::resources::Plan>,
        payload: impl FnOnce(&mut dyn Write) -> Result<()>,
        finalizing: impl FnOnce(),
    ) -> Result<Option<ZstdSeekIndex>> {
        if self != Self::Zstd {
            self.encode(output, level, payload, finalizing)?;
            return Ok(None);
        }
        self.check_level(level)?;
        let frames = crate::resources::get().frames;
        if matches!(frames, Frames::Whole | Frames::Long) {
            let mut encoder = if frames == Frames::Long {
                Encoder(Encoding::Zstd(long(output, level.unwrap_or(3))?))
            } else {
                self.encoder(output, level)?
            };
            payload(&mut encoder)?;
            finalizing();
            encoder.finish()?.flush()?;
            return Ok(None);
        }
        let level = level.unwrap_or(3);
        let plan = plan.unwrap_or_else(|| crate::resources::zstd_plan(level));
        let mut writer =
            seekable::Writer::new(output, level as i32, plan.frame_size, plan.threads)?;
        payload(&mut writer)?;
        finalizing();
        let (mut output, index) = writer.finish()?;
        output.flush()?;
        Ok(Some(index))
    }

    pub(crate) fn encode_archive_with<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        overrides: ArchiveCompression,
        payload: impl FnOnce(&mut dyn Write) -> Result<()>,
        finalizing: impl FnOnce(),
    ) -> Result<Option<ZstdSeekIndex>> {
        if let Some(bytes) = overrides.dictionary_bytes {
            let mut options = xz2::stream::LzmaOptions::new_preset(level.unwrap_or(6))?;
            options.dict_size(bytes);
            let mut filters = xz2::stream::Filters::new();
            filters.lzma2(&options);
            let stream =
                xz2::stream::Stream::new_stream_encoder(&filters, xz2::stream::Check::Crc64)?;
            let mut writer = xz2::write::XzEncoder::new_stream(output, stream);
            payload(&mut writer)?;
            finalizing();
            writer.finish()?.flush()?;
            return Ok(None);
        }
        if self != Self::Zstd {
            let mut encoder = self.encoder_on(output, level, overrides.threads)?;
            payload(&mut encoder)?;
            finalizing();
            encoder.finish()?.flush()?;
            return Ok(None);
        }
        let plan = overrides.threads.map(|threads| {
            let machine = crate::resources::detect();
            crate::resources::plan(
                level.unwrap_or(3),
                crate::resources::Resources {
                    threads: Some(threads.min(machine.processors).max(1)),
                    ..crate::resources::get()
                },
                machine,
            )
        });
        self.encode_archive_with_plan(output, level, plan, payload, finalizing)
    }

    /// Whether `level` is valid for this codec ([`Filter::levels`]). Does
    /// no I/O.
    pub fn check_level(self, level: Option<u32>) -> Result<()> {
        if let Some(level) = level
            && !self.levels().is_some_and(|levels| levels.contains(level))
        {
            fail!(
                ErrorKind::InvalidRequest,
                "invalid compression level {level} for {self:?}"
            );
        }
        Ok(())
    }

    /// Whether this build includes the codec.
    pub fn check_available(self) -> Result<()> {
        let support =
            crate::archive::Format::Tar(self).support_with(&crate::capabilities::Build::compiled());
        if !support.create.is_available() {
            fail!(ErrorKind::UnsupportedFormat, "{}", BZIP3_DISABLED);
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn encoder<W: Write>(self, output: W, level: Option<u32>) -> Result<Encoder<W>> {
        self.encoder_on(output, level, None)
    }

    /// An encoder on at most `threads`.
    fn encoder_on<W: Write>(
        self,
        output: W,
        level: Option<u32>,
        threads: Option<usize>,
    ) -> Result<Encoder<W>> {
        self.check_level(level)?;
        Ok(Encoder(match self {
            Self::None => Encoding::Plain(io::BufWriter::with_capacity(PLAIN_BUFFER, output)),
            Self::Gzip => {
                Encoding::Blocks(blocks::Writer::gzip(output, level.unwrap_or(6)).at_most(threads))
            }
            Self::Lz4 => Encoding::Blocks(blocks::Writer::lz4(output).at_most(threads)),
            // bzip2 takes level 0 as 1.
            Self::Bzip2 => Encoding::Blocks(
                blocks::Writer::bzip2(output, level.unwrap_or(6).max(1)).at_most(threads),
            ),
            Self::Bzip3 => {
                #[cfg(feature = "experimental-bzip3")]
                {
                    let block = level.unwrap_or(16);
                    bzip3::check_memory((block as usize) << 20)?;
                    Encoding::Blocks(blocks::Writer::bzip3(output, block).at_most(threads))
                }
                #[cfg(not(feature = "experimental-bzip3"))]
                fail!(ErrorKind::UnsupportedFormat, "{BZIP3_DISABLED}")
            }
            Self::Xz => {
                Encoding::Blocks(blocks::Writer::xz(output, level.unwrap_or(6)).at_most(threads))
            }
            Self::Zstd => {
                let mut encoder =
                    zstd::stream::write::Encoder::new(output, level.unwrap_or(3) as i32)?;
                encoder.include_checksum(true)?;
                Encoding::Zstd(encoder)
            }
        }))
    }
}

/// The window that zstd's own program and other readers accept without an option, as a power of 2.
const LONG_WINDOW: u32 = 27;

/// One stream with a window of 128 MiB. The result doesn't depend on the number of threads.
fn long<W: Write>(output: W, level: u32) -> Result<zstd::stream::write::Encoder<'static, W>> {
    let mut encoder = zstd::stream::write::Encoder::new(output, level as i32)?;
    encoder.include_checksum(true)?;
    encoder.window_log(LONG_WINDOW)?;
    encoder.long_distance_matching(true)?;
    // Each thread has a part of the input, what is before it, and its tables.
    let threads = crate::resources::threads_for(4 << LONG_WINDOW, 4 << LONG_WINDOW);
    encoder.multithread(threads as u32)?;
    Ok(encoder)
}

const PLAIN_BUFFER: usize = 128 << 10;

/// Compresses what is written to it.
#[doc(hidden)]
pub struct Encoder<W: Write>(Encoding<W>);

enum Encoding<W: Write> {
    /// Buffered, because the members of a tar are written in small pieces.
    Plain(io::BufWriter<W>),
    Blocks(blocks::Writer<W>),
    Zstd(zstd::stream::write::Encoder<'static, W>),
}

impl<W: Write> Encoder<W> {
    pub fn finish(self) -> io::Result<W> {
        match self.0 {
            Encoding::Plain(w) => w.into_inner().map_err(io::IntoInnerError::into_error),
            Encoding::Blocks(w) => w.finish(),
            Encoding::Zstd(w) => w.finish(),
        }
    }

    fn writer(&mut self) -> &mut dyn Write {
        match &mut self.0 {
            Encoding::Plain(w) => w,
            Encoding::Blocks(w) => w,
            Encoding::Zstd(w) => w,
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer().flush()
    }
}
