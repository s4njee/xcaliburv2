//! Discover filesystem holes and encode GNU and POSIX/PAX sparse maps.
use super::Style;
use super::metadata::Fields;
use crate::ErrorKind;
use crate::error::{Context, Result, bail, ensure, require};
use crate::platform::Metadata;
#[cfg(unix)]
use crate::platform::MetadataExt;
use crate::stream::tap::Tap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
#[cfg(unix)]
use std::os::fd::AsRawFd;
use tar::{EntryType, GnuExtSparseHeader, GnuSparseHeader, Header};

const BLOCK: usize = 512;
const MAX_EXTENTS: usize = 1_000_000;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoleDetection {
    #[default]
    Seek,
    Raw,
}

#[derive(Default)]
pub struct SparseOptions {
    pub enabled: bool,
    pub detection: HoleDetection,
    pub version: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug)]
struct Extent {
    offset: u64,
    length: u64,
}

pub(super) struct SparseMap {
    logical: u64,
    extents: Vec<Extent>,
}

impl SparseOptions {
    pub(super) fn discover(
        &self,
        file: &mut File,
        opened: &Metadata,
        size: u64,
    ) -> Result<Option<SparseMap>> {
        if !self.enabled || size == 0 || !potentially_sparse(opened, size) {
            return Ok(None);
        }
        let mut extents = match self.detection {
            HoleDetection::Seek => {
                #[cfg(target_os = "macos")]
                if stored_elsewhere(file)? {
                    return Ok(None);
                }
                if let Some(map) = seek_extents(file, size)? {
                    map
                } else {
                    raw_extents(file, size)?
                }
            }
            HoleDetection::Raw => raw_extents(file, size)?,
        };
        let last_end = extents
            .last()
            .map_or(0, |entry| entry.offset + entry.length);
        if extents.len() == 1 && extents[0].offset == 0 && last_end == size {
            file.rewind()?;
            return Ok(None);
        }
        if last_end < size {
            push_extent(&mut extents, size, 0)?;
        }
        file.rewind()?;
        Ok(Some(SparseMap {
            logical: size,
            extents,
        }))
    }
}

#[cfg(unix)]
fn potentially_sparse(opened: &Metadata, size: u64) -> bool {
    opened.blocks().saturating_mul(512) < size
}

#[cfg(windows)]
fn potentially_sparse(opened: &Metadata, _: u64) -> bool {
    use cap_std::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE;
    opened.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0
}

fn push_extent(entries: &mut Vec<Extent>, offset: u64, length: u64) -> Result<()> {
    if length != 0
        && let Some(last) = entries.last_mut()
        && last.offset + last.length == offset
    {
        last.length += length;
        return Ok(());
    }
    ensure!(entries.len() < MAX_EXTENTS, "too many sparse extents");
    entries.push(Extent { offset, length });
    Ok(())
}

/// A file that macOS has compressed, or a cloud file that isn't downloaded, has no data of its
/// own on disk. `SEEK_DATA` reports one big hole, though the file reads normally.
#[cfg(target_os = "macos")]
fn stored_elsewhere(file: &File) -> io::Result<bool> {
    use std::os::macos::fs::MetadataExt as _;
    const SF_DATALESS: u32 = 0x4000_0000;
    Ok(file.metadata()?.st_flags() & (libc::UF_COMPRESSED | SF_DATALESS) != 0)
}

/// Other macOS filesystems, network ones included, may not report holes reliably.
#[cfg(target_os = "macos")]
fn is_apfs(file: &File) -> io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the descriptor is open and `info` has room for the result.
    if unsafe { libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so it filled `info`.
    let name = unsafe { info.assume_init() }.f_fstypename;
    Ok(name.iter().map(|&c| c as u8).take(5).eq(*b"apfs\0"))
}

#[cfg(unix)]
fn seek_extents(file: &mut File, size: u64) -> Result<Option<Vec<Extent>>> {
    #[cfg(target_os = "macos")]
    if !is_apfs(file)? {
        return Ok(None);
    }
    let mut entries = Vec::new();
    let mut position = 0;
    let offset = |position: u64, whence| -> io::Result<u64> {
        let position = libc::off_t::try_from(position).map_err(io::Error::other)?;
        // SAFETY: file stays alive during the seek and no other thread uses this handle.
        let offset = unsafe { libc::lseek(file.as_raw_fd(), position, whence) };
        offset.try_into().map_err(|_| io::Error::last_os_error())
    };
    while position < size {
        crate::check_interrupt()?;
        let start = match offset(position, libc::SEEK_DATA) {
            Ok(data) => data,
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => break,
            Err(error)
                if error.raw_os_error() == Some(libc::EINVAL)
                    || error.kind() == io::ErrorKind::Unsupported =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error).context("finding sparse data"),
        };
        if start >= size {
            break;
        }
        let end = match offset(start, libc::SEEK_HOLE) {
            Ok(hole) => hole.min(size),
            Err(error)
                if error.raw_os_error() == Some(libc::EINVAL)
                    || error.kind() == io::ErrorKind::Unsupported =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error).context("finding sparse hole"),
        };
        ensure!(
            start >= position && end > start,
            "filesystem returned an invalid sparse extent"
        );
        push_extent(&mut entries, start, end - start)?;
        position = end;
    }
    Ok(Some(entries))
}

