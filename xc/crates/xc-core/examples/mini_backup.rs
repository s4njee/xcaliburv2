//! A backup program in small, on the streaming layer of `xc-core`.
//!
//! ```text
//! cargo run -p xc-core --no-default-features --example mini_backup -- SOURCE BACKUP RESTORED
//! ```
//!
//! It writes the folder SOURCE as compressed tars and an index to the folder BACKUP, checks them, and
//! restores them to the folder RESTORED. `tests/mini_backup.rs` runs it, damages a part and restores the
//! rest. It uses only the [supported API](../../../docs/api-stability.md). What a backup is, which files are
//! in it and what the index says are its own business: xc knows nothing of it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use xc_core::codec::Filter;
use xc_core::job::Limitation;
use xc_core::restore::{RestorePolicy, Restorer};
use xc_core::stream::frame::{FrameSettings, FrameTable, SeekableDecoder};
use xc_core::stream::meta::{Keep, MemberKind};
use xc_core::stream::part::{
    FilePart, FinishedPart, PartRecord, PartSettings, PartWriter, SpannedReader,
};
use xc_core::stream::tap::{Blake3, Tap};
use xc_core::stream::tar::MemberReader;
use xc_core::stream::verify::{VerifySettings, verify};
use xc_core::stream::walk::Walker;
use xc_core::{Error, ErrorKind, Result};

const INDEX: &str = "index.json";

/// What is in a backup, and where. With it no part has to be read from its start.
#[derive(Debug, Serialize, Deserialize)]
pub struct Index {
    /// The files, folders and links.
    pub entries: Vec<Entry>,
    /// The parts, by their numbers.
    pub parts: Vec<Part>,
}

/// A file, folder or link in the backup.
#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    /// What it is and where it is.
    pub record: PartRecord,
    /// The BLAKE3 digest of a file, in hexadecimal digits.
    pub digest: Option<String>,
}

impl Entry {
    /// Its name in the backup.
    pub fn path(&self) -> &Path {
        &self.record.member.meta.path
    }
}

/// One tar of the backup.
#[derive(Debug, Serialize, Deserialize)]
pub struct Part {
    /// Its file, in the backup's folder.
    pub file: PathBuf,
    /// Where its frames are, in case the list in the file itself is damaged.
    pub table: FrameTable,
}

/// Write `source` to the new folder `backup`, in parts of `target` bytes.
pub fn write(source: &Path, backup: &Path, target: u64) -> Result<Index> {
    fs::create_dir(backup)?;
    let mut settings = PartSettings::new(FrameSettings::new(Filter::Zstd), target);
    settings.frames.frame_size = Some(256 << 10);
    // `tar -xM` puts the pieces of a large file together.
    settings.split = true;
    let mut parts = PartWriter::new(settings, |number| {
        FilePart::create(backup.join(format!("part-{number:04}.tar.zst")))
    });
    let mut entries = Vec::new();
    let mut finished = Vec::new();
    for item in Walker::new(source, "files").keep(Keep::All) {
        // Another program could go on after an error, and say so.
        let item = item?;
        // The digest comes from the same bytes that are stored.
        let mut hash = Blake3::new();
        let record = parts.append_file(&item, &mut hash)?;
        let is_file = record.member.meta.kind == MemberKind::File;
        entries.push(Entry {
            digest: is_file.then(|| Tap::finish(hash).to_hex().to_string()),
            record,
        });
        // A part that is finished stays, whatever happens next.
        finished.extend(parts.take_finished());
    }
    finished.extend(parts.finish()?);
    let parts = finished
        .into_iter()
        .map(|part: FinishedPart<PathBuf>| Part {
            file: part.sink.file_name().expect("it has a name").into(),
            table: part.table,
        })
        .collect();
    let index = Index { entries, parts };
    let text = serde_json::to_vec_pretty(&index)
        .map_err(|error| Error::new(ErrorKind::Other, error.to_string()))?;
    fs::write(backup.join(INDEX), text)?;
    Ok(index)
}

/// Read the index of `backup`.
pub fn open(backup: &Path) -> Result<Index> {
    serde_json::from_slice(&fs::read(backup.join(INDEX))?)
        .map_err(|error| Error::corrupt(format!("the index is damaged: {error}")))
}

