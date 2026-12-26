//! An archive in parts, each of them a compressed tar.
//!
//! [`PartWriter`] starts a new part between two members when the current one is full. Each part is a
//! complete archive then: it can be read without the others, and damage to one doesn't reach them. A
//! part appears under its name only when it is finished.
//!
//! ```
//! use xc_core::codec::Filter;
//! use xc_core::stream::frame::FrameSettings;
//! use xc_core::stream::part::{FilePart, PartSettings, PartWriter};
//!
//! # fn main() -> xc_core::Result<()> {
//! let folder = tempfile::tempdir()?;
//! let settings = PartSettings::new(FrameSettings::new(Filter::Zstd), 1 << 20);
//! let mut parts = PartWriter::new(settings, |number| {
//!     FilePart::create(folder.path().join(format!("part-{number}.tar.zst")))
//! });
//! for number in 0..3 {
//!     parts.append_bytes(format!("file {number}"), &vec![b'x'; 600_000])?;
//! }
//! let parts = parts.finish()?;
//! assert_eq!(parts.len(), 3);
//! assert!(parts.iter().all(|part| part.sink.is_file()));
//! # Ok(())
//! # }
//! ```

use super::frame::{FrameSettings, FrameTable, FramedEncoder};
use super::meta::{MemberKind, MemberMeta};
use super::tap::Tap;
use super::tar::{MemberRecord, TarWriter, seek_to};
use super::walk::WalkItem;
use crate::error::{Error, Result};
use crate::tarball::volume::{self, Continuation};
use crate::tarball::{PaxOptions, Style, reader};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Where a part goes. Dropping it before [`commit`](Self::commit) has to undo everything.
///
/// # Example
///
/// ```
/// use std::io::{self, Write};
/// use xc_core::codec::Filter;
/// use xc_core::stream::frame::FrameSettings;
/// use xc_core::stream::part::{PartSettings, PartSink, PartWriter};
///
/// /// A part that would go to a server.
/// #[derive(Default)]
/// struct Upload(Vec<u8>);
///
/// impl Write for Upload {
///     fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
///         self.0.write(bytes)
///     }
///     fn flush(&mut self) -> io::Result<()> {
///         Ok(())
///     }
/// }
///
/// impl PartSink for Upload {
///     type Done = usize;
///     fn commit(self) -> io::Result<usize> {
///         // Only now does the server show it.
///         Ok(self.0.len())
///     }
/// }
///
/// # fn main() -> xc_core::Result<()> {
/// let settings = PartSettings::new(FrameSettings::new(Filter::Zstd), 1 << 20);
/// let mut parts = PartWriter::new(settings, |_| Ok(Upload::default()));
/// parts.append_bytes("a.txt", b"text")?;
/// let parts = parts.finish()?;
/// assert_eq!(parts[0].sink as u64, parts[0].compressed_size);
/// # Ok(())
/// # }
/// ```
pub trait PartSink: Write {
    /// What a finished part leaves, such as its name.
    type Done;

    /// Everything was written: make the part last, and visible.
    fn commit(self) -> io::Result<Self::Done>;
}

/// For parts in memory.
impl PartSink for Vec<u8> {
    type Done = Self;

    fn commit(self) -> io::Result<Self> {
        Ok(self)
    }
}

/// A part that is a file. It has a temporary name in the same folder until it is finished and on the
/// disk, and never replaces a file.
#[derive(Debug)]
pub struct FilePart {
    path: PathBuf,
    file: BufWriter<tempfile::NamedTempFile>,
}

impl FilePart {
    /// A part that will be at `path`.
    pub fn create(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let file = BufWriter::new(crate::stage_output(&path, None)?);
        Ok(Self { path, file })
    }
}

impl Write for FilePart {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl PartSink for FilePart {
    type Done = PathBuf;

    fn commit(self) -> io::Result<PathBuf> {
        let file = self
            .file
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&self.path)?;
        // The name has to last too.
        File::open(crate::parent_of(&self.path))?.sync_all()?;
        Ok(self.path)
    }
}

