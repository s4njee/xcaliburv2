//! Reading what is left of a damaged archive (backlog VER-3, LIB-13).
//!
//! A damaged part costs the members in it. For tar the walk goes on at the next header, for
//! seekable or otherwise framed zstd at the next frame, and for ZIP at the next member, found
//! without the central directory when that is gone. Other formats are read up to the damage.

use super::framed::{FramedReader, SeekTable};
use super::source::{Cursor, FileSource, Identity, Source, read_at_most};
use super::store::{Builder, Store, flag, kind};
use super::{ArchiveIndex, Facts, OpenOptions, zip};
use crate::archive::{self, Format};
use crate::codec::{self, Filter};
use crate::entry::{Entry, EntryContent};
use crate::error::Result;
use crate::progress::{Phase, Progress};
use crate::tarball::reader::{self, Loss, Salvage, Stage};
use crate::{Error, ErrorKind};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What could not be read: a member, or a part of the archive that held unknown ones.
pub(crate) struct Lost {
    pub member: Option<PathBuf>,
    pub error: Error,
}

type Visitor<'a> = dyn FnMut(&Entry, &mut dyn EntryContent) -> Result<()> + 'a;

/// What came of a visit.
pub(crate) struct Found {
    pub lost: Vec<Lost>,
    /// The archive has a checksum for each part or member, so damaged contents were told apart.
    /// Otherwise they may have reached the visitor as if they were good.
    pub checked: bool,
}

/// Visit what can be read of the archive in `file`. The visitor sees damage inside a member as an
/// error of its contents and goes on; what never reaches it is in the result.
pub(crate) fn visit(
    path: &Path,
    file: File,
    progress: &Progress,
    visitor: &mut Visitor<'_>,
) -> Result<Found> {
    let source: Arc<dyn Source> = Arc::new(FileSource {
        identity: Identity::of(&file)?,
        file: file.try_clone()?,
    });
    let mut prefix = [0; 8];
    let n = read_at_most(&*source, &mut prefix, 0)?;
    if n == 0 {
        return Err(archive::empty_input());
    }
    let prefix = &prefix[..n];
    if crate::envelope::is_age(prefix) {
        // Each 64 KiB is authenticated.
        let lost = until_damage(path, file, progress, visitor)?;
        return Ok(Found {
            lost,
            checked: true,
        });
    }
    let mut unknown = false;
    let format = match Format::detect(prefix) {
        // The first bytes can be the damaged ones; then the name has to do.
        Format::Tar(Filter::None) if !tar_start(&*source)? => {
            let named = Format::from_path(path);
            unknown = named.is_none();
            named.unwrap_or(Format::Tar(Filter::None))
        }
        format => format,
    };
    let mut any = false;
    let mut visitor = |entry: &Entry, data: &mut dyn EntryContent| {
        any = true;
        visitor(entry, data)
    };
    let found = visit_format(path, file, format, source, progress, &mut visitor)?;
    if unknown && !any {
        return Err(Error::new(
            ErrorKind::NotAnArchive,
            "no archive was found in it",
        ));
    }
    Ok(found)
}

fn visit_format(
    path: &Path,
    file: File,
    format: Format,
    source: Arc<dyn Source>,
    progress: &Progress,
    visitor: &mut Visitor<'_>,
) -> Result<Found> {
    match format {
        Format::Tar(filter) => {
            progress.begin(Some(source.len()), Phase::Extracting);
            visit_tar(filter, source, progress, &mut |entry, data| {
                visitor(&super::tar_entry(entry), data)
            })
        }
        Format::Zip => {
            progress.begin(None, Phase::Extracting);
            let lost = visit_zip(path, file, source, visitor)?;
            Ok(Found {
                lost,
                checked: true,
            })
        }
        _ => Ok(Found {
            lost: until_damage(path, file, progress, visitor)?,
            checked: matches!(format, Format::SevenZip | Format::Rar),
        }),
    }
}

