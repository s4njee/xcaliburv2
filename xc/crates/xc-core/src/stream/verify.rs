//! Checking a compressed tar, and naming what is damaged.
//!
//! ```
//! use std::io::Cursor;
//! use xc_core::codec::Filter;
//! use xc_core::stream::frame::{FrameSettings, FramedEncoder};
//! use xc_core::stream::tap::Blake3;
//! use xc_core::stream::tar::TarWriter;
//! use xc_core::stream::verify::{VerifySettings, verify};
//!
//! # fn main() -> xc_core::Result<()> {
//! let mut settings = FrameSettings::new(Filter::Zstd);
//! settings.frame_size = Some(4096);
//! let mut tar = TarWriter::new(FramedEncoder::new(Vec::new(), settings)?);
//! let text: Vec<u8> = (0..9000u32).map(|n| (n * n >> 7) as u8).collect();
//! tar.append_bytes("a", &text)?;
//! tar.append_bytes("b", b"text")?;
//! let (mut part, table) = tar.finish()?.finish()?;
//! // Something changes a byte in the second frame.
//! part[table.frames()[1].compressed().start as usize + 100] ^= 1;
//!
//! let mut bad = Vec::new();
//! let settings = VerifySettings::new(Filter::Zstd);
//! let report = verify::<Blake3>(Cursor::new(part), settings, |member| {
//!     if !member.damaged.is_empty() {
//!         bad.push((member.meta.path.clone(), member.damaged[0].clone()));
//!     }
//!     Ok(())
//! })?;
//! assert_eq!((report.members, report.damage[0].frame), (2, Some(1)));
//! assert_eq!(bad, [("a".into(), 4096 - 512..8192 - 512)]);
//! # Ok(())
//! # }
//! ```

use super::frame::{Damage, FrameTable, SeekableDecoder};
use super::meta::{MemberKind, MemberMeta};
use super::tap::Tap;
use crate::codec::Filter;
use crate::error::{Error, ErrorKind, Result};
use crate::tarball::reader::{self, FoundMember};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

const BLOCK: u64 = 512;

/// What [`verify`] knows beforehand.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct VerifySettings {
    /// How the tar is compressed.
    pub filter: Filter,
    /// Where the frames are, if this is also known from elsewhere. Otherwise the list at the end of the
    /// stream is used. Without either, nothing after the first damage can be read.
    pub table: Option<FrameTable>,
    /// Where members start in the uncompressed tar, in order. After damage to the description of a member
    /// the check goes on at the next one of these. Without them it goes on at whatever looks like a member,
    /// which can be in the contents of a file that is a tar itself.
    pub members: Option<Vec<u64>>,
}

impl VerifySettings {
    /// Nothing but the compression.
    pub fn new(filter: Filter) -> Self {
        Self {
            filter,
            table: None,
            members: None,
        }
    }
}

/// A member that [`verify`] found.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct VerifiedMember<D> {
    /// What the tar says about it. For the rest of a file from the part before, only the path, the kind
    /// and the size are the file's.
    pub meta: MemberMeta,
    /// Where it starts in the uncompressed tar.
    pub offset: u64,
    /// Which bytes of the file are here. All of them, unless it was divided among parts.
    pub contents: Range<u64>,
    /// Which bytes of the file are damaged.
    pub damaged: Vec<Range<u64>>,
    /// The digest of the contents that are here, unless they are damaged. Whether it is the right one is
    /// for the caller to say.
    pub digest: Option<D>,
    /// Something before it is lost that may have been part of its description. Its name, for instance,
    /// can be cut short.
    pub uncertain: bool,
}

/// A piece of the tar where a member should start, and can't be read.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Lost {
    /// Where, in the uncompressed tar, up to the next member that could be found. One or more members
    /// started here.
    pub uncompressed: Range<u64>,
    /// What is wrong with it.
    pub cause: String,
}

/// What [`verify`] found.
///
/// # Example
///
/// ```
/// use std::io::Cursor;
/// use xc_core::codec::Filter;
/// use xc_core::stream::tar::TarWriter;
/// use xc_core::stream::verify::{VerifySettings, verify};
///
/// # fn main() -> xc_core::Result<()> {
/// let mut tar = TarWriter::new(Vec::new());
/// let end = tar.append_bytes("a.txt", b"text")?.end;
/// let mut bytes = tar.finish()?;
/// let settings = VerifySettings::new(Filter::None);
/// let report = verify::<()>(Cursor::new(bytes.clone()), settings.clone(), |_| Ok(()))?;
/// assert!(report.is_whole());
///
/// // Without its end nothing is damaged, but more members may be missing.
/// bytes.truncate(end as usize);
/// let report = verify::<()>(Cursor::new(bytes), settings, |_| Ok(()))?;
/// assert!(report.is_undamaged() && !report.is_whole());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct VerifyReport {
    /// The members that were found.
    pub members: u64,
    /// The bytes of the uncompressed tar, as far as it could be read.
    pub size: u64,
    /// The frames that don't decode.
    pub damage: Vec<Damage>,
    /// The members that weren't found.
    pub lost: Vec<Lost>,
    /// Whether the tar has its end. A part doesn't, if the last file goes on in the next one.
    pub ended: bool,
    /// Whether the last file goes on after the end of this tar.
    pub cut: bool,
}

