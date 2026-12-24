//! `xc find` (MF6.2): which archives hold a file, from their manifests only.

use crate::diagnostics::Result;
use crate::listing::safe;
use globset::{GlobBuilder, GlobMatcher};
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use xc_core::archive::Format;
use xc_core::error::Context;
use xc_core::manifest::{self, Algorithm, ArchiveWriter, Digests, Kind};
use xc_core::{Error, Result as CoreResult};

#[derive(clap::Args)]
#[group(required = true, multiple = true)]
pub(crate) struct Wanted {
    /// Find files with the same contents as FILE, whatever they are called.
    #[arg(long, value_name = "FILE")]
    hash: Option<PathBuf>,
    /// Find members by path. Without a / in it, GLOB matches the last part of the path.
    #[arg(long, value_name = "GLOB")]
    name: Option<String>,
}

#[derive(clap::Args)]
pub(crate) struct Options {
    /// With --name, ignore case.
    #[arg(short, long, requires = "name")]
    ignore_case: bool,
    /// Write one JSON document on stdout.
    #[arg(long)]
    json: bool,
}

/// Nothing was found, which is no failure but is the exit status.
#[derive(Debug)]
pub(crate) struct NotFound;

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nothing was found")
    }
}

impl std::error::Error for NotFound {}

/// The file whose copies are looked for. It is hashed once for each hash that a manifest has.
struct Contents {
    path: PathBuf,
    size: u64,
    digests: Mutex<Digests>,
}

impl Contents {
    fn matches(&self, member: &manifest::Member) -> CoreResult<bool> {
        if member.kind != Kind::File || member.size != self.size {
            return Ok(false);
        }
        let known = |&(algorithm, _): &(&Algorithm, &String)| *algorithm != Algorithm::Blake3Keyed;
        let Some((&algorithm, digest)) = member.digests.iter().find(known) else {
            return Ok(false);
        };
        // Held while the file is read, so that only one thread does.
        let mut digests = self.digests.lock().unwrap_or_else(PoisonError::into_inner);
        if !digests.contains_key(&algorithm) {
            let mut file = fs::File::open(&self.path)
                .with_context(|| format!("opening {}", self.path.display()))?;
            let mut hashing = ArchiveWriter::with_algorithms(io::sink(), &[algorithm]);
            xc_core::copy(&mut file, &mut hashing)?;
            digests.append(&mut hashing.finish().1.digests);
        }
        Ok(digests.get(&algorithm) == Some(digest))
    }
}

#[derive(serde::Serialize)]
struct Found {
    archive: String,
    member: String,
    size: u64,
}

pub(crate) fn run(wanted: &Wanted, places: &[PathBuf], options: &Options) -> Result<()> {
    let contents = match &wanted.hash {
        Some(path) => {
            let metadata =
                fs::metadata(path).with_context(|| format!("opening {}", path.display()))?;
            if !metadata.is_file() {
                return Err(Error::invalid_request("--hash needs a regular file").into());
            }
            Some(Contents {
                path: path.clone(),
                size: metadata.len(),
                digests: Mutex::default(),
            })
        }
        None => None,
    };
    let name = (wanted.name.as_deref())
        .map(|glob| pattern(glob, options.ignore_case))
        .transpose()?;
    let mut out = crate::stdout::stdout();
    let archives: Vec<_> = archives(places)?.into_iter().collect();
    let read = on_threads(&archives, |archive| {
        search_one(archive, name.as_ref(), contents.as_ref())
    })?;
    let (mut found, mut unread, mut any) = (Vec::new(), Vec::new(), false);
    for (archive, read) in archives.iter().zip(read) {
        let here = match read {
            Ok(Some(here)) => here,
            Ok(None) => {
                unread.push((archive, None));
                continue;
            }
            Err(error) if error.is_cancelled() => return Err(error.into()),
            Err(error) => {
                unread.push((archive, Some(error.to_string())));
                continue;
            }
        };
        any |= !here.is_empty();
        if options.json {
            found.extend(here);
        } else {
            for found in here {
                writeln!(out, "{}: {}", safe(&found.archive), safe(&found.member))?;
            }
        }
    }
    if options.json {
        #[derive(serde::Serialize)]
        struct Output {
            schema_version: u32,
            found: Vec<Found>,
            not_searched: Vec<NotSearched>,
        }
        #[derive(serde::Serialize)]
        struct NotSearched {
            archive: String,
            /// Null when it has no manifest.
            error: Option<String>,
        }
        let output = Output {
            schema_version: 1,
            found,
            not_searched: (unread.into_iter())
                .map(|(archive, error)| NotSearched {
                    archive: manifest::encode_path(archive.as_os_str()),
                    error,
                })
                .collect(),
        };
        serde_json::to_writer(&mut out, &output).map_err(io::Error::from)?;
        writeln!(out)?;
        out.flush()?;
    } else {
        out.flush()?;
        let mut without = 0u64;
        for (archive, error) in &unread {
            match error {
                Some(error) => crate::progress::warning_line(format!(
                    "xc: warning: {}: not searched: {}",
                    safe(&archive.to_string_lossy()),
                    safe(error)
                )),
                None => without += 1,
            }
        }
        if without > 0 {
            let (archives, have) = match without {
                1 => ("archive", "has"),
                _ => ("archives", "have"),
            };
            crate::progress::warning_line(format!(
                "xc: warning: {without} {archives} not searched, because they {have} no manifest. \
                 xc create --manifest and xc manifest make one."
            ));
        }
    }
    if any {
        Ok(())
    } else {
        Err(io::Error::other(NotFound).into())
    }
}

