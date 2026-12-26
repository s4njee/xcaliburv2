//! Write one file, or a directory as an archive, to a stream (RES-5).
//!
//! A tar is written as the content is read. xc makes ZIP and 7z only from
//! files on disk, so for those the directory is restored to a private
//! temporary directory first.

use crate::job::{EntryOutcome, Error, ErrorKind, Event, Phase, Reporter, Result, Warning};
use crate::restore::{self, Fetch, RestoreOptions, Selected};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use xb_format::snapshot::{EntryType, Repository, Snapshot, Store};
use xc_core::archive::Format;
use xc_core::codec::Filter;
use xc_core::job::{CreateEncoding, CreateMapped, OverwritePolicy, Request, SourceMapping, Stdout};
use xc_core::progress::Progress;
use xc_core::stream::frame::{FrameSettings, FramedEncoder};
use xc_core::stream::meta::MemberKind;
use xc_core::stream::tar::{SourceStatus, TarWriter};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Archive {
    Tar,
    TarZst,
    Zip,
    SevenZip,
}

/// The same into a new file (GUI-6), which is there when it is complete. When
/// root makes it in the directory of somebody else, it is theirs.
pub fn save<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    options: &RestoreOptions,
    archive: Option<Archive>,
    target: &Path,
    reporter: &mut dyn Reporter,
) -> Result<()> {
    free(target)?;
    let above = target
        .parent()
        .ok_or_else(|| Error::invalid_request("an archive needs a name"))?;
    let file = tempfile::Builder::new()
        .prefix(".xxbackup-")
        .tempfile_in(above)?;
    let written = AtomicU64::new(0);
    let counted = Counted {
        out: file.as_file(),
        written: &written,
    };
    let mut out = io::BufWriter::with_capacity(256 << 10, counted);
    reporter.report(Event::Phase(Phase::Scanning))?;
    let mut reporter = Written {
        reporter,
        written: &written,
    };
    write(repo, snapshot, options, archive, &mut out, &mut reporter)?;
    out.flush()?;
    drop(out);
    if nix::unistd::geteuid().is_root() {
        let owner = above.metadata()?;
        std::os::unix::fs::fchown(file.as_file(), Some(owner.uid()), Some(owner.gid()))?;
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(target)
        .map_err(|error| match error.error.kind() {
            io::ErrorKind::AlreadyExists => exists(target),
            _ => error.error.into(),
        })?;
    fs::File::open(above)?.sync_all()?;
    Ok(())
}

fn exists(target: &Path) -> Error {
    let message = format!("{} exists already", target.display());
    Error::new(ErrorKind::InvalidRequest, message)
}

/// Whether an archive can be put there.
pub fn free(target: &Path) -> Result<()> {
    match target.symlink_metadata() {
        Ok(_) => Err(exists(target)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match target.parent().is_some_and(Path::is_dir) {
                true => Ok(()),
                false => Err(Error::invalid_request(format!(
                    "there is no folder for {}",
                    target.display()
                ))),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Whether this program can write it.
pub fn supported(archive: Option<Archive>) -> Result<()> {
    if !cfg!(feature = "zip") && matches!(archive, Some(Archive::Zip | Archive::SevenZip)) {
        return Err(Error::unsupported_format(
            "this xxbackup was built without ZIP and 7z. A tar works everywhere",
        ));
    }
    Ok(())
}

struct Counted<'a> {
    out: &'a fs::File,
    written: &'a AtomicU64,
}

impl Write for Counted<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let count = self.out.write(data)?;
        self.written.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Says after each file how much was written.
struct Written<'a> {
    reporter: &'a mut dyn Reporter,
    written: &'a AtomicU64,
}

impl Reporter for Written<'_> {
    fn report(&mut self, event: Event) -> Result<()> {
        let done = matches!(event, Event::EntryFinished { .. });
        self.reporter.report(event)?;
        let written = self.written.load(Ordering::Relaxed);
        // ZIP and 7z begin with files in a temporary folder.
        if done && written > 0 {
            self.reporter.report(Event::Bytes {
                input: written,
                output: written,
            })?;
        }
        Ok(())
    }

    fn cancelled(&self) -> Result<()> {
        self.reporter.cancelled()
    }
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
    let options = RestoreOptions {
        path: Some(path.into()),
        ..RestoreOptions::default()
    };
    write(repo, snapshot, &options, archive, out, reporter)
}

/// What `options` select.
fn write<S: Store + Sync>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    options: &RestoreOptions,
    archive: Option<Archive>,
    out: &mut dyn Write,
    reporter: &mut dyn Reporter,
) -> Result<()> {
    supported(archive)?;
    let path = options.path.as_ref().map_or(Path::new("/"), |path| &path.0);
    let selected = Selected::new(options)?;
    let items = restore::gather(repo, snapshot, &selected)?;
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
            Archive::Zip => staged(repo, snapshot, options, Format::Zip, out, reporter),
            Archive::SevenZip => staged(repo, snapshot, options, Format::SevenZip, out, reporter),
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

fn tar<S: Store + Sync, W: Write>(
    repo: &Repository<S>,
    snapshot: &Snapshot,
    items: &restore::Items,
    out: W,
    reporter: &mut dyn Reporter,
) -> Result<W> {
    let mut wanted = Vec::new();
    let (mut entries, mut bytes) = (0, 0);
    for row in items.iter()? {
        let (_, item) = row?;
        wanted.extend(restore::wanted_chunks([&item])?);
        entries += 1;
        if item.link.is_none() {
            bytes += item.entry.size;
        }
    }
    reporter.report(Event::Totals {
        entries: Some(entries),
        bytes: Some(bytes),
    })?;
    reporter.report(Event::Phase(Phase::Extracting))?;
    let mut fetch = Fetch::new(repo, snapshot, wanted)?;
    let mut tar = TarWriter::new(out);
    let mut last = None;
    for row in items.iter()? {
        reporter.cancelled()?;
        if let Some(id) = last.take() {
            finished(reporter, id)?;
        }
        let (id, item) = row?;
        reporter.report(Event::EntryStarted {
            id,
            path: item.path.0.clone().into(),
            size: item.entry.is_regular().then_some(item.entry.size),
        })?;
        last = Some(id);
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
            .map_err(|error| restore::named(&item, &error))?;
    }
    if let Some(id) = last {
        finished(reporter, id)?;
    }
    tar.finish()
}

fn finished(reporter: &mut dyn Reporter, id: u64) -> Result<()> {
    reporter.report(Event::EntryFinished {
        id,
        outcome: EntryOutcome::Done,
        entries_done: id + 1,
    })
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
    let counters = restore::restore(repo, snapshot, stage.path(), options, reporter)?;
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