fn tar_start(source: &dyn Source) -> io::Result<bool> {
    let mut block = [0; 512];
    let n = read_at_most(source, &mut block, 0)?;
    Ok(n == 512 && (block[257..262] == *b"ustar" || block == [0; 512]))
}

/// Visit members with the ordinary reader, which stops at the first damage it can't pass.
fn until_damage(
    path: &Path,
    file: File,
    progress: &Progress,
    visitor: &mut Visitor<'_>,
) -> Result<Vec<Lost>> {
    let fatal = Cell::new(None);
    let result = archive::visit_past_damage(
        path,
        Some(file),
        progress,
        |_| true,
        |entry, data| {
            visitor(entry, data).map_err(|error| {
                fatal.set(Some(error));
                Error::corrupt("the visitor stopped")
            })
        },
    );
    if let Some(error) = fatal.take() {
        return Err(error);
    }
    match result {
        Err(error) if damage(&error) => Ok(vec![Lost {
            member: error.member().map(Path::to_owned),
            error: error.context("the archive can't be read past this point"),
        }]),
        result => result.map(|()| Vec::new()),
    }
}

pub(crate) fn damage(error: &Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::Corrupt { .. } | ErrorKind::Truncated
    )
}

fn visit_tar(
    filter: Filter,
    source: Arc<dyn Source>,
    progress: &Progress,
    visitor: &mut Visitor<'_>,
) -> Result<Found> {
    let lost = RefCell::new(Vec::new());
    let state = Salvage {
        stage: Cell::new(Stage::Header),
        loss: Cell::new(Loss::None),
        broken: Cell::new(false),
    };
    let whole = || progress.reader(Cursor::whole(source.clone()));
    let mut visitor = |entry: &Entry, data: &mut reader::Payload<'_>| visitor(entry, data);
    let table = match filter {
        Filter::Zstd => frames(&source)?,
        _ => None,
    };
    let mut checked = false;
    if let Some(table) = table {
        checked = table.has_checksums(&*source)?;
        let report = |at: u64, member: Option<PathBuf>, error: Error| {
            let error = error.context(format!("at byte {at} of the tar"));
            lost.borrow_mut().push(Lost { member, error });
        };
        let mut input = Frames {
            inner: FramedReader::new(source.clone(), Arc::new(table))?,
            state: &state,
            damaged: None,
            lost: &lost,
            progress,
        };
        reader::salvage(&mut input, &state, None, &report, &mut visitor)?;
    } else {
        let place = if filter == Filter::None {
            "archive"
        } else {
            "tar"
        };
        let report = |at: u64, member: Option<PathBuf>, error: Error| {
            let error = error.context(format!("at byte {at} of the {place}"));
            lost.borrow_mut().push(Lost { member, error });
        };
        if filter == Filter::None {
            let peek = |at| {
                let mut block = [0; 512];
                let n = read_at_most(&*source, &mut block, at).ok()?;
                // Right at the end counts too: an archive can lack its end mark.
                (n == 512 || n == 0 && at == source.len()).then_some(block)
            };
            let input = io::BufReader::with_capacity(256 * 1024, whole());
            reader::salvage(input, &state, Some(&peek), &report, &mut visitor)?;
        } else {
            let failure = RefCell::new(None);
            let decoded = match filter.reader(whole()) {
                Ok(decoded) => decoded,
                Err(error) if damage(&error) => {
                    return Ok(Found {
                        lost: vec![Lost {
                            member: None,
                            error,
                        }],
                        checked,
                    });
                }
                Err(error) => return Err(error),
            };
            let mut input = Broken {
                inner: decoded,
                state: &state,
                position: 0,
                failure: &failure,
            };
            reader::salvage(&mut input, &state, None, &report, &mut visitor)?;
            // The checksum at the end vouches for everything, if it was reached.
            checked = !state.broken.get() && ends_in_checksum(filter, &*source)?;
            if let Some((at, message)) = failure.take() {
                let error = Error::corrupt(format!(
                    "the compressed data is damaged ({message}); nothing after byte {at} of the \
                     tar can be read"
                ));
                lost.borrow_mut().push(Lost {
                    member: None,
                    error,
                });
            }
        }
    }
    Ok(Found {
        lost: lost.into_inner(),
        checked,
    })
}