/// What `read` returns for each of `archives`, in their order.
pub(crate) fn on_threads<T: Send>(
    archives: &[PathBuf],
    read: impl Fn(&Path) -> CoreResult<T> + Sync,
) -> CoreResult<Vec<CoreResult<T>>> {
    // Small reads from many files; more threads than this only wait for each other.
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8)
        .min(archives.len().div_ceil(8));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        while let Some((at, archive)) = {
            let at = next.fetch_add(1, Ordering::Relaxed);
            archives.get(at).map(|archive| (at, archive))
        } {
            xc_core::check_interrupt()?;
            done.push((at, read(archive)));
        }
        Ok(done)
    };
    let done = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        (workers.into_iter())
            .map(|worker| worker.join().expect("a search does not panic"))
            .collect::<CoreResult<Vec<_>>>()
    })?;
    let mut done: Vec<_> = done.into_iter().flatten().collect();
    done.sort_unstable_by_key(|(at, _)| *at);
    Ok(done.into_iter().map(|(_, found)| found).collect())
}

/// The name of an archive. A manifest on its own stands for its archive.
pub(crate) fn shown(archive: &Path) -> String {
    let shown = archive.as_os_str().as_bytes();
    let shown = shown.strip_suffix(b".manifest").unwrap_or(shown);
    manifest::encode_path(OsStr::from_bytes(shown))
}

/// The members of `archive` with this name and these contents. None without a manifest.
fn search_one(
    archive: &Path,
    name: Option<&(GlobMatcher, bool)>,
    contents: Option<&Contents>,
) -> CoreResult<Option<Vec<Found>>> {
    let shown = shown(archive);
    let mut found = Vec::new();
    let read = manifest::stored_members(archive, |_, member| {
        if let Some((glob, whole)) = name {
            let path = manifest::decode_path(&member.path)?;
            let subject = if *whole {
                path.as_os_str()
            } else {
                path.file_name().unwrap_or(path.as_os_str())
            };
            if !glob.is_match(subject) {
                return Ok(());
            }
        }
        if let Some(contents) = contents
            && !contents.matches(&member)?
        {
            return Ok(());
        }
        found.push(Found {
            archive: shown.clone(),
            member: member.path,
            size: member.size,
        });
        Ok(())
    })?;
    Ok(read.map(|_| found))
}

/// The glob, and whether it is for the whole path.
fn pattern(text: &str, ignore_case: bool) -> Result<(GlobMatcher, bool)> {
    let glob = GlobBuilder::new(text)
        .literal_separator(true)
        .case_insensitive(ignore_case)
        .build()
        .map_err(|error| Error::invalid_request(error.to_string()))?;
    Ok((glob.compile_matcher(), text.contains('/')))
}

/// The archives in `places`, and manifests whose archive is not beside them, in order.
pub(crate) fn archives(places: &[PathBuf]) -> Result<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    let mut folders = Vec::new();
    for place in places {
        let metadata =
            fs::metadata(place).with_context(|| format!("opening {}", place.display()))?;
        if metadata.is_dir() {
            folders.push(place.clone());
        } else {
            found.insert(place.clone());
        }
    }
    while let Some(folder) = folders.pop() {
        xc_core::check_interrupt()?;
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) => {
                crate::progress::warning_line(format!(
                    "xc: warning: {}: {error}",
                    safe(&folder.to_string_lossy())
                ));
                continue;
            }
        };
        for entry in entries {
            let entry = entry?;
            // Links are not followed, so that nothing is found twice or without end.
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                if is_archive(&path) {
                    found.insert(path);
                } else if let Some(archive) = described(&path)
                    && !archive.exists()
                {
                    found.insert(path);
                }
            }
        }
    }
    Ok(found)
}

fn is_archive(path: &Path) -> bool {
    let inner = crate::age_args::inner_name(path);
    Format::from_path(inner.as_deref().unwrap_or(path)).is_some()
}

/// The archive that a manifest is beside.
fn described(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.as_bytes().strip_suffix(b".manifest")?;
    (!name.is_empty()).then(|| path.with_file_name(OsString::from_vec(name.to_vec())))
}
