//! Writing a tar member by member, and reading single members from it.
//!
//! [`TarWriter`] writes what `xc create` does, a PAX tar that GNU tar and bsdtar read, but the caller
//! decides about each member and learns where it is. [`MemberReader`] reads one from there.
//!
//! ```
//! use std::io::{Cursor, Read};
//! use xc_core::stream::meta::{MemberKind, MemberMeta};
//! use xc_core::stream::tap::{Blake3, Tap};
//! use xc_core::stream::tar::{MemberReader, TarWriter};
//!
//! # fn main() -> xc_core::Result<()> {
//! let mut tar = TarWriter::new(Vec::new());
//! let mut meta = MemberMeta::new("notes/one.txt", MemberKind::File);
//! meta.size = 3;
//! let mut hash = Blake3::new();
//! let one = tar.append(&meta, &b"one"[..], &mut hash)?;
//! assert_eq!(Tap::finish(hash), blake3::hash(b"one"));
//! tar.append_bytes("notes/two.txt", b"two")?;
//! let bytes = tar.finish()?;
//!
//! let (meta, mut member) = MemberReader::at(Cursor::new(bytes), one.offset)?;
//! let mut contents = String::new();
//! member.read_to_string(&mut contents)?;
//! assert_eq!((meta, contents.as_str()), (one.meta, "one"));
//! # Ok(())
//! # }
//! ```

use super::meta::{FileIdentity, MemberKind, MemberMeta};
use super::tap::Tap;
use super::walk::WalkItem;
use crate::entry::unchanged_file;
use crate::error::{Error, Result};
use crate::tarball::{member, reader};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::PathBuf;

const BLOCK: u64 = 512;
const BUFFER: usize = 128 << 10;

/// Whether a member has what its source had.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SourceStatus {
    /// Yes.
    #[default]
    Consistent,
    /// The file changed while it was read, so the member can hold parts of two versions.
    Changed,
    /// The source ended early. The rest of the member is zeros.
    Shrunk {
        /// How many bytes there were.
        read: u64,
    },
    /// The source could not be read on. The rest of the member is zeros.
    Unreadable {
        /// How many bytes were read.
        read: u64,
        /// Why.
        message: String,
    },
}

/// A member that was written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct MemberRecord {
    /// What it was stored as. For a file this is how it was when it was read, not when it was found.
    pub meta: MemberMeta,
    /// Where its headers start, in the uncompressed tar. [`MemberReader::at`] wants this.
    pub offset: u64,
    /// Where its contents start.
    pub data_offset: u64,
    /// How many bytes of contents are stored: without holes and padding.
    pub stored_size: u64,
    /// Where the next member starts.
    pub end: u64,
    /// Whether it has what its source had.
    pub source: SourceStatus,
}

/// Writes a PAX tar, one member at a time.
///
/// An error while the output is written, or a [cancelled](crate::cancel) job, leaves a member half
/// written. Nothing more can be added then. Other errors come before anything is written, and the next
/// member can follow.
///
/// # Example
///
/// ```
/// use std::io::Write;
/// use xc_core::codec::Filter;
/// use xc_core::stream::frame::{FrameSettings, FramedEncoder};
/// use xc_core::stream::meta::Keep;
/// use xc_core::stream::tap::Blake3;
/// use xc_core::stream::tar::{SourceStatus, TarWriter};
/// use xc_core::stream::walk::WalkItem;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.txt");
/// std::fs::write(&path, "text")?;
/// let item = WalkItem::new(&path, "a.txt", Keep::Everyday)?;
///
/// let encoder = FramedEncoder::new(Vec::new(), FrameSettings::new(Filter::Zstd))?;
/// let mut tar = TarWriter::new(encoder);
/// let record = tar.append_file(&item, &mut ())?;
/// assert_eq!(record.source, SourceStatus::Consistent);
/// // The next member starts a frame.
/// assert_eq!(tar.position(), record.end);
/// tar.get_mut().cut()?;
/// // A file that others write to is read again if it changed, at most twice more.
/// let (record, hash) = tar.append_file_again(&item, 2, Blake3::new)?;
/// assert_eq!((record.end, hash), (tar.position(), blake3::hash(b"text")));
/// println!("{} bytes so far", tar.get_ref().uncompressed_bytes());
/// let (compressed, _) = tar.finish()?.finish()?;
/// # let _ = compressed;
/// # Ok(())
/// # }
/// ```
pub struct TarWriter<W> {
    output: W,
    position: u64,
    broken: bool,
    links: Option<HashMap<(u64, u64), PathBuf>>,
    buffer: Vec<u8>,
    /// Told between the headers of a member and its contents, with the size of the headers.
    observer: fn(&mut W, &MemberMeta, u64),
}

impl<W: Write> TarWriter<W> {
    /// Write to `output`.
    pub fn new(output: W) -> Self {
        Self::observed(output, |_, _, _| {})
    }