fn ends_in_checksum(filter: Filter, source: &dyn Source) -> io::Result<bool> {
    let mut header = [0; 8];
    read_at_most(source, &mut header, 0)?;
    Ok(match filter {
        Filter::Zstd => header[4] & 0x04 != 0,
        Filter::Xz => header[7] & 0x0f != 0,
        filter => filter != Filter::None,
    })
}

/// A decoder that nothing can be read from after its first failure.
struct Broken<'a, R> {
    inner: R,
    state: &'a Salvage,
    position: u64,
    failure: &'a RefCell<Option<(u64, String)>>,
}

impl<R: Read> Read for Broken<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.state.broken.get() {
            return Ok(0);
        }
        match self.inner.read(buf) {
            Ok(n) => {
                self.position += n as u64;
                Ok(n)
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
            Err(error) => {
                let error = Error::from(error);
                if !damage(&error) {
                    return Err(io::Error::other(error));
                }
                self.state.broken.set(true);
                *self.failure.borrow_mut() = Some((self.position, error.message()));
                Err(io::Error::new(io::ErrorKind::InvalidData, error))
            }
        }
    }
}

/// The tar in a zstd file of independent frames, with the damaged ones passed over.
struct Frames<'a> {
    inner: FramedReader,
    state: &'a Salvage,
    /// Where the damaged frame at hand ends in the tar, and whether its lost headers are reported.
    damaged: Option<(usize, u64, bool)>,
    lost: &'a RefCell<Vec<Lost>>,
    progress: &'a Progress,
}

impl Frames<'_> {
    fn place(&self, frame: usize) -> String {
        let bytes = self.inner.table().compressed_range(frame);
        format!("bytes {} to {} of the archive", bytes.start, bytes.end)
    }

    /// Zeros for what is left of the damaged frame.
    fn zeros(&mut self, buf: &mut [u8]) -> usize {
        let Some((frame, end, reported)) = self.damaged else {
            return 0;
        };
        let n = (end - self.inner.position()).min(buf.len() as u64) as usize;
        buf[..n].fill(0);
        self.inner.advance(n as u64);
        // Headers are read as one byte and the other 511.
        if self.state.stage.get() == Stage::Header && n >= 511 {
            self.state.loss.set(Loss::Possible);
            if !reported {
                self.damaged = Some((frame, end, true));
                self.lost.borrow_mut().push(Lost {
                    member: None,
                    error: Error::corrupt(format!(
                        "{} are damaged, with the names of the members that start there",
                        self.place(frame)
                    )),
                });
            }
        }
        n
    }
}

impl Read for Frames<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some((_, end, _)) = self.damaged {
            if self.inner.position() < end {
                return Ok(self.zeros(buf));
            }
            self.damaged = None;
        }
        match self.inner.read(buf) {
            Err(error) if reader::is_damage(&error) => {
                let table = self.inner.table();
                let frame = table.frame_at(self.inner.position());
                self.damaged = Some((frame, table.decoded_range(frame).end, false));
                if self.state.stage.get() == Stage::Contents {
                    let message = format!("{} are damaged", self.place(frame));
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        Error::corrupt(message),
                    ));
                }
                Ok(self.zeros(buf))
            }
            result => {
                if self.progress.is_active() {
                    let at = self.inner.table().compressed_at(self.inner.position());
                    self.progress.external_input(at);
                }
                result
            }
        }
    }
}

