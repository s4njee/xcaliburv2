//! Indexes kept on disk, so that opening an unchanged archive again does not
//! read it again.
//!
//! One file per archive, named after a hash of the archive's canonical path.
//! It holds the archive's identity (path, size, modification time, device
//! and inode) and the index itself. A cached index is used only while all
//! of them still match.
//!
//! Beside them are marks for archives that a test found whole. A mark holds the identity and no
//! name, so there is one for an encrypted archive too.

use super::Facts;
use super::complete::Parts;
use super::framed::SeekTable;
use super::source::Identity;
use super::store::{NONE, Record, Store, kind};
use crate::archive::Format;
use crate::codec::Filter;
use crate::error::{Context, Result};
use crate::platform::FileReadAt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 8] = b"xcindex\0";
/// Raised when the layout or interpretation of indexed records changes.
const VERSION: u32 = 10;
/// Records and the name table are stored in this machine's byte order.
const ORDER: u32 = 0x0102_0304;

/// A directory of cached archive indexes.
///
/// Give one to [`super::OpenOptions::cache`]. Entries for archives that
/// changed are rebuilt on the next open. When the directory grows past its
/// [limit](Self::limit), what was not used for the longest time is deleted.
///
/// # Example
///
/// ```
/// use xc_core::browse::{IndexCache, OpenOptions};
///
/// // Go without a cache where there is no place for one.
/// let mut options = OpenOptions::new();
/// if let Some(place) = IndexCache::default_location() {
///     let cache = IndexCache::new(place);
///     println!("indexes are kept in {}", cache.dir().display());
///     options = options.cache(cache);
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexCache {
    dir: PathBuf,
    limit: u64,
}

impl IndexCache {
    /// A cache in `dir`, which is created when first written to.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            limit: 512 << 20,
        }
    }

    /// Keep at most this many bytes, 512 MiB unless this is called. The index that was saved last
    /// stays, even if it is larger.
    pub fn limit(mut self, bytes: u64) -> Self {
        self.limit = bytes;
        self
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
        self.file(archive, INDEX)
    }

    fn file(&self, archive: &Path, extension: &str) -> PathBuf {
        let hash = fnv(archive.as_os_str().as_encoded_bytes());
        self.dir.join(format!("{hash:016x}.{extension}"))
    }

    #[doc(hidden)]
    /// Call this before a test of the whole of `archive`, and [`Testing::passed`] after it went
    /// well. [`super::ArchiveInfo::tested`] then says when, until the file changes. What was noted
    /// of an earlier test is dropped now. None if `archive` is no regular file, such as a pipe.
    pub fn testing(&self, archive: impl AsRef<Path>) -> Option<Testing> {
        let path = fs::canonicalize(archive).ok()?;
        // Opening a pipe would wait for its writer.
        if !fs::metadata(&path).ok()?.is_file() {
            return None;
        }
        let identity = Identity::of(&fs::File::open(&path).ok()?).ok()?;
        let _ = fs::remove_file(self.file(&path, TESTED));
        Some(Testing {
            cache: self.clone(),
            path,
            identity,
        })
    }

    /// When the archive at this canonical path passed a test, in seconds since 1970.
    pub(crate) fn tested(&self, archive: &Path, identity: &Identity) -> Option<i64> {
        let mark = fs::read(self.file(archive, TESTED)).ok()?;
        let (known, time) = mark.split_last_chunk::<8>()?;
        (known == mark_of(identity)).then(|| i64::from_le_bytes(*time))
    }

    /// Delete what was not used for the longest time until the rest is within the limit.
    fn prune(&self, keep: &Path) -> io::Result<()> {
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let ours = (name.to_str())
                .and_then(|name| name.split_once('.'))
                .is_some_and(|(hash, extension)| {
                    hash.len() == 16
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && [INDEX, TESTED].contains(&extension)
                });
            // Another process may have deleted it.
            let Some(metadata) = entry.metadata().ok().filter(|_| ours) else {
                continue;
            };
            if metadata.is_file() {
                total += metadata.len();
                files.push((metadata.modified()?, metadata.len(), entry.path()));
            }
        }
        if total <= self.limit {
            return Ok(());
        }
        files.sort_unstable();
        for (_, size, path) in files {
            if total <= self.limit {
                break;
            }
            if path != keep && fs::remove_file(&path).is_ok() {
                total -= size;
            }
        }
        Ok(())
    }

    /// The cached index of `archive`, if there is one for this identity.
    pub(crate) fn load(
        &self,
        archive: &Path,
        identity: &Identity,
    ) -> Option<(Format, Store, Facts)> {
        let mut file = open_index(&self.file_for(archive)).ok()?;
        let size = file.metadata().ok()?.len();
        let index = read(&mut file, size, archive, identity).ok().flatten()?;
        used(&file);
        Some(index)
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
        let file = open_index(&self.file_for(archive)).ok()?;
        let found = find(&file, archive, identity, names).ok().flatten()?;
        used(&file);
        Some(found)
    }

    /// How paths in `archive` go on after `typed`, from its cached index, as
    /// [`super::next_parts`] says. Only the names are looked at, on several threads.
    pub(crate) fn next_parts(
        &self,
        archive: &Path,
        identity: &Identity,
        typed: &[u8],
    ) -> Option<(Format, BTreeSet<Vec<u8>>)> {
        let file = open_index(&self.file_for(archive)).ok()?;
        let found = next_parts(&file, archive, identity, typed).ok().flatten()?;
        used(&file);
        Some(found)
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
            let file = self.file_for(archive);
            temporary
                .persist(&file)
                .map_err(|error| error.error)
                .context("saving the index")?;
            self.prune(&file)?;
            Ok(())
        })();
    }
}

