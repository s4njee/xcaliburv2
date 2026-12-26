//! Large files of a local copy (OPT-B1). Both ends are on this machine, so the sender names the
//! source (`rec::LOCAL`) and the receiver clones it, or copies it inside the kernel, instead of
//! taking its bytes through a pipe. Smaller files travel in batches as ever: cloning one costs
//! about as much as writing it.

use std::fs::{self, File};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use crate::protocol::{Attrs, Options};

use super::file::{create_temp, drop_partial, keep_partial, partial_path, publish, set_temp_attrs, write_error, TempGuard};
use super::restart::{note_path, Notes};
use super::twin::Identity;

/// How much is copied between looks at whether the transfer stopped.
const STEP: u64 = 64 << 20;
const BUFFER: usize = 1 << 20;

/// Why a file was not copied.
pub(super) enum Failed {
    /// The source could not be read, or is no longer what was listed: this file fails.
    Source(io::Error),
    /// The destination could not be written, which ends the transfer.
    Write(io::Error),
}

/// Whether these options leave the files' bytes to the filesystem: not those that say how to
/// read or lay them out, or that write into an existing file.
pub(crate) fn suits(opts: &Options) -> bool {
    !(opts.no_clone
        || opts.dry_run
        || opts.inplace
        || opts.sparse
        || opts.preallocate
        || opts.open_noatime
        || opts.copy_devices
        || opts.write_devices
        // The paths that come are in the source's charset no more.
        || opts.iconv.is_some()
        // It has to be read anyway, to be checked.
        || opts.immutable
        || opts.bwlimit != 0
        || opts.rates.is_some())
}

/// Put a copy of `source`, which the listing said holds `total` bytes, at `final_path`. `wrote`
/// is told of bytes as they are in place, and answers whether to go on. With `known`, the source
/// must still be that file. Returns the copy.
pub(super) fn copy(
    source: &Path,
    known: Option<Identity>,
    total: u64,
    final_path: &Path,
    attrs: &Attrs,
    opts: &Options,
    mut wrote: impl FnMut(u64) -> bool,
) -> Result<File, Failed> {
    let from = File::open(source).map_err(Failed::Source)?;
    let metadata = from.metadata().map_err(Failed::Source)?;
    if !metadata.is_file() {
        return Err(Failed::Source(io::Error::other("not a regular file any more")));
    }
    // Asked of the open file: its name may lead elsewhere by now.
    if known.is_some_and(|known| Identity::of(&metadata) != known) {
        return Err(Failed::Source(io::Error::other("it was changed before another file was made from it")));
    }
    let failed = |error| Failed::Write(write_error(final_path, error));
    let dir =
        opts.temp_dir.as_deref().or(final_path.parent()).filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = final_path.file_name().map_or(&b""[..], |name| name.as_bytes());
    let kept_at = partial_path(opts, final_path);
    let keep_at = kept_at.as_deref().unwrap_or(final_path);
    if opts.keeps_large() && opts.keeps(total as i64) && keep_at.is_file() {
        // It starts none of what is copied now, and may be large.
        drop_partial(opts, final_path);
    }
    let keeps = opts.keeps(total as i64);
    let kept = keeps.then(|| Arc::new(AtomicI64::new(0)));

    // Made first, so that a signal finds the name whichever way it is filled.
    let (temp, mut file) = create_temp(dir, name).map_err(failed)?;
    let note = keeps.then(|| note_path(final_path.parent().unwrap_or(Path::new("")), &temp));
    let mut notes = note.clone().map_or_else(Notes::off, |note| Notes::new(note, 0));
    let _guard = TempGuard::kept(&temp, keep_at, kept.clone(), note);
    let discard = |temp: &Path| {
        let _ = fs::remove_file(temp);
    };
    match clone(&from, &metadata, &temp, &file) {
        Ok(Some(cloned)) => {
            file = cloned;
            match file.metadata() {
                Ok(now) if now.len() >= total => {}
                Ok(_) => {
                    discard(&temp);
                    return Err(Failed::Source(shrank()));
                }
                Err(error) => {
                    discard(&temp);
                    return Err(failed(error));
                }
            }
            wrote(total);
        }
        Ok(None) => {
            let result = copy_bytes(&from, &file, total, |bytes, at| {
                if let Some(kept) = &kept {
                    kept.store(if (at as i64) < opts.least_kept() { 0 } else { at as i64 }, Ordering::Relaxed);
                    notes.update(at as i64, &temp, &file, final_path);
                }
                wrote(bytes)
            });
            if let Err(error) = result {
                // --partial: what was copied is a prefix of the source, as an interrupted
                // transfer's is.
                let keep = kept.as_ref().map_or(0, |kept| kept.load(Ordering::Relaxed));
                let saved = matches!(error, Failed::Source(_))
                    && keep > 0
                    && file.set_len(keep as u64).is_ok()
                    && keep_partial(&temp, keep_at);
                if !saved {
                    discard(&temp);
                }
                return Err(match error {
                    Failed::Write(error) => failed(error),
                    source => source,
                });
            }
        }
        Err(error) => {
            discard(&temp);
            return Err(failed(error));
        }
    }
    let finished = (|| {
        if opts.fsync {
            file.sync_all()?;
        }
        set_temp_attrs(&file, &temp, final_path, attrs, opts);
        publish(&temp, final_path, attrs, opts)
    })();
    if let Err(error) = finished {
        discard(&temp);
        return Err(failed(error));
    }
    notes.end();
    if keeps {
        drop_partial(opts, final_path);
    }
    Ok(file)
}

