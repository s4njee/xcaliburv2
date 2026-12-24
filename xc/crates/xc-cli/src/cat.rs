//! `xc cat`: write members' contents to standard output.
//!
//! It opens the archive through the index and its cache, so a member of a
//! ZIP, a plain tar, or a `.tar.zst` with a seek table is read without
//! decoding the members before it. Other archives are decoded up to the
//! member, as `tar -xOf` would.

use crate::diagnostics::{self, Diagnostic, Result};
use crate::stdout;
use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use xc_core::Error;
use xc_core::archive::Format;
use xc_core::browse::{ArchiveIndex, EntryInfo, EntryKind, IndexCache, OpenOptions};
use xc_core::codec::Filter;
use xc_core::manifest::{self, Member, Reader};
use xc_core::progress::{Phase, Progress};

/// A member name without a leading `./` or trailing `/`, to compare names.
fn plain(name: &[u8]) -> &[u8] {
    let name = name.strip_prefix(b"./").unwrap_or(name);
    name.strip_suffix(b"/").unwrap_or(name)
}

pub fn run(
    archive: &Path,
    members: &[PathBuf],
    progress: &Progress,
    view: Option<bool>,
    slice: Option<Slice>,
    verify: bool,
) -> Result<()> {
    if verify && crate::remote::is_url(archive) {
        return Err(Error::invalid_request("--verify needs a local archive manifest").into());
    }
    // A cache lookup or index scan precedes reading the requested members.
    // Keep its work separate from the counts for the bytes sent to stdout.
    progress.begin(None, Phase::Scanning);
    let mut options = OpenOptions::new();
    if let Some(dir) = IndexCache::default_location() {
        options = options.cache(IndexCache::new(dir));
    }
    let index = (if crate::remote::is_url(archive) {
        crate::remote::index(archive, progress)
    } else {
        let names: Vec<&[u8]> = members
            .iter()
            .map(|member| member.as_os_str().as_bytes())
            .collect();
        ArchiveIndex::open_cached_files(archive, &names, &options).and_then(|index| match index {
            Some(index) => Ok(index),
            None => ArchiveIndex::open_with(archive, &options),
        })
    })
    .map_err(|error| diagnostics::archive_error(archive, error))?;
    progress.phase(Phase::Reading);
    let zip = index.format() == Format::Zip;
    let mut out = stdout::stdout();
    for member in members {
        let wanted = plain(member.as_os_str().as_bytes());
        // A tar may store a name more than once; the last one is what
        // extraction leaves behind.
        let entry = index
            .entries()
            .filter_map(|entry| {
                let listed_matches = plain(listed_bytes(&entry, zip)) == wanted;
                (listed_matches || plain(&entry.raw_name) == wanted)
                    .then_some((listed_matches, entry))
            })
            .max_by_key(|(listed_matches, _)| *listed_matches)
            .map(|(_, entry)| entry)
            .ok_or_else(|| {
                let error = Error::no_such_member(format!(
                    "{}: no member named {}",
                    archive.display(),
                    member.display()
                ));
                let names = suggestions(wanted, index.entries(), zip);
                let hint = if names.is_empty() {
                    "Use xc list to see the archive's member names.".to_owned()
                } else {
                    format!(
                        "Did you mean {}? Use xc list to see all member names.",
                        names.join(" or ")
                    )
                };
                Diagnostic::with_hint(error, hint)
            })?;
        if entry.kind == EntryKind::Directory {
            return Err(Diagnostic::with_hint(
                Error::invalid_request(format!(
                    "{}: {} is a directory",
                    archive.display(),
                    listed(&entry, zip)
                )),
                "Use xc list to find a file inside the directory.",
            ));
        }
        if verify && entry.kind != EntryKind::File {
            return Err(
                Error::invalid_request("--verify needs a regular archive member")
                    .at_member(member)
                    .into(),
            );
        }
        progress.file(
            member,
            (entry.kind == EntryKind::File).then_some(entry.size),
        );
        let mut input = index.read(entry.id)?;
        if verify && crate::age_args::header(archive)?.is_some() {
            return Err(Diagnostic::with_hint(
                Error::invalid_request("--verify is not for an archive inside age"),
                "Leave it out: xc never shows a byte from such an archive that was changed.",
            ));
        }
        if verify {
            let declared = manifest_member(archive, index.format(), &entry)
                .map_err(|error| error.at_member(member))?;
            let size = input.size();
            if declared.size != size {
                return Err(
                    Error::corrupt("manifest member size does not match the archive")
                        .at_member(member)
                        .into(),
                );
            }
            let (start, len) = slice.map_or(Ok((0, size)), |slice| slice.within(size))?;
            let mut staged = tempfile::tempfile()?;
            let mut writer = io::BufWriter::new(&mut staged);
            manifest::copy_verified(&mut input, &declared, start..start + len, &mut writer)
                .map_err(|error| error.at_member(member))?;
            writer.flush()?;
            drop(writer);
            staged.rewind()?;
            let mut reader = progress.reader(staged);
            if let Some(force) = view.filter(|_| io::stdout().is_terminal()) {
                crate::pager::view_member(&mut reader, &entry, force, &mut out)?;
            } else {
                xc_core::copy(&mut reader, &mut out)?;
            }
        } else if let Some(slice) = slice {
            let (start, len) = slice.within(input.size())?;
            input.seek(SeekFrom::Start(start))?;
            xc_core::copy(&mut progress.reader(input).take(len), &mut out)?;
        } else if let Some(force) = view.filter(|_| io::stdout().is_terminal()) {
            let mut reader = progress.reader(input);
            crate::pager::view_member(&mut reader, &entry, force, &mut out)?;
        } else {
            xc_core::copy(&mut progress.reader(input), &mut out)?;
        }
        progress.file_done();
    }
    out.flush()?;
    Ok(())
}

