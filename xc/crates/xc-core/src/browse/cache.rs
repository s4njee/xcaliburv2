//! Indexes kept on disk, so that opening an unchanged archive again does not
//! read it again.
//!
//! One file per archive, named after a hash of the archive's canonical path.
//! It holds the archive's identity (path, size, modification time, device
//! and inode) and the index itself. A cached index is used only while all
//! of them still match.

use super::Facts;
use super::framed::SeekTable;
use super::source::Identity;
use super::store::{NONE, Record, Store, kind};
use crate::archive::Format;
use crate::codec::Filter;
use crate::error::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"xcindex\0";
/// Raised when the layout or interpretation of indexed records changes.
const VERSION: u32 = 10;
/// Records and the name table are stored in this machine's byte order.
const ORDER: u32 = 0x0102_0304;

/// A directory of cached archive indexes.
///
/// Give one to [`super::OpenOptions::cache`]. Entries for archives that
/// changed are rebuilt on the next open; nothing else removes them, so a
/// caller that cares about disk use clears the directory now and then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexCache {
    dir: PathBuf,
}

impl IndexCache {
    /// A cache in `dir`, which is created when first written to.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The usual place: the suite's `~/.cache/xcalibur/xc/index` (plan.md §5.4), under
    /// `$XDG_CACHE_HOME` when that is set. None without either variable. An index left in the
    /// earlier `~/.cache/xc/index` is not read: it is rebuilt here when needed.
    pub fn default_location() -> Option<PathBuf> {
        let base = x_config::cache_home_in(&x_config::process_env)?;
        Some(base.join(x_config::SUITE).join("xc").join("index"))
    }

    /// The cache's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_for(&self, archive: &Path) -> PathBuf {
        let hash = fnv(archive.as_os_str().as_bytes());
        self.dir.join(format!("{hash:016x}.idx"))
    }

    /// The cached index of `archive`, if there is one for this identity.
    pub(crate) fn load(
        &self,
        archive: &Path,
        identity: &Identity,
    ) -> Option<(Format, Store, Facts)> {
        let mut file = fs::File::open(self.file_for(archive)).ok()?;
        let size = file.metadata().ok()?.len();
        read(&mut file, size, archive, identity).ok().flatten()
    }

    /// The files called `names`, in that order, from the cached index of `archive`, without
    /// reading the rest of it. None if any of them is not there, or is no plain file: then the
    /// whole index has to be looked at.
    pub(crate) fn find(
        &self,
        archive: &Path,
        identity: &Identity,
        names: &[&[u8]],
    ) -> Option<(Format, Store, Facts)> {
        let file = fs::File::open(self.file_for(archive)).ok()?;
        find(&file, archive, identity, names).ok().flatten()
    }

    /// Keep the index of `archive`. A failure only means the next open
    /// reads the archive again, so it is not an error.
    pub(crate) fn save(
        &self,
        archive: &Path,
        identity: &Identity,
        format: Format,
        store: &Store,
        facts: &Facts,
    ) {
        let _ = (|| -> Result<()> {
            fs::create_dir_all(&self.dir)?;
            let mut temporary = tempfile::NamedTempFile::new_in(&self.dir)?;
            {
                let mut out = BufWriter::with_capacity(1 << 20, temporary.as_file_mut());
                write(&mut out, archive, identity, format, store, facts)?;
                out.flush()?;
            }
            temporary
                .persist(self.file_for(archive))
                .map_err(|error| error.error)
                .context("saving the index")?;
            Ok(())
        })();
    }
}

fn format_code(format: Format) -> u8 {
    match format {
        Format::Tar(filter) => match filter {
            Filter::None => 0,
            Filter::Gzip => 1,
            Filter::Bzip2 => 2,
            Filter::Bzip3 => 3,
            Filter::Xz => 4,
            Filter::Zstd => 5,
        },
        Format::Zip => 10,
        Format::SevenZip => 11,
        Format::Rar => 12,
        Format::ReadOnly => 13,
    }
}

