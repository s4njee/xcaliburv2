//! The xc archive engine: formats, codecs, the entry model, walking and
//! extraction.
//!
//! The engine never writes to the terminal, installs no signal handler and
//! never exits the process. Progress goes to a [`progress::Observer`],
//! warnings to a [`diagnostics`] handler, and each job is cancelled through
//! its own [`cancel::CancelToken`].
//!
//! Start with [`job`]: build a [`job::Request`], start it with
//! [`job::Engine::start`] (or [`worker::Worker::start`] for a separate
//! process), read its [`progress::Event`]s, answer its [`questions`], and
//! wait for its [`job::JobResult`]. Ask [`capabilities`] what a format can do
//! before you offer an option, and use [`browse`] to show an archive's
//! contents without extracting it. `docs/integration.md` covers threads, event
//! order, questions, error messages and cancellation.
//!
//! # Stability
//!
//! The supported API is the modules [`job`], [`questions`],
//! [`capabilities`], [`browse`], [`worker`], [`progress`], [`cancel`],
//! [`diagnostics`], [`error`], [`messages`], [`resources`], [`envelope`], [`restore`] and [`stream`],
//! with [`archive::Format`], and [`codec::Filter`] and the estimates in [`codec`]. It follows semantic
//! versioning. Items hidden from these docs exist for the `xc` and `xct` command lines and may change
//! in any release. See `docs/api-stability.md`.
//!
//! Every function has a place in an example, its own or that of its type.

#![deny(missing_docs)]

pub mod archive;
#[doc(hidden)]
pub mod archive_secret;
pub mod browse;
pub mod cancel;
pub mod capabilities;
pub mod codec;
pub mod diagnostics;
mod downloaded;
// For the xc and xct frontends only: outside the supported API
// (docs/api-stability.md), so it may change in any release.
#[doc(hidden)]
pub mod entry;
pub mod envelope;
pub mod error;
mod interned;
pub mod job;
mod limits;
mod locked;
#[cfg(target_os = "macos")]
mod macos_acl;
mod macos_metadata;
#[doc(hidden)]
pub mod manifest;
pub mod messages;
#[doc(hidden)]
pub mod mutation;
#[cfg(feature = "libarchive")]
mod native;
mod platform;
pub mod progress;
pub mod questions;
#[doc(hidden)]
mod read_only;
#[doc(hidden)]
pub mod reproducible;
pub mod resources;
pub mod restore;
#[doc(hidden)]
pub mod sandbox;
#[cfg(feature = "libarchive")]
mod seven_zip;
pub mod stream;
#[doc(hidden)]
pub mod tarball;
#[doc(hidden)]
pub mod times;
pub mod worker;
#[doc(hidden)]
pub mod zip_comment;

pub use error::{Error, ErrorKind, ErrorReport, Result};

use crate::error::{Context, fail};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
#[cfg(unix)]
use std::os::fd::BorrowedFd;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
#[cfg(windows)]
use std::os::windows::io::BorrowedHandle as BorrowedFd;
use std::path::{Path, PathBuf};
// A GUI moves these between threads and shares them with its UI thread, so
// losing `Send` or `Sync` must fail the build (backlog API-2).
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<cancel::CancelToken>();
    send_sync::<progress::Progress>();
    send_sync::<diagnostics::Warning>();
    send_sync::<archive::Format>();
    send_sync::<archive::Capabilities>();
    send_sync::<capabilities::Support>();
    send_sync::<entry::Entry>();
    send_sync::<codec::Filter>();
    send_sync::<Error>();
    send_sync::<job::Request>();
    send_sync::<job::Outcome>();
    send_sync::<job::Engine>();
    send_sync::<job::JobHandle>();
    send_sync::<job::JobResult>();
    send_sync::<job::JobControl>();
    send_sync::<questions::Question>();
    send_sync::<questions::Answer>();
    send_sync::<browse::ArchiveIndex>();
    send_sync::<browse::EntryInfo>();
    send_sync::<browse::TreeView<'static>>();
    send_sync::<browse::NodeInfo>();
    send_sync::<browse::TempMember>();
    // A reader moves to another thread, but is not shared.
    const fn send<T: Send>() {}
    send::<browse::MemberReader>();
    send::<stream::frame::FramedEncoder<Vec<u8>>>();
    send::<stream::frame::SeekableDecoder>();
    send::<stream::tar::TarWriter<Vec<u8>>>();
    send::<stream::tar::MemberReader<std::fs::File>>();
    send::<stream::part::PartWriter<'static, stream::part::FilePart>>();
    send::<stream::part::SpannedReader<std::fs::File>>();
    send::<stream::walk::Walker<'static>>();
    send::<restore::Restorer<'static>>();
};

