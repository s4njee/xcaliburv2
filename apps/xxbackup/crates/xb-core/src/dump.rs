//! Write one file, or a directory as an archive, to a stream (RES-5).
//!
//! A tar is written as the content is read. xc makes ZIP and 7z only from
//! files on disk, so for those the directory is restored to a private
//! temporary directory first.

use crate::job::{Error, Event, Reporter, Result, Warning};
use crate::restore::{self, Fetch, Item, RestoreOptions, Select, Selected};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use xb_format::snapshot::{EntryType, Repository, Snapshot, Store};
use xc_core::archive::Format;
use xc_core::codec::Filter;
use xc_core::job::{CreateEncoding, CreateMapped, OverwritePolicy, Request, SourceMapping, Stdout};
use xc_core::progress::Progress;
use xc_core::stream::frame::{FrameSettings, FramedEncoder};
use xc_core::stream::meta::MemberKind;
use xc_core::stream::tar::{SourceStatus, TarWriter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Archive {
    Tar,
    TarZst,
    Zip,
    SevenZip,
}

/// Write `path` of the snapshot to `out`: a file as it is, unless `archive` is
/// given, and a directory as an archive, a tar by default. The names in it
/// start below the directory, as a restore has them. An error leaves what was
/// written without its end.
pub fn dump<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    path: &Path,
    archive: Option<Archive>,
    out: &mut dyn Write,
    reporter: &mut dyn Reporter,
) -> Result<()> {
    if !cfg!(feature = "zip") && matches!(archive, Some(Archive::Zip | Archive::SevenZip)) {
        return Err(Error::unsupported_format(
            "this xxbackup was built without ZIP and 7z. A tar works everywhere",
        ));
    }
    let options = RestoreOptions {
        path: Some(path.into()),
        ..RestoreOptions::default()
    };
    let selected = Selected::new(&options)?;
    let mut select = Select::new(&selected, false);
    let mut failed = None;
    let read = repo.read_manifest(snapshot, |entry| {
        select.add(entry).map_err(|error| {
            let message = error.to_string();
            failed = Some(error);
            io::Error::other(message)
        })
    });
    if let Some(error) = failed {
        return Err(error);
    }
    read?;
    let items = select.finish()?.items.finish()?;
    // A directory itself is not among them, only what is in it.
    let one = items
        .iter()?
        .next()
        .transpose()?
        .map(|(_, item)| item)
        .filter(|item| selected.is(&item.entry.path.0));
    match (one, archive) {
        (Some(item), None) => {
            if !matches!(item.entry.kind, EntryType::File | EntryType::Hardlink) {
                return Err(Error::invalid_request(format!(
                    "{} is not a file or directory. An archive can have it",
                    path.display()
                )));
            }
            let wanted = restore::wanted_chunks([&item])?;
            let mut fetch = Fetch::new(repo, snapshot, wanted)?;
            fetch.read(&item, |data| copy(data, out, reporter))?;
            Ok(out.flush()?)
        }
        (_, archive) => match archive.unwrap_or(Archive::Tar) {
            Archive::Tar => {
                tar(repo, snapshot, &items, out, reporter)?.flush()?;
                Ok(())
            }
            Archive::TarZst => {
                let encoder = FramedEncoder::new(out, FrameSettings::new(Filter::Zstd))?;
                let encoder = tar(repo, snapshot, &items, encoder, reporter)?;
                encoder.finish()?.0.flush()?;
                Ok(())
            }
            Archive::Zip => staged(repo, snapshot, &options, Format::Zip, out, reporter),
            Archive::SevenZip => staged(repo, snapshot, &options, Format::SevenZip, out, reporter),
        },
    }
}

fn copy(data: &mut dyn io::Read, out: &mut dyn Write, reporter: &dyn Reporter) -> Result<()> {
    let mut buffer = vec![0; 256 << 10];
    loop {
        reporter.cancelled()?;
        let n = data.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        out.write_all(&buffer[..n])?;
    }
}