/// The frames of a zstd file, when it has more than one of a size that can be read whole. The seek
/// table is used if it agrees with the frames; otherwise they are found one after the other.
fn frames(source: &Arc<dyn Source>) -> Result<Option<SeekTable>> {
    if let Some(table) = SeekTable::read(&**source)?
        && table.agrees(&**source)?
    {
        let full = (0..table.frames()).filter(|&n| !table.decoded_range(n).is_empty());
        return Ok((full.count() > 1).then_some(table));
    }
    let magic = zstd::zstd_safe::MAGICNUMBER.to_le_bytes();
    let mut found: Vec<Frame> = Vec::new();
    let mut at = 0;
    while at < source.len() {
        crate::check_interrupt()?;
        let mut start = [0; 8];
        let n = read_at_most(&**source, &mut start, at)?;
        // Seek tables, manifests and other frames without contents.
        if n == 8 && start[0] & 0xf0 == 0x50 && start[1..4] == [0x2a, 0x4d, 0x18] {
            let len = u32::from_le_bytes(start[4..].try_into().expect("four bytes"));
            let end = at + 8 + u64::from(len);
            if end <= source.len() {
                found.push(Frame::known(at, 0));
                at = end;
                continue;
            }
        }
        if start[..4] == magic
            && let Some((packed, size)) = decode_frame(source, at)?
        {
            found.push(Frame::known(at, size));
            at += packed;
            continue;
        }
        // One damaged frame, up to the next that starts like one.
        let next = find(&**source, at + 1, &magic)?.unwrap_or(source.len());
        let mut header = [0; 18];
        let n = read_at_most(&**source, &mut header, at)?;
        let stated = zstd::zstd_safe::get_frame_content_size(&header[..n])
            .ok()
            .flatten()
            .filter(|_| start[..4] == magic);
        // What follows the last frame can be a seek table that starts badly.
        let table = next == source.len() && start[..4] != magic && ends_in_table(&**source)?;
        found.push(Frame {
            start: at,
            size: if table { Some(0) } else { None },
            stated,
        });
        at = next;
    }
    // In a single frame everything up to the damage can be read, though not checked.
    let common = found
        .iter()
        .filter_map(|frame| frame.size)
        .max()
        .unwrap_or(0);
    if common == 0 || found.iter().filter(|frame| frame.size != Some(0)).count() < 2 {
        return Ok(None);
    }
    let mut starts = Vec::with_capacity(found.len());
    let mut out = 0;
    for i in 0..found.len() {
        starts.push((found[i].start, out));
        out += match found[i].size {
            Some(size) => size,
            None => {
                // The header can be what is damaged, so its word counts only if it is likely.
                let guess = found[i]
                    .stated
                    .filter(|&size| size <= common)
                    .unwrap_or(common);
                // The next header is at a multiple of 512, which corrects a wrong guess.
                match next_header(source, &found[i + 1..])? {
                    Some(at) => guess + (512 - (out + guess + at) % 512) % 512,
                    None => guess,
                }
            }
        };
    }
    Ok(Some(SeekTable::from_starts(&starts, (source.len(), out))))
}

struct Frame {
    start: u64,
    /// Its decoded size; unknown when it is damaged.
    size: Option<u64>,
    /// The size that its header states.
    stated: Option<u64>,
}

impl Frame {
    fn known(start: u64, size: u64) -> Self {
        Self {
            start,
            size: Some(size),
            stated: None,
        }
    }
}

/// The compressed and decoded sizes of the frame at `at`, if it is whole and not too big.
fn decode_frame(source: &Arc<dyn Source>, at: u64) -> Result<Option<(u64, u64)>> {
    let input = Cursor::new(source.clone(), at, u64::MAX);
    let decoder = zstd::stream::read::Decoder::new(codec::Source(input))?;
    let mut decoder = codec::Decoded::new(decoder.single_frame());
    let limit = crate::codec::seekable::MAX_FRAME_SIZE as u64;
    match crate::copy(&mut (&mut decoder).take(limit + 1), &mut io::sink()) {
        Ok(size) if size <= limit => {
            let input = decoder.decoder.finish();
            let unread = input.buffer().len() as u64;
            Ok(Some((input.get_ref().0.position() - unread, size)))
        }
        Ok(_) => Ok(None),
        Err(error) => {
            let error = Error::from(error);
            if damage(&error) { Ok(None) } else { Err(error) }
        }
    }
}