#[doc(hidden)]
/// A test of an archive that has begun. See [`IndexCache::testing`].
#[derive(Debug)]
#[must_use = "call passed() after the test went well"]
pub struct Testing {
    cache: IndexCache,
    path: PathBuf,
    identity: Identity,
}

impl Testing {
    /// Note that the archive passed the test, unless its file changed since the test began. A
    /// failure to write that down is not an error.
    pub fn passed(self) {
        let _ = (|| -> io::Result<()> {
            if Identity::of(&fs::File::open(&self.path)?)? != self.identity {
                return Ok(());
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| time.as_secs() as i64);
            let mut mark = mark_of(&self.identity);
            mark.extend(now.to_le_bytes());
            fs::create_dir_all(&self.cache.dir)?;
            let mut temporary = tempfile::NamedTempFile::new_in(&self.cache.dir)?;
            temporary.write_all(&mark)?;
            let file = self.cache.file(&self.path, TESTED);
            temporary.persist(&file).map_err(|error| error.error)?;
            self.cache.prune(&file)
        })();
    }
}

/// The extensions of the two kinds of file.
const INDEX: &str = "idx";
const TESTED: &str = "ok";

/// What the mark of a tested archive starts with.
fn mark_of(identity: &Identity) -> Vec<u8> {
    let mut mark = b"xctested".to_vec();
    for value in identity.numbers() {
        mark.extend(value.to_le_bytes());
    }
    mark
}

/// Note that a file of the cache was used, for [`IndexCache::prune`].
fn open_index(path: &Path) -> io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Foundation::GENERIC_READ;
        use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;

        // Windows needs explicit permission to refresh the LRU timestamp on an open file.
        if let Ok(file) = fs::File::options()
            .access_mode(GENERIC_READ | FILE_WRITE_ATTRIBUTES)
            .open(path)
        {
            return Ok(file);
        }
    }
    fs::File::open(path)
}

