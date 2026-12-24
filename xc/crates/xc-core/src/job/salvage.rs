//! Extraction of what is left of a damaged archive (backlog VER-3).

use super::selection::Selectors;
use super::*;
use crate::browse::salvage::{self, Lost, damage};
use crate::manifest::{ExtractionVerifier, VerifiedContent};
use std::collections::{HashMap, HashSet, VecDeque};

/// Extract what can be read and return the entries that can't, with the reasons.
#[doc(hidden)]
pub fn salvage_frontend(
    request: &ExtractSelected,
    progress: &Progress,
    options: ExtractOptions<'_>,
) -> Result<(ExtractSummary, Vec<EntryReport>)> {
    if request.extract.conflicts == OnConflict::Ask && options.prompt.is_none() {
        return Err(Error::invalid_request(NO_ANSWERS));
    }
    let mut ledger = Ledger::default();
    let entries = run(request, progress, None, Some(options), &mut ledger)?;
    Ok((ledger.summary(entries), ledger.failed))
}

pub(super) fn run(
    request: &ExtractSelected,
    progress: &Progress,
    asker: Option<&Asker>,
    frontend: Option<ExtractOptions<'_>>,
    ledger: &mut Ledger,
) -> Result<u64> {
    let extract = &request.extract;
    let matching = &request.matching;
    let everything =
        extract.members.is_empty() && request.selection.is_empty() && matching.exclude.is_empty();
    let selectors = if everything {
        Selectors::ALL
    } else {
        Selectors::new(&extract.members, &request.selection, matching)?
    };
    if request.flatten || request.special_permissions != SpecialPermissions::Clear {
        return Err(Error::invalid_request(
            "salvage cannot leave out folders or keep special permissions",
        ));
    }
    if selectors.by_id() || request.re_root {
        return Err(Error::invalid_request(
            "salvaging can't select members by number or move them to the top",
        ));
    }
    let archive = &extract.archive;
    let mut file = File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    if !file.metadata()?.is_file() {
        return Err(Error::invalid_request(
            "salvaging needs an archive in a regular file",
        ));
    }
    // A manifest names what is missing and tells damage that the archive itself can't. It can be
    // damaged too, or describe an archive that can't be opened.
    let verifier = frontend
        .as_ref()
        .is_none_or(|options| options.verify_manifest)
        .then(|| ExtractionVerifier::load(archive, Some(&mut file)).ok())
        .flatten()
        .flatten();
    let mut members = HashMap::<PathBuf, VecDeque<usize>>::new();
    if let Some(verifier) = &verifier {
        for (position, path) in verifier.paths()?.into_iter().enumerate() {
            members.entry(path).or_default().push_back(position);
        }
    }

    let selection = Selection {
        conflicts: extract.conflicts,
        strip: extract.strip_components,
        keep_going: true,
        salvage: true,
        report_restored: true,
        limits: extract.limits,
        ..Selection::default()
    };
    let skip_mac_metadata = frontend
        .as_ref()
        .is_some_and(|options| options.skip_mac_metadata);
    let source = (
        archive_size(archive, Some(&file)),
        Mark::read(archive, Some(&file))?,
        identity(file.metadata()),
    );
    let mut lost = Vec::<Lost>::new();
    let mut unchecked = false;
    let mut matched = selectors.unmatched();
    let entries = restore_entries(
        &extract.destination,
        selection,
        progress,
        asker,
        frontend,
        source,
        ledger,
        |visit| {
            let mut read = HashSet::new();
            let found = salvage::visit(archive, file, progress, &mut |entry, data| {
                crate::check_interrupt()?;
                let path = normalized(&entry.path);
                let position = members.get_mut(&path).and_then(VecDeque::pop_front);
                if !selectors.is_all()
                    && !selectors.matches(crate::browse::EntryId(0), &path, &mut matched)
                {
                    return Ok(());
                }
                let mut lose = |error: Error| {
                    lost.push(Lost {
                        member: Some(entry.path.clone()),
                        error,
                    });
                    Ok(())
                };
                if let Kind::Hardlink(target) = &entry.kind
                    && !read.contains(&normalized(target))
                {
                    return lose(Error::corrupt(format!(
                        "the file that it links to, {}, was not recovered",
                        target.display()
                    )));
                }
                let digest = match (&verifier, position) {
                    (None, _) => None,
                    // As from an archive inside this one, whose own header is damaged.
                    (Some(_), None) => {
                        return lose(Error::corrupt("it is not in the archive's manifest"));
                    }
                    (Some(verifier), Some(position)) => match verifier.member(position, entry) {
                        Ok(digest) => digest,
                        Err(error) => return lose(error),
                    },
                };
                read.insert(path);
                match &digest {
                    Some(digest) => visit(entry, &mut VerifiedContent::new(data, digest)),
                    None => visit(entry, data),
                }
            })?;
            lost.extend(found.lost);
            unchecked = verifier.is_none() && !found.checked;
            Ok(())
        },
    )?;

    ledger.unchecked = unchecked;
    let known: HashSet<_> = lost
        .iter()
        .filter_map(|lost| lost.member.as_deref().map(normalized))
        .collect();
    let mut missing: Vec<_> = members
        .iter()
        .flat_map(|(path, positions)| positions.iter().map(move |position| (*position, path)))
        .filter(|(_, path)| {
            !known.contains(*path)
                && !(skip_mac_metadata && entry::is_mac_metadata(path))
                && (selectors.is_all()
                    || selectors.matches(crate::browse::EntryId(0), path, &mut matched))
        })
        .collect();
    missing.sort_unstable();
    ledger.failed.extend(
        lost.into_iter()
            .map(|lost| {
                // Without a name, it is the archive that is damaged.
                let path = lost.member.unwrap_or_else(|| archive.clone());
                (path, lost.error)
            })
            .chain(missing.into_iter().map(|(_, path)| {
                let error =
                    Error::corrupt("it is in the manifest but was not found in the archive");
                (path.clone(), error)
            }))
            .map(|(path, error)| EntryReport {
                reason: ErrorReport::from(&error),
                path,
            }),
    );
    if let Err(error) = selectors.check(&matched) {
        ledger.failed.push(EntryReport {
            path: archive.clone(),
            reason: ErrorReport::from(&error),
        });
    }
    Ok(entries)
}

fn normalized(path: &Path) -> PathBuf {
    entry::stripped(path, 0)
        .ok()
        .flatten()
        .unwrap_or_else(|| path.to_owned())
}

/// Whether the job goes on after this failure of one member.
pub(super) fn goes_on(error: &Error) -> bool {
    damage(error)
}