    pub(super) fn observed(output: W, observer: fn(&mut W, &MemberMeta, u64)) -> Self {
        Self {
            observer,
            output,
            position: 0,
            broken: false,
            links: Some(HashMap::new()),
            buffer: Vec::new(),
        }
    }

    /// Store every name of a file with its contents. By default [`append_file`](Self::append_file)
    /// stores a file that has several names once, and the other names as hard links to the first.
    ///
    /// # Example
    ///
    /// ```
    /// use xc_core::stream::meta::MemberKind;
    /// use xc_core::stream::tar::TarWriter;
    /// use xc_core::stream::walk::Walker;
    ///
    /// # fn main() -> xc_core::Result<()> {
    /// let folder = tempfile::tempdir()?;
    /// std::fs::write(folder.path().join("a"), "text")?;
    /// std::fs::hard_link(folder.path().join("a"), folder.path().join("b"))?;
    /// let kinds = |mut tar: TarWriter<Vec<u8>>| -> xc_core::Result<Vec<MemberKind>> {
    ///     Walker::new(folder.path(), "")
    ///         .map(|item| Ok(tar.append_file(&item?, &mut ())?.meta.kind))
    ///         .collect()
    /// };
    /// let linked = kinds(TarWriter::new(Vec::new()))?;
    /// assert_eq!(linked, [MemberKind::File, MemberKind::Hardlink("a".into())]);
    /// let twice = kinds(TarWriter::new(Vec::new()).without_links())?;
    /// assert_eq!(twice, [MemberKind::File, MemberKind::File]);
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn without_links(mut self) -> Self {
        self.links = None;
        self
    }

    /// How many bytes were written so far: where the next member goes.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// The next member is this far into a tar, which can be another one.
    pub(super) fn start_at(&mut self, position: u64) {
        self.position = position;
    }

    /// Make no links to the members so far.
    pub(super) fn forget_links(&mut self) {
        if let Some(links) = &mut self.links {
            links.clear();
        }
    }

    pub(super) fn break_off(&mut self) {
        self.broken = true;
    }

    pub(super) fn is_broken(&self) -> bool {
        self.broken
    }

    /// Fail if an earlier error left the output unusable.
    pub(super) fn check(&self) -> Result<()> {
        if self.broken {
            return Err(Error::invalid_request(
                "an earlier error left this tar with half a member",
            ));
        }
        Ok(())
    }

    /// The output.
    pub fn get_ref(&self) -> &W {
        &self.output
    }

