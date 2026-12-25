//! `xc extract --sync`: remove what the archive doesn't have (SCR-4).

use crate::diagnostics::{self, Diagnostic, Result};
use std::fs;
use std::path::{Path, PathBuf};
use xc_core::Error;
use xc_core::error::Context;
use xc_core::job::{self, DestinationChoice, Request};
use xc_core::questions::OnConflict;

/// Refuse what can't be combined with it.
pub(crate) fn check(archive: &Path, conflicts: OnConflict) -> Result<()> {
    let message = if archive == Path::new("-") {
        "--sync needs an archive file, not standard input"
    } else if matches!(conflicts, OnConflict::KeepBoth | OnConflict::Backup) {
        // It would remove the copies that these make.
        "--sync can't be used with a conflict policy that keeps both files"
    } else {
        return Ok(());
    };
    Err(Error::invalid_request(message).into())
}

/// What the archive has, read before the extraction.
pub(crate) struct Plan {
    request: Request,
    preview: job::ExtractPreview,
    archive: PathBuf,
    before: fs::Metadata,
}

impl Plan {
    /// None without `--sync`.
    pub(crate) fn new(
        sync: bool,
        request: &Request,
        automatic: bool,
        keep_mac_metadata: bool,
    ) -> Result<Option<Self>> {
        if !sync {
            return Ok(None);
        }
        let (Request::Extract(extract)
        | Request::ExtractSelected(job::ExtractSelected { extract, .. })) = request
        else {
            unreachable!("an extraction");
        };
        let archive = extract.archive.clone();
        let metadata =
            |path: &Path| fs::metadata(path).with_context(|| format!("opening {}", path.display()));
        let before = metadata(&archive)?;
        if !before.is_file() {
            return Err(Error::invalid_request("--sync needs an archive file, not a pipe").into());
        }
        let (preview, _) = job::preview_extraction(request.clone(), automatic, !keep_mac_metadata)
            .map_err(|error| diagnostics::extract_error(&archive, error))?;
        // Before anything is written, so that a destination it refuses stays as it is.
        job::leftovers(request, &preview)?;
        Ok(Some(Self {
            request: request.clone(),
            preview,
            archive,
            before,
        }))
    }

    /// After the extraction.
    pub(crate) fn remove(self) -> Result<()> {
        let now = fs::metadata(&self.archive).context("reading the archive again")?;
        if !xc_core::entry::unchanged_file(&self.before, &now) {
            return Err(Diagnostic::from(Error::source_changed(
                "the archive changed while it was extracted, so --sync removed nothing",
            )));
        }
        let leftovers = job::leftovers(&self.request, &self.preview)?;
        let root = match (&self.preview.choice, &self.request) {
            (DestinationChoice::ArchiveRoot(_), _) => Path::new("."),
            (
                _,
                Request::Extract(extract)
                | Request::ExtractSelected(job::ExtractSelected { extract, .. }),
            ) => &extract.destination,
            _ => unreachable!("an extraction"),
        };
        let mut count = 0;
        let result = job::remove_leftovers(root, &leftovers, |leftover| {
            count += 1;
            crate::report::removed(&leftover.path);
            if crate::progress::verbose() > 0 {
                let path = root.join(&leftover.path);
                eprintln!("removed {}", crate::listing::safe(&path.to_string_lossy()));
            }
        });
        if count > 0 && !crate::progress::quiet() {
            eprintln!(
                "Removed {count} {} that the archive doesn't have",
                if count == 1 { "entry" } else { "entries" }
            );
        }
        result.map_err(Into::into)
    }
}
