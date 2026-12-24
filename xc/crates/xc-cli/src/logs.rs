//! Streaming search and append for archived logs.
use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind, Mode};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use xc_core::archive::{self, Format};
use xc_core::browse::{ArchiveIndex, EntryKind, OpenOptions, TempArea};
use xc_core::entry::{Kind as EntryKindOnDisk, WalkDecision, WalkSettings};
use xc_core::{Error, Result as CoreResult};

pub(crate) fn append(
    archive: PathBuf,
    files: &[PathBuf],
    level: Option<u32>,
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
struct Search<'a> {
    regex: regex::bytes::Regex,
    opts: GrepOptions,
    filter: globset::GlobSet,
    any: bool,
    out: &'a mut dyn Write,
}
impl Search<'_> {
    fn member(&mut self, archive: &Path, name: &Path, input: &mut dyn Read) -> CoreResult<()> {
        if !self.filter.is_empty() && !self.filter.is_match(name) {
            return Ok(());
        }
        let mut input = BufReader::new(input);
        if !self.opts.text && input.fill_buf()?.contains(&0) {
            return Ok(());
        }
        let prefix = format!(
            "{}:{}",
            crate::listing::safe(&archive.to_string_lossy()),
            crate::listing::safe(&name.to_string_lossy())
        );
        let mut bytes = Vec::new();
        let mut line = 0;
        let mut matches = 0;
        loop {
            xc_core::check_interrupt()?;
            bytes.clear();
            if input.read_until(b'\n', &mut bytes)? == 0 {
                break;
            }
            line += 1;
            let text = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
            if !self.regex.is_match(text) {
                continue;
            }
            self.any = true;
            matches += 1;
            if self.opts.files_with_matches {
                writeln!(self.out, "{prefix}")?;
                break;
            }
            if !self.opts.count {
                if self.opts.line_number {
                    write!(self.out, "{prefix}:{line}:")?;
                } else {
                    write!(self.out, "{prefix}:")?;
                }
                self.out.write_all(text)?;
                self.out.write_all(b"\n")?;
            }
        }
        if self.opts.count && matches > 0 {
            writeln!(self.out, "{prefix}:{matches}")?;
        }
        Ok(())
    }
    fn index(&mut self, index: &ArchiveIndex, area: &TempArea) -> CoreResult<()> {
        for entry in index
            .entries()
            .filter(|entry| entry.kind == EntryKind::File)
        {
            xc_core::check_interrupt()?;
            let path = Path::new(&entry.name);
            if Format::from_path(path).is_some()
                && let Ok(inner) = index.open_member(entry.id, area, &OpenOptions::new())
            {
                self.index(&inner, area)?;
                continue;
            }
            self.member(index.path(), path, &mut index.read(entry.id)?)?;
        }
        Ok(())
    }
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
    let regex = regex::bytes::RegexBuilder::new(pattern)
        .case_insensitive(options.ignore_case)
        .build()
        .map_err(|error| Error::invalid_request(error.to_string()))?;
    let mut glob = globset::GlobSetBuilder::new();
    for pattern in &options.member {
        glob.add(globset::Glob::new(pattern).map_err(|e| Error::invalid_request(e.to_string()))?);
    }
    let filter = glob
        .build()
        .map_err(|e| Error::invalid_request(e.to_string()))?;
    let mut stdout = crate::stdout::stdout();
    let mut search = Search {
        regex,
        opts: options,
        filter,
        any: false,
        out: &mut stdout,
    };
    for path in archives {
        if search.opts.nested {
            let index =
                ArchiveIndex::open(path).map_err(|e| diagnostics::archive_error(path, e))?;
            search.index(&index, &TempArea::default())?;
        } else {
            archive::visit(path, |entry, mut data| {
                if matches!(entry.kind, EntryKindOnDisk::File) {
                    search.member(path, &entry.path, &mut data)?;
                }
                Ok(())
            })
            .map_err(|e| diagnostics::archive_error(path, e))?;
        }
    }
    Ok(search.any)
}