fn manifest_member(archive: &Path, format: Format, entry: &EntryInfo) -> xc_core::Result<Member> {
    match File::open(crate::backup::manifest_path(archive)) {
        Ok(file) => return find_record(Reader::new(BufReader::new(file))?, format, entry),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if format == Format::Tar(Filter::Zstd)
        && let Some(reader) = manifest::embedded_tar_zstd(&mut File::open(archive)?)?
    {
        return find_record(reader, format, entry);
    }
    Err(Error::invalid_request(
        "--verify needs a manifest next to the archive or embedded in seekable tar.zst",
    ))
}

fn find_record(
    mut reader: Reader<impl BufRead>,
    format: Format,
    entry: &EntryInfo,
) -> xc_core::Result<Member> {
    let raw = plain(&entry.raw_name);
    let shown = plain(listed_bytes(entry, format == Format::Zip));
    let mut exact = None;
    let mut decoded = None;
    // Use the same last-entry rule as cat for duplicate names.
    while let Some(member) = reader.next_member()? {
        let path = member.decoded_path()?;
        let name = plain(path.as_os_str().as_bytes());
        if name == raw {
            exact = Some(member);
        } else if name == shown {
            decoded = Some(member);
        }
    }
    exact
        .or(decoded)
        .ok_or_else(|| Error::corrupt("member is missing from the manifest"))
}

#[derive(Clone, Copy)]
pub enum Slice {
    Tail(u64),
    Range(u64, u64),
}
impl Slice {
    pub fn parse_range(text: &str) -> std::result::Result<Self, String> {
        if let Some((start, end)) = text.split_once('-')
            && let (Ok(a), Ok(b)) = (start.parse::<u64>(), end.parse::<u64>())
            && a <= b
        {
            return Ok(Self::Range(a, b));
        }
        Err("expected a zero-based, inclusive byte range such as 100-199".into())
    }
    fn within(self, size: u64) -> xc_core::Result<(u64, u64)> {
        match self {
            Self::Tail(n) => Ok((size.saturating_sub(n), size.min(n))),
            Self::Range(a, b) if a < size => Ok((a, b.min(size - 1) - a + 1)),
            _ => Err(Error::invalid_request(
                "byte range begins past the end of the member",
            )),
        }
    }
}

fn listed_bytes(entry: &EntryInfo, zip: bool) -> &[u8] {
    // `list` decodes legacy ZIP names before printing them. Tar member
    // names, by contrast, are printed as bytes without guessing an encoding.
    if zip {
        entry.name.as_bytes()
    } else {
        &entry.raw_name
    }
}

fn listed(entry: &EntryInfo, zip: bool) -> String {
    let mut name = String::from_utf8_lossy(listed_bytes(entry, zip)).into_owned();
    if entry.kind == EntryKind::Directory && !name.ends_with('/') {
        name.push('/');
    }
    name
}

fn basename(name: &[u8]) -> &[u8] {
    name.rsplit(|&byte| byte == b'/').next().unwrap_or(name)
}

/// Prefer exact base names, then close matches to the whole path or base
/// name. Keep only the best few, even for very large indexes.
fn suggestions(wanted: &[u8], entries: impl Iterator<Item = EntryInfo>, zip: bool) -> Vec<String> {
    let base = basename(wanted);
    let text = String::from_utf8_lossy(wanted);
    let base_text = String::from_utf8_lossy(base);
    let mut best = Vec::new();
    for entry in entries {
        let name = plain(listed_bytes(&entry, zip));
        let candidate = basename(name);
        let distance = if base == candidate {
            0
        } else {
            let close = |left: &str, right: &[u8]| {
                // Bound work for unusually long strings. Exact matches are
                // handled before fuzzy ranking and aren't subject to the cap.
                if left.len().max(right.len()) > 128 {
                    return usize::MAX;
                }
                let right = String::from_utf8_lossy(right);
                let limit = (left.chars().count() / 3).clamp(1, 3);
                let distance = strsim::levenshtein(left, &right);
                if distance <= limit {
                    distance.max(1)
                } else {
                    usize::MAX
                }
            };
            close(&text, name).min(close(&base_text, candidate))
        };
        if distance != usize::MAX {
            let key = (distance, name.len(), listed(&entry, zip));
            if let Err(i) = best.binary_search(&key) {
                best.insert(i, key);
                best.truncate(3);
            }
        }
    }
    if best.first().is_some_and(|(distance, ..)| *distance == 0) {
        best.retain(|(distance, ..)| *distance == 0);
    }
    best.into_iter()
        .map(|(_, _, name)| format!("`{name}`"))
        .collect()
}
