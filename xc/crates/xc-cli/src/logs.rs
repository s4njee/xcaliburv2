//! Streaming search and append for archived logs.
mod search;

use crate::diagnostics::{self, Result};
use crate::edit::sealed::Sealed;
use crate::progress::{self, Job, Kind, Mode};
use crate::rewrite;
use search::{Queue, Search};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format};
use xc_core::browse::{ArchiveIndex, EntryKind, OpenOptions, TempArea, append_seekable_inside};
use xc_core::entry::{Kind as EntryKindOnDisk, WalkDecision, WalkSettings};
use xc_core::{Error, Result as CoreResult};

pub(crate) fn append(
    archive: PathBuf,
    files: &[PathBuf],
    level: Option<u32>,
    (open, password): (&crate::age_args::Open, &crate::passwd::Input),
    mode: Mode,
) -> Result<()> {
    let output = xc_core::canonical_output(&archive)?
        .ok_or_else(|| Error::invalid_request("append needs a named archive"))?;
    let before = fs::symlink_metadata(&output)?;
    if !before.is_file() {
        return Err(Error::invalid_request("append needs a regular archive file").into());
    }
    if xc_core::browse::volumes::Volumes::find(&output)?.is_some() {
        return Err(Error::unsupported_format(
            "a split archive cannot be changed; make one file of it with convert first",
        )
        .into());
    }
    let input = File::open(&output)?;
    if !xc_core::entry::unchanged_file(&before, &input.metadata()?) {
        return Err(Error::source_changed("archive changed before append").into());
    }
    let sealed = Sealed::new(&output, open, password)?;
    let level = level.or_else(|| crate::config::get().stream_level(xc_core::codec::Filter::Zstd));
    crate::backup::explain_plan(Format::Tar(xc_core::codec::Filter::Zstd), level);
    let roots = xc_core::tarball::source_roots(files.iter().cloned())?;
    let sources = crate::backup::collect(
        roots,
        &[&output],
        WalkSettings {
            depth_limit: usize::MAX,
            ..WalkSettings::default()
        },
        crate::backup::Scan {
            recover: false,
            progress: &Default::default(),
        },
        |_| Ok(WalkDecision::Include),
    )?;
    let display = progress::terminal(
        mode,
        Job {
            doing: "Appending to",
            done: "Appended to",
            target: crate::input_name(&archive),
            context: None,
            kind: Kind::Compression,
        },
    );
    display
        .progress()
        .start(Some(xc_core::tarball::total(&sources)?));
    let format = Format::Tar(xc_core::codec::Filter::Zstd);
    if let Some(sealed) = sealed {
        let encode = |writer: &mut dyn std::io::Write| {
            append_seekable_inside(input, writer, &sources, level, display.progress()).map(Some)
        };
        let unchanged = || {
            if xc_core::entry::unchanged_file(&before, &fs::symlink_metadata(&output)?) {
                return Ok(());
            }
            Err(Error::source_changed("archive changed before publication"))
        };
        sealed.replace(&output, &before, format, encode, unchanged)?;
        display.progress().finish();
        crate::report::edited(sources.len(), 0, 0);
        display.finish_named(&format!(
            "Appended {} entries, and encrypted the archive again for the same readers",
            sources.len()
        ));
        return Ok(());
    }
    let embedded = rewrite::embedded_header(&output, format)?;
    let targets = rewrite::Targets::new(&output, true, embedded.is_some())?;
    if targets.has_sidecars() {
        let header = targets.existing_manifest_header()?.or(embedded);
        let stage = rewrite::StagedRewrite::build(
            &output,
            &before,
            format,
            None,
            header
                .as_ref()
                .map(xc_core::manifest::Header::member_options),
            None,
            |writer| {
                xc_core::browse::append_seekable_to(
                    input,
                    writer,
                    &sources,
                    level,
                    display.progress(),
                )
                .map(Some)
            },
        )?;
        stage
            .archive
            .as_file()
            .set_permissions(before.permissions())?;
        targets.publish(stage)?;
        display.progress().finish();
        crate::report::edited(sources.len(), 0, 0);
        display.finish_named(&format!(
            "Appended {} entries, and brought what describes the archive up to date",
            sources.len()
        ));
        return Ok(());
    }
    let mut stage = tempfile::NamedTempFile::new_in(xc_core::parent_of(&output))?;
    let copied = xc_core::browse::append_seekable(
        input,
        stage.as_file_mut(),
        &sources,
        level,
        display.progress(),
    )?;
    stage.as_file().set_permissions(before.permissions())?;
    stage.as_file().sync_all()?;
    if !xc_core::entry::unchanged_file(&before, &fs::symlink_metadata(&output)?) {
        return Err(Error::source_changed("archive changed before publication").into());
    }
    crate::backup::publish(stage, &output, true)?;
    display.progress().finish();
    crate::report::edited(sources.len(), 0, 0);
    display.finish_named(&format!(
        "Appended {} entries; kept existing compressed frames{}",
        sources.len(),
        if copied {
            ""
        } else {
            " (copied the prefix because reflinks are unavailable)"
        }
    ));
    Ok(())
}