fn tar<S: Store, W: Write>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    items: &restore::Items,
    out: W,
    reporter: &mut dyn Reporter,
) -> Result<W> {
    let mut wanted = Vec::new();
    for row in items.iter()? {
        wanted.extend(restore::wanted_chunks([&row?.1])?);
    }
    let mut fetch = Fetch::new(repo, snapshot, wanted)?;
    let mut tar = TarWriter::new(out);
    for row in items.iter()? {
        reporter.cancelled()?;
        let (_, item) = row?;
        let (meta, notes) = restore::scoped(|| restore::member(&item));
        for note in notes {
            reporter.report(Event::Warning(Warning {
                path: Some(item.path.0.clone().into()),
                message: format!("{}: {note}", item.path.0.display()),
            }))?;
        }
        let mut meta = meta?;
        if let Some(first) = &item.link {
            meta.kind = MemberKind::Hardlink(first.0.clone());
            meta.size = 0;
            meta.data = None;
        }
        if meta.kind != MemberKind::File {
            tar.append(&meta, io::empty(), &mut ())?;
            continue;
        }
        fetch
            .read(&item, |data| {
                let mut failure = None;
                let source = Noted {
                    data,
                    failure: &mut failure,
                };
                let record = tar.append(&meta, source, &mut ())?;
                // The writer would put zeros for what is missing and go on.
                match (record.source, failure) {
                    (_, Some(error)) => Err(error.into()),
                    (SourceStatus::Consistent, None) => Ok(()),
                    _ => Err(Error::corrupt("the content is shorter than it should be")),
                }
            })
            .map_err(|error| named(&item, &error))?;
    }
    tar.finish()
}

/// Keeps the error of a source, because the tar writer does not give it back.
struct Noted<'a> {
    data: &'a mut dyn io::Read,
    failure: &'a mut Option<io::Error>,
}

impl io::Read for Noted<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.data.read(buffer).map_err(|error| {
            let same = io::Error::new(error.kind(), error.to_string());
            self.failure.get_or_insert(error);
            same
        })
    }
}

fn named(item: &Item, error: &Error) -> Error {
    let message = format!("{}: {}", item.path.0.display(), error.message());
    Error::new(error.kind().clone(), message)
}

/// Passes on warnings and drops the rest, which is about files that nobody
/// asked for.
struct Quiet<'a>(&'a mut dyn Reporter);

impl Reporter for Quiet<'_> {
    fn report(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Warning(_) => self.0.report(event),
            _ => Ok(()),
        }
    }

    fn cancelled(&self) -> Result<()> {
        self.0.cancelled()
    }
}

fn staged<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    options: &RestoreOptions,
    format: Format,
    out: &mut dyn Write,
    reporter: &mut dyn Reporter,
) -> Result<()> {
    // Only this user can look into it.
    let stage = tempfile::Builder::new().prefix("xxbackup-").tempdir()?;
    let counters = restore::restore(repo, snapshot, stage.path(), options, &mut Quiet(reporter))?;
    if counters.failed > 0 {
        return Err(Error::corrupt(format!(
            "{} files cannot be read, so there is no archive",
            counters.failed
        )));
    }
    let mut names = fs::read_dir(stage.path())?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    names.sort();
    let mut encoding = CreateEncoding::default();
    encoding.format = Some(format);
    let request = Request::CreateMapped(CreateMapped {
        archive: "-".into(),
        sources: names
            .into_iter()
            .map(|name| SourceMapping {
                source: stage.path().join(&name),
                member: name.into(),
            })
            .collect(),
        excludes: Vec::new(),
        follow_symlinks: false,
        one_file_system: false,
        encoding,
        overwrite: OverwritePolicy::default(),
    });
    let mut stdout = Stdout {
        writer: &mut *out,
        file: None,
    };
    xc_core::job::run(&request, Some(&mut stdout), &Progress::default())?;
    out.flush()?;
    Ok(stage.close()?)
}