    /// The output, for instance to [end a frame](super::frame::FramedEncoder::cut) between members.
    /// What is written to it directly damages the tar.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.output
    }

    /// Write a member with what `data` returns, which is `meta.size` bytes with holes as zeros, and show
    /// that to `tap`. Links and other members without contents read nothing.
    ///
    /// A source that fails or ends early doesn't make this fail. The [record](MemberRecord::source) says
    /// so, and `tap` has seen what was stored.
    pub fn append(
        &mut self,
        meta: &MemberMeta,
        data: impl Read,
        tap: &mut impl Tap,
    ) -> Result<MemberRecord> {
        self.write(meta.clone(), Input::Stream(data), tap)
    }

    /// Write a small file of the caller's own.
    pub fn append_bytes(
        &mut self,
        path: impl Into<PathBuf>,
        contents: &[u8],
    ) -> Result<MemberRecord> {
        let mut meta = MemberMeta::new(path, MemberKind::File);
        meta.size = contents.len() as u64;
        self.append(&meta, contents, &mut ())
    }

    /// Write the file, folder or link that `item` is.
    ///
    /// If a file changed since it was found, everything about it but its name and
    /// [records](MemberMeta::records) is read anew. If it changes
    /// again while it is read, the [record](MemberRecord::source) says so. Holes are not stored. On Linux
    /// this leaves the time of the last access alone, where the system allows that.
    pub fn append_file(&mut self, item: &WalkItem, tap: &mut impl Tap) -> Result<MemberRecord> {
        let mut meta = item.meta.clone();
        if meta.kind != MemberKind::File {
            return self.write(meta, Input::Stream(io::empty()), tap);
        }
        if let Some(first) = self.linked(&meta.identity) {
            meta.kind = MemberKind::Hardlink(first.clone());
            meta.size = 0;
            meta.data = None;
            return self.write(meta, Input::Stream(io::empty()), tap);
        }
        let (mut file, opened) = item.open(&mut meta)?;
        meta.data = member::data_ranges(&mut file, &opened, meta.size)?;
        let identity = meta.identity;
        let mut record = self.write(meta, Input::<io::Empty>::File(&mut file), tap)?;
        if record.source == SourceStatus::Consistent
            && !file
                .metadata()
                .is_ok_and(|now| unchanged_file(&opened, &now))
        {
            record.source = SourceStatus::Changed;
        }
        if let (Some(links), Some(identity)) = (&mut self.links, identity)
            && identity.links > 1
            && record.source == SourceStatus::Consistent
        {
            links.insert((identity.device, identity.inode), record.meta.path.clone());
        }
        Ok(record)
    }

    /// As [`append_file`](Self::append_file), but a file that changed while it was read is written again,
    /// up to `times` more. `tap` makes the tap for each. The tar then has the file more than once, and
    /// readers take the last. This returns the record and the digest of that.
    pub fn append_file_again<T: Tap>(
        &mut self,
        item: &WalkItem,
        times: usize,
        mut tap: impl FnMut() -> T,
    ) -> Result<(MemberRecord, T::Digest)> {
        let mut left = times;
        loop {
            let mut one = tap();
            let record = self.append_file(item, &mut one)?;
            if left == 0 || record.source == SourceStatus::Consistent {
                return Ok((record, one.finish()));
            }
            left -= 1;
        }
    }

    fn linked(&self, identity: &Option<FileIdentity>) -> Option<&PathBuf> {
        let identity = identity.as_ref()?;
        self.links.as_ref()?.get(&(identity.device, identity.inode))
    }

    fn write<R: Read>(
        &mut self,
        mut meta: MemberMeta,
        input: Input<'_, R>,
        tap: &mut impl Tap,
    ) -> Result<MemberRecord> {
        self.check()?;
        crate::check_interrupt()?;
        meta.as_stored();
        let head = member::encode(&meta)?;
        self.broken = true;
        let offset = self.position;
        self.output.write_all(&head.bytes)?;
        (self.observer)(&mut self.output, &meta, head.bytes.len() as u64);
        let data_offset = offset + head.bytes.len() as u64;
        let mut source = Contents {
            input,
            read: 0,
            failure: SourceStatus::Consistent,
        };
        let whole = 0..meta.size;
        let ranges = head.data.as_deref().unwrap_or(std::slice::from_ref(&whole));
        self.buffer.resize(BUFFER, 0);
        let mut at = 0;
        for range in ranges {
            source.pass_hole(at..range.start, &mut self.buffer)?;
            tap.update_zeros(range.start - at)?;
            at = range.start;
            while at < range.end {
                crate::check_interrupt()?;
                let want = (range.end - at).min(BUFFER as u64) as usize;
                let read = source.fill(at, &mut self.buffer[..want])?;
                self.output.write_all(&self.buffer[..read])?;
                tap.update(&self.buffer[..read]);
                at += read as u64;
            }
        }
        source.pass_hole(at..meta.size, &mut self.buffer)?;
        tap.update_zeros(meta.size - at)?;
        let end = (data_offset + head.stored).next_multiple_of(BLOCK);
        let padding = (end - data_offset - head.stored) as usize;
        self.output.write_all(&[0; BLOCK as usize][..padding])?;
        self.position = end;
        self.broken = false;
        Ok(MemberRecord {
            meta,
            offset,
            data_offset,
            stored_size: head.stored,
            end,
            source: source.failure,
        })
    }

    /// Write the end of the archive, and return the output.
    pub fn finish(mut self) -> Result<W> {
        self.check()?;
        self.output.write_all(&[0; 2 * BLOCK as usize])?;
        self.output.flush()?;
        Ok(self.output)
    }
}

enum Input<'a, R> {
    Stream(R),
    File(&'a mut File),
}

/// The contents of a member, with zeros for what can't be read.
struct Contents<'a, R> {
    input: Input<'a, R>,
    read: u64,
    failure: SourceStatus,
}

impl<R: Read> Contents<'_, R> {
    /// Read what is at `at` into the front of `buffer`. After a failure these are zeros.
    fn fill(&mut self, at: u64, buffer: &mut [u8]) -> io::Result<usize> {
        while self.failure == SourceStatus::Consistent {
            let result = match &mut self.input {
                Input::Stream(input) => input.read(buffer),
                Input::File(file) if self.read != at => {
                    self.read = at;
                    file.seek(SeekFrom::Start(at))
                        .and_then(|_| file.read(buffer))
                }
                Input::File(file) => file.read(buffer),
            };
            match result {
                Ok(0) => self.failure = SourceStatus::Shrunk { read: self.read },
                Ok(read) => {
                    self.read += read as u64;
                    return Ok(read);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    crate::check_interrupt()?;
                }
                Err(error) => {
                    // A cancelled job isn't an unreadable source.
                    crate::check_interrupt()?;
                    self.failure = SourceStatus::Unreadable {
                        read: self.read,
                        message: error.to_string(),
                    };
                }
            }
        }
        buffer.fill(0);
        Ok(buffer.len())
    }

    /// A stream has holes as zeros. Anything else there would be lost.
    fn pass_hole(&mut self, hole: Range<u64>, buffer: &mut [u8]) -> Result<()> {
        if matches!(self.input, Input::File(_)) {
            return Ok(());
        }
        let mut at = hole.start;
        while at < hole.end && self.failure == SourceStatus::Consistent {
            crate::check_interrupt()?;
            let want = (hole.end - at).min(buffer.len() as u64) as usize;
            let read = self.fill(at, &mut buffer[..want])?;
            if buffer[..read].iter().any(|&byte| byte != 0) {
                return Err(Error::invalid_request(
                    "the source has data where its description has a hole",
                ));
            }
            at += read as u64;
        }
        Ok(())
    }
}

