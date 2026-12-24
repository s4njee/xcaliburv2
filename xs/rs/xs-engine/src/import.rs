//! `xs import` (UX-U16): a camera's or phone's files into folders by the day they were taken.
//!
//! What the destination has already, under any name, is left out. Nothing there is replaced:
//! another file of the same name gets a number. With `--then-delete` a file leaves the camera
//! once its copy is on the disk and read back.

mod taken;

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use crate::backup::{finish, Failure};
use crate::cli;
use crate::errors::describe;
use crate::job_display::{Display, Mode};
use crate::signals::{EXIT_SIGNAL, IO_CANCELLED};
use crate::source_guard::weakly_canonical;
use crate::trash::run::shown;

const HELP: &str = "usage: xs import [options] SRC... DST

Copy photos and videos from a camera's card, a stick or a folder into folders by date, such as
DST/2026/12/08. The date is the day a photo was taken, as its EXIF says; for a video, and for
anything else without one, it is the day of the file's time.

  -n, --dry-run    name what would be copied, and where to; change nothing
  -v, --verbose    name each file
  -q, --quiet      print nothing but errors
      --by=day     one folder for each day (2026/12/08); also month (2026/12) and year (2026)
      --then-delete
                   remove from SRC what is in DST, once the copy is on the disk, has been read
                   back and is the same. The folders stay
      --no-progress
                   show no progress; --progress shows it also when not on a terminal

A file that is anywhere in DST already is not copied again, whatever its name there. One under
64 KB must also have the same name. Nothing in DST is replaced: when the camera counts from
IMG_0001 again, the new photo becomes IMG_0001-1. Files that belong together, such as
IMG_0001.CR3 and IMG_0001.JPG, stay together, by date and by number.

Files whose name starts with a dot, and links, are left out. SRC and DST are folders on this
computer, and neither is inside the other. The exit code is 23 when something could not be copied
or removed; run the command again to go on.

To copy a folder called import, write it as ./import";

/// Below this, files with the same contents need not be the same file: two photos can have
/// equal notes beside them.
const TELLING: u64 = 64 << 10;
const CHUNK: usize = 1 << 20;
const PARTIAL: i32 = 23;
/// rsync's `RERR_FILEIO`: a disk that is full ends the run.
const FULL: i32 = 11;

type Hash = blake3::Hash;

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    #[default]
    Day,
    Month,
    Year,
}

#[derive(Debug, Default)]
struct Asked {
    dry: bool,
    verbose: bool,
    quiet: bool,
    delete: bool,
    by: By,
    progress: Mode,
    paths: Vec<OsString>,
}

fn parse(args: &[OsString]) -> Result<Asked, Failure> {
    let mut asked = Asked::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            asked.paths.extend(args.by_ref().cloned());
        } else if !arg.as_bytes().starts_with(b"-") || arg == "-" {
            asked.paths.push(arg.clone());
        } else if let Some(letters) = arg.to_str().and_then(|arg| arg.strip_prefix('-')).filter(|rest| !rest.starts_with('-')) {
            for letter in letters.chars() {
                match letter {
                    'n' => asked.dry = true,
                    'v' => asked.verbose = true,
                    'q' => asked.quiet = true,
                    _ => return Err(usage(format!("import does not know -{letter}; see xs import --help"))),
                }
            }
        } else {
            let text = arg.to_string_lossy();
            let by = match text.strip_prefix("--by=") {
                Some(by) => Some(by.to_string()),
                None if text == "--by" => Some(args.next().map(|by| by.to_string_lossy().into_owned()).unwrap_or_default()),
                None => None,
            };
            match (by.as_deref(), &*text) {
                (Some("day"), _) => asked.by = By::Day,
                (Some("month"), _) => asked.by = By::Month,
                (Some("year"), _) => asked.by = By::Year,
                (Some(_), _) => return Err(usage("--by takes day, month or year")),
                (_, "--dry-run") => asked.dry = true,
                (_, "--verbose") => asked.verbose = true,
                (_, "--quiet") => asked.quiet = true,
                (_, "--then-delete") => asked.delete = true,
                (_, "--progress") => asked.progress = Mode::Always,
                (_, "--no-progress") => asked.progress = Mode::Never,
                _ => return Err(usage(format!("import does not know {text}; see xs import --help"))),
            }
        }
    }
    Ok(asked)
}

pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{HELP}");
        return i32::from(args.is_empty());
    }
    finish(parse(args).and_then(import))
}

/// A file as it was when it was first seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen {
    dev: u64,
    ino: u64,
    size: u64,
    time: (i64, i64),
}

impl Seen {
    fn of(meta: &Metadata) -> Seen {
        Seen { dev: meta.dev(), ino: meta.ino(), size: meta.size(), time: (meta.mtime(), meta.mtime_nsec()) }
    }
}

/// Files with one name but for the ending, in one folder.
type Group = Vec<(PathBuf, Seen)>;

#[derive(Default)]
struct Source {
    groups: Vec<Group>,
    /// Hidden files, links and the like.
    left_out: Vec<PathBuf>,
}

fn hidden(name: &OsStr) -> bool {
    name.as_bytes().starts_with(b".")
}

/// What a Mac leaves on a card for itself. Its own system reads them as part of the files.
fn of_a_mac(name: &OsStr) -> bool {
    name.as_bytes().starts_with(b"._") || name == ".DS_Store"
}

/// What a file is called beside its companions. `IMG_1.JPG.xmp` belongs to `IMG_1.JPG`.
fn stem(path: &Path, names: &HashSet<OsString>) -> Vec<u8> {
    let stem = path.file_stem().unwrap_or_default();
    let stem = if names.contains(stem) { Path::new(stem).file_stem().unwrap_or_default() } else { stem };
    stem.as_bytes().to_ascii_lowercase()
}

impl Source {
    fn folder(&mut self, dir: &Path, job: &mut Job) {
        let entries = match fs::read_dir(dir).and_then(|entries| entries.collect::<io::Result<Vec<_>>>()) {
            Ok(entries) => entries,
            Err(error) => return job.failed(dir, &error),
        };
        let mut paths: Vec<PathBuf> = entries.iter().map(fs::DirEntry::path).collect();
        paths.sort();
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        for path in paths {
            let name = path.file_name().unwrap_or_default();
            match path.symlink_metadata() {
                Ok(_) if of_a_mac(name) => {}
                Ok(_) if hidden(name) => self.left_out.push(path),
                Ok(meta) if meta.is_dir() => folders.push(path),
                Ok(meta) if meta.is_file() => files.push((path, Seen::of(&meta))),
                Ok(_) => self.left_out.push(path),
                Err(error) => job.failed(&path, &error),
            }
        }
        self.files(files);
        for folder in folders {
            self.folder(&folder, job);
        }
    }

    /// The files of one folder, by name.
    fn files(&mut self, files: Vec<(PathBuf, Seen)>) {
        let names: HashSet<OsString> = files.iter().filter_map(|(path, _)| path.file_name().map(OsStr::to_owned)).collect();
        let first = self.groups.len();
        let mut at: HashMap<Vec<u8>, usize> = HashMap::new();
        for file in files {
            let group = *at.entry(stem(&file.0, &names)).or_insert(self.groups.len());
            if group == self.groups.len() {
                self.groups.push(Vec::new());
            }
            self.groups[group].push(file);
        }
        debug_assert!(self.groups[first..].iter().all(|group| !group.is_empty()));
    }
}

struct Kept {
    path: PathBuf,
    hash: Option<Hash>,
}

/// What came from where: to remove the first once the second is safe.
struct Safe {
    from: PathBuf,
    seen: Seen,
    to: PathBuf,
    hash: Hash,
}

struct Job {
    asked: Asked,
    dest: PathBuf,
    display: Display,
    /// The destination's files of the sizes that the source has.
    there: HashMap<u64, Vec<Kept>>,
    /// Names given in this run, in small letters, as some disks do not tell them apart.
    names: HashSet<Vec<u8>>,
    safe: Vec<Safe>,
    done: u64,
    total: u64,
    copied: usize,
    bytes: u64,
    had: usize,
    numbered: usize,
    removed: usize,
    code: i32,
}

