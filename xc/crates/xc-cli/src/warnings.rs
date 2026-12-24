//! Bounded terminal diagnostics with an optional complete warning log.
use crate::diagnostics::Result;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use xc_core::Error;
use xc_core::diagnostics::Warning;
use xc_core::error::Context;

const EXAMPLES: usize = 3;
/// Refused and damaged entries say what is wrong with an archive, so more of them are shown.
const ENTRIES: usize = 50;

#[derive(Debug)]
pub(crate) struct StrictWarnings;

impl std::fmt::Display for StrictWarnings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("--strict refuses to continue after a warning")
    }
}

impl std::error::Error for StrictWarnings {}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Refused,
    Damaged,
    Unwritten,
    Unreadable,
    Vanished,
    Special,
    SelfArchive,
    Mount,
    SecurityContext,
    ZipNames,
    ZipLongPath,
    ZipLink,
    WeakEncryption,
    UnknownSuffix,
    MetadataLoss,
    Other,
}

impl Kind {
    /// The kind's name in a warning event.
    fn name(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Damaged => "damaged",
            Self::Unwritten => "unwritten",
            Self::Unreadable => "unreadable",
            Self::Vanished => "vanished",
            Self::Special => "special",
            Self::SelfArchive => "self_archive",
            Self::Mount => "mount",
            Self::SecurityContext => "security_context",
            Self::ZipNames => "zip_names",
            Self::ZipLongPath => "zip_long_path",
            Self::ZipLink => "zip_link",
            Self::WeakEncryption => "weak_encryption",
            Self::UnknownSuffix => "unknown_suffix",
            Self::MetadataLoss => "metadata_loss",
            Self::Other => "other",
        }
    }

    fn summary(self, n: usize) -> String {
        match self {
            Self::Refused if n == 1 => "refused 1 unsafe entry".to_owned(),
            Self::Refused => format!("refused {n} unsafe entries"),
            Self::Damaged if n == 1 => "found damage in 1 place".to_owned(),
            Self::Damaged => format!("found damage in {n} places"),
            Self::Unwritten if n == 1 => "could not write 1 entry".to_owned(),
            Self::Unwritten => format!("could not write {n} entries"),
            Self::Unreadable => format!("skipped {n} unreadable inputs"),
            Self::Vanished => format!("skipped {n} inputs that disappeared"),
            Self::Special => format!("skipped {n} unsupported special files"),
            Self::SelfArchive => format!("excluded {n} paths to the output archive"),
            Self::Mount => format!("did not enter {n} directories on another filesystem"),
            Self::SecurityContext => format!("could not preserve {n} security contexts"),
            Self::ZipNames => format!("made {n} ZIP paths portable"),
            Self::ZipLongPath => format!("{n} ZIP paths exceed 260 UTF-16 units"),
            Self::ZipLink => format!("stored {n} symbolic link targets as text files"),
            Self::WeakEncryption if n == 1 => "1 weak encryption warning".to_owned(),
            Self::WeakEncryption => format!("{n} weak encryption warnings"),
            Self::UnknownSuffix if n == 1 => "1 unrecognized compression suffix warning".to_owned(),
            Self::UnknownSuffix => format!("{n} unrecognized compression suffix warnings"),
            Self::MetadataLoss if n == 1 => {
                "1 kind of archive metadata was lost or changed".to_owned()
            }
            Self::MetadataLoss => format!("{n} kinds of archive metadata were lost or changed"),
            Self::Other => format!("{n} other warnings"),
        }
    }
}

#[derive(Default)]
struct Log {
    counts: BTreeMap<Kind, usize>,
    output: Option<(PathBuf, tempfile::NamedTempFile)>,
    error: Option<io::Error>,
    strict: bool,
    collision: bool,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<RefCell<Log>>>> = const { RefCell::new(None) };
}

pub fn note(kind: Kind, message: impl AsRef<str>) {
    let message = crate::listing::safe(message.as_ref());
    let show = CURRENT.with(|current| {
        current.borrow().as_ref().is_some_and(|log| {
            let mut log = log.borrow_mut();
            let count = log.counts.entry(kind).or_default();
            *count += 1;
            let most = if matches!(kind, Kind::Refused | Kind::Damaged | Kind::Unwritten) {
                ENTRIES
            } else {
                EXAMPLES
            };
            let show = *count <= most && !crate::progress::quiet();
            if log.error.is_none()
                && let Some((_, file)) = &mut log.output
                && let Err(error) = writeln!(file, "{message}")
            {
                log.error = Some(error);
            }
            show
        })
    });
    crate::report::warning(kind.name(), &message);
    if crate::events::on() {
        crate::events::warning(kind.name(), &message);
    } else if show {
        crate::progress::warning_line(format!("xc: warning: {message}"));
    }
}