impl Index {
    fn part(&self, backup: &Path, number: u64) -> Result<SeekableDecoder> {
        let part = usize::try_from(number)
            .ok()
            .and_then(|number| self.parts.get(number))
            .ok_or_else(|| Error::corrupt("the index names a part that it doesn't have"))?;
        SeekableDecoder::with_table(File::open(backup.join(&part.file))?, part.table.clone())
    }

    /// The contents of `entry`, from any place in them. Only the frames that hold them are decoded.
    pub fn contents(&self, backup: &Path, entry: &Entry) -> Result<Box<dyn ReadSeek>> {
        let record = &entry.record;
        if record.segments.is_empty() {
            let part = self.part(backup, record.part)?;
            return Ok(Box::new(MemberReader::at(part, record.member.offset)?.1));
        }
        let segments = record
            .segments
            .iter()
            .map(|segment| Ok((self.part(backup, segment.part)?, segment.clone())))
            .collect::<Result<Vec<_>>>()?;
        Ok(Box::new(SpannedReader::new(segments)?.1))
    }

    /// Up to `size` bytes of `entry` from `offset`.
    pub fn read(&self, backup: &Path, entry: &Entry, offset: u64, size: u64) -> Result<Vec<u8>> {
        let mut contents = self.contents(backup, entry)?;
        contents.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        contents.take(size).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Read every part, and return the names of what is damaged.
    pub fn check(&self, backup: &Path) -> Result<BTreeSet<PathBuf>> {
        let mut damaged = BTreeSet::new();
        for (number, part) in self.parts.iter().enumerate() {
            let here = |entry: &&Entry| {
                entry.record.part == number as u64 && entry.record.segments.is_empty()
            };
            let mut settings = VerifySettings::new(part.table.filter());
            settings.table = Some(part.table.clone());
            let mut found = BTreeSet::new();
            verify::<Blake3>(File::open(backup.join(&part.file))?, settings, |member| {
                if !member.damaged.is_empty() {
                    damaged.insert(member.meta.path.clone());
                }
                let digest = member.digest.map(|digest| digest.to_hex().to_string());
                found.insert((member.offset, digest));
                Ok(())
            })?;
            // The index knows what should be here, and with which contents.
            for entry in self.entries.iter().filter(here) {
                let offset = entry.record.member.offset;
                let is_there = match &entry.digest {
                    Some(digest) => found.contains(&(offset, Some(digest.clone()))),
                    None => found.iter().any(|(at, _)| *at == offset),
                };
                if !is_there {
                    damaged.insert(entry.path().to_owned());
                }
            }
        }
        Ok(damaged)
    }

    /// Restore everything but `without` to the folder `target`. Returns what the system didn't allow.
    pub fn restore(
        &self,
        backup: &Path,
        target: &Path,
        without: &BTreeSet<PathBuf>,
    ) -> Result<Vec<Limitation>> {
        let mut restorer = Restorer::new(target, RestorePolicy::everything())?;
        for entry in &self.entries {
            let meta = &entry.record.member.meta;
            let first = match &meta.kind {
                MemberKind::Hardlink(first) => first,
                _ => entry.path(),
            };
            if without.contains(entry.path()) || without.contains(first) {
                continue;
            }
            if meta.kind == MemberKind::File {
                let mut contents = self.contents(backup, entry)?;
                restorer.restore(meta, entry.path(), &mut contents)?;
            } else {
                restorer.restore(meta, entry.path(), &mut io::empty())?;
            }
        }
        restorer.finish()
    }
}

/// What can be read from any place.
pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

#[allow(dead_code, reason = "the test has a main of its own")]
fn main() -> Result<()> {
    let arguments: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [source, backup, restored] = &arguments[..] else {
        eprintln!("usage: mini_backup SOURCE BACKUP RESTORED");
        std::process::exit(2);
    };
    write(source, backup, 64 << 20)?;
    let index = open(backup)?;
    println!(
        "{} entries in {} parts",
        index.entries.len(),
        index.parts.len()
    );
    let damaged = index.check(backup)?;
    for path in &damaged {
        println!("damaged: {}", path.display());
    }
    for limitation in index.restore(backup, restored, &damaged)? {
        println!("not restored: {limitation:?}");
    }
    Ok(())
}