/// Reads the contents of one member, with holes as zeros, from any place in it.
///
/// # Example
///
/// ```
/// use std::io::Cursor;
/// use xc_core::stream::tar::{MemberReader, TarWriter};
///
/// # fn main() -> xc_core::Result<()> {
/// let mut tar = TarWriter::new(Vec::new());
/// tar.append_bytes("a.txt", b"one")?;
/// tar.append_bytes("b.txt", b"two")?;
/// let mut input = Cursor::new(tar.finish()?);
///
/// // Go through all of it.
/// let (mut offset, mut names) = (0, Vec::new());
/// while let Some((meta, member)) = MemberReader::next(input, offset)? {
///     names.push(meta.path);
///     offset = member.end();
///     input = member.into_inner();
/// #   if names.len() == 2 { break }
/// }
/// assert_eq!(names, ["a.txt", "b.txt"].map(std::path::PathBuf::from));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct MemberReader<R> {
    input: R,
    /// The data in the member, and where the tar has it.
    data: Vec<(Range<u64>, u64)>,
    size: u64,
    position: u64,
    end: u64,
    /// Where `input` is.
    input_at: Option<u64>,
}

impl<R: Read + Seek> MemberReader<R> {
    /// The member whose headers start at `offset` in the uncompressed tar `input`, such as a
    /// [`SeekableDecoder`](super::frame::SeekableDecoder). An offset where none starts is a
    /// [`Corrupt`](crate::ErrorKind::Corrupt) error.
    pub fn at(input: R, offset: u64) -> Result<(MemberMeta, Self)> {
        Self::next(input, offset)?
            .ok_or_else(|| Error::corrupt(format!("no archive member starts at byte {offset}")))
    }

    /// As [`at`](Self::at), but `None` where the archive ends. With [`end`](Self::end) this goes through
    /// an archive.
    pub fn next(mut input: R, offset: u64) -> Result<Option<(MemberMeta, Self)>> {
        input.seek(SeekFrom::Start(offset))?;
        let Some(found) = reader::member_at(&mut input, offset)? else {
            return Ok(None);
        };
        let whole = 0..found.meta.size;
        let mut stored = found.data;
        let data = found
            .meta
            .data
            .as_deref()
            .unwrap_or(std::slice::from_ref(&whole))
            .iter()
            .map(|range| {
                let at = stored;
                stored += range.end - range.start;
                (range.clone(), at)
            })
            .collect();
        let member = Self {
            input,
            data,
            size: found.meta.size,
            position: 0,
            end: found.end,
            input_at: None,
        };
        Ok(Some((found.meta, member)))
    }

    /// Where the next member starts.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// The tar again.
    pub fn into_inner(self) -> R {
        self.input
    }
}

impl<R: Read + Seek> Read for MemberReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let next = self
            .data
            .partition_point(|(range, _)| range.end <= self.position);
        let (until, stored) = match self.data.get(next) {
            Some((range, at)) if range.start <= self.position => {
                (range.end, Some(at + (self.position - range.start)))
            }
            Some((range, _)) => (range.start, None),
            None => (self.size, None),
        };
        let want = (until - self.position).min(buf.len() as u64) as usize;
        let read = match stored {
            None => {
                buf[..want].fill(0);
                want
            }
            Some(at) => {
                if self.input_at.take() != Some(at) {
                    self.input.seek(SeekFrom::Start(at))?;
                }
                let read = self.input.read(&mut buf[..want])?;
                if read == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the archive ends inside a member",
                    ));
                }
                self.input_at = Some(at + read as u64);
                read
            }
        };
        self.position += read as u64;
        Ok(read)
    }
}

impl<R: Read + Seek> Seek for MemberReader<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = seek_to(to, self.position, self.size)?;
        Ok(self.position)
    }
}

/// Where `to` is in something of `size` bytes, from `position`.
pub(super) fn seek_to(to: SeekFrom, position: u64, size: u64) -> io::Result<u64> {
    match to {
        SeekFrom::Start(offset) => Some(offset),
        SeekFrom::Current(delta) => position.checked_add_signed(delta),
        SeekFrom::End(delta) => size.checked_add_signed(delta),
    }
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))
}