#[cfg(windows)]
fn seek_extents(_: &mut File, _: u64) -> Result<Option<Vec<Extent>>> {
    Ok(None)
}

fn raw_extents(file: &mut File, size: u64) -> Result<Vec<Extent>> {
    let mut entries = Vec::new();
    let mut position = 0;
    let mut buffer = [0; 64 * 1024];
    file.rewind()?;
    while position < size {
        crate::check_interrupt()?;
        let n = (size - position).min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n])?;
        for (i, block) in buffer[..n].chunks(BLOCK).enumerate() {
            if block.iter().any(|&byte| byte != 0) {
                push_extent(
                    &mut entries,
                    position + (i * BLOCK) as u64,
                    block.len() as u64,
                )?;
            }
        }
        position += n as u64;
    }
    Ok(entries)
}

impl SparseMap {
    /// A map of a file of `size` bytes with data in `ranges`. GNU tar misreads a range that doesn't
    /// have whole blocks, unless it is the last, so some zeros are stored after such a range.
    pub(super) fn of(size: u64, ranges: &[Range<u64>]) -> Result<Self> {
        let mut extents: Vec<Extent> = Vec::new();
        let mut end = 0;
        for range in ranges {
            require!(
                range.start >= end && range.end > range.start && range.end <= size,
                ErrorKind::InvalidRequest,
                "the ranges with data are not in order, or not in the file"
            );
            end = range.end;
            if let Some(last) = extents.last_mut() {
                let stored = last.offset + last.length.next_multiple_of(BLOCK as u64);
                if range.start <= stored {
                    last.length = range.end.max(stored) - last.offset;
                    continue;
                }
                last.length = stored - last.offset;
            }
            push_extent(&mut extents, range.start, range.end - range.start)?;
        }
        if let Some(last) = extents.last_mut() {
            let stored = last.length.next_multiple_of(BLOCK as u64);
            last.length = stored.min(size - last.offset);
        }
        if extents
            .last()
            .is_none_or(|last| last.offset + last.length < size)
        {
            push_extent(&mut extents, size, 0)?;
        }
        Ok(Self {
            logical: size,
            extents,
        })
    }

    /// Where the data is that the member holds.
    pub(super) fn ranges(&self) -> Vec<Range<u64>> {
        self.extents
            .iter()
            .filter(|extent| extent.length != 0)
            .map(|extent| extent.offset..extent.offset + extent.length)
            .collect()
    }

    pub(super) fn prepare(
        &self,
        header: &mut Header,
        style: Style,
        options: &SparseOptions,
        name: &[u8],
        pax: &mut Fields,
    ) -> Result<Vec<u8>> {
        let bytes = self.extents.iter().map(|item| item.length).sum::<u64>();
        if style == Style::Gnu {
            header.set_entry_type(EntryType::GNUSparse);
            header.set_size(bytes);
            let gnu = header
                .as_gnu_mut()
                .context("sparse archive needs a GNU header")?;
            gnu.set_real_size(self.logical);
            let mut prefix = Vec::new();
            let embedded = gnu.sparse.len();
            fill(&mut gnu.sparse, &self.extents);
            if let Some(rest) = self.extents.get(embedded..).filter(|rest| !rest.is_empty()) {
                gnu.set_is_extended(true);
                let length = GnuExtSparseHeader::new().sparse.len();
                let mut chunks = rest.chunks(length).peekable();
                while let Some(extents) = chunks.next() {
                    let mut record = GnuExtSparseHeader::new();
                    fill(&mut record.sparse, extents);
                    record.set_is_extended(chunks.peek().is_some());
                    prefix.extend_from_slice(record.as_bytes());
                }
            }
            return Ok(prefix);
        }
        ensure!(
            style == Style::Pax,
            "sparse archives require GNU or POSIX/PAX format"
        );
        let mut map = Vec::new();
        match options.version.unwrap_or((1, 0)) {
            version @ ((0, 0) | (0, 1)) => {
                field(pax, b"GNU.sparse.size", self.logical);
                field(pax, b"GNU.sparse.numblocks", self.extents.len() as u64);
                if version == (0, 0) {
                    for extent in &self.extents {
                        field(pax, b"GNU.sparse.offset", extent.offset);
                        field(pax, b"GNU.sparse.numbytes", extent.length);
                    }
                } else {
                    pax.push((b"GNU.sparse.name".to_vec(), name.to_vec()));
                    for (i, extent) in self.extents.iter().enumerate() {
                        if i != 0 {
                            map.push(b',');
                        }
                        write!(&mut map, "{},{}", extent.offset, extent.length)?;
                    }
                    pax.push((b"GNU.sparse.map".to_vec(), std::mem::take(&mut map)));
                }
            }
            (1, 0) => {
                field(pax, b"GNU.sparse.major", 1);
                field(pax, b"GNU.sparse.minor", 0);
                pax.push((b"GNU.sparse.name".to_vec(), name.to_vec()));
                field(pax, b"GNU.sparse.realsize", self.logical);
                writeln!(&mut map, "{}", self.extents.len())?;
                for extent in &self.extents {
                    writeln!(&mut map, "{}\n{}", extent.offset, extent.length)?;
                }
                map.resize(map.len().next_multiple_of(BLOCK), 0);
            }
            (major, minor) => bail!("unsupported PAX sparse version {major}.{minor}"),
        }
        header.set_size(
            bytes
                .checked_add(map.len() as u64)
                .context("sparse archive size overflow")?,
        );
        Ok(map)
    }