fn format_of(code: u8) -> Option<Format> {
    Some(match code {
        0 => Format::Tar(Filter::None),
        1 => Format::Tar(Filter::Gzip),
        2 => Format::Tar(Filter::Bzip2),
        3 => Format::Tar(Filter::Bzip3),
        4 => Format::Tar(Filter::Xz),
        5 => Format::Tar(Filter::Zstd),
        10 => Format::Zip,
        11 => Format::SevenZip,
        12 => Format::Rar,
        13 => Format::ReadOnly,
        _ => return None,
    })
}

fn put_bytes(out: &mut impl Write, bytes: Option<&[u8]>) -> io::Result<()> {
    match bytes {
        None => out.write_all(&u64::MAX.to_le_bytes()),
        Some(bytes) => {
            out.write_all(&(bytes.len() as u64).to_le_bytes())?;
            out.write_all(bytes)
        }
    }
}

fn write(
    out: &mut impl Write,
    archive: &Path,
    identity: &Identity,
    format: Format,
    store: &Store,
    facts: &Facts,
) -> io::Result<()> {
    out.write_all(MAGIC)?;
    out.write_all(&VERSION.to_le_bytes())?;
    out.write_all(&ORDER.to_ne_bytes())?;
    put_bytes(out, Some(archive.as_os_str().as_bytes()))?;
    for value in [
        identity.len,
        identity.modified.0 as u64,
        identity.modified.1 as u64,
        identity.device,
        identity.inode,
    ] {
        out.write_all(&value.to_le_bytes())?;
    }
    let solid = match facts.solid {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    };
    out.write_all(&[
        format_code(format),
        u8::from(facts.encrypted_headers),
        solid,
        u8::from(facts.multi_volume),
    ])?;
    out.write_all(&facts.prefix.to_le_bytes())?;
    put_bytes(out, facts.comment.as_deref())?;
    put_bytes(out, facts.creator.as_deref().map(str::as_bytes))?;
    put_bytes(out, facts.format_name.as_deref().map(str::as_bytes))?;
    let blocks = facts.blocks.as_ref().map(|table| table.offsets());
    let count = blocks.as_ref().map_or(0, |offsets| offsets.len() as u64);
    out.write_all(&count.to_le_bytes())?;
    for (packed, decoded) in blocks.into_iter().flatten() {
        out.write_all(&packed.to_le_bytes())?;
        out.write_all(&decoded.to_le_bytes())?;
    }
    out.write_all(&(store.records.len() as u64).to_le_bytes())?;
    // SAFETY: Record is repr(C), all integers and without padding (its
    // size is asserted), so its bytes are fully initialized.
    let records = unsafe {
        std::slice::from_raw_parts(
            store.records.as_ptr().cast::<u8>(),
            std::mem::size_of_val(store.records.as_slice()),
        )
    };
    out.write_all(records)?;
    put_bytes(out, Some(&store.bytes))?;
    out.write_all(&(store.owners.len() as u64).to_le_bytes())?;
    for owner in &store.owners {
        put_bytes(out, Some(owner))?;
    }
    out.write_all(&(store.comments.len() as u64).to_le_bytes())?;
    for (id, comment) in &store.comments {
        out.write_all(&u64::from(*id).to_le_bytes())?;
        put_bytes(out, Some(comment))?;
    }
    let mut table: Vec<Slot> = store
        .records
        .iter()
        .zip(0u32..)
        .map(|(record, id)| (hash(plain(store.name(record))), id))
        .collect();
    table.sort_unstable();
    for (hash, id) in table {
        out.write_all(&hash.to_ne_bytes())?;
        out.write_all(&id.to_ne_bytes())?;
    }
    Ok(())
}

/// An entry of the table that ends the file: the hash of a name and the number of its record,
/// sorted.
type Slot = (u32, u32);
const SLOT: u64 = 8;