fn used(file: &fs::File) {
    let _ = file.set_modified(std::time::SystemTime::now());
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
            Filter::Lz4 => 6,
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
        6 => Format::Tar(Filter::Lz4),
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
    put_bytes(out, Some(archive.as_os_str().as_encoded_bytes()))?;
    for value in identity.numbers() {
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

fn next_parts(
    file: &fs::File,
    archive: &Path,
    identity: &Identity,
    typed: &[u8],
) -> io::Result<Option<(Format, BTreeSet<Vec<u8>>)>> {
    let damaged = || io::Error::from(io::ErrorKind::InvalidData);
    let size = file.metadata()?.len();
    let mut input = io::BufReader::new(file);
    let Some((format, _, count)) = head(&mut input, size, archive, identity)? else {
        return Ok(None);
    };
    let records = input.stream_position()?;
    let text = records + count * RECORD;
    let mut length = [0; 8];
    file.read_exact_at(&mut length, text)?;
    let length = u64::from_le_bytes(length);
    if (text + 8).checked_add(length).is_none_or(|end| end > size) {
        return Err(damaged());
    }
    const TOGETHER: u64 = 1 << 12;
    let next = AtomicU64::new(0);
    let work = || -> io::Result<_> {
        let mut parts = Parts::new(typed);
        let mut found = vec![Record::default(); TOGETHER as usize];
        let mut names = Vec::new();
        loop {
            let start = next.fetch_add(TOGETHER, Ordering::Relaxed);
            if start >= count {
                return Ok(parts.found);
            }
            let found = &mut found[..(count - start).min(TOGETHER) as usize];
            file.read_exact_at(bytes_of(found), records + start * RECORD)?;
            // Entries that are together have their names together.
            let from = found.iter().map(|record| record.name).min().unwrap_or(0);
            let to = (found.iter())
                .map(|record| u64::from(record.name) + u64::from(record.name_len))
                .max()
                .unwrap_or(0);
            if to > length {
                return Err(damaged());
            }
            names.resize((to - u64::from(from)) as usize, 0);
            file.read_exact_at(&mut names, text + 8 + u64::from(from))?;
            for record in found {
                let name = &names[(record.name - from) as usize..][..record.name_len as usize];
                parts.add(name, record.kind == kind::DIRECTORY);
            }
        }
    };
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(count.div_ceil(TOGETHER) as usize);
    let mut all = BTreeSet::new();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            all.append(&mut worker.join().expect("the search does not panic")?);
        }
        Ok(Some((format, all)))
    })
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
    if get_bytes(input)?.as_deref() != Some(archive.as_os_str().as_encoded_bytes()) {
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

#[cfg(test)]
mod tests {
    use super::super::{ArchiveIndex, OpenOptions};
    use super::*;
    use std::time::{Duration, SystemTime};

    fn tar(path: &Path, contents: &[u8]) {
        let mut tar = ::tar::Builder::new(Vec::new());
        let mut header = ::tar::Header::new_ustar();
        header.set_size(contents.len() as u64);
        tar.append_data(&mut header, "file", contents).unwrap();
        fs::write(path, tar.into_inner().unwrap()).unwrap();
    }

    #[test]
    fn the_least_recently_used_goes_first() {
        let dir = tempfile::tempdir().unwrap();
        let cache = IndexCache::new(dir.path().join("cache"));
        let open = |cache: &IndexCache, name: &str| {
            let options = OpenOptions::new().cache(cache.clone());
            let index = ArchiveIndex::open_with(dir.path().join(name), &options).unwrap();
            index.is_cached()
        };
        for name in ["a", "b", "c", "d"] {
            tar(&dir.path().join(name), name.as_bytes());
        }
        let path = |name: &str| cache.file_for(&dir.path().canonicalize().unwrap().join(name));
        let age = |name: &str, hours: u64| {
            let file = open_index(&path(name)).unwrap();
            let time = SystemTime::now() - Duration::from_secs(hours * 3600);
            file.set_modified(time).unwrap();
        };
        for (name, hours) in [("a", 3), ("b", 2), ("c", 1)] {
            assert!(!open(&cache, name));
            age(name, hours);
        }
        // Not xc's, whatever its size and age.
        let other = cache.dir().join("notes.idx");
        fs::write(&other, vec![0; 100_000]).unwrap();
        // Using the oldest makes it the newest.
        assert!(open(&cache, "a"));
        let size = fs::metadata(path("a")).unwrap().len();
        let small = cache.clone().limit(size * 3 + size / 2);
        assert!(!open(&small, "d"));
        let left: Vec<_> = ["a", "b", "c", "d"]
            .into_iter()
            .filter(|name| path(name).exists())
            .collect();
        assert_eq!(left, ["a", "c", "d"]);
        // The last one stays, however small the limit.
        let tiny = cache.clone().limit(1);
        assert!(!open(&tiny, "b"));
        assert!(path("b").exists() && !path("a").exists() && !path("d").exists());
        assert!(other.exists());
    }

    #[test]
    fn a_tested_archive_is_known_until_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = IndexCache::new(dir.path().join("cache"));
        let archive = dir.path().join("a.tar");
        tar(&archive, b"one");
        let tested = || {
            let options = OpenOptions::new().cache(cache.clone());
            let index = ArchiveIndex::open_with(&archive, &options).unwrap();
            index.info().tested
        };
        assert_eq!(tested(), None);
        cache.testing(&archive).unwrap().passed();
        assert!(tested().unwrap() > 1_700_000_000);
        // A test that doesn't end well takes it back.
        drop(cache.testing(&archive));
        assert_eq!(tested(), None);
        // One that changes meanwhile didn't pass, and one that changes later has to pass again.
        let testing = cache.testing(&archive).unwrap();
        tar(&archive, &[2; 5000]);
        testing.passed();
        assert_eq!(tested(), None);
        cache.testing(&archive).unwrap().passed();
        assert!(tested().is_some());
        tar(&archive, &[3; 9000]);
        assert_eq!(tested(), None);
        assert!(cache.testing(dir.path()).is_none());
    }
}