fn shrank() -> io::Error {
    io::Error::other("the file shrank")
}

/// Share the source's blocks with the empty file `temp`, where the filesystem can. `None` when
/// it cannot, with `temp` still empty.
#[cfg(target_os = "linux")]
pub(super) fn clone(from: &File, _metadata: &fs::Metadata, _temp: &Path, file: &File) -> io::Result<Option<File>> {
    use std::os::fd::AsRawFd;
    // SAFETY: both descriptors are open, and FICLONE takes the source's as its argument.
    let code = unsafe { libc::ioctl(file.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) };
    if code == 0 {
        file.try_clone().map(Some)
    } else {
        Ok(None)
    }
}

/// A clone on APFS is a new file, with the source's mode, flags and extended attributes: they
/// come off, and the caller sets what the options ask for, as for any other file.
#[cfg(target_os = "macos")]
pub(super) fn clone(from: &File, metadata: &fs::Metadata, temp: &Path, _file: &File) -> io::Result<Option<File>> {
    use std::ffi::{CString, OsString};
    use std::os::fd::AsRawFd;
    use std::os::macos::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;

    // A compressed file keeps its data in an attribute, and an offline one has none here: only
    // files whose flags say nothing about their contents or their protection are cloned.
    const CLONE_NOOWNERCOPY: u32 = 2;
    const HARMLESS: u32 = libc::UF_NODUMP | libc::UF_HIDDEN | 0x40; // UF_TRACKED
    if metadata.st_flags() & !HARMLESS != 0 {
        return Ok(None);
    }
    let mut beside: OsString = temp.as_os_str().to_owned();
    beside.push("c");
    let beside = std::path::PathBuf::from(beside);
    let target = CString::new(beside.as_os_str().as_bytes())?;
    // Another run's leftover of this name would stop the clone, not be replaced by it.
    let _guard = TempGuard::new(&beside, temp);
    // SAFETY: the descriptor is open and the path NUL-terminated.
    if unsafe { libc::fclonefileat(from.as_raw_fd(), libc::AT_FDCWD, target.as_ptr(), CLONE_NOOWNERCOPY) } != 0 {
        return Ok(None);
    }
    let ready = (|| {
        if metadata.st_flags() != 0 {
            // SAFETY: the path is NUL-terminated.
            if unsafe { libc::chflags(target.as_ptr(), 0) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        fs::set_permissions(&beside, fs::Permissions::from_mode(0o600))?;
        crate::xattr::clear(&beside)?;
        let file = File::options().read(true).write(true).open(&beside)?;
        fs::rename(&beside, temp)?;
        Ok(file)
    })();
    match ready {
        Ok(file) => Ok(Some(file)),
        Err(_) => {
            // Whatever a clone could not give up, a plain copy does not have.
            let _ = fs::remove_file(&beside);
            Ok(None)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn clone(_from: &File, _metadata: &fs::Metadata, _temp: &Path, _file: &File) -> io::Result<Option<File>> {
    Ok(None)
}

/// Copy the first `total` bytes: inside the kernel where it can, and through a buffer from
/// wherever that stops, which also tells a read error from a write error.
fn copy_bytes(from: &File, to: &File, total: u64, mut wrote: impl FnMut(u64, u64) -> bool) -> Result<(), Failed> {
    let stopped = || Failed::Write(io::Error::other("stopped after a failure"));
    let mut at = 0u64;
    #[cfg(target_os = "linux")]
    while at < total {
        use std::os::fd::AsRawFd;
        let (mut read_at, mut write_at) = (at as libc::loff_t, at as libc::loff_t);
        let want = (total - at).min(STEP) as usize;
        // SAFETY: both descriptors are open and the offsets are this frame's own.
        let copied = unsafe { libc::copy_file_range(from.as_raw_fd(), &mut read_at, to.as_raw_fd(), &mut write_at, want, 0) };
        if copied <= 0 {
            break;
        }
        at += copied as u64;
        if !wrote(copied as u64, at) {
            return Err(stopped());
        }
    }
    let mut buffer = Vec::new();
    let mut reported = at;
    while at < total {
        buffer.resize(BUFFER, 0);
        let want = (total - at).min(BUFFER as u64) as usize;
        let read = match from.read_at(&mut buffer[..want], at) {
            Ok(0) => return Err(Failed::Source(shrank())),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Failed::Source(error)),
        };
        let _writing = crate::transfer::Writing::start();
        to.write_all_at(&buffer[..read], at).map_err(Failed::Write)?;
        at += read as u64;
        if at - reported >= STEP / 8 || at == total {
            if !wrote(at - reported, at) {
                return Err(stopped());
            }
            reported = at;
        }
    }
    Ok(())
}
