//! Reading archives' headers with libarchive.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use xx_archive::{Error, Kind, OpenOptions, Reader};

use super::{Archives, Inside};
use crate::engine::Options;
use crate::query::{Candidate, Field, Probe, Query};

/// Members' tags and contents aren't known.
struct Unknown;

impl Probe for Unknown {
    fn tags(&mut self, _: &Path) -> Vec<String> {
        Vec::new()
    }

    fn contains(&mut self, _: &Path, _: &str) -> bool {
        false
    }

    fn meta(&mut self, _: &Path, _: Field) -> Option<String> {
        None
    }
}

/// The member's path without `.`, `..` or a leading `/`.
fn plain(stored: &[u8]) -> PathBuf {
    Path::new(OsStr::from_bytes(stored))
        .components()
        .filter(|part| matches!(part, Component::Normal(_)))
        .collect()
}

/// What in the archive at `path` matches. `Err` if it couldn't all be read. A file that is no
/// archive after all, and a single compressed file, hold no names.
pub(crate) fn look(
    path: &Path,
    archives: &Archives,
    query: &Query,
    options: &Options,
    cancel: &AtomicBool,
) -> Result<Option<Inside>, Error> {
    let _local = xx_core::cloud::no_downloads();
    // No link, and not a pipe that took the file's place, which would block.
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let unreadable = |error: std::io::Error| Error::Corrupt(error.to_string());
    let file = rustix::fs::open(path, flags, Mode::empty())
        .map(File::from)
        .map_err(|error| unreadable(error.into()))?;
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Ok(None);
    }
    let open = OpenOptions {
        password: None,
        zip_charset: archives.zip_charset.clone(),
    };
    let mut found: Option<Inside> = None;
    // Folders already looked at: not every archive has members for them.
    let mut folders = HashSet::<PathBuf>::new();
    let mut unpacked = 0u64;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut reader = match Reader::open_fd(file.as_raw_fd(), &open) {
        Ok(reader) => reader,
        Err(Error::NotAnArchive(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(found);
        }
        let header = match reader.next_header() {
            Ok(Some(header)) => header,
            Ok(None) | Err(Error::NotAnArchive(_)) => return Ok(found),
            // What was found before the damage still counts.
            Err(_) if found.is_some() => return Ok(found),
            Err(error) => return Err(error),
        };
        if reader.format().is_raw() {
            return Ok(None);
        }
        let member = plain(&header.path);
        let mut looked: Vec<(&Path, bool)> = Vec::new();
        for folder in member.ancestors().skip(1) {
            if folder.as_os_str().is_empty() || !folders.insert(folder.to_owned()) {
                break;
            }
            looked.push((folder, true));
        }
        looked.reverse();
        let is_dir = header.kind == Kind::Dir;
        if !member.as_os_str().is_empty() && (!is_dir || folders.insert(member.clone())) {
            looked.push((&member, is_dir));
        }
        for (inner, is_dir) in looked {
            let passed_over = inner.iter().any(|name| {
                // What Macs keep about the other members is no file of the user's.
                name.as_bytes().starts_with(b"._")
                    || name == "__MACOSX"
                    || !options.hidden && name.as_bytes().starts_with(b".")
                    || options.exclude.matches(name)
            });
            let whole = path.join(inner);
            let candidate = Candidate {
                path: &whole,
                name: inner.file_name().unwrap_or_default(),
                is_dir,
                is_symlink: header.kind == Kind::Symlink && inner == member,
                size: if is_dir { 0 } else { header.size.unwrap_or(0) },
                modified: (header.mtime)
                    .and_then(|secs| u64::try_from(secs).ok())
                    .and_then(|secs| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))),
            };
            if passed_over || !query.matches(&candidate, &mut Unknown) {
                continue;
            }
            match &mut found {
                Some(found) => found.more += 1,
                None => {
                    found = Some(Inside {
                        first: inner.to_owned(),
                        more: 0,
                    });
                }
            }
        }
        if reader.format().cheap_listing() {
            continue;
        }
        // The next header is behind this member's data. Read in pieces, so Stop stops it.
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => unpacked += n as u64,
                Err(_) if found.is_some() => return Ok(found),
                Err(error) => return Err(error),
            }
            if cancel.load(Ordering::Relaxed) {
                return Ok(found);
            }
            if unpacked > archives.unpacked_limit {
                return match found {
                    Some(_) => Ok(found),
                    None => Err(Error::Unsupported("too large to look through".into())),
                };
            }
        }
    }
}