/// Where the first tar header in the frames is, counted from the start of the first. Only good
/// frames up to the next damaged one are looked at.
fn next_header(source: &Arc<dyn Source>, frames: &[Frame]) -> Result<Option<u64>> {
    let mut before = 0;
    for frame in frames {
        let Some(size) = frame.size else {
            return Ok(None);
        };
        let input = Cursor::new(source.clone(), frame.start, u64::MAX);
        let mut decoded = Vec::new();
        if size > 0 {
            zstd::stream::read::Decoder::new(input)?
                .single_frame()
                .read_to_end(&mut decoded)?;
        }
        let header = decoded.windows(512).position(|block| {
            block[257..262] == *b"ustar"
                && reader::header_checksum(::tar::Header::from_byte_slice(block)).is_ok()
        });
        if let Some(at) = header {
            return Ok(Some(before + at as u64));
        }
        before += size;
    }
    Ok(None)
}

pub(crate) fn ends_in_table(source: &dyn Source) -> io::Result<bool> {
    let mut end = [0; 4];
    let at = source.len().saturating_sub(4);
    Ok(read_at_most(source, &mut end, at)? == 4
        && u32::from_le_bytes(end) == crate::codec::seekable::SEEKABLE_MAGIC)
}

/// Where `pattern` next is, from `at`.
fn find(source: &dyn Source, mut at: u64, pattern: &[u8]) -> Result<Option<u64>> {
    let mut buffer = vec![0; 256 * 1024];
    loop {
        crate::check_interrupt()?;
        let n = read_at_most(source, &mut buffer, at)?;
        if let Some(found) = buffer[..n]
            .windows(pattern.len())
            .position(|part| part == pattern)
        {
            return Ok(Some(at + found as u64));
        }
        if n < buffer.len() {
            return Ok(None);
        }
        at += (n - (pattern.len() - 1)) as u64;
    }
}

fn visit_zip(
    path: &Path,
    file: File,
    source: Arc<dyn Source>,
    visitor: &mut Visitor<'_>,
) -> Result<Vec<Lost>> {
    let mut lost = Vec::new();
    let index = match ArchiveIndex::open_file(path, file, &OpenOptions::new()) {
        Ok(index) => index,
        Err(error) if damage(&error) => {
            lost.push(Lost {
                member: None,
                error: error.context(
                    "the ZIP's directory is damaged; files are recovered by the header in front of \
                     each, without permissions and links",
                ),
            });
            let store = local_headers(&source)?;
            ArchiveIndex::assemble(
                path.to_owned(),
                Format::Zip,
                source.clone(),
                store,
                Facts {
                    solid: Some(false),
                    ..Facts::default()
                },
            )
        }
        Err(error) => return Err(error),
    };
    let mut position = 0;
    crate::job::visit_index(
        &index,
        |entry| {
            let id = super::EntryId(position);
            position += 1;
            // A name that differs from the one at the member is damaged in one of the two.
            let same = index.has_local_name(id);
            if let Err(error) = same {
                lost.push(Lost {
                    member: Some(entry.path.clone()),
                    error,
                });
                return false;
            }
            true
        },
        |entry, data| visitor(entry, data),
    )?;
    Ok(lost)
}

