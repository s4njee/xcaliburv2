//! Split archives (FMT-1): one archive in several files.
//!
//! There are three kinds. Most programs, 7-Zip among them, cut the finished archive into pieces of
//! one size, `backup.7z.001` and on, whatever its format. RAR gives every volume headers of its
//! own, which its readers expect one after the other. Info-ZIP's `backup.z01` … `backup.zip` are
//! pieces too, but the offsets in the list at the end count from the start of a volume; that list
//! is made again here, for the joined file.
//!
//! So each is read as one file that begins where the volume before it ends.

use super::source::{self, Cursor, Identity, Source, read_at_most};
use super::zip::{CENTRAL, END, END64, LOCATOR64, le16, le32, le64};
use crate::archive::Format;
use crate::error::{Context, Result};
use crate::platform::FileReadAt as _;
use crate::{Error, parent_of};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Naming {
    /// `backup.7z.001`: a file cut into pieces.
    Pieces,
    /// `backup.z01`, …, and `backup.zip` last.
    Zip,
    /// `backup.part1.rar`.
    RarParts,
    /// `backup.rar`, then `backup.r00`.
    RarOld,
}

/// The files of a split archive, in order.
///
/// # Example
///
/// ```
/// use std::ffi::OsStr;
/// use std::io::Read;
/// use std::path::Path;
/// use xc_core::browse::volumes::{self, Volumes};
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let whole = folder.path().join("backup.7z");
/// for (number, bytes) in [(1, "first "), (2, "second")] {
///     std::fs::write(volumes::piece_name(&whole, number), bytes)?;
/// }
///
/// // Any of the files leads to all of them.
/// let second = folder.path().join("backup.7z.002");
/// let set = Volumes::find(&second)?.expect("a volume");
/// assert_eq!(set.paths().len(), 2);
/// let mut joined = String::new();
/// volumes::open(&second)?.read_to_string(&mut joined)?;
/// assert_eq!(joined, "first second");
///
/// // These look at names only, and at which files are there.
/// assert_eq!(volumes::whole_name(&second), Some(OsStr::new("backup.7z")));
/// assert_eq!(volumes::piece_number(OsStr::new("backup.7z"), OsStr::new("backup.7z.002")), Some(2));
/// assert_eq!(volumes::pieces(&whole)?.len(), 2);
/// assert!(Volumes::find(Path::new("notes.txt"))?.is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct Volumes {
    naming: Naming,
    parts: Vec<PathBuf>,
}

/// Before the digits at the end of `name`, and their number.
fn numbered(name: &str) -> Option<(&str, u64)> {
    let at = name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    Some((&name[..at], name[at..].parse().ok()?))
}

/// The number of a file whose lowercase name is `name`, in the set named after `stem`.
fn number(naming: Naming, stem: &str, name: &str) -> Option<u64> {
    let rest = name.strip_prefix(stem)?;
    match naming {
        Naming::Pieces => {
            let digits = rest.strip_prefix('.')?;
            let (before, n) = numbered(digits)?;
            (before.is_empty() && digits.len() >= 3 && n > 0).then_some(n)
        }
        // The last one has no number of its own.
        Naming::Zip if rest == ".zip" => Some(u64::MAX),
        Naming::Zip => {
            let digits = rest.strip_prefix(".z")?;
            let (before, n) = numbered(digits)?;
            (before.is_empty() && digits.len() >= 2 && n > 0).then_some(n)
        }
        Naming::RarParts => {
            let (before, n) = numbered(rest.strip_suffix(".rar")?)?;
            (before == ".part" && n > 0).then_some(n)
        }
        Naming::RarOld if rest == ".rar" => Some(1),
        // .r00 to .r99, then .s00.
        Naming::RarOld => {
            let rest = rest.strip_prefix('.')?;
            let letter = rest.bytes().next().filter(|c| (b'r'..=b'z').contains(c))?;
            let digits = &rest[1..];
            let (before, n) = numbered(digits)?;
            (before.is_empty() && digits.len() == 2)
                .then_some(2 + u64::from(letter - b'r') * 100 + n)
        }
    }
}