impl VerifyReport {
    /// Whether nothing is damaged, and this is a whole archive. Digests are not part of this.
    pub fn is_whole(&self) -> bool {
        self.is_undamaged() && self.ended && !self.cut
    }

    /// Whether nothing is damaged. A tar that was cut short between members, or in one, is not damaged as
    /// far as this can tell; see [`is_whole`](Self::is_whole).
    pub fn is_undamaged(&self) -> bool {
        self.damage.is_empty() && self.lost.is_empty()
    }
}

/// Read a whole part: its frames with their checksums, and in them the tar. Every member that is found is
/// given to `each`, in order, with a digest `T` of its contents.
///
/// Each frame is decoded once. Damage is part of the report, and not an error.
pub fn verify<T: Tap + Default>(
    source: impl Read + Seek + Send + 'static,
    settings: VerifySettings,
    mut each: impl FnMut(VerifiedMember<T::Digest>) -> Result<()>,
) -> Result<VerifyReport> {
    let VerifySettings {
        filter,
        table,
        members: known,
    } = settings;
    let input = SeekableDecoder::healing(source, filter, table)?;
    let mut check = Check {
        end: input.known_size().unwrap_or(u64::MAX),
        in_order: input.known_size().is_none(),
        input,
        at: 0,
    };
    let known = known.unwrap_or_default();
    let mut report = VerifyReport {
        members: 0,
        size: 0,
        damage: Vec::new(),
        lost: Vec::new(),
        ended: false,
        cut: false,
    };
    let mut at = 0;
    let mut uncertain = false;
    let mut unread = None;
    loop {
        crate::check_interrupt()?;
        let result = check.member(at);
        let cause = match result {
            Ok(Some(found)) => {
                let end = found.end;
                let (member, cut) = match check.contents::<T>(at, found) {
                    Ok(read) => read,
                    Err(error) if is_damage(&error) && check.in_order => {
                        unread = Some(error);
                        break;
                    }
                    Err(error) => return Err(error),
                };
                report.members += 1;
                each(VerifiedMember {
                    uncertain,
                    ..member
                })?;
                uncertain = false;
                if cut {
                    report.cut = true;
                    break;
                }
                at = end;
                continue;
            }
            Ok(None) if check.is_damaged(at..at + BLOCK) => {
                Error::corrupt("the description of a member is damaged")
            }
            Ok(None) => {
                match check.is_end(at) {
                    Ok(ended) => report.ended = ended,
                    Err(error) if is_damage(&error) && check.in_order => unread = Some(error),
                    Err(error) => return Err(error),
                }
                break;
            }
            Err(error) if is_damage(&error) => error,
            Err(error) => return Err(error),
        };
        if check.in_order {
            unread = Some(cause);
            break;
        }
        let next = if known.is_empty() {
            check.search(at + BLOCK)?
        } else {
            let next = known.partition_point(|&offset| offset <= at);
            known.get(next).map(|&offset| (offset, true))
        };
        report.lost.push(Lost {
            uncompressed: at..next.map_or(check.end, |(next, _)| next),
            cause: cause.to_string(),
        });
        let Some((next, certain)) = next else {
            break;
        };
        (at, uncertain) = (next, !certain);
    }
    // Frames after the end of the tar count too.
    if unread.is_none()
        && let Err(error) = check.pass_to(u64::MAX)
    {
        if !is_damage(&error) || !check.in_order {
            return Err(error);
        }
        // Damage to an index that comes after the tar, or to its checksum.
        unread = Some(error);
    }
    report.size = check.at;
    report.damage = check.input.take_damage();
    if let Some(cause) = unread {
        report.damage.push(Damage {
            frame: None,
            compressed: 0..check.input.compressed_size(),
            uncompressed: check.at..check.at,
            cause: cause.to_string(),
        });
    }
    Ok(report)
}

fn is_damage(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Corrupt { .. }
            | ErrorKind::Truncated
            | ErrorKind::NotAnArchive
            | ErrorKind::UnsupportedFormat
    )
}

struct Check {
    input: SeekableDecoder,
    /// How far everything was read.
    at: u64,
    /// Where the tar ends, if that is known.
    end: u64,
    /// The stream can only be read from the start on.
    in_order: bool,
}

