//! Names inside archives (S35). The archive is the result, since it is what can be opened, moved
//! or trashed; [`Inside`] says what in it matched. Only headers are read: nothing is unpacked to
//! the disk, no password is asked for, and `7z` and `unrar` aren't run.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use xx_archive::{Error, Kind, OpenOptions, Reader};

use crate::engine::Options;
use crate::query::{Candidate, Field, Probe, Query, Test};

/// Which files are looked inside.
#[derive(Clone, Debug)]
pub struct Archives {
    /// Whether a file's name is an archive's.
    pub named: fn(&Path) -> bool,
    /// The encoding of zip names that aren't stored as UTF-8.
    pub zip_charset: Option<String>,
    /// A compressed tar is unpacked in memory to get from one name to the next. Past this many
    /// bytes the rest of it isn't looked at, and it counts as unreadable.
    pub unpacked_limit: u64,
}

impl Archives {
    pub fn new(named: fn(&Path) -> bool) -> Self {
        Self {
            named,
            zip_charset: None,
            unpacked_limit: 8 << 30,
        }
    }
}

/// What matched in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside {
    /// The first match, as a path in the archive.
    pub first: PathBuf,
    /// How many others there are.
    pub more: usize,
}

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

impl Query {
    /// Whether names inside archives can answer this: it asks for a name, and nothing only a
    /// file on the disk has.
    pub fn suits_archives(&self) -> bool {
        let named = |test: &Test| {
            matches!(
                test,
                Test::Name(_) | Test::Glob(_) | Test::Ext(_) | Test::Text(_)
            )
        };
        let unknown =
            |test: &Test| matches!(test, Test::Tag(_) | Test::Content(_) | Test::Meta(..));
        self.terms.iter().any(|t| !t.negated && named(&t.test))
            && !self.terms.iter().any(|t| unknown(&t.test))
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