/// What volume `n` is called, going by `like`, which is another of them.
fn called(naming: Naming, stem: &str, n: u64, like: &str) -> String {
    match naming {
        Naming::Pieces => format!("{stem}.{n:03}"),
        Naming::Zip if n == u64::MAX => format!("{stem}.zip"),
        Naming::Zip => format!("{stem}.z{n:02}"),
        Naming::RarParts => {
            let width = like.len() - stem.len() - ".part.rar".len();
            format!("{stem}.part{n:0width$}.rar")
        }
        Naming::RarOld if n == 1 => format!("{stem}.rar"),
        Naming::RarOld => {
            let letter = char::from(b'r' + ((n - 2) / 100).min(8) as u8);
            format!("{stem}.{letter}{:02}", (n - 2) % 100)
        }
    }
}

fn is_missing(path: &Path) -> Error {
    Error::truncated(format!(
        "{} is missing. It is one of the volumes of this split archive",
        path.display()
    ))
}

fn starts_with(path: &Path, magic: &[u8]) -> bool {
    let mut start = vec![0; magic.len()];
    File::open(path)
        .and_then(|file| file.read_exact_at(&mut start, 0))
        .is_ok()
        && start == magic
}

const RAR: &[u8] = b"Rar!\x1a\x07";

/// Whether its first header says that this RAR file is a volume.
fn is_rar_volume(path: &Path) -> bool {
    starts_with(path, RAR)
        && File::open(path)
            .and_then(source::FileSource::open)
            .is_ok_and(|source| super::sevenzip::rar(&*source).multi_volume)
}

/// The `.zip` of a split ZIP says how many volumes there are. 1 for an ordinary ZIP, or none.
fn zip_volumes(path: &Path) -> Result<u64> {
    let Ok(file) = File::open(path) else {
        return Ok(1);
    };
    if !file.metadata()?.is_file() {
        return Ok(1);
    }
    let end = End::read(&*source::FileSource::open(file)?)?;
    Ok(end.map_or(1, |end| u64::from(end.disk) + 1))
}

impl Volumes {
    /// The split archive that `path` is a volume of. None for any other file, whatever its name.
    ///
    /// It fails when a volume is not there, and says which.
    pub fn find(path: impl AsRef<Path>) -> Result<Option<Self>> {
        Self::find_with_members(path.as_ref(), |_| {})
    }

