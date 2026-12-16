use super::RestoreVisitor;
use crate::archive::{self, Format, NonTarStream};
use crate::codec::Filter;
use crate::entry::{Entry, EntryContent};
use crate::manifest::{ExtractionVerifier, VerifiedContent};
use crate::progress::{Phase, Progress};
use crate::{Error, ErrorKind, Result};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

pub(super) fn read_archive(
    path: &Path,
    mut file: Option<File>,
    progress: &Progress,
    size_hint: Option<u64>,
    visit: &mut RestoreVisitor<'_>,
) -> Result<()> {
    if file.is_none() && path != Path::new("-") {
        file = Some(File::open(path).map_err(|error| Error::io(error, "opening", path))?);
    }
    let regular = match &file {
        Some(file) => file.metadata()?.is_file(),
        None => false,
    };
    if !regular {
        let input: Box<dyn Read> = match file {
            Some(file) => Box::new(BufReader::new(file)),
            None => Box::new(crate::open_input(path)?),
        };
        let (prefix, mut input) = crate::probe(input)?;
        if prefix.is_empty() {
            return Err(Error::new(ErrorKind::NotAnArchive, "empty archive input"));
        }
        if crate::envelope::is_age(&prefix) {
            // xc writes no manifest into an encrypted archive yet, so there is none to check.
            let report = progress
                .is_active()
                .then_some((progress, Phase::Extracting, size_hint));
            return archive::visit_age(input, size_hint, report, visit);
        }
        let Format::Tar(filter) = Format::detect(&prefix) else {
            return Err(Error::invalid_request(
                "ZIP, 7z and RAR input needs an archive file",
            ));
        };
        let verifier = ExtractionVerifier::load(path, None)?;
        if verifier.is_some() || filter != Filter::Zstd {
            return visit_archive(verifier, visit, |visit| {
                archive::visit_tar(
                    filter,
                    input,
                    size_hint,
                    progress
                        .is_active()
                        .then_some((progress, Phase::Extracting)),
                    visit,
                )
            });
        }
        // Only zstd tar can carry a manifest at its end. Read the footer
        // before allowing a nonseekable zstd input to publish any member.
        progress.begin(size_hint, Phase::Reading);
        let mut spool = tempfile::tempfile()?;
        crate::copy(&mut progress.reader(&mut input), &mut spool)?;
        spool.rewind()?;
        file = Some(spool);
    }
    let verifier = ExtractionVerifier::load(path, file.as_mut())?;
    visit_archive(verifier, visit, |visit| {
        archive::visit_with_progress_hint(path, file, progress, Phase::Extracting, size_hint, visit)
    })
}

fn visit_archive(
    verifier: Option<ExtractionVerifier>,
    visit: &mut RestoreVisitor<'_>,
    read: impl FnOnce(&mut RestoreVisitor<'_>) -> Result<()>,
) -> Result<()> {
    let Some(verifier) = verifier else {
        return read(visit);
    };
    let mut position = 0;
    let result = read(&mut |entry: &Entry, data: &mut dyn EntryContent| {
        let expected = verifier.member(position, entry)?;
        position += 1;
        match expected {
            Some(digest) => visit(entry, &mut VerifiedContent::new(data, &digest)),
            None => visit(entry, data),
        }
    });
    if result
        .as_ref()
        .is_err_and(|error| error.downcast_ref::<NonTarStream>().is_some())
    {
        return Err(Error::corrupt(
            "manifest describes an archive, but the input is not an archive",
        ));
    }
    result?;
    verifier.end(position)
}
