use super::RestoreVisitor;
use crate::archive::{self, Input, NonTarStream};
use crate::codec::Filter;
use crate::entry::{Entry, EntryContent};
use crate::manifest::{ExtractionVerifier, VerifiedContent};
use crate::progress::{Phase, Progress};
use crate::{Error, Result};
use std::path::Path;

pub(super) fn read_archive(
    path: &Path,
    input: Input,
    progress: &Progress,
    size_hint: Option<u64>,
    visit: &mut RestoreVisitor<'_>,
) -> Result<()> {
    let mut file = match input {
        Input::File(file) => file,
        Input::Stream(stream) => {
            let report = progress
                .is_active()
                .then_some((progress, Phase::Extracting, size_hint));
            if stream.is_age() {
                // A manifest at its end would come too late, and every byte is authenticated already.
                return stream.visit(report, visit);
            }
            let verifier = ExtractionVerifier::load(path, None)?;
            if verifier.is_some() || stream.filter() != Some(Filter::Zstd) {
                return visit_archive(verifier, visit, |visit| stream.visit(report, visit));
            }
            // Only zstd tar can carry a manifest at its end. Read the footer
            // before allowing a nonseekable zstd input to publish any member.
            stream.spool(Some((progress, size_hint)))?
        }
    };
    let verifier = ExtractionVerifier::load(path, Some(&mut file))?;
    visit_archive(verifier, visit, |visit| {
        archive::visit_with_progress_hint(
            path,
            Some(file),
            progress,
            Phase::Extracting,
            size_hint,
            visit,
        )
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