    fn find_with_members(
        path: &Path,
        members: impl FnOnce(&BTreeMap<u64, PathBuf>),
    ) -> Result<Option<Self>> {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return Ok(None);
        };
        // A folder, a pipe, or no file at all.
        let exists = match path.metadata() {
            Ok(metadata) if metadata.is_file() => true,
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(_) => return Ok(None),
        };
        let lower = name.to_ascii_lowercase();
        let stem = |ending: &str| lower.strip_suffix(ending).map(str::len);
        let (naming, stem) = if let Some(at) = stem(".zip") {
            if exists && zip_volumes(path)? < 2 {
                return Ok(None);
            }
            (Naming::Zip, at)
        } else if let Some(at) = stem(".rar") {
            let before = &lower[..at];
            match numbered(before).and_then(|(before, _)| before.strip_suffix(".part")) {
                Some(stem) => (Naming::RarParts, stem.len()),
                None if exists && !is_rar_volume(path) => return Ok(None),
                None => (Naming::RarOld, at),
            }
        } else {
            let Some((stem, ending)) = lower.rsplit_once('.') else {
                return Ok(None);
            };
            let naming = match ending.as_bytes() {
                [b'z', digits @ ..] if digits.len() >= 2 => Naming::Zip,
                [b'r'..=b'y', _, _] => Naming::RarOld,
                [_, _, _, ..] => Naming::Pieces,
                _ => return Ok(None),
            };
            (naming, stem.len())
        };
        let shown = &name[..stem];
        let lower_stem = &lower[..stem];
        if lower_stem.is_empty() || number(naming, lower_stem, &lower).is_none() {
            return Ok(None);
        }
        let folder = parent_of(path);
        let mut parts = BTreeMap::new();
        let Ok(entries) = std::fs::read_dir(folder) else {
            return Ok(None);
        };
        for entry in entries {
            crate::check_interrupt()?;
            let Ok(entry) = entry else { continue };
            let Some(other) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
                continue;
            };
            if let Some(n) = number(naming, lower_stem, &other) {
                let other = path.with_file_name(entry.file_name());
                // On a case-sensitive disk, the one that was asked for wins.
                if other.metadata().is_ok_and(|metadata| metadata.is_file())
                    && (other.file_name() == path.file_name() || !parts.contains_key(&n))
                {
                    parts.insert(n, other);
                }
            }
        }
        let like = lower.as_str();
        let missing = |n: u64| is_missing(&path.with_file_name(called(naming, shown, n, like)));
        // Is it an archive at all? Any program may call its files `.001`.
        let first = parts.get(&1);
        let known = match naming {
            Naming::Pieces => {
                let base = Path::new(lower_stem);
                Format::from_path(base).is_some()
                    || lower_stem.ends_with(".age")
                    || crate::codec::Filter::STREAMS
                        .iter()
                        .flat_map(|filter| filter.suffixes())
                        .any(|suffix| lower_stem.ends_with(suffix))
                    || first.is_some_and(|first| {
                        let mut start = [0; 8];
                        File::open(first)
                            .and_then(|file| file.read_at(&mut start, 0))
                            .is_ok_and(|n| {
                                Format::detect(&start[..n])
                                    != Format::Tar(crate::codec::Filter::None)
                            })
                    })
            }
            Naming::Zip => {
                parts.contains_key(&u64::MAX)
                    || first.is_some_and(|first| starts_with(first, b"PK"))
            }
            Naming::RarParts | Naming::RarOld => match first {
                Some(first) => is_rar_volume(first),
                None => parts.values().any(|part| starts_with(part, RAR)),
            },
        };
        if !known || !exists && parts.is_empty() {
            return Ok(None);
        }
        if naming == Naming::Zip {
            let Some(last) = parts.remove(&u64::MAX) else {
                members(&parts);
                return Err(missing(u64::MAX));
            };
            let count = zip_volumes(&last)?;
            if count < 2 {
                // Volumes of an older archive, beside a ZIP that is whole.
                return Ok(None);
            }
            // What is above the last number belongs to another archive.
            parts.retain(|&n, _| n < count);
            parts.insert(count, last);
            let selected = number(naming, lower_stem, &lower).expect("a recognized volume name");
            if selected != u64::MAX && selected >= count {
                return Ok(None);
            }
            members(&parts);
            if let Some(n) = (1..count).find(|n| !parts.contains_key(n)) {
                return Err(missing(n));
            }
        } else {
            members(&parts);
            let last = parts.keys().next_back().copied().unwrap_or(0);
            if let Some(n) = (1..=last).find(|n| !parts.contains_key(n)) {
                return Err(missing(n));
            }
            if !exists {
                return Ok(None);
            }
            let set = Self {
                naming,
                parts: parts.into_values().collect(),
            };
            if set.goes_on()? {
                return Err(missing(last + 1));
            }
            return Ok(Some(set).filter(|set| set.parts.len() > 1));
        }
        Ok(Some(Self {
            naming,
            parts: parts.into_values().collect(),
        }))
    }

    /// The files, from the first volume to the last.
    pub fn paths(&self) -> &[PathBuf] {
        &self.parts
    }

    /// Whether the archive says that another volume follows the last one here.
    fn goes_on(&self) -> Result<bool> {
        let joined = Joined::open(&self.parts)?;
        let len = joined.len();
        let mut start = [0; 32];
        let n = read_at_most(&joined, &mut start, 0)?;
        let start = &start[..n];
        if start.starts_with(b"7z\xbc\xaf\x27\x1c") && n == 32 {
            return Ok(32u64
                .saturating_add(le64(start, 12))
                .saturating_add(le64(start, 20))
                > len);
        }
        if start.starts_with(b"PK\x03\x04") {
            return Ok(End::read(&joined)?.is_none());
        }
        if start.starts_with(RAR) {
            // The last block of a volume says whether there is another. RAR 5 writes its size (3),
            // type (5), flags (4) and whether more follows.
            let last = self.parts.last().expect("a set has a volume");
            let last = source::FileSource::open(File::open(last)?)?;
            let mut end = [0; 32];
            let at = last.len().saturating_sub(end.len() as u64);
            let n = read_at_most(&*last, &mut end, at)?;
            let end = &end[..n];
            if start.starts_with(b"Rar!\x1a\x07\x01\x00") {
                return Ok(end.ends_with(&[3, 5, 4, 1]));
            }
            // RAR 4: CRC (2), type (1), flags (2), size (2).
            return Ok((0..end.len().saturating_sub(6)).any(|at| {
                end[at + 2] == 0x7b
                    && usize::from(le16(end, at + 5)) == end.len() - at
                    && le16(end, at + 3) & 1 != 0
            }));
        }
        Ok(false)
    }

    /// All of it, as one file.
    pub(crate) fn source(&self) -> Result<Arc<dyn Source>> {
        let mut joined = Joined::open(&self.parts)?;
        if self.naming == Naming::Zip {
            joined.absolute_offsets()?;
        }
        Ok(Arc::new(joined))
    }

    /// Copy all of it to a temporary file that has no name.
    fn join(&self) -> Result<File> {
        let source = self.source()?;
        let mut file =
            crate::platform::temporary_file().context("joining the volumes in a temporary file")?;
        let copied = crate::copy(&mut Cursor::whole(source.clone()), &mut file)
            .context("joining the volumes in a temporary file")?;
        source.check()?;
        if copied != source.len() {
            return Err(Error::source_changed(
                "a volume changed while the archive was read",
            ));
        }
        file.rewind()?;
        Ok(file)
    }
}

