//! `xc sum` (VER-4): checksums of members, as the programs for each of them write them.

use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind as JobKind, Mode};
use crate::select::Selection;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use xc_core::browse::{ArchiveIndex, EntryKind, IndexCache, OpenOptions};
use xc_core::entry::Kind;
use xc_core::manifest::{self, Algorithm, ArchiveWriter};
use xc_core::stream::tap::{Crc32, TapReader};
use xc_core::{Error, Result as CoreResult, archive};

#[derive(Clone, Copy, Eq, Hash, PartialEq, clap::ValueEnum)]
pub(crate) enum Sum {
    Blake3,
    /// What ZIP and gzip store. It finds accidents, not forgeries.
    Crc32,
    Sha256,
    #[value(name = "sha3-256")]
    Sha3_256,
    Sha512,
}

impl Sum {
    fn algorithm(self) -> Option<Algorithm> {
        Some(match self {
            Self::Blake3 => Algorithm::Blake3,
            Self::Crc32 => return None,
            Self::Sha256 => Algorithm::Sha256,
            Self::Sha3_256 => Algorithm::Sha3_256,
            Self::Sha512 => Algorithm::Sha512,
        })
    }

    fn of(self, data: &mut dyn Read) -> CoreResult<String> {
        let Some(algorithm) = self.algorithm() else {
            let mut crc = Crc32::new();
            xc_core::copy(&mut TapReader::new(data, &mut crc), &mut io::sink())?;
            return Ok(format!("{:08x}", crc.finalize()));
        };
        let mut hashing = ArchiveWriter::with_algorithms(io::sink(), &[algorithm]);
        xc_core::copy(data, &mut hashing)?;
        let mut digests = hashing.finish().1.digests;
        Ok(digests.remove(&algorithm).expect("it was asked for"))
    }
}

/// Write the checksum `sum` of each file that is selected, in the order of the archive.
pub(crate) fn run(path: &Path, sum: Sum, selection: Option<&Selection>, mode: Mode) -> Result<()> {
    if path == Path::new("-") {
        return Err(Error::invalid_request("xc sum needs a named archive").into());
    }
    let display = progress::terminal(
        mode,
        Job {
            doing: "Checking",
            done: "Checked",
            target: crate::input_name(path),
            context: None,
            kind: JobKind::Inspection,
        },
    );
    let failed = |error| diagnostics::archive_error(path, error);
    let mut options = OpenOptions::new().progress(display.progress().clone());
    if let Some(dir) = IndexCache::default_location() {
        options = options.cache(IndexCache::new(dir));
    }
    let index = ArchiveIndex::open_with(path, &options).map_err(failed)?;
    let selected = selection
        .map(|selection| index.select(&selection.selectors, &selection.matching))
        .transpose()
        .map_err(failed)?;
    // Each file to write, and the one that has its contents. A later member with the same path
    // takes the place of an earlier one, as it does in extraction.
    let mut files = Vec::new();
    let mut links = HashMap::new();
    for entry in index.entries() {
        let name = plain(&index.path_on_disk(&entry));
        let target = match entry.kind {
            EntryKind::File => name.clone(),
            EntryKind::Hardlink => {
                let target = entry
                    .link_target
                    .as_deref()
                    .map(|link| plain(Path::new(link)))
                    .unwrap_or_default();
                // One that names another link leads to the file of that.
                links.get(&target).cloned().unwrap_or(target)
            }
            _ => continue,
        };
        links.insert(name.clone(), target);
        if (selected.as_ref()).is_none_or(|selected| selected.binary_search(&entry.id).is_ok()) {
            files.push((name, entry.id));
        }
    }
    if files.is_empty() && !selection.is_some_and(|selection| selection.matching.allow_empty) {
        return Err(Error::invalid_request("there are no files to make checksums of").into());
    }
    // The contents that are wanted, without a digest until they were read.
    let mut digests: HashMap<PathBuf, Option<String>> = files
        .iter()
        .map(|(name, _)| (links[name].clone(), None))
        .collect();
    archive::visit(path, |entry, mut data| {
        let name = plain(&entry.path);
        if !matches!(entry.kind, Kind::File) {
            return Ok(());
        }
        let Some(digest) = digests.get_mut(&name) else {
            return Ok(());
        };
        *digest = Some(sum.of(&mut data)?);
        Ok(())
    })
    .map_err(failed)?;
    display.clear_live_rows();
    let mut out = crate::stdout::stdout();
    let mut written = std::collections::HashSet::new();
    // The last of several with a path, where the contents were found by path.
    for (name, id) in files.iter().rev() {
        if !written.insert(name) {
            continue;
        }
        if digests[&links[name]].is_none() {
            // A link to a name that is no text. The index knows what it leads to.
            let digest = index
                .read(*id)
                .and_then(|mut data| sum.of(&mut data))
                .map_err(failed)?;
            digests.insert(links[name].clone(), Some(digest));
        }
    }
    written.clear();
    for (name, _) in &files {
        if !written.insert(name) {
            continue;
        }
        let digest = digests[&links[name]].as_ref().expect("all were found");
        manifest::write_checksum_line(&mut out, digest, name.as_os_str().as_encoded_bytes())?;
    }
    out.flush()?;
    display.finish(Some(written.len() as u64));
    Ok(())
}

/// Without `./`, and with it only where a name would look like standard input or an option.
fn plain(path: &Path) -> PathBuf {
    let path: PathBuf = (path.components())
        .filter(|part| !matches!(part, Component::CurDir))
        .collect();
    if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
        return Path::new(".").join(path);
    }
    path
}