impl Check {
    /// Read up to `to`, so that every frame is looked at.
    fn pass_to(&mut self, to: u64) -> Result<()> {
        let mut buffer = [0; 64 * 1024];
        while self.at < to {
            crate::check_interrupt()?;
            let want = (to - self.at).min(buffer.len() as u64) as usize;
            if self.read(&mut buffer[..want])? == 0 {
                break;
            }
        }
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        self.input.seek(SeekFrom::Start(self.at))?;
        let read = self.input.read(buffer)?;
        self.at += read as u64;
        Ok(read)
    }

    fn member(&mut self, offset: u64) -> Result<Option<FoundMember>> {
        self.pass_to(offset)?;
        self.input.seek(SeekFrom::Start(offset))?;
        let found = reader::member_at(&mut self.input, offset);
        self.at = self.at.max(self.input.stream_position()?.min(self.end));
        found
    }

    /// Read the contents of a member. Also returns whether the tar ends inside them.
    fn contents<T: Tap + Default>(
        &mut self,
        offset: u64,
        found: FoundMember,
    ) -> Result<(VerifiedMember<T::Digest>, bool)> {
        let mut meta = found.meta;
        let size = meta.size;
        let mut start = 0;
        if let Some(continued) = found.continues {
            meta.path = continued.name;
            meta.size = continued.offset.saturating_add(continued.remaining);
            start = continued.offset;
        }
        let whole = 0..size;
        let ranges = match (&meta.kind, &meta.data) {
            (MemberKind::File, Some(ranges)) => ranges.clone(),
            (MemberKind::File, None) => vec![whole],
            _ => Vec::new(),
        };
        let mut tap = T::default();
        let mut buffer = vec![0; 64 * 1024];
        let mut damaged: Vec<Range<u64>> = Vec::new();
        // Where in the file, and in the tar.
        let (mut logical, mut stored) = (0, found.data);
        let mut cut = false;
        self.at = self.at.max(found.data);
        for range in ranges {
            tap.update_zeros(range.start - logical)?;
            logical = range.start;
            let from = stored;
            while logical < range.end {
                crate::check_interrupt()?;
                let want = (range.end - logical).min(buffer.len() as u64) as usize;
                self.input.seek(SeekFrom::Start(stored))?;
                let read = self.input.read(&mut buffer[..want])?;
                if read == 0 {
                    cut = true;
                    break;
                }
                tap.update(&buffer[..read]);
                logical += read as u64;
                stored += read as u64;
                self.at = stored;
            }
            for bad in self.input.damaged_in(from..stored) {
                let bad = range.start + (bad.start - from)..range.start + (bad.end - from);
                match damaged.last_mut() {
                    Some(last) if last.end == bad.start => last.end = bad.end,
                    _ => damaged.push(bad),
                }
            }
            if cut {
                break;
            }
        }
        if !cut {
            tap.update_zeros(size - logical)?;
            logical = size;
        }
        for bad in &mut damaged {
            *bad = start + bad.start..start + bad.end;
        }
        let member = VerifiedMember {
            meta,
            offset,
            contents: start..start + logical,
            digest: damaged.is_empty().then(|| tap.finish()),
            damaged,
            uncertain: false,
        };
        Ok((member, cut))
    }

    fn is_damaged(&self, range: Range<u64>) -> bool {
        self.input.damaged_in(range).next().is_some()
    }

    /// Whether the two blocks of zeros at the end of an archive are at `offset`.
    fn is_end(&mut self, offset: u64) -> Result<bool> {
        self.pass_to(offset + BLOCK)?;
        let mut block = [1; BLOCK as usize];
        let mut filled = 0;
        while filled < block.len() {
            match self.read(&mut block[filled..])? {
                0 => return Ok(false),
                read => filled += read,
            }
        }
        Ok(block == [0; BLOCK as usize] && !self.is_damaged(offset..offset + 2 * BLOCK))
    }

    /// The next place from `from` on where a member seems to start, and whether that is where its
    /// description starts.
    fn search(&mut self, from: u64) -> Result<Option<(u64, bool)>> {
        let mut offset = from;
        while offset + BLOCK <= self.end {
            crate::check_interrupt()?;
            self.pass_to(offset)?;
            let mut block = [0; BLOCK as usize];
            self.input.seek(SeekFrom::Start(offset))?;
            self.input.read_exact(&mut block)?;
            self.at = self.at.max(offset + BLOCK);
            let header = tar::Header::from_byte_slice(&block);
            if block != [0; BLOCK as usize]
                && reader::header_checksum(header).is_ok()
                && matches!(self.member(offset), Ok(Some(_)))
            {
                let kind = header.entry_type().as_byte();
                return Ok(Some((offset, matches!(kind, b'x' | b'L' | b'K' | b'g'))));
            }
            offset += BLOCK;
        }
        Ok(None)
    }
}