/// Retain the first selected path in each recognized volume set. Preserve the
/// order and paths of other inputs. Missing parts are reported later by the
/// job or index which opens the retained path.
pub fn group_selection(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if paths.len() < 2 {
        return Ok(paths);
    }
    let key = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let mut groups = HashMap::new();
    for (index, path) in paths.iter().enumerate() {
        crate::check_interrupt()?;
        if whole_name(path).is_none() || groups.contains_key(&key(path)) {
            continue;
        }
        let found = Volumes::find_with_members(path, |parts| {
            if parts.len() > 1 {
                groups.extend(parts.values().map(|part| (key(part), index)));
            }
        });
        if let Err(error) = found
            && error.is_cancelled()
        {
            return Err(error);
        }
    }
    if groups.is_empty() {
        return Ok(paths);
    }
    let mut used = HashSet::new();
    let mut selected = Vec::with_capacity(paths.len());
    for path in paths {
        crate::check_interrupt()?;
        if groups.get(&key(&path)).is_none_or(|set| used.insert(*set)) {
            selected.push(path);
        }
    }
    Ok(selected)
}

/// Open the archive at `path`. A split one is joined in a temporary file without a name, which
/// needs as much space as it has bytes, because extraction reads a file.
pub fn open(path: impl AsRef<Path>) -> Result<File> {
    let path = path.as_ref();
    if let Some(volumes) = Volumes::find(path)? {
        return volumes.join();
    }
    File::open(path).map_err(|error| Error::io(error, "opening", path))
}

