//! What a destination holds and the archive doesn't (SCR-4).

use super::names::NameRules;
use super::selection::Selectors;
use super::{DestinationChoice, ExtractPreview, FileKind, Request};
use crate::error::Context;
#[cfg(windows)]
use crate::platform::MetadataExt;
use crate::{Error, Result};
use cap_std::ambient_authority;
use cap_std::fs::Dir;
#[cfg(unix)]
use cap_std::fs::MetadataExt;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

/// Something that the archive doesn't have.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leftover {
    /// Relative to the destination.
    pub path: PathBuf,
    pub directory: bool,
}

/// What is in the destination of an extraction and not in the archive, folders after what they
/// hold. Nothing is removed yet.
///
/// Folders that the archive holds are looked through. The destination itself is too, unless
/// everything in the archive is in one folder: then what is next to that folder is not the
/// archive's business. Where the request selects members, only what the selection would match
/// counts, so that what it leaves out stays.
#[doc(hidden)]
pub fn leftovers(request: &Request, preview: &ExtractPreview) -> Result<Vec<Leftover>> {
    let (extract, selectors) = match request {
        Request::Extract(extract) => (extract, None),
        Request::ExtractSelected(request) if !request.re_root => {
            (&request.extract, Some(request.selectors()?))
        }
        _ => {
            return Err(Error::invalid_request(
                "only a plain extraction can be synchronized",
            ));
        }
    };
    let root = match &preview.choice {
        // A new folder holds nothing else.
        DestinationChoice::Wrapper => return Ok(Vec::new()),
        DestinationChoice::ArchiveRoot(_) => Path::new("."),
        _ => &extract.destination,
    };
    let rules = NameRules::for_directory(root);
    let mut walk = Walk {
        dir: match Dir::open_ambient_dir(root, ambient_authority()) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(error, "opening", root)),
        },
        device: 0,
        rules,
        kept: HashSet::new(),
        selectors,
        prefixes: HashSet::new(),
        archive: crate::platform::metadata(&extract.archive)
            .ok()
            .map(|archive| {
                #[cfg(unix)]
                use std::os::unix::fs::MetadataExt;
                (archive.dev(), archive.ino())
            }),
        archive_name: extract.archive.file_name().map(OsStr::to_owned),
        found: Vec::new(),
    };
    walk.device = walk.dir.dir_metadata()?.dev();

    let mut tops: HashSet<PathBuf> = HashSet::new();
    let mut whole = extract.strip_components > 0;
    for entry in &preview.entries {
        let mut names = entry
            .member
            .components()
            .filter(|part| matches!(part, Component::Normal(_)));
        let prefix: PathBuf = names.by_ref().take(extract.strip_components).collect();
        let Some(path) = &entry.destination else {
            // `tar -C folder -c .` has an entry for the folder itself.
            whole |= prefix.as_os_str().is_empty() && entry.kind == FileKind::Directory;
            continue;
        };
        walk.prefixes.insert(prefix);
        let mut parts = path.components();
        if let Some(top) = parts.next() {
            tops.insert(rules.key(top.as_ref()).into_owned());
            whole |= parts.next().is_none() && entry.kind != FileKind::Directory;
        }
        for path in path.ancestors() {
            if !walk.kept.insert(rules.key(path).into_owned()) {
                break;
            }
        }
    }
    // An archive that holds nothing here is more likely a mistake than a wish to lose it all.
    if tops.is_empty() {
        return Ok(Vec::new());
    }
    // Without a named destination, only the archive's own folder is looked at.
    let named = !matches!(preview.choice, DestinationChoice::ArchiveRoot(_));
    if named && (whole || tops.len() > 1) {
        refuse_home(root)?;
        walk.folder(Path::new(""))?;
    } else {
        for name in walk.names(Path::new(""))? {
            if tops.contains(rules.key(&name).as_ref()) && walk.is_folder(&name)? {
                walk.folder(&name)?;
            }
        }
    }
    Ok(walk.found)
}

fn refuse_home(root: &Path) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("resolving {}", root.display()))?;
    #[cfg(unix)]
    let home = std::env::var_os("HOME");
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    let home = home.and_then(|home| Path::new(&home).canonicalize().ok());
    #[cfg(windows)]
    let contains_home = {
        let root = crate::platform::metadata(&root)?;
        home.as_deref().is_some_and(|home| {
            home.ancestors().any(|path| {
                crate::platform::metadata(path)
                    .is_ok_and(|part| (part.dev(), part.ino()) == (root.dev(), root.ino()))
            })
        })
    };
    #[cfg(unix)]
    let contains_home = home.is_some_and(|home| home.starts_with(&root));
    // Also a folder that holds the home folder, such as `/`.
    if root.parent().is_none() || contains_home {
        return Err(Error::invalid_request(format!(
            "{} holds more than what came from an archive, so nothing is removed from it",
            root.display()
        )));
    }
    Ok(())
}

struct Walk {
    dir: Dir,
    device: u64,
    rules: NameRules,
    /// The keys of what the archive has, and of the folders that it is in.
    kept: HashSet<PathBuf>,
    selectors: Option<Selectors>,
    /// What `strip_components` took off.
    prefixes: HashSet<PathBuf>,
    archive: Option<(u64, u64)>,
    archive_name: Option<std::ffi::OsString>,
    found: Vec<Leftover>,
}