/// A member's name without a leading `./` or trailing `/`.
fn plain(name: &[u8]) -> &[u8] {
    let name = name.strip_prefix(b"./").unwrap_or(name);
    name.strip_suffix(b"/").unwrap_or(name)
}

/// FNV-1a, which is stable across Rust releases, unlike the standard hasher.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn hash(name: &[u8]) -> u32 {
    let hash = fnv(name);
    (hash ^ hash >> 32) as u32
}

fn slot(file: &fs::File, table: u64, at: u64) -> io::Result<Slot> {
    let mut bytes = [0; SLOT as usize];
    file.read_exact_at(&mut bytes, table + at * SLOT)?;
    let [a, b, c, d, e, f, g, h] = bytes;
    Ok((
        u32::from_ne_bytes([a, b, c, d]),
        u32::from_ne_bytes([e, f, g, h]),
    ))
}

fn find(
    file: &fs::File,
    archive: &Path,
    identity: &Identity,
    names: &[&[u8]],
) -> io::Result<Option<(Format, Store, Facts)>> {
    let damaged = || io::Error::from(io::ErrorKind::InvalidData);
    let size = file.metadata()?.len();
    let mut input = io::BufReader::new(file);
    let Some((format, facts, count)) = head(&mut input, size, archive, identity)? else {
        return Ok(None);
    };
    let records = input.stream_position()?;
    let text = records + count * RECORD;
    let table = size.checked_sub(count * SLOT).ok_or_else(damaged)?;
    let mut length = [0; 8];
    file.read_exact_at(&mut length, text)?;
    let length = u64::from_le_bytes(length);
    if (text + 8).checked_add(length).is_none_or(|end| end > table) {
        return Err(damaged());
    }
    let mut found = Store::default();
    for &wanted in names {
        let wanted = plain(wanted);
        let hash = hash(wanted);
        // The first slot after those of this name. Of several records, the last one counts.
        let (mut low, mut high) = (0, count);
        while low < high {
            let middle = low + (high - low) / 2;
            if slot(file, table, middle)?.0 <= hash {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let mut record = loop {
            let Some(at) = low.checked_sub(1) else {
                return Ok(None);
            };
            low = at;
            let (other, id) = slot(file, table, at)?;
            if other != hash {
                return Ok(None);
            }
            if u64::from(id) >= count {
                return Err(damaged());
            }
            let mut record = [Record::default()];
            file.read_exact_at(bytes_of(&mut record), records + u64::from(id) * RECORD)?;
            let [record] = record;
            if u64::from(record.name) + u64::from(record.name_len) > length {
                return Err(damaged());
            }
            let mut name = vec![0; record.name_len as usize];
            file.read_exact_at(&mut name, text + 8 + u64::from(record.name))?;
            if plain(&name) == wanted {
                let start = u32::try_from(found.bytes.len()).map_err(|_| damaged())?;
                found.bytes.extend_from_slice(&name);
                break Record {
                    name: start,
                    ..record
                };
            }
        };
        if record.kind != kind::FILE {
            return Ok(None);
        }
        // These are in parts of the file that were not read.
        (record.user, record.group) = (NONE, NONE);
        (record.link, record.link_len) = (0, 0);
        found.records.push(record);
    }
    Ok(Some((format, found, facts)))
}

fn get_u64(input: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    input.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

/// At most this many bytes for one string, so that a damaged cache cannot
/// ask for an impossible allocation.
const MAX_BYTES: u64 = 1 << 34;

fn get_bytes(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let len = get_u64(input)?;
    if len == u64::MAX {
        return Ok(None);
    }
    if len > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    input.take(len).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(bytes))
}

/// What comes before the records, and how many of them there are.
fn head(
    input: &mut impl Read,
    file_size: u64,
    archive: &Path,
    identity: &Identity,
) -> io::Result<Option<(Format, Facts, u64)>> {
    let mut header = [0u8; 16];
    input.read_exact(&mut header)?;
    if &header[..8] != MAGIC
        || header[8..12] != VERSION.to_le_bytes()
        || header[12..16] != ORDER.to_ne_bytes()
    {
        return Ok(None);
    }
    if get_bytes(input)?.as_deref() != Some(archive.as_os_str().as_bytes()) {
        return Ok(None);
    }
    let stored = [(); 5].map(|()| get_u64(input));
    let [len, seconds, nanos, device, inode] = stored;
    let stored = Identity {
        len: len?,
        modified: (seconds? as i64, nanos? as i64),
        device: device?,
        inode: inode?,
    };
    if stored != *identity {
        return Ok(None);
    }
    let mut codes = [0u8; 4];
    input.read_exact(&mut codes)?;
    let Some(format) = format_of(codes[0]) else {
        return Ok(None);
    };
    let prefix = get_u64(input)?;
    let text =
        |bytes: Option<Vec<u8>>| bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let mut facts = Facts {
        encrypted_headers: codes[1] != 0,
        solid: match codes[2] {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        },
        multi_volume: codes[3] != 0,
        prefix,
        comment: get_bytes(input)?,
        creator: text(get_bytes(input)?),
        format_name: text(get_bytes(input)?),
        blocks: None,
    };
    let count = get_u64(input)?;
    if count.checked_mul(16).is_none_or(|bytes| bytes > file_size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if count > 0 {
        let offsets = (0..count)
            .map(|_| Ok((get_u64(input)?, get_u64(input)?)))
            .collect::<io::Result<Vec<_>>>()?;
        let table = SeekTable::from_offsets(Filter::Bzip2, &offsets);
        facts.blocks = Some(Arc::new(table.ok_or(io::ErrorKind::InvalidData)?));
    }
    // The records are allocated at once, so a damaged count must not ask for more than the file has.
    let count = get_u64(input)?;
    if count
        .checked_mul(RECORD + SLOT)
        .is_none_or(|bytes| bytes > file_size)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some((format, facts, count)))
}

const RECORD: u64 = std::mem::size_of::<Record>() as u64;

fn bytes_of(records: &mut [Record]) -> &mut [u8] {
    // SAFETY: Record is plain integers, so any bytes make valid records,
    // and the slice covers exactly the initialized elements.
    unsafe {
        std::slice::from_raw_parts_mut(
            records.as_mut_ptr().cast::<u8>(),
            std::mem::size_of_val(records),
        )
    }
}

fn read(
    input: &mut impl Read,
    file_size: u64,
    archive: &Path,
    identity: &Identity,
) -> io::Result<Option<(Format, Store, Facts)>> {
    let Some((format, facts, count)) = head(input, file_size, archive, identity)? else {
        return Ok(None);
    };
    let mut records = vec![Record::default(); count as usize];
    input.read_exact(bytes_of(&mut records))?;
    let names = get_bytes(input)?.ok_or(io::ErrorKind::InvalidData)?;
    let owners = (0..get_u64(input)?.min(1 << 24))
        .map(|_| get_bytes(input)?.ok_or_else(|| io::ErrorKind::InvalidData.into()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut comments = BTreeMap::new();
    for _ in 0..get_u64(input)?.min(count) {
        let id = u32::try_from(get_u64(input)?).map_err(|_| io::ErrorKind::InvalidData)?;
        comments.insert(id, get_bytes(input)?.ok_or(io::ErrorKind::InvalidData)?);
    }
    // A record must not point outside the names it came with.
    let in_range = |start: u32, len: u32| u64::from(start) + u64::from(len) <= names.len() as u64;
    if !records.iter().all(|record| {
        in_range(record.name, record.name_len) && in_range(record.link, record.link_len)
    }) {
        return Ok(None);
    }
    Ok(Some((
        format,
        Store {
            records,
            bytes: names,
            owners,
            comments,
        },
        facts,
    )))
}
