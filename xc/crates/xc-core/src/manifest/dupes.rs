//! Members with the same contents (MF6.4), and reading an archive's members from the manifest it
//! already has (shared with `xc find`, MF6.2).

use super::{Algorithm, Header, Kind, Member, MemberOptions, Reader, Sealed, scan};
use crate::error::{Error, Result};
use crate::progress::Progress;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

/// Where the members came from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Source {
    /// The path is a `.manifest` file.
    #[default]
    Manifest,
    /// `ARCHIVE.manifest` beside the archive.
    Sidecar,
    /// The copy inside a seekable `.tar.zst`.
    Embedded,
    /// No usable manifest: the archive was read and hashed.
    Scanned,
    /// A folder, for [`compare`](super::compare()).
    Folder,
}

impl Source {
    /// How the report says it: "from the sidecar manifest".
    pub fn describe(self) -> &'static str {
        match self {
            Self::Manifest => "from the manifest",
            Self::Sidecar => "from the sidecar manifest",
            Self::Embedded => "from the embedded manifest",
            Self::Scanned => "by reading the archive",
            Self::Folder => "in the folder",
        }
    }
}

/// Call `each` for every member of `path`, read from a stored manifest when there is one, so the
/// payload is not read: a `.manifest` file itself, `ARCHIVE.manifest`, or the copy inside a
/// seekable `.tar.zst`. A sidecar that describes an archive of another size is stale and is
/// passed over. Without one, the archive is read once and its members hashed with BLAKE3.
pub fn read_members(
    path: &Path,
    progress: &Progress,
    mut each: impl FnMut(&Header, Member) -> Result<()>,
) -> Result<Source> {
    if let Some(source) = stored_members(path, &mut each)? {
        return Ok(source);
    }
    scan_members(path, &[Algorithm::Blake3], progress, each)?;
    Ok(Source::Scanned)
}

/// [`read_members`] when there is a manifest, and None when there is none.
pub fn stored_members(
    path: &Path,
    mut each: impl FnMut(&Header, Member) -> Result<()>,
) -> Result<Option<Source>> {
    if path.extension().is_some_and(|e| e == "manifest") {
        let file = File::open(path).map_err(|e| Error::io(e, "opening manifest", path))?;
        drain(Reader::new(BufReader::new(file))?, &mut each)?;
        return Ok(Some(Source::Manifest));
    }
    if path != Path::new("-") && is_sealed(path)? {
        let sealed = Sealed::open(&open(path)?)?;
        if let Some(reader) = sealed.manifest()? {
            drain(reader, &mut each)?;
            return Ok(Some(Source::Embedded));
        }
    } else if path != Path::new("-") {
        let size = std::fs::metadata(path)
            .map_err(|e| Error::io(e, "reading", path))?
            .len();
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(".manifest");
        match File::open(&sidecar) {
            Ok(file) => {
                let reader = Reader::new(BufReader::new(file))?;
                if reader.header().archive.bytes == size {
                    drain(reader, &mut each)?;
                    return Ok(Some(Source::Sidecar));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(error, "opening manifest", Path::new(&sidecar))),
        }
        let mut file = open(path)?;
        if let Some(reader) = super::embedded_tar_zstd(&mut file)? {
            drain(reader, &mut each)?;
            return Ok(Some(Source::Embedded));
        }
    }
    Ok(None)
}

/// Read the archive once and hash its members.
pub(super) fn scan_members(
    path: &Path,
    algorithms: &[Algorithm],
    progress: &Progress,
    mut each: impl FnMut(&Header, Member) -> Result<()>,
) -> Result<()> {
    let (header, records) = scan::stage_records(
        path,
        progress,
        Some(MemberOptions {
            algorithms,
            outboard: false,
            key: None,
        }),
    )?;
    drain(
        Reader {
            input: BufReader::new(records),
            header,
            line: Vec::new(),
        },
        &mut each,
    )
}

fn is_sealed(path: &Path) -> Result<bool> {
    // Opening a pipe would take what is in it.
    Ok(std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
        && super::sealed::is_sealed(&open(path)?)?)
}

fn open(path: &Path) -> Result<File> {
    File::open(path).map_err(|e| Error::io(e, "opening", path))
}

fn drain<R: BufRead>(
    mut reader: Reader<R>,
    each: &mut impl FnMut(&Header, Member) -> Result<()>,
) -> Result<()> {
    while let Some(member) = reader.next_member()? {
        each(&reader.header, member)?;
    }
    Ok(())
}

/// Regular files with the same contents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DuplicateGroup {
    /// The digest they share, and what made it.
    pub algorithm: Algorithm,
    pub digest: String,
    /// Each one's size in bytes.
    pub size: u64,
    /// Their manifest paths, in archive order.
    pub paths: Vec<String>,
}

impl DuplicateGroup {
    /// The bytes that all copies but one take when extracted.
    pub fn wasted(&self) -> u64 {
        self.size * (self.paths.len() as u64 - 1)
    }
}