    pub(super) fn read_from<'a, T: Tap>(
        &'a self,
        file: &'a mut File,
        tap: Option<&'a mut T>,
    ) -> ExtentReader<'a, T> {
        ExtentReader {
            file,
            entries: self.extents.iter(),
            remaining: 0,
            logical: self.logical,
            position: 0,
            tap,
        }
    }
}

fn fill(destination: &mut [GnuSparseHeader], extents: &[Extent]) {
    for (entry, extent) in destination.iter_mut().zip(extents) {
        entry.set_offset(extent.offset);
        entry.set_length(extent.length);
    }
}

fn field(pax: &mut Fields, key: &[u8], value: u64) {
    pax.push((key.to_vec(), value.to_string().into_bytes()));
}

pub(super) struct ExtentReader<'a, T> {
    file: &'a mut File,
    entries: std::slice::Iter<'a, Extent>,
    remaining: u64,
    logical: u64,
    position: u64,
    tap: Option<&'a mut T>,
}

impl<T: Tap> ExtentReader<'_, T> {
    pub(super) fn finish(self) -> io::Result<()> {
        if let Some(tap) = self.tap {
            tap.update_zeros(self.logical - self.position)?;
        }
        Ok(())
    }
}

impl<T: Tap> Read for ExtentReader<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        crate::check_interrupt()?;
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            let Some(entry) = self.entries.find(|entry| entry.length != 0) else {
                return Ok(0);
            };
            self.file.seek(SeekFrom::Start(entry.offset))?;
            if let Some(tap) = self.tap.as_deref_mut() {
                tap.update_zeros(entry.offset - self.position)?;
                self.position = entry.offset;
            }
            self.remaining = entry.length;
        }
        let n = self.remaining.min(buf.len() as u64) as usize;
        let n = self.file.read(&mut buf[..n])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "sparse input shrank while archiving",
            ));
        }
        self.remaining -= n as u64;
        if let Some(tap) = self.tap.as_deref_mut() {
            tap.update(&buf[..n]);
            self.position += n as u64;
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::tap::Blake3;

    #[test]
    fn manifest_tap_includes_all_holes_in_a_sparse_member() {
        let mut file = tempfile::tempfile().unwrap();
        let mut expected = vec![0; 256 * 1024];
        let mut extents = Vec::new();
        for offset in [4096, 128 * 1024] {
            file.seek(SeekFrom::Start(offset as u64)).unwrap();
            file.write_all(b"xyz").unwrap();
            expected[offset..offset + 3].copy_from_slice(b"xyz");
            extents.push(Extent {
                offset: offset as u64,
                length: 3,
            });
        }
        file.set_len(expected.len() as u64).unwrap();
        let map = SparseMap {
            logical: expected.len() as u64,
            extents,
        };
        let mut tap = Blake3::default();
        let mut stored = [0; 6];
        let mut reader = map.read_from(&mut file, Some(&mut tap));
        reader.read_exact(&mut stored).unwrap();
        reader.finish().unwrap();
        assert_eq!(&stored, b"xyzxyz");
        assert_eq!(tap.finish(), blake3::hash(&expected));

        let empty = SparseMap {
            logical: 256 * 1024,
            extents: Vec::new(),
        };
        let mut tap = Blake3::default();
        empty.read_from(&mut file, Some(&mut tap)).finish().unwrap();
        expected.fill(0);
        assert_eq!(tap.finish(), blake3::hash(&expected));
    }
}