/// Fail with [`cancel::Cancelled`] if the job running on this thread was
/// cancelled. See [`cancel`].
///
/// # Example
///
/// ```
/// use xc_core::cancel::{self, CancelToken};
///
/// let token = CancelToken::new();
/// token.cancel();
/// assert!(cancel::scope(&token, xc_core::check_interrupt).is_err());
/// ```
pub fn check_interrupt() -> io::Result<()> {
    cancel::check()
}

// For the xc and xct frontends only: outside the supported API
// (docs/api-stability.md), so it may change in any release.
#[doc(hidden)]
pub fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

#[doc(hidden)]
pub fn open_input(path: &Path) -> Result<BufReader<Box<dyn Read>>> {
    let reader: Box<dyn Read> = if path == Path::new("-") {
        Box::new(cancel::stdin()?)
    } else {
        Box::new(File::open(path).with_context(|| format!("opening {}", path.display()))?)
    };
    Ok(BufReader::new(reader))
}

#[doc(hidden)]
pub fn probe<R: Read>(mut input: R) -> Result<(Vec<u8>, impl Read)> {
    let mut prefix = Vec::with_capacity(8);
    (&mut input).take(8).read_to_end(&mut prefix)?;
    Ok((prefix.clone(), io::Cursor::new(prefix).chain(input)))
}

#[doc(hidden)]
/// Where [`write_output`] sends an archive or stream.
pub enum Sink<'a> {
    /// A named file, published atomically through a temporary file in the
    /// same directory. A failure or interruption leaves any old file alone.
    File(&'a Path),
    /// A stream the caller owns, such as standard output. Bytes already
    /// written cannot be taken back.
    Stream {
        writer: &'a mut dyn Write,
        /// The device and inode of the regular file the stream writes to,
        /// if any, so that a walk can leave the archive out of itself.
        /// See [`file_identity`].
        file: Option<(u64, u64)>,
    },
}

impl Sink<'_> {
    /// The regular file this sink writes to, as a (device, inode) pair.
    pub fn stream_file(&self) -> Option<(u64, u64)> {
        match self {
            Self::File(_) => None,
            Self::Stream { file, .. } => *file,
        }
    }

    /// The named destination, if any.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
            Self::Stream { .. } => None,
        }
    }
}

/// A temporary file that becomes `dest`, with the permissions `dest` should end up with.
///
/// It takes the permissions of the file it replaces. A new file gets the ones the umask allows,
/// starting from those of `source` when it holds the same data as one file, so that compressing
/// a private file does not publish it. The owner can always read and write it.
#[doc(hidden)]
pub fn stage_output(
    dest: &Path,
    source: Option<&crate::platform::Metadata>,
) -> io::Result<tempfile::NamedTempFile> {
    #[cfg(unix)]
    {
        let replaced = fs::symlink_metadata(dest)
            .ok()
            .filter(fs::Metadata::is_file);
        if let Some(replaced) = replaced {
            let staged = tempfile::NamedTempFile::new_in(parent_of(dest))?;
            let mode = replaced.mode() & 0o777 | 0o600;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(mode))?;
            return Ok(staged);
        }
        let mode = source
            .filter(|source| source.is_file())
            .map_or(0o666, |source| source.mode() & 0o666 | 0o600);
        // The kernel applies the umask to the mode a file is created with.
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(mode))
            .tempfile_in(parent_of(dest))
    }
    #[cfg(windows)]
    {
        let _ = source;
        tempfile::NamedTempFile::new_in(parent_of(dest))
    }
}

#[doc(hidden)]
pub fn write_output(
    sink: Sink<'_>,
    overwrite: bool,
    source: Option<&crate::platform::Metadata>,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    write_output_checked(sink, |_| Ok(overwrite), source, None, write)
}