/// How [`PartWriter`] divides an archive.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct PartSettings {
    /// How each part is compressed.
    pub frames: FrameSettings,
    /// How large a part may become, in bytes of uncompressed tar with the [trailer](PartWriter::trailer)
    /// apart. A member that is larger gets a part of its own.
    pub target: u64,
    /// Start a new part when the current one has this many compressed bytes. Frames that are still being
    /// compressed don't count yet, so where parts end depends on the machine.
    pub compressed_target: Option<u64>,
    /// Divide a file that is larger than a part among several. Those parts are then volumes of one
    /// archive, as `tar -cM` makes: `tar -xM` reads the decompressed parts one after the other, but a
    /// part that ends inside a file is not an archive by itself, and has no trailer. Files with holes
    /// are not divided.
    pub split: bool,
}

impl PartSettings {
    /// Parts of up to `target` uncompressed bytes, compressed as `frames` says.
    pub fn new(frames: FrameSettings, target: u64) -> Self {
        Self {
            frames,
            target,
            compressed_target: None,
            split: false,
        }
    }
}

/// One of the pieces of a file that was divided.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Segment {
    /// The number of its part.
    pub part: u64,
    /// Where its headers start, in that part's uncompressed tar.
    pub offset: u64,
    /// Where its contents start there.
    pub data_offset: u64,
    /// Which bytes of the file it has.
    pub contents: Range<u64>,
}

/// A member that was written to a part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PartRecord {
    /// The number of the part where it starts.
    pub part: u64,
    /// The member. Its offsets count from the start of that part's uncompressed tar.
    pub member: MemberRecord,
    /// All pieces of a file that was divided, in order. Empty for a member that is whole. See
    /// [`SpannedReader`].
    pub segments: Vec<Segment>,
}

/// A part that is about to be finished.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct PartSummary {
    /// Its number, from 0.
    pub number: u64,
    /// How many members were started in it.
    pub members: u64,
    /// The bytes of its tar so far.
    pub size: u64,
}

/// A part that is finished.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct FinishedPart<D> {
    /// Its number, from 0.
    pub number: u64,
    /// What its sink left.
    pub sink: D,
    /// Its members, without trailers.
    pub members: u64,
    /// The bytes of its uncompressed tar.
    pub size: u64,
    /// Its bytes in the sink.
    pub compressed_size: u64,
    /// Where its frames are.
    pub table: FrameTable,
    /// Whether it is an archive by itself. False if a file goes on in the next part or started in the
    /// one before.
    pub complete: bool,
}

/// Counts what a sink gets.
struct Counted<S> {
    inner: S,
    bytes: Arc<AtomicU64>,
}

impl<S: Write> Write for Counted<S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(bytes)?;
        self.bytes.fetch_add(written as u64, Ordering::Relaxed);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct Current<S: Write> {
    encoder: FramedEncoder<Counted<S>>,
    /// The bytes in the sink.
    compressed: Arc<AtomicU64>,
    members: u64,
    /// Whether the file before goes on here.
    continued: bool,
}

/// The contents that are being written, if they may be divided.
struct Body {
    name: PathBuf,
    size: u64,
    written: u64,
    segments: Vec<Segment>,
    /// Which volume of the archive it is in, from 1.
    volume: u64,
}

type Open<'a, S> = dyn FnMut(u64) -> io::Result<S> + Send + 'a;
type Trailer<'a> = dyn FnMut(&PartSummary) -> Result<Vec<(MemberMeta, Vec<u8>)>> + Send + 'a;

/// The output of the tar writer: the current part.
struct Parts<'a, S: PartSink> {
    settings: PartSettings,
    open: Box<Open<'a, S>>,
    current: Option<Current<S>>,
    /// The number of the current part, or of the next one if there is none.
    number: u64,
    body: Option<Body>,
    finished: Vec<FinishedPart<S::Done>>,
}