/// The volumes `whole`.001 and on that exist, whether or not the set is complete, with their numbers.
pub fn pieces(whole: &Path) -> Result<BTreeMap<u64, PathBuf>> {
    let folder = parent_of(whole);
    let mut found = BTreeMap::new();
    let (Some(name), Ok(entries)) = (whole.file_name(), std::fs::read_dir(folder)) else {
        return Ok(found);
    };
    for entry in entries {
        let other = entry?.file_name();
        if let Some(n) = piece_number(name, &other) {
            found.insert(n, whole.with_file_name(other));
        }
    }
    Ok(found)
}

/// Which piece of the archive named `whole` the file name `other` is for.
pub fn piece_number(whole: &OsStr, other: &OsStr) -> Option<u64> {
    let rest = other
        .as_encoded_bytes()
        .strip_prefix(whole.as_encoded_bytes())?;
    number(Naming::Pieces, "", std::str::from_utf8(rest).ok()?)
}

/// The name of piece `n` of the archive `whole`, as 7-Zip names it.
pub fn piece_name(whole: &Path, n: u64) -> PathBuf {
    let mut name = whole.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{n:03}"));
    whole.with_file_name(name)
}

/// The name of the whole archive that `path` is a volume of: `backup.7z` for `backup.7z.001`.
/// None when the name is not a volume's. Nothing is read.
pub fn whole_name(path: &Path) -> Option<&OsStr> {
    let name = path.file_name()?;
    let text = name.to_str()?;
    let lower = text.to_ascii_lowercase();
    let cut = |at: usize| Some(OsStr::new(&text[..at]));
    if let Some((stem, n)) = lower.strip_suffix(".rar").and_then(numbered)
        && n > 0
        && let Some(stem) = stem.strip_suffix(".part").filter(|stem| !stem.is_empty())
    {
        return cut(stem.len());
    }
    let (stem, _) = lower.rsplit_once('.')?;
    let known = [Naming::Pieces, Naming::Zip, Naming::RarOld]
        .into_iter()
        .any(|naming| number(naming, stem, &lower).is_some());
    (known && !stem.is_empty() && !lower.ends_with(".zip") && !lower.ends_with(".rar"))
        .then(|| cut(stem.len()))?
}

/// The end of a ZIP that may be split.
struct End {
    /// Where the end records begin.
    disk: u32,
    directory_disk: u32,
    offset: u64,
    size: u64,
    entries: u64,
    comment: Vec<u8>,
}

impl End {
    fn read(source: &dyn Source) -> Result<Option<Self>> {
        const FIXED: usize = 22;
        let len = source.len();
        let mut tail = vec![0; len.min((FIXED + 0xffff + 20) as u64) as usize];
        let start = len - tail.len() as u64;
        // Most have no comment.
        let short = tail.len().min(FIXED + 20);
        let from = tail.len() - short;
        if read_at_most(source, &mut tail[from..], start + from as u64)? < short {
            return Ok(None);
        }
        let ends = |tail: &[u8], at: usize| {
            le32(tail, at) == END && at + FIXED + usize::from(le16(tail, at + 20)) == tail.len()
        };
        let mut at = tail.len().checked_sub(FIXED).filter(|&at| ends(&tail, at));
        if at.is_none() {
            read_at_most(source, &mut tail, start)?;
            at = (0..(tail.len() + 1).saturating_sub(FIXED))
                .rev()
                .find(|&at| ends(&tail, at));
        }
        let Some(at) = at else {
            return Ok(None);
        };
        let mut end = Self {
            disk: le16(&tail, at + 4).into(),
            directory_disk: le16(&tail, at + 6).into(),
            entries: le16(&tail, at + 10).into(),
            size: le32(&tail, at + 12).into(),
            offset: le32(&tail, at + 16).into(),
            comment: tail[at + FIXED..].to_vec(),
        };
        if at >= 20 && le32(&tail, at - 20) == LOCATOR64 {
            // The ZIP64 record can be in an earlier volume, but is written as one with the rest.
            let mut record = [0; 56];
            if let Some(from) = (start + at as u64).checked_sub(76)
                && read_at_most(source, &mut record, from)? == 56
                && le32(&record, 0) == END64
            {
                end.disk = le32(&record, 16);
                end.directory_disk = le32(&record, 20);
                end.entries = le64(&record, 32);
                end.size = le64(&record, 40);
                end.offset = le64(&record, 48);
            }
        }
        Ok(Some(end))
    }
}