/// Why the run cannot go on.
enum Stop {
    Full(io::Error),
    Signal,
}

/// Why one file is not done.
enum Trouble {
    File(io::Error),
    Run(Stop),
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Trouble {
        Trouble::File(error)
    }
}

fn cancelled() -> Result<(), Trouble> {
    if IO_CANCELLED.load(Relaxed) {
        Err(Trouble::Run(Stop::Signal))
    } else {
        Ok(())
    }
}

/// `name` with a number before its ending; 0 leaves it as it is.
fn numbered(name: &OsStr, stem_len: usize, number: u32) -> OsString {
    if number == 0 {
        return name.to_owned();
    }
    let (stem, ending) = name.as_bytes().split_at(stem_len);
    OsString::from_vec([stem, format!("-{number}").as_bytes(), ending].concat())
}

/// Whether `there` is `name`, or `name` with a number.
fn same_name(name: &OsStr, there: &OsStr) -> bool {
    let (name, there) = (Path::new(name), Path::new(there));
    let part = |part: Option<&OsStr>| part.unwrap_or_default().as_bytes().to_ascii_lowercase();
    // `IMG_1.JPG.xmp` is numbered as `IMG_1-1.JPG.xmp`.
    let first = |path: &Path| part(Path::new(path.file_stem().unwrap_or_default()).file_stem());
    let after = |name: Vec<u8>, there: Vec<u8>| {
        there.strip_prefix(&name[..]).is_some_and(|rest| {
            rest.is_empty()
                || rest.strip_prefix(b"-").is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
        })
    };
    part(name.extension()) == part(there.extension())
        && part(Path::new(name.file_stem().unwrap_or_default()).extension())
            == part(Path::new(there.file_stem().unwrap_or_default()).extension())
        && after(first(name), first(there))
}

impl Job {
    fn failed(&mut self, path: &Path, error: &io::Error) {
        self.code = PARTIAL;
        self.display.error(&path.to_string_lossy(), &describe(error));
    }