impl<S: PartSink> Parts<'_, S> {
    /// The headers of `meta`, of `head` bytes, are written, and its contents come next.
    fn begin(&mut self, meta: &MemberMeta, head: u64) {
        let data_offset = self.size();
        if let Some(current) = &mut self.current {
            current.members += 1;
        }
        if self.settings.split && meta.data.is_none() {
            self.body = Some(Body {
                name: meta.path.clone(),
                size: meta.size,
                written: 0,
                segments: vec![Segment {
                    part: self.number,
                    offset: data_offset - head,
                    data_offset,
                    contents: 0..meta.size,
                }],
                volume: 1,
            });
        }
    }

    fn current(&mut self) -> Result<&mut Current<S>> {
        if self.current.is_none() {
            crate::check_interrupt()?;
            let compressed = Arc::new(AtomicU64::new(0));
            let sink = Counted {
                inner: (self.open)(self.number)?,
                bytes: compressed.clone(),
            };
            self.current = Some(Current {
                encoder: FramedEncoder::new(sink, self.settings.frames)?,
                compressed,
                members: 0,
                continued: false,
            });
        }
        Ok(self.current.as_mut().expect("made above"))
    }

    fn size(&self) -> u64 {
        self.current
            .as_ref()
            .map_or(0, |current| current.encoder.uncompressed_bytes())
    }

    /// End the current part. `complete` if no file goes on in the next one.
    fn close(&mut self, complete: bool) -> Result<()> {
        let Some(mut current) = self.current.take() else {
            return Ok(());
        };
        if complete {
            current.encoder.write_all(&[0; 1024])?;
        }
        let size = current.encoder.uncompressed_bytes();
        let (sink, table) = current.encoder.finish()?;
        crate::check_interrupt()?;
        self.finished.push(FinishedPart {
            number: self.number,
            compressed_size: current.compressed.load(Ordering::Relaxed),
            sink: sink.inner.commit()?,
            members: current.members,
            size,
            table,
            complete: complete && !current.continued,
        });
        self.number += 1;
        Ok(())
    }

    /// Go on with the contents in the next part.
    fn split(&mut self) -> Result<()> {
        self.end_segment();
        self.close(false)?;
        let body = self.body.as_mut().expect("only contents are divided");
        body.volume += 1;
        let continuation = Continuation {
            name: body.name.clone(),
            remaining: body.size - body.written,
            offset: body.written,
        };
        let head = volume::encode(
            Some(&continuation),
            Style::Pax,
            body.volume,
            None,
            &PaxOptions::default(),
        )?;
        let segment = Segment {
            part: self.number,
            offset: 0,
            data_offset: head.len() as u64,
            contents: body.written..body.size,
        };
        body.segments.push(segment);
        let current = self.current()?;
        current.continued = true;
        current.encoder.write_all(&head)?;
        Ok(())
    }

    fn end_segment(&mut self) {
        if let Some(body) = &mut self.body
            && let Some(last) = body.segments.last_mut()
        {
            last.contents.end = body.written;
        }
    }
}

impl<S: PartSink> Write for Parts<'_, S> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut count = bytes.len();
        if self
            .body
            .as_ref()
            .is_some_and(|body| body.written < body.size)
        {
            if self.size() >= self.settings.target {
                self.split().map_err(io::Error::other)?;
            }
            count = count.min((self.settings.target - self.size()) as usize);
        }
        let current = self.current().map_err(io::Error::other)?;
        let written = current.encoder.write(&bytes[..count])?;
        if let Some(body) = &mut self.body {
            // The padding comes after them, and is not counted.
            body.written = body.size.min(body.written + written as u64);
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.current
            .as_mut()
            .map_or(Ok(()), |current| current.encoder.flush())
    }
}