/// The digest duplicates are matched by: BLAKE3 when the manifest has it, else its first hash.
fn matching_algorithm(header: &Header) -> Option<Algorithm> {
    if header.algorithms.contains(&Algorithm::Blake3) {
        Some(Algorithm::Blake3)
    } else {
        header.algorithms.first().copied()
    }
}

/// Collects members into groups of equal contents. Empty files, links and anything that is not
/// a regular file are left out: they hold no bytes to save.
#[derive(Default)]
pub struct Duplicates {
    groups: HashMap<(String, u64), DuplicateGroup>,
}

impl Duplicates {
    pub fn add(&mut self, header: &Header, member: Member) {
        if member.kind != Kind::File || member.size == 0 {
            return;
        }
        let Some(algorithm) = matching_algorithm(header) else {
            return;
        };
        let Some(digest) = member.digests.get(&algorithm) else {
            return;
        };
        self.groups
            .entry((digest.clone(), member.size))
            .or_insert_with(|| DuplicateGroup {
                algorithm,
                digest: digest.clone(),
                size: member.size,
                paths: Vec::new(),
            })
            .paths
            .push(member.path);
    }

    /// Groups of two or more, the most wasteful first.
    pub fn finish(self) -> Vec<DuplicateGroup> {
        let mut groups: Vec<_> = (self.groups.into_values())
            .filter(|group| group.paths.len() > 1)
            .collect();
        groups.sort_by(|a, b| {
            (b.wasted().cmp(&a.wasted())).then_with(|| a.paths[0].cmp(&b.paths[0]))
        });
        groups
    }
}

/// The duplicate members of `path` (see [`read_members`] for where they are read from).
pub fn duplicates(path: &Path, progress: &Progress) -> Result<(Source, Vec<DuplicateGroup>)> {
    let mut duplicates = Duplicates::default();
    let source = read_members(path, progress, |header, member| {
        duplicates.add(header, member);
        Ok(())
    })?;
    Ok((source, duplicates.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Archive, Digests};
    use std::collections::BTreeMap;

    fn header(algorithms: &[Algorithm]) -> Header {
        Header {
            algorithms: algorithms.to_vec(),
            archive: Archive {
                bytes: 0,
                digests: Digests::new(),
            },
            format: "tar".into(),
            settings: BTreeMap::new(),
            version: crate::manifest::VERSION,
            extensions: BTreeMap::new(),
        }
    }

    fn member(path: &str, kind: Kind, size: u64, digests: &[(Algorithm, &str)]) -> Member {
        Member {
            atime: None,
            ctime: None,
            digests: digests.iter().map(|(a, d)| (*a, (*d).to_owned())).collect(),
            extensions: BTreeMap::new(),
            gid: None,
            kind,
            link: None,
            mode: None,
            mtime: None,
            path: path.into(),
            size,
            uid: None,
        }
    }

    #[test]
    fn equal_files_are_grouped_and_the_waste_counted() {
        use Algorithm::{Blake3, Sha256};
        let h = header(&[Sha256, Blake3]);
        let mut d = Duplicates::default();
        for m in [
            member("a", Kind::File, 10, &[(Blake3, "x"), (Sha256, "s1")]),
            member("b", Kind::File, 10, &[(Blake3, "x"), (Sha256, "s2")]),
            member("c", Kind::File, 10, &[(Blake3, "x")]),
            member("big1", Kind::File, 100, &[(Blake3, "y")]),
            member("big2", Kind::File, 100, &[(Blake3, "y")]),
            member("alone", Kind::File, 5, &[(Blake3, "z")]),
            member("empty1", Kind::File, 0, &[(Blake3, "e")]),
            member("empty2", Kind::File, 0, &[(Blake3, "e")]),
            member("link", Kind::Hardlink, 0, &[]),
            member("dir", Kind::Directory, 0, &[]),
        ] {
            d.add(&h, m);
        }
        let groups = d.finish();
        assert_eq!(groups.len(), 2, "{groups:?}");
        assert_eq!(groups[0].paths, ["big1", "big2"]);
        assert_eq!(groups[0].wasted(), 100);
        assert_eq!(groups[1].paths, ["a", "b", "c"]);
        assert_eq!(groups[1].wasted(), 20);
        assert_eq!(groups[1].algorithm, Blake3, "BLAKE3 wins when there");
    }

    #[test]
    fn without_blake3_the_first_hash_matches() {
        let h = header(&[Algorithm::Sha256]);
        let mut d = Duplicates::default();
        d.add(&h, member("a", Kind::File, 3, &[(Algorithm::Sha256, "s")]));
        d.add(&h, member("b", Kind::File, 3, &[(Algorithm::Sha256, "s")]));
        let groups = d.finish();
        assert_eq!(groups[0].algorithm, Algorithm::Sha256);
        assert_eq!(groups[0].paths, ["a", "b"]);
    }
}