    /// Read `file` to its end, and give each part of it to `each`.
    fn read(&mut self, file: &mut File, phase: &str, mut each: impl FnMut(&[u8]) -> io::Result<()>) -> Result<u64, Trouble> {
        let mut buffer = vec![0; CHUNK];
        let mut length = 0;
        loop {
            cancelled()?;
            let count = match file.read(&mut buffer) {
                Ok(0) => return Ok(length),
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            each(&buffer[..count])?;
            length += count as u64;
            self.done += count as u64;
            // More is read than the total when files have to be compared.
            self.display.progress(phase, self.done.min(self.total), Some(self.total));
        }
    }

    fn hash(&mut self, file: &mut File, phase: &str) -> Result<Hash, Trouble> {
        let mut hasher = blake3::Hasher::new();
        self.read(file, phase, |part| {
            hasher.update(part);
            Ok(())
        })?;
        Ok(hasher.finalize())
    }

    /// Note the destination's files that could be one of the source's.
    fn index(&mut self, dir: &Path, sizes: &HashSet<u64>, sources: &HashSet<(u64, u64)>) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => return self.failed(dir, &error),
        };
        for entry in entries {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(error) => {
                    self.failed(dir, &error);
                    continue;
                }
            };
            // Apple Photos keeps its library to itself.
            if hidden(path.file_name().unwrap_or_default()) || path.extension().is_some_and(|ending| ending == "photoslibrary") {
                continue;
            }
            let Ok(meta) = path.symlink_metadata() else { continue };
            if meta.is_dir() {
                self.index(&path, sizes, sources);
            } else if meta.is_file() && sizes.contains(&meta.size()) && !sources.contains(&(meta.dev(), meta.ino())) {
                // A file of the source, reached by another way, is no copy of it.
                self.there.entry(meta.size()).or_default().push(Kept { path, hash: None });
            }
        }
    }

    /// Where the destination has this file already.
    fn find(&mut self, path: &Path, seen: &Seen) -> Result<Option<(PathBuf, Hash)>, Trouble> {
        let name = path.file_name().unwrap_or_default();
        let fits = |kept: &Kept| seen.size >= TELLING || same_name(name, kept.path.file_name().unwrap_or_default());
        let Some(mut kept) = self.there.remove(&seen.size) else { return Ok(None) };
        let result = self.find_in(path, kept.iter_mut().filter(|kept| fits(kept)));
        self.there.insert(seen.size, kept);
        result
    }

    fn find_in<'a>(&mut self, path: &Path, kept: impl Iterator<Item = &'a mut Kept>) -> Result<Option<(PathBuf, Hash)>, Trouble> {
        let mut own = None;
        for kept in kept {
            let own = match own {
                Some(own) => own,
                None => {
                    let before = self.done;
                    let hash = self.hash(&mut File::open(path)?, "comparing")?;
                    self.done = before;
                    *own.insert(hash)
                }
            };
            if kept.hash.is_none() {
                let before = self.done;
                let read = File::open(&kept.path).map_err(Trouble::from).and_then(|mut file| self.hash(&mut file, "comparing"));
                self.done = before;
                match read {
                    Ok(hash) => kept.hash = Some(hash),
                    Err(Trouble::File(error)) => {
                        self.failed(&kept.path, &error);
                        continue;
                    }
                    Err(stop) => return Err(stop),
                }
            }
            if kept.hash == Some(own) {
                return Ok(Some((kept.path.clone(), own)));
            }
        }
        Ok(None)
    }

    /// `DST/2026/12/08` for a group: the day its photo was taken, or its oldest file's.
    fn folder(&mut self, group: &Group) -> PathBuf {
        // A file that cannot be read fails when it is copied, and is named then.
        let taken = group.iter().find_map(|(path, _)| taken::day(path).unwrap_or_default());
        let (year, month, day) = taken.unwrap_or_else(|| {
            let oldest = group.iter().map(|(_, seen)| seen.time.0).min().unwrap_or_default();
            let fields = crate::ffi::broken_down(oldest);
            (fields.year + 1900, fields.month as u32 + 1, fields.day as u32)
        });
        let mut folder = self.dest.join(format!("{year:04}"));
        if self.asked.by != By::Year {
            folder.push(format!("{month:02}"));
        }
        if self.asked.by == By::Day {
            folder.push(format!("{day:02}"));
        }
        folder
    }

    fn free(&self, path: &Path) -> bool {
        !self.names.contains(&path.as_os_str().as_bytes().to_ascii_lowercase()) && path.symlink_metadata().is_err()
    }

    fn group(&mut self, group: &Group) -> Result<(), Stop> {
        let mut new = Vec::new();
        for (path, seen) in group {
            match self.find(path, seen) {
                Ok(Some((to, hash))) => {
                    self.had += 1;
                    self.done += seen.size;
                    if self.asked.verbose || self.asked.dry {
                        self.display.say(&format!("{} is there already: {}", shown(path), shown(&to)));
                    }
                    self.safe.push(Safe { from: path.clone(), seen: *seen, to, hash });
                }
                Ok(None) => new.push((path, *seen)),
                Err(Trouble::File(error)) => self.failed(path, &error),
                Err(Trouble::Run(stop)) => return Err(stop),
            }
        }
        if new.is_empty() {
            return Ok(());
        }
        let folder = self.folder(group);
        let names: HashSet<OsString> = group.iter().filter_map(|(path, _)| path.file_name().map(OsStr::to_owned)).collect();
        let place = |path: &Path, number: u32| {
            folder.join(numbered(path.file_name().unwrap_or_default(), stem(path, &names).len(), number))
        };
        let mut number = 0;
        while !new.iter().all(|(path, _)| self.free(&place(path, number))) {
            number += 1;
        }
        for (path, seen) in new {
            let to = place(path, number);
            if self.asked.dry {
                // The same photo twice on the card is one.
                self.there.entry(seen.size).or_default().push(Kept { path: path.clone(), hash: None });
            } else {
                match self.copy(path, &seen, &folder, &to) {
                    Ok(hash) => {
                        self.there.entry(seen.size).or_default().push(Kept { path: to.clone(), hash: Some(hash) });
                        self.safe.push(Safe { from: path.clone(), seen, to: to.clone(), hash });
                    }
                    Err(Trouble::File(error)) if error.kind() == io::ErrorKind::StorageFull => return Err(Stop::Full(error)),
                    Err(Trouble::File(error)) => {
                        self.failed(path, &error);
                        continue;
                    }
                    Err(Trouble::Run(stop)) => return Err(stop),
                }
            }
            self.copied += 1;
            self.bytes += seen.size;
            self.numbered += usize::from(number > 0);
            if self.asked.verbose || self.asked.dry {
                self.display.say(&format!("{} -> {}", shown(path), shown(to.strip_prefix(&self.dest).unwrap_or(&to))));
            }
            self.names.insert(to.as_os_str().as_bytes().to_ascii_lowercase());
        }
        Ok(())
    }

    /// Copy `from` to `to`, which must be new, by way of a hidden file beside it.
    fn copy(&mut self, from: &Path, seen: &Seen, folder: &Path, to: &Path) -> Result<Hash, Trouble> {
        let mut source = File::open(from)?;
        fs::create_dir_all(folder)?;
        let mut temp = tempfile::Builder::new().prefix(".xs-import-").tempfile_in(folder)?;
        let mut hasher = blake3::Hasher::new();
        let length = self.read(&mut source, "importing", |part| {
            hasher.update(part);
            temp.write_all(part)
        })?;
        let meta = source.metadata()?;
        if Seen::of(&meta) != *seen || length != seen.size {
            return Err(io::Error::other("changed while it was copied; run the command again").into());
        }
        // A card says that everyone may do anything, or run it. The user's own default fits better.
        temp.as_file().set_permissions(fs::Permissions::from_mode(0o666 & !crate::ffi::current_umask()))?;
        crate::xattr::copy_all(from, temp.path())?;
        if crate::ffi::HAS_CRTIMES {
            let _ = crate::ffi::set_crtime(temp.path(), crate::ffi::crtime(&meta));
        }
        crate::ffi::set_mtime(temp.path(), seen.time.0, seen.time.1, false)?;
        put(temp, to)?;
        Ok(hasher.finalize())
    }

    /// Remove from the source what is safe at the destination.
    fn remove(&mut self) -> Result<(), Stop> {
        let safe = std::mem::take(&mut self.safe);
        self.done = 0;
        self.total = safe.iter().map(|safe| safe.seen.size).sum();
        let mut synced = HashSet::new();
        for file in safe {
            match self.check(&file, &mut synced) {
                Ok(()) => {
                    self.removed += 1;
                    if self.asked.verbose {
                        self.display.say(&format!("removed {}", shown(&file.from)));
                    }
                }
                Err(Trouble::File(error)) => self.failed(&file.from, &error),
                Err(Trouble::Run(stop)) => return Err(stop),
            }
        }
        Ok(())
    }

    fn check(&mut self, file: &Safe, synced: &mut HashSet<PathBuf>) -> Result<(), Trouble> {
        let copy = |error: io::Error| io::Error::other(format!("its copy {}: {}", shown(&file.to), describe(&error)));
        let mut kept = File::open(&file.to).map_err(copy)?;
        kept.sync_all().map_err(copy)?;
        uncached(&kept);
        let hash = self.hash(&mut kept, "checking").map_err(|trouble| match trouble {
            Trouble::File(error) => Trouble::File(copy(error)),
            stop => stop,
        })?;
        if hash != file.hash {
            return Err(io::Error::other(format!("its copy {} is not the same; it stays", shown(&file.to))).into());
        }
        // The names on the way to it too, as this run may have made the folders.
        for folder in file.to.ancestors().skip(1).take_while(|folder| folder.starts_with(&self.dest)) {
            if synced.insert(folder.to_owned()) {
                File::open(folder).and_then(|folder| folder.sync_all()).map_err(copy)?;
            }
        }
        let now = file.from.symlink_metadata()?;
        let there = kept.metadata().map_err(copy)?;
        if Seen::of(&now) != file.seen || !now.is_file() {
            return Err(io::Error::other("changed since it was copied; it stays").into());
        }
        if (there.dev(), there.ino()) == (now.dev(), now.ino()) {
            return Err(io::Error::other("is the copy itself; it stays").into());
        }
        Ok(fs::remove_file(&file.from)?)
    }

    fn summary(&self) -> String {
        let files = |count: usize| format!("{count} file{}", if count == 1 { "" } else { "s" });
        let mut text = format!(
            "{} {} ({}) into {}",
            if self.asked.dry { "would import" } else { "imported" },
            files(self.copied),
            x_term::fmt::size(self.bytes),
            shown(&self.dest)
        );
        if self.numbered > 0 {
            text += &format!(", {} with a number, as the name was taken", self.numbered);
        }
        if self.had > 0 {
            text += &format!("; {} there already", self.had);
        }
        if self.asked.delete && !self.asked.dry {
            text += &format!("; removed {} from the source", files(self.removed));
        }
        text
    }
}