/// Writes members to parts. See the [module](self).
///
/// After an error in the output no more members can be added. The part that was being written is gone,
/// and those that were finished before stay.
///
/// # Example
///
/// ```
/// use xc_core::codec::Filter;
/// use xc_core::stream::frame::FrameSettings;
/// use xc_core::stream::meta::{MemberKind, MemberMeta};
/// use xc_core::stream::part::{FilePart, PartSettings, PartWriter};
/// use xc_core::stream::walk::Walker;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let source = folder.path().join("source");
/// std::fs::create_dir(&source)?;
/// std::fs::write(source.join("a.txt"), "text")?;
///
/// let settings = PartSettings::new(FrameSettings::new(Filter::Zstd), 1 << 20);
/// let mut parts = PartWriter::new(settings, |number| {
///     FilePart::create(folder.path().join(format!("part-{number}.tar.zst")))
/// })
/// // Each part ends with a note about itself.
/// .trailer(|part| {
///     let note = format!("{} members", part.members).into_bytes();
///     Ok(vec![(MemberMeta::new("note.txt", MemberKind::File), note)])
/// });
/// for item in Walker::new(&source, "files") {
///     let record = parts.append_file(&item?, &mut ())?;
///     assert_eq!(record.part, 0);
/// }
/// // Go on in a new part, compressed harder.
/// parts.roll()?;
/// parts.set_level(19)?;
/// for finished in parts.take_finished() {
///     println!("upload {}", finished.sink.display());
/// }
/// parts.append_bytes("extra.txt", b"text")?;
/// // What comes now can be read without decoding that.
/// parts.cut()?;
/// parts.append_bytes("more.txt", b"text")?;
/// let last = parts.finish()?;
/// assert_eq!((last.len(), last[0].number), (1, 1));
/// # Ok(())
/// # }
/// ```
pub struct PartWriter<'a, S: PartSink> {
    tar: TarWriter<Parts<'a, S>>,
    trailer: Option<Box<Trailer<'a>>>,
}

/// GNU tar reads records of this size, and a volume has to end with a whole one.
const RECORD: u64 = 10_240;

impl<'a, S: PartSink> PartWriter<'a, S> {
    /// `open` makes the sink of a part from its number: 0, 1, 2 and so on. It is only called for a part
    /// that gets a member.
    pub fn new(
        mut settings: PartSettings,
        open: impl FnMut(u64) -> io::Result<S> + Send + 'a,
    ) -> Self {
        if settings.split {
            settings.target = (settings.target / RECORD).max(2) * RECORD;
        }
        Self {
            tar: TarWriter::observed(
                Parts {
                    settings,
                    open: Box::new(open),
                    current: None,
                    number: 0,
                    body: None,
                    finished: Vec::new(),
                },
                Parts::begin,
            ),
            trailer: None,
        }
    }

    /// Ask for the last members of each part when it is full, for instance a list of what is in it. The
    /// sizes of their descriptions are filled in.
    #[must_use]
    pub fn trailer(
        mut self,
        trailer: impl FnMut(&PartSummary) -> Result<Vec<(MemberMeta, Vec<u8>)>> + Send + 'a,
    ) -> Self {
        self.trailer = Some(Box::new(trailer));
        self
    }

    /// The number of the part that the next member goes to, unless that starts another.
    pub fn part(&self) -> u64 {
        self.tar.get_ref().number
    }

    /// The parts that are finished, once.
    pub fn take_finished(&mut self) -> Vec<FinishedPart<S::Done>> {
        std::mem::take(&mut self.tar.get_mut().finished)
    }

    /// The level of the frames from here on, in this part and the next ones.
    pub fn set_level(&mut self, level: u32) -> Result<()> {
        let parts = self.tar.get_mut();
        parts.settings.frames.filter.check_level(Some(level))?;
        parts.settings.frames.level = Some(level);
        if let Some(current) = &mut parts.current {
            current.encoder.set_level(level)?;
        }
        Ok(())
    }

    /// Start a new frame with the next member.
    pub fn cut(&mut self) -> Result<()> {
        if let Some(current) = &mut self.tar.get_mut().current {
            current.encoder.cut()?;
        }
        Ok(())
    }

    /// As [`TarWriter::append`].
    pub fn append(
        &mut self,
        meta: &MemberMeta,
        data: impl Read,
        tap: &mut impl Tap,
    ) -> Result<PartRecord> {
        self.member(meta, |tar| tar.append(meta, data, tap))
    }