#[derive(Debug)]
struct Part {
    path: PathBuf,
    file: File,
    identity: Identity,
    start: u64,
}

/// Volumes, one after the other.
#[derive(Debug)]
struct Joined {
    parts: Vec<Part>,
    /// How much of them is used; `tail` follows.
    used: u64,
    tail: Vec<u8>,
}

impl Joined {
    fn open(paths: &[PathBuf]) -> Result<Self> {
        let mut parts = Vec::with_capacity(paths.len());
        let mut start = 0u64;
        for path in paths {
            let file = File::open(path).map_err(|error| Error::io(error, "opening", path))?;
            let identity = Identity::of(&file)?;
            parts.push(Part {
                path: path.clone(),
                file,
                identity,
                start,
            });
            start = start
                .checked_add(identity.len)
                .ok_or_else(|| Error::corrupt("the volumes are too large"))?;
        }
        Ok(Self {
            parts,
            used: start,
            tail: Vec::new(),
        })
    }

    /// Make the list at the end of a split ZIP again, as if it had never been split.
    fn absolute_offsets(&mut self) -> Result<()> {
        let bad = || Error::corrupt("the list of members in this split ZIP is damaged");
        let end = End::read(self)?.ok_or_else(bad)?;
        let starts: Vec<u64> = self.parts.iter().map(|part| part.start).collect();
        let absolute = |disk: u32, offset: u64| {
            starts
                .get(disk as usize)
                .and_then(|start| start.checked_add(offset))
        };
        let at = absolute(end.directory_disk, end.offset).ok_or_else(bad)?;
        let within = at.checked_add(end.size).is_some_and(|to| to <= self.used);
        let size = usize::try_from(end.size).map_err(|_| bad())?;
        if !within {
            return Err(bad());
        }
        let mut old = vec![0; size];
        if read_at_most(self, &mut old, at)? < size {
            return Err(bad());
        }
        let mut new = Vec::with_capacity(size + 98);
        let mut entries = 0u64;
        let mut rest = &old[..];
        while rest.len() >= 46 && le32(rest, 0) == CENTRAL {
            let lengths = [28, 30, 32].map(|at| usize::from(le16(rest, at)));
            let whole = 46 + lengths.iter().sum::<usize>();
            let (entry, after) = rest.split_at_checked(whole).ok_or_else(bad)?;
            rest = after;
            entries += 1;
            let (fixed, variable) = entry.split_at(46);
            let (name, variable) = variable.split_at(lengths[0]);
            let (extra, comment) = variable.split_at(lengths[1]);
            let mut disk = u32::from(le16(fixed, 34));
            let mut offset = u64::from(le32(fixed, 42));
            // Without the ZIP64 field, which is written again.
            let mut others = Vec::with_capacity(extra.len());
            let mut wide = Vec::new();
            let mut fields = extra;
            while fields.len() >= 4 {
                let len = 4 + usize::from(le16(fields, 2));
                let Some((field, after)) = fields.split_at_checked(len) else {
                    break;
                };
                fields = after;
                if le16(field, 0) != 1 {
                    others.extend_from_slice(field);
                    continue;
                }
                let mut values = &field[4..];
                let mut take = |n: usize| {
                    let (value, after) = values.split_at_checked(n)?;
                    values = after;
                    Some(value)
                };
                for size in [24, 20] {
                    if le32(fixed, size) == u32::MAX {
                        wide.extend_from_slice(take(8).ok_or_else(bad)?);
                    }
                }
                if offset == u64::from(u32::MAX) {
                    offset = le64(take(8).ok_or_else(bad)?, 0);
                }
                if disk == u32::from(u16::MAX) {
                    disk = le32(take(4).ok_or_else(bad)?, 0);
                }
            }
            others.extend_from_slice(fields);
            let offset = absolute(disk, offset).ok_or_else(bad)?;
            let mut fixed: [u8; 46] = fixed.try_into().expect("46 bytes");
            fixed[34..36].fill(0);
            let short = u32::try_from(offset).unwrap_or(u32::MAX);
            fixed[42..46].copy_from_slice(&short.to_le_bytes());
            if short == u32::MAX {
                wide.extend_from_slice(&offset.to_le_bytes());
            }
            let mut extra = Vec::new();
            if !wide.is_empty() {
                extra.extend_from_slice(&1u16.to_le_bytes());
                extra.extend_from_slice(&(wide.len() as u16).to_le_bytes());
                extra.extend_from_slice(&wide);
            }
            extra.extend_from_slice(&others);
            let len = u16::try_from(extra.len()).map_err(|_| bad())?;
            fixed[30..32].copy_from_slice(&len.to_le_bytes());
            for bytes in [&fixed[..], name, &extra, comment] {
                new.extend_from_slice(bytes);
            }
        }
        if entries != end.entries {
            return Err(bad());
        }
        let size = new.len() as u64;
        // Both kinds of end record; the ordinary one says when to look at the other.
        new.extend_from_slice(&END64.to_le_bytes());
        new.extend_from_slice(&44u64.to_le_bytes());
        new.extend_from_slice(&[45, 0, 45, 0]);
        new.extend_from_slice(&[0; 8]);
        for value in [entries, entries, size, at] {
            new.extend_from_slice(&value.to_le_bytes());
        }
        new.extend_from_slice(&LOCATOR64.to_le_bytes());
        new.extend_from_slice(&0u32.to_le_bytes());
        new.extend_from_slice(&(at + size).to_le_bytes());
        new.extend_from_slice(&1u32.to_le_bytes());
        new.extend_from_slice(&END.to_le_bytes());
        new.extend_from_slice(&[0; 4]);
        let count = u16::try_from(entries).unwrap_or(u16::MAX);
        for _ in 0..2 {
            new.extend_from_slice(&count.to_le_bytes());
        }
        for value in [size, at] {
            let value = u32::try_from(value).unwrap_or(u32::MAX);
            new.extend_from_slice(&value.to_le_bytes());
        }
        new.extend_from_slice(&(end.comment.len() as u16).to_le_bytes());
        new.extend_from_slice(&end.comment);
        self.used = at;
        self.tail = new;
        Ok(())
    }
}