impl ArchiveIndex {
    /// Fails when the ZIP member's own header isn't there or has another name.
    fn has_local_name(&self, id: super::EntryId) -> Result<()> {
        let record = &self.store.records[id.0 as usize];
        let mut header = vec![0; 30 + record.name_len as usize + 1];
        let n = read_at_most(&*self.source, &mut header, record.header)?;
        let bad = || Error::corrupt(format!("its header at byte {} is damaged", record.header));
        if n < 30 || !header.starts_with(&zip::LOCAL.to_le_bytes()) {
            return Err(bad());
        }
        let len = usize::from(u16::from_le_bytes([header[26], header[27]]));
        let name = self.store.name(record);
        // A name given in a Unicode field differs from the plain one.
        if record.has(flag::UTF8) && header[7] & 8 == 0 {
            return Ok(());
        }
        match header.get(30..(30 + len).min(n)) {
            Some(local) if super::scan::trim_slash(local) == name => Ok(()),
            // Either name can be the damaged one.
            Some(local) => Err(Error::corrupt(format!(
                "its header at byte {} has another name, {}",
                record.header,
                String::from_utf8_lossy(local)
            ))),
            None => Err(bad()),
        }
    }
}

/// The members of a ZIP by the headers in front of each, for when the directory is gone.
fn local_headers(source: &Arc<dyn Source>) -> Result<Store> {
    let mut builder = Builder::default();
    let signature = zip::LOCAL.to_le_bytes();
    let mut at = 0;
    while let Some(start) = find(&**source, at, &signature)? {
        at = start + 4;
        let mut fixed = [0; 30];
        if read_at_most(&**source, &mut fixed, start)? < fixed.len() {
            break;
        }
        let short = |at: usize| u16::from_le_bytes([fixed[at], fixed[at + 1]]);
        let mut variable = vec![0; usize::from(short(26)) + usize::from(short(28))];
        if short(26) == 0 || read_at_most(&**source, &mut variable, start + 30)? < variable.len() {
            continue;
        }
        let name = &variable[..usize::from(short(26))];
        let data = start + 30 + variable.len() as u64;
        let Some(local) = zip::local(&fixed, &variable) else {
            continue;
        };
        let (crc, packed, size) = if short(6) & 8 == 0 {
            (local.crc, local.packed, local.size)
        } else {
            match descriptor(&**source, data)? {
                Some(sizes) => sizes,
                None => continue,
            }
        };
        let Some(end) = data.checked_add(packed).filter(|&end| end <= source.len()) else {
            continue;
        };
        let directory = name.ends_with(b"/");
        let kind = if directory {
            kind::DIRECTORY
        } else {
            kind::FILE
        };
        let mut record = builder.record(super::scan::trim_slash(name), kind)?;
        record.method = local.method;
        record.size = size;
        record.packed = packed;
        record.crc = crc;
        record.header = start;
        record.flags |= flag::PACKED | flag::SIZE | flag::CRC;
        if short(6) & (1 << 11) != 0 {
            record.flags |= flag::UTF8;
        }
        if short(6) & 1 != 0 {
            record.flags |= flag::ENCRYPTED;
        }
        if let Some(seconds) = local.modified {
            record.set_time(super::store::Time::Modified, seconds, 0);
        }
        builder.push(record)?;
        at = end;
    }
    Ok(builder.finish())
}

/// The CRC and sizes after a member that was written without knowing them, from where its data
/// starts. The right one states its own distance.
fn descriptor(source: &dyn Source, data: u64) -> Result<Option<(u32, u64, u64)>> {
    let mut at = data;
    while let Some(found) = find(source, at, b"PK\x07\x08")? {
        let mut bytes = [0; 24];
        let n = read_at_most(source, &mut bytes, found)?;
        let packed = found - data;
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four"));
        let long = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight"));
        if n >= 24 && long(8) == packed {
            return Ok(Some((word(4), packed, long(16))));
        }
        if n >= 16 && u64::from(word(8)) == packed {
            return Ok(Some((word(4), packed, u64::from(word(12)))));
        }
        at = found + 4;
    }
    Ok(None)
}