#[derive(clap::Args)]
pub(crate) struct GrepOptions {
    /// Match without regard to case.
    #[arg(short = 'i', long)]
    ignore_case: bool,
    /// Print only matching member names.
    #[arg(short = 'l', long, conflicts_with = "count")]
    files_with_matches: bool,
    /// Count matching lines for each member.
    #[arg(short = 'c', long)]
    count: bool,
    /// Include line numbers.
    #[arg(short = 'n', long)]
    line_number: bool,
    /// Search binary members too.
    #[arg(short = 'a', long)]
    text: bool,
    /// Search only members matching this glob (repeatable).
    #[arg(long, value_name = "GLOB")]
    member: Vec<String>,
    /// Look inside nested archives with recognized archive suffixes.
    #[arg(long)]
    nested: bool,
}
#[derive(Debug)]
pub(crate) struct NoMatches;

impl std::fmt::Display for NoMatches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no matches")
    }
}

impl std::error::Error for NoMatches {}

pub(crate) fn grep(pattern: &str, archives: &[PathBuf], options: GrepOptions) -> Result<bool> {
    let search = Search::new(pattern, &options)?;
    let mut filter = globset::GlobSetBuilder::new();
    for pattern in &options.member {
        filter.add(globset::Glob::new(pattern).map_err(|e| Error::invalid_request(e.to_string()))?);
    }
    let filter = filter
        .build()
        .map_err(|e| Error::invalid_request(e.to_string()))?;
    let mut stdout = crate::stdout::stdout();
    search::in_parallel(&search, &mut stdout, |queue| {
        for path in archives {
            if options.nested {
                let index =
                    ArchiveIndex::open(path).map_err(|e| diagnostics::archive_error(path, e))?;
                nested(&index, &TempArea::default(), &filter, queue)?;
            } else {
                archive::visit(path, |entry, mut data| {
                    if matches!(entry.kind, EntryKindOnDisk::File)
                        && (filter.is_empty() || filter.is_match(&entry.path))
                    {
                        queue.member(path, &entry.path, &mut data)?;
                    }
                    Ok(())
                })
                .map_err(|e| diagnostics::archive_error(path, e))?;
            }
        }
        Ok(())
    })
}

fn nested(
    index: &ArchiveIndex,
    area: &TempArea,
    filter: &globset::GlobSet,
    queue: &mut Queue<'_>,
) -> CoreResult<()> {
    for entry in index
        .entries()
        .filter(|entry| entry.kind == EntryKind::File)
    {
        xc_core::check_interrupt()?;
        let path = Path::new(&entry.name);
        if Format::from_path(path).is_some()
            && let Ok(inner) = index.open_member(entry.id, area, &OpenOptions::new())
        {
            nested(&inner, area, filter, queue)?;
            continue;
        }
        if filter.is_empty() || filter.is_match(path) {
            queue.member(index.path(), path, &mut index.read(entry.id)?)?;
        }
    }
    Ok(())
}