    /// As [`TarWriter::append_bytes`].
    pub fn append_bytes(
        &mut self,
        path: impl Into<PathBuf>,
        contents: &[u8],
    ) -> Result<PartRecord> {
        let mut meta = MemberMeta::new(path, MemberKind::File);
        meta.size = contents.len() as u64;
        self.append(&meta, contents, &mut ())
    }

    /// As [`TarWriter::append_file`]. A hard link is only made to a name in the same part.
    pub fn append_file(&mut self, item: &WalkItem, tap: &mut impl Tap) -> Result<PartRecord> {
        self.member(&item.meta, |tar| tar.append_file(item, tap))
    }

    fn member(
        &mut self,
        meta: &MemberMeta,
        write: impl FnOnce(&mut TarWriter<Parts<'a, S>>) -> Result<MemberRecord>,
    ) -> Result<PartRecord> {
        let parts = self.tar.get_mut();
        let settings = parts.settings;
        let (size, target) = (parts.size(), settings.target);
        // Three blocks are the least that a header takes. A guess is enough, as the size of a file is.
        let needs = meta.size.saturating_add(3 * 512);
        let full = size >= target || size.saturating_add(needs) > target;
        let compressed = settings
            .compressed_target
            .zip(parts.current.as_ref())
            .is_some_and(|(target, current)| current.compressed.load(Ordering::Relaxed) >= target);
        // A file that is divided anyway fills this part first.
        let divided = settings.split && needs > target && size < target;
        if size > 0 && (compressed || full && !divided) {
            self.roll()?;
        }
        let part = self.part();
        let member = write(&mut self.tar);
        let body = self.tar.get_mut().body.take();
        if self.tar.is_broken() {
            self.tar.get_mut().current = None;
        }
        let member = member?;
        let position = self.tar.get_mut().size();
        self.tar.start_at(position);
        let segments = body
            .map(|body| body.segments)
            .filter(|segments| segments.len() > 1)
            .unwrap_or_default();
        Ok(PartRecord {
            part,
            member,
            segments,
        })
    }

    /// Finish this part, if it has a member. The next one starts another.
    pub fn roll(&mut self) -> Result<()> {
        self.tar.check()?;
        let parts = self.tar.get_mut();
        let Some(current) = &parts.current else {
            return Ok(());
        };
        let summary = PartSummary {
            number: parts.number,
            members: current.members,
            size: parts.size(),
        };
        if let Some(trailer) = &mut self.trailer {
            for (mut meta, contents) in trailer(&summary)? {
                meta.size = contents.len() as u64;
                // A trailer is not divided, however large it is.
                let split = std::mem::take(&mut self.tar.get_mut().settings.split);
                let result = self.tar.append(&meta, &contents[..], &mut ());
                let parts = self.tar.get_mut();
                parts.settings.split = split;
                parts.body = None;
                result?;
            }
        }
        let parts = self.tar.get_mut();
        if let Some(current) = &mut parts.current {
            current.members = summary.members;
        }
        let closed = parts.close(true);
        if closed.is_err() {
            self.tar.break_off();
        }
        closed?;
        self.tar.start_at(0);
        self.tar.forget_links();
        Ok(())
    }

    /// Finish the last part, and return those that [`take_finished`](Self::take_finished) didn't. There
    /// are none if no member was added.
    pub fn finish(mut self) -> Result<Vec<FinishedPart<S::Done>>> {
        self.roll()?;
        Ok(self.take_finished())
    }
}

/// Reads a file that was divided among parts, from any place in it.
///
/// # Example
///
/// ```
/// use std::io::{Read, Seek, SeekFrom};
/// use xc_core::codec::Filter;
/// use xc_core::stream::frame::{FrameSettings, SeekableDecoder};
/// use xc_core::stream::meta::{MemberKind, MemberMeta};
/// use xc_core::stream::part::{FilePart, PartSettings, PartWriter, SpannedReader};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let mut settings = PartSettings::new(FrameSettings::new(Filter::Zstd), 1 << 20);
/// settings.split = true;
/// let mut parts = PartWriter::new(settings, |number| {
///     FilePart::create(folder.path().join(number.to_string()))
/// });
/// let contents: Vec<u8> = (0..3_000_000u32).map(|n| n as u8).collect();
/// let mut meta = MemberMeta::new("large", MemberKind::File);
/// meta.size = contents.len() as u64;
/// let record = parts.append(&meta, &contents[..], &mut ())?;
/// assert!(record.segments.len() > 1);
/// parts.finish()?;
///
/// let mut opened = Vec::new();
/// for segment in record.segments {
///     let part = std::fs::File::open(folder.path().join(segment.part.to_string()))?;
///     opened.push((SeekableDecoder::open(part, Filter::Zstd)?, segment));
/// }
/// let (_, mut file) = SpannedReader::new(opened)?;
/// file.seek(SeekFrom::Start(2_500_000))?;
/// let mut bytes = [0; 100];
/// file.read_exact(&mut bytes)?;
/// assert_eq!(bytes, contents[2_500_000..][..100]);
/// # Ok(())
/// # }
/// ```
pub struct SpannedReader<R> {
    /// The parts, with what each has of the file and where that is.
    parts: Vec<(R, Range<u64>, u64)>,
    size: u64,
    position: u64,
}

impl<R> fmt::Debug for SpannedReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpannedReader")
            .field("parts", &self.parts.len())
            .field("size", &self.size)
            .field("position", &self.position)
            .finish()
    }
}

