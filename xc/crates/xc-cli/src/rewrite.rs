//! Verified rewriting of archives. Tar, ZIP and 7z transfer members directly
//! between readers and writers; the RARLAB backend stages a filesystem tree.
use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind as ProgressKind, Mode};
use std::io::Write;
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format, MemberSink};
use xc_core::browse::{ArchiveIndex, EntryId, EntryKind};
use xc_core::entry::{self, Entry, Kind};
use xc_core::error::Context;
use xc_core::{Error, Result as CoreResult};

pub(crate) fn output_name(input: &Path, old: Format, new: Format) -> PathBuf {
    let leaf = input
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("archive"));
    let mut basename = crate::extract::without_suffix(leaf, old.suffixes().iter().copied())
        .unwrap_or(leaf)
        .to_owned();
    if old == new {
        basename.push(".recompressed");
    }
    basename.push(new.suffixes()[0]);
    input.with_file_name(basename)
}

pub(crate) fn run(
    input: PathBuf,
    output: Option<PathBuf>,
    format: Option<Format>,
    level: Option<u32>,
    overwrite: bool,
    recompress: bool,
    mode: Mode,
) -> Result<()> {
    let index =
        ArchiveIndex::open(&input).map_err(|error| diagnostics::archive_error(&input, error))?;
    let target = format
        .or_else(|| output.as_deref().and_then(Format::from_path))
        .or_else(|| recompress.then(|| index.format()))
        .ok_or_else(|| Error::invalid_request("unknown output archive suffix; use --format"))?;
    let path = output.unwrap_or_else(|| output_name(&input, index.format(), target));
    let level = level.or_else(|| crate::config::get().level(target));
    target.check_create(level)?;
    crate::backup::explain_plan(target, level);
    let dest = xc_core::canonical_output(&path)?
        .ok_or_else(|| Error::invalid_request("conversion needs a named output"))?;
    if std::fs::canonicalize(&input).is_ok_and(|source| source == dest) {
        return Err(Error::invalid_request(
            "choose a different output path to keep the original archive",
        )
        .into());
    }
    crate::backup::check_output(&dest, overwrite)?;
    let display = progress::terminal(
        mode,
        Job {
            doing: if recompress {
                "Recompressing"
            } else {
                "Converting"
            },
            done: "Wrote",
            target: crate::listing::safe(&path.to_string_lossy()),
            context: Some(("from", crate::input_name(&input))),
            kind: ProgressKind::Compression,
        },
    );
    let info = index.info();
    for warning in losses(&index, target) {
        crate::warnings::note(crate::warnings::Kind::MetadataLoss, warning);
    }
    crate::warnings::check()?;
    display.progress().start(Some(info.unpacked_size));
    let mut stage = tempfile::NamedTempFile::new_in(xc_core::parent_of(&dest))
        .with_context(|| format!("staging {}", path.display()))?;
    let mut hashing = crate::backup::Hashing::new(stage.as_file_mut());
    archive::encode_members(
        target,
        &mut display.progress().writer(&mut hashing),
        level,
        display.progress(),
        |emit| {
            visit_index(&input, &index, target, emit, |entry| {
                Ok(Some(entry.clone()))
            })
        },
    )
    .map_err(|error| diagnostics::archive_error(&input, error))?;
    hashing.flush()?;
    let expected = hashing.hex();
    let count = crate::backup::inspect_build(stage.path(), &expected)?;
    let size = stage.as_file().metadata()?.len();
    stage.as_file().sync_all()?;
    crate::backup::publish(stage, &dest, overwrite)?;
    display.progress().finish();
    let percent = (size as f64 / info.archive_size.max(1) as f64 - 1.0) * 100.0;
    let message = format!(
        "Wrote {} and verified {count} entries. {} → {} ({percent:+.1}%)",
        crate::listing::safe(&path.to_string_lossy()),
        progress::amount(info.archive_size),
        progress::amount(size)
    );
    display.finish_named(&message);
    Ok(())
}

pub(crate) fn losses(index: &ArchiveIndex, target: Format) -> Vec<&'static str> {
    let mut ownership = false;
    let mut owner_names = false;
    let mut symlinks = false;
    let mut hardlinks = false;
    let mut comments = index.info().comment.is_some();
    let mut unsupported = false;
    for entry in index.entries() {
        ownership |= entry.uid.is_some_and(|uid| uid != 0) || entry.gid.is_some_and(|gid| gid != 0);
        owner_names |= entry.user.as_deref().is_some_and(|name| !name.is_empty())
            || entry.group.as_deref().is_some_and(|name| !name.is_empty());
        symlinks |= entry.kind == EntryKind::Symlink;
        hardlinks |= entry.kind == EntryKind::Hardlink;
        unsupported |= entry.kind == EntryKind::Other;
        comments |= entry.comment.is_some();
    }
    let mut result = Vec::new();
    if ownership && matches!(target, Format::SevenZip | Format::Rar) {
        result.push("numeric Unix ownership was not stored in the output");
    }
    if owner_names {
        result.push("user and group names were not copied");
    }
    if symlinks && target == Format::Rar {
        result.push("symbolic link targets were stored as text files");
    }
    if hardlinks && !matches!(target, Format::Tar(_)) {
        result.push("hard-linked members were written as independent files");
    }
    if comments {
        result.push("archive and member comments were not copied");
    }
    if unsupported {
        result.push("special filesystem entries were skipped");
    }
    result
}

pub(crate) fn visit_index(
    input: &Path,
    index: &ArchiveIndex,
    target: Format,
    emit: &mut MemberSink<'_>,
    mut transform: impl FnMut(&Entry) -> CoreResult<Option<Entry>>,
) -> CoreResult<()> {
    let mut seen = 0;
    archive::visit(input, |original, mut data| {
        let id = EntryId(seen);
        seen += 1;
        let Some(mut entry) = transform(original)? else {
            return Ok(());
        };
        let info = index.entry(id);
        let owner = info
            .as_ref()
            .and_then(|entry| Some((entry.uid?, entry.gid?)));
        if matches!(entry.kind, Kind::Unsupported) {
            return Ok(());
        }
        let _ = entry::stripped(&entry.path, 0)?;
        if matches!(original.kind, Kind::Hardlink(_))
            && (matches!(entry.kind, Kind::File) || !matches!(target, Format::Tar(_)))
        {
            let mut reader = index.read(id)?;
            let size = reader.size();
            entry.kind = Kind::File;
            entry.size = size;
            return emit(&entry, owner, &mut reader);
        }
        if let Kind::Symlink(target_path) = &entry.kind {
            if target == Format::Rar {
                let payload = target_path.as_os_str().as_encoded_bytes().to_vec();
                entry.kind = Kind::File;
                entry.size = payload.len() as u64;
                return emit(&entry, owner, &mut &payload[..]);
            }
        }
        emit(&entry, owner, &mut data)
    })
}