impl Walk {
    fn names(&self, folder: &Path) -> Result<Vec<PathBuf>> {
        let entries = if folder.as_os_str().is_empty() {
            self.dir.entries()
        } else {
            self.dir.read_dir(folder)
        };
        let mut names = entries
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| folder.join(entry.file_name())))
                    .collect::<io::Result<Vec<_>>>()
            })
            .map_err(|error| Error::io(error, "reading", folder))?;
        names.sort();
        Ok(names)
    }

    /// A folder on the same file system, and not a link to one.
    fn is_folder(&self, path: &Path) -> Result<bool> {
        let metadata = self
            .dir
            .symlink_metadata(path)
            .map_err(|error| Error::io(error, "reading", path))?;
        Ok(metadata.is_dir() && !reparse_point(&metadata) && metadata.dev() == self.device)
    }

    /// Look through a folder. Whether everything in it is left over.
    fn folder(&mut self, folder: &Path) -> Result<bool> {
        let mut all = true;
        for path in self.names(folder)? {
            crate::check_interrupt()?;
            let kept = self.kept.contains(self.rules.key(&path).as_ref());
            let metadata = match self.dir.symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(Error::io(error, "reading", &path)),
            };
            if reparse_point(&metadata) {
                all = false;
                continue;
            }
            let directory = metadata.is_dir();
            // Another file system is mounted there.
            let mut removed = !directory || metadata.dev() == self.device;
            if directory && removed {
                removed = self.folder(&path)?;
            }
            removed &= !kept
                && self.selected(&path)
                && self.archive != Some((metadata.dev(), metadata.ino()))
                && !self.beside_archive(&path);
            if removed {
                self.found.push(Leftover { path, directory });
            }
            all &= removed;
        }
        Ok(all)
    }

    fn selected(&self, path: &Path) -> bool {
        self.selectors.as_ref().is_none_or(|selectors| {
            self.prefixes
                .iter()
                .all(|prefix| selectors.would_select(&prefix.join(path)))
        })
    }

    /// Whether it looks like the archive's signature, manifest or next volume.
    fn beside_archive(&self, path: &Path) -> bool {
        self.archive_name
            .as_ref()
            .zip(path.file_name())
            .is_some_and(|(archive, name)| {
                #[cfg(windows)]
                let (name, archive) = (
                    self.rules.key(Path::new(name)),
                    self.rules.key(Path::new(archive)),
                );
                #[cfg(windows)]
                let (name, archive) = (name.as_os_str(), archive.as_os_str());
                name.as_encoded_bytes()
                    .starts_with(archive.as_encoded_bytes())
            })
    }
}

#[cfg(windows)]
fn reparse_point(metadata: &cap_std::fs::Metadata) -> bool {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    cap_std::fs::MetadataExt::file_attributes(metadata) & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(unix)]
fn reparse_point(_: &cap_std::fs::Metadata) -> bool {
    false
}

/// Remove what [`leftovers`] found, telling of each. A folder that something was put into since then
/// stays. The folders that stay keep their times, which the extraction has set.
#[doc(hidden)]
pub fn remove_leftovers(
    destination: &Path,
    leftovers: &[Leftover],
    mut removed: impl FnMut(&Leftover),
) -> Result<()> {
    if leftovers.is_empty() {
        return Ok(());
    }
    let dir = Dir::open_ambient_dir(destination, ambient_authority())
        .map_err(|error| Error::io(error, "opening", destination))?;
    let mut folders = HashMap::new();
    let result = remove(&dir, destination, leftovers, &mut folders, &mut removed);
    for (folder, time) in folders {
        // As for the other times, it is no failure when it can't be set.
        if let Some(time) = time
            && let Ok(folder) = open(&dir, folder)
        {
            let _ = folder.set_times(fs::FileTimes::new().set_modified(time));
        }
    }
    result
}

/// The folders that something was removed from, and their times before.
type Folders<'a> = HashMap<&'a Path, Option<SystemTime>>;

/// A folder in a form that takes a new time, which [`Dir`]'s own does not on Linux.
fn open(dir: &Dir, folder: &Path) -> io::Result<fs::File> {
    let folder = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    crate::entry::open_directory(dir, folder)
}

fn remove<'a>(
    dir: &Dir,
    destination: &Path,
    leftovers: &'a [Leftover],
    folders: &mut Folders<'a>,
    removed: &mut impl FnMut(&Leftover),
) -> Result<()> {
    let gone: HashSet<_> = leftovers.iter().map(|leftover| &*leftover.path).collect();
    for leftover in leftovers {
        crate::check_interrupt()?;
        let parent = leftover.path.parent().unwrap_or(Path::new(""));
        if !gone.contains(parent) {
            folders.entry(parent).or_insert_with(|| {
                let folder = open(dir, parent).ok()?;
                folder.metadata().ok()?.modified().ok()
            });
        }
        let result = if leftover.directory {
            dir.remove_dir(&leftover.path)
        } else {
            dir.remove_file(&leftover.path)
        };
        match result {
            Ok(()) => removed(leftover),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => {
                return Err(Error::io(
                    error,
                    "removing",
                    &destination.join(&leftover.path),
                ));
            }
        }
    }
    Ok(())
}