pub(crate) fn write_output_checked(
    sink: Sink<'_>,
    mut approve: impl FnMut(&Path) -> Result<bool>,
    source: Option<&crate::platform::Metadata>,
    mark: Option<&downloaded::Mark>,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<()> {
    write_output_verified(sink, &mut approve, source, mark, write, |_| Ok(()))
}

#[cfg(test)]
thread_local! {
    /// Called once with the next output, before it is checked.
    static STAGED_FAULT: std::cell::Cell<Option<fn(&File)>> = const { std::cell::Cell::new(None) };
}

/// `check` gets a named output when all is written, and before it has its name.
pub(crate) fn write_output_verified(
    sink: Sink<'_>,
    mut approve: impl FnMut(&Path) -> Result<bool>,
    source: Option<&crate::platform::Metadata>,
    mark: Option<&downloaded::Mark>,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
    check: impl FnOnce(&File) -> Result<()>,
) -> Result<()> {
    let dest = match sink {
        Sink::Stream { writer, .. } => {
            write(&mut *writer)?;
            writer.flush()?;
            check_interrupt()?;
            return Ok(());
        }
        Sink::File(dest) => dest,
    };
    if !approve(dest)? && fs::symlink_metadata(dest).is_ok() {
        fail!(ErrorKind::Conflict, "{} already exists", dest.display());
    }
    let mut tmp = stage_output(dest, source)
        .with_context(|| format!("creating temporary output for {}", dest.display()))?;
    if let Some(mark) = mark {
        mark.put(tmp.as_file())?;
    }
    encode_staged(tmp.as_file_mut(), write, check)
        .map_err(|error| error.context(format!("preparing output {}", dest.display())))?;
    let replace = approve(dest)?;
    check_interrupt()?;
    let persisted = if replace {
        tmp.persist(dest)
    } else {
        tmp.persist_noclobber(dest)
    };
    // PersistError owns the temporary file. Drop it here, even if a CLI
    // reports the error and exits without running its remaining destructors.
    persisted
        .map_err(|error| error.error)
        .with_context(|| format!("publishing {}", dest.display()))?;
    Ok(())
}

fn encode_staged(
    file: &mut File,
    write: impl FnOnce(&mut dyn Write) -> Result<()>,
    check: impl FnOnce(&File) -> Result<()>,
) -> Result<()> {
    write(file)?;
    file.flush()?;
    check_interrupt()?;
    #[cfg(test)]
    if let Some(fault) = STAGED_FAULT.take() {
        fault(file);
    }
    check(file)
}

#[doc(hidden)]
/// The (device, inode) pair of `fd` when it is open on a regular file, such
/// as a standard output redirected to the archive being written.
pub fn file_identity(fd: BorrowedFd<'_>) -> Option<(u64, u64)> {
    use crate::platform::MetadataExt as _;
    let fd = fd.try_clone_to_owned().ok()?;
    let metadata = crate::platform::file_metadata(&File::from(fd)).ok()?;
    metadata.is_file().then(|| (metadata.dev(), metadata.ino()))
}

#[doc(hidden)]
pub fn canonical_output(dest: &Path) -> Result<Option<PathBuf>> {
    if dest == Path::new("-") {
        Ok(None)
    } else {
        let name = dest
            .file_name()
            .ok_or_else(|| Error::invalid_request("archive must be a file"))?;
        Ok(Some(fs::canonicalize(parent_of(dest))?.join(name)))
    }
}

#[doc(hidden)]
pub fn copy(input: &mut dyn Read, output: &mut dyn Write) -> io::Result<u64> {
    copy_buffered(input, output, &mut [0; 64 * 1024])
}

fn copy_buffered(input: &mut dyn Read, output: &mut dyn Write, buf: &mut [u8]) -> io::Result<u64> {
    let mut count = 0;
    loop {
        check_interrupt()?;
        let n = match input.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            return Ok(count);
        }
        output.write_all(&buf[..n])?;
        count += n as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_archive_publication_does_not_clobber_a_late_destination() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let destination = directory.path().join("archive");
        let result = write_output(Sink::File(&destination), false, None, |output| {
            output.write_all(b"unpublished archive")?;
            assert!(!destination.exists());
            fs::write(&destination, b"late file")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(destination)?, b"late file");
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }
}