/// Give the finished file its name, which must be new.
fn put(temp: tempfile::NamedTempFile, to: &Path) -> io::Result<()> {
    let temp = temp.into_temp_path();
    match crate::ffi::rename_new(&temp, to) {
        Ok(()) => {
            // The name is gone already.
            let _ = temp.keep();
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => {
            // A disk that can neither rename to a new name only, nor link: take the name first.
            File::options().write(true).create_new(true).open(to)?;
            temp.persist(to).map_err(|error| {
                let _ = fs::remove_file(to);
                error.error
            })
        }
    }
}

/// Let the next read come from the disk, as far as the system does that.
fn uncached(file: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: both take a descriptor that is open for the call, and plain numbers.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
    }
    #[cfg(target_os = "macos")]
    unsafe {
        libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1);
    }
}

fn import(asked: Asked) -> Result<i32, Failure> {
    let Some((dest, sources)) = asked.paths.split_last().filter(|(_, sources)| !sources.is_empty()) else {
        return Err(usage("import needs where the photos are and where to put them: xs import [options] SRC... DST (a folder called import is ./import)"));
    };
    for path in &asked.paths {
        if cli::parse_remote(path).remote || cli::object_url(path) || cli::daemon_address(path) {
            return Err(usage(format!("import works with folders on this computer, not {}", path.to_string_lossy())));
        }
    }
    let fail = |path: &OsStr, error: io::Error| (PARTIAL, format!("{}: {}", shown(Path::new(path)), describe(&error)));
    let real = weakly_canonical(Path::new(dest)).map_err(|error| fail(dest, error))?;
    if real.exists() && !real.is_dir() {
        return Err(usage(format!("{} is not a folder", shown(Path::new(dest)))));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for source in sources {
        let from = Path::new(source).canonicalize().map_err(|error| fail(source, error))?;
        if from.starts_with(&real) || real.starts_with(&from) {
            return Err(usage(format!(
                "{} and {} are inside one another; import from one folder into another",
                shown(Path::new(source)),
                shown(Path::new(dest))
            )));
        }
        // One that is in another is there already.
        if !roots.iter().any(|root| from.starts_with(root)) {
            roots.retain(|root| !root.starts_with(&from));
            roots.push(from);
        }
    }
    crate::output::set_quiet(asked.quiet);
    crate::signals::cooperative_io();
    let display = Display::new(asked.progress, asked.quiet, "import", roots.len());
    let quiet = asked.quiet;
    let mut job = Job {
        asked,
        dest: real,
        display,
        there: HashMap::new(),
        names: HashSet::new(),
        safe: Vec::new(),
        done: 0,
        total: 0,
        copied: 0,
        bytes: 0,
        had: 0,
        numbered: 0,
        removed: 0,
        code: 0,
    };
    let mut source = Source::default();
    let mut single = Vec::new();
    for root in &roots {
        match root.symlink_metadata() {
            Ok(meta) if meta.is_dir() => source.folder(root, &mut job),
            Ok(meta) if meta.is_file() => single.push((root.clone(), Seen::of(&meta))),
            Ok(_) => source.left_out.push(root.clone()),
            Err(error) => job.failed(root, &error),
        }
    }
    single.sort_by(|a, b| a.0.cmp(&b.0));
    for files in single.chunk_by(|a, b| a.0.parent() == b.0.parent()) {
        source.files(files.to_vec());
    }
    let files = || source.groups.iter().flatten();
    job.total = files().map(|(_, seen)| seen.size).sum();
    let sizes = files().map(|(_, seen)| seen.size).collect();
    let inodes = files().map(|(_, seen)| (seen.dev, seen.ino)).collect();
    let dest = job.dest.clone();
    job.index(&dest, &sizes, &inodes);
    let mut result = source.groups.iter().try_for_each(|group| job.group(group));
    if job.asked.delete && !job.asked.dry && result.is_ok() {
        result = job.remove();
    }
    job.display.done(job.code, job.bytes);
    let left = source.left_out.len();
    if job.asked.verbose {
        for path in &source.left_out {
            job.display.say(&format!("left out {}", shown(path)));
        }
    }
    let say = |text: String| {
        if !quiet {
            crate::progress::eprint(&format!("xs: {text}"));
        }
    };
    say(job.summary());
    if left > 0 {
        let more = if job.asked.verbose { "" } else { " (-v names them)" };
        say(format!("left out {left} hidden files, folders or links{more}"));
    }
    match result {
        Err(Stop::Full(error)) => {
            Err((FULL, format!("{}: {}; make room and run it again to go on", shown(&dest), describe(&error))))
        }
        Err(Stop::Signal) => Err((EXIT_SIGNAL, "stopped; run it again to go on".into())),
        Ok(()) if job.code != 0 => Err((
            job.code,
            "not everything was imported: what is named above is still only in the source, or could not be read or removed"
                .into(),
        )),
        Ok(()) => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_goes_before_the_ending_and_is_recognized() {
        let names = |names: &[&str]| names.iter().map(OsString::from).collect::<HashSet<_>>();
        let number = |name: &str, all: &[&str]| {
            numbered(OsStr::new(name), stem(Path::new(name), &names(all)).len(), 2).into_string().unwrap()
        };
        assert_eq!(number("IMG_1.JPG", &["IMG_1.JPG"]), "IMG_1-2.JPG");
        assert_eq!(number("IMG_1.JPG.xmp", &["IMG_1.JPG", "IMG_1.JPG.xmp"]), "IMG_1-2.JPG.xmp");
        assert_eq!(number("2024.01.02 trip.jpg", &[]), "2024.01.02 trip-2.jpg");
        assert_eq!(number("README", &[]), "README-2");
        let same = |a: &str, b: &str| same_name(OsStr::new(a), OsStr::new(b));
        assert!(same("IMG_1.JPG", "img_1-12.jpg") && same("a", "a-1") && same("a.JPG.xmp", "a-1.JPG.xmp"));
        assert!(same("2024.01.02 trip.jpg", "2024.01.02 trip.jpg"));
        assert!(!same("IMG_1.JPG", "IMG_12.JPG") && !same("IMG_1.JPG", "IMG_1.CR2") && !same("a", "a-") && !same("a", "a-b"));
    }

    #[test]
    fn options_are_understood_or_refused() {
        let parse = |args: &[&str]| parse(&args.iter().map(OsString::from).collect::<Vec<_>>());
        let asked = parse(&["-nv", "--by=month", "a", "--then-delete", "--", "-b"]).unwrap();
        assert!(asked.dry && asked.verbose && asked.delete && !asked.quiet);
        assert_eq!((asked.by, asked.paths), (By::Month, vec!["a".into(), "-b".into()]));
        assert_eq!(parse(&["--by", "year", "a"]).unwrap().by, By::Year);
        for wrong in [["--by=week"].as_slice(), &["--by"], &["-x"], &["--delete"]] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
    }
}