impl Source for Joined {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        if offset >= self.used {
            let rest = usize::try_from(offset - self.used)
                .ok()
                .and_then(|at| self.tail.get(at..))
                .unwrap_or_default();
            let n = rest.len().min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            return Ok(n);
        }
        // An empty volume starts where the next one does, so the last that starts here has it.
        let at = self.parts.partition_point(|part| part.start <= offset) - 1;
        let part = &self.parts[at];
        let end = (part.start + part.identity.len).min(self.used);
        let room = usize::try_from(end - offset).unwrap_or(usize::MAX);
        let room = room.min(buf.len());
        #[cfg(unix)]
        let n = part.file.read_at(&mut buf[..room], offset - part.start)?;
        // Each volume handle is opened for positioned reads and has no sequential readers.
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(
            &part.file,
            &mut buf[..room],
            offset - part.start,
        )?;
        if n == 0 && room > 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("{} became shorter", part.path.display()),
            ));
        }
        Ok(n)
    }

    fn len(&self) -> u64 {
        self.used + self.tail.len() as u64
    }

    fn check(&self) -> Result<()> {
        for part in &self.parts {
            if Identity::of(&part.file)? != part.identity {
                return Err(Error::source_changed(format!(
                    "{} changed after it was opened; open the archive again",
                    part.path.display()
                )));
            }
        }
        Ok(())
    }
}