/// Tell the person something that is worth knowing but is not a warning: `--strict` and the
/// summary leave it out, and `--quiet` hides it.
pub fn tip(message: impl AsRef<str>) {
    if !crate::progress::quiet() {
        let message = crate::listing::safe(message.as_ref());
        crate::progress::warning_line(format!("xc: note: {message}"));
    }
}

pub fn engine_warning(warning: &Warning) {
    let (kind, message) = match warning {
        Warning::ArchiveContainsItself { path } => (
            Kind::SelfArchive,
            format!("{} is the output archive; excluded it", path.display()),
        ),
        Warning::OtherFilesystem { path } => (
            Kind::Mount,
            format!("{} is on another filesystem", path.display()),
        ),
        Warning::SelinuxRead { path, reason, .. } | Warning::SelinuxWrite { path, reason, .. } => (
            Kind::SecurityContext,
            format!("{}: {reason}", path.display()),
        ),
        Warning::AttributeNotStored { path, name, reason } => (
            Kind::Other,
            format!("{}: left out {name}: {reason}", path.display()),
        ),
        other => (Kind::Other, format!("{other:?}")),
    };
    note(kind, message);
}

pub fn check() -> xc_core::Result<()> {
    CURRENT.with(|current| {
        if let Some(log) = current.borrow().as_ref() {
            let mut log = log.borrow_mut();
            if let Some(error) = log.error.take() {
                return Err(Error::from(error).context("writing the warnings file"));
            }
            if log.strict && !log.counts.is_empty() {
                return Err(Error::from(io::Error::other(StrictWarnings))
                    .with_kind(xc_core::ErrorKind::InvalidRequest));
            }
        }
        Ok(())
    })
}

/// Staging the log keeps it from overwriting a source or an archive, and lets
/// the source walker exclude it without ever touching the requested log name.
pub fn spool_path() -> Option<PathBuf> {
    CURRENT.with(|current| {
        let log = current.borrow();
        let log = log.as_ref()?.borrow();
        Some(log.output.as_ref()?.1.path().to_owned())
    })
}

pub fn protect(path: &Path) -> xc_core::Result<()> {
    let protected = CURRENT.with(|current| {
        let current = current.borrow();
        let log = current.as_ref()?.borrow();
        Some(log.output.as_ref()?.0.clone())
    });
    if let Some(protected) = protected
        && xc_core::canonical_output(path).is_ok_and(|path| path == Some(protected))
    {
        CURRENT.with(|current| {
            if let Some(log) = current.borrow().as_ref() {
                log.borrow_mut().collision = true;
            }
        });
        return Err(Error::invalid_request(
            "the warnings file cannot also be an archive or output file",
        ));
    }
    Ok(())
}

pub fn run<T>(output: Option<&Path>, strict: bool, run: impl FnOnce() -> Result<T>) -> Result<T> {
    let output = output
        .map(|path| {
            let path = xc_core::canonical_output(path)?
                .ok_or_else(|| Error::invalid_request("--warnings-file needs a named file"))?;
            if path.symlink_metadata().is_ok() {
                return Err(Error::new(
                    xc_core::ErrorKind::Conflict,
                    format!("warnings file {} already exists", path.display()),
                ));
            }
            let stage = tempfile::NamedTempFile::new_in(xc_core::parent_of(&path))
                .context("staging the warnings file")?;
            Ok::<_, Error>((path, stage))
        })
        .transpose()?;
    let log = Rc::new(RefCell::new(Log {
        output,
        strict,
        ..Log::default()
    }));
    CURRENT.with(|current| *current.borrow_mut() = Some(log.clone()));
    let result = xc_core::diagnostics::scope(engine_warning, run);
    let result = result.and_then(|out| {
        check()?;
        Ok(out)
    });
    CURRENT.with(|current| *current.borrow_mut() = None);
    let mut log = log.borrow_mut();
    for (&kind, &count) in &log.counts {
        let _ = writeln!(io::stderr().lock(), "xc: warning: {}", kind.summary(count));
    }
    if let Some((path, stage)) = log.output.take().filter(|_| !log.collision) {
        let written = stage
            .persist_noclobber(&path)
            .map_err(|e| e.error)
            .with_context(|| format!("publishing warnings file {}", path.display()));
        if result.is_ok() {
            written?;
        } else if let Err(error) = written {
            let _ = writeln!(io::stderr().lock(), "xc: warning: {error}");
        }
    }
    result
}