impl<R: Read + Seek> SpannedReader<R> {
    /// The file with these [`segments`](PartRecord::segments), each with its part's uncompressed tar.
    /// Fails with [`Corrupt`](crate::ErrorKind::Corrupt) if a part doesn't have the piece of this file
    /// that it should.
    pub fn new(segments: impl IntoIterator<Item = (R, Segment)>) -> Result<(MemberMeta, Self)> {
        let mut meta: Option<MemberMeta> = None;
        let mut parts = Vec::new();
        let mut at = 0;
        for (mut input, segment) in segments {
            let part = segment.part;
            let wrong = |what: &str| Error::corrupt(format!("part {part} {what}"));
            input.seek(SeekFrom::Start(segment.offset))?;
            let found = reader::member_at(&mut input, segment.offset)?
                .ok_or_else(|| wrong("ends before its piece of the file"))?;
            let Range { start, end } = segment.contents;
            if start != at || end <= start {
                return Err(wrong("does not follow the one before"));
            }
            match (&meta, found.continues) {
                (None, None)
                    if found.meta.kind == MemberKind::File && found.meta.data.is_none() =>
                {
                    meta = Some(found.meta);
                }
                (Some(first), Some(volume))
                    if volume.name == first.path
                        && volume.offset == start
                        && Some(volume.remaining) == first.size.checked_sub(start) => {}
                _ => return Err(wrong("has another member there")),
            }
            parts.push((input, start..end, found.data));
            at = end;
        }
        let meta = meta
            .filter(|meta| meta.size == at)
            .ok_or_else(|| Error::corrupt("a piece of the file is missing"))?;
        let size = meta.size;
        Ok((
            meta,
            Self {
                parts,
                size,
                position: 0,
            },
        ))
    }
}

impl<R: Read + Seek> Read for SpannedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let at = self
            .parts
            .partition_point(|(_, contents, _)| contents.end <= self.position);
        let (input, contents, data) = &mut self.parts[at];
        input.seek(SeekFrom::Start(*data + self.position - contents.start))?;
        let want = (contents.end - self.position).min(buf.len() as u64) as usize;
        let read = input.read(&mut buf[..want])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "a part ends inside its piece of the file",
            ));
        }
        self.position += read as u64;
        Ok(read)
    }
}

impl<R: Read + Seek> Seek for SpannedReader<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = seek_to(to, self.position, self.size)?;
        Ok(self.position)
    }
}
