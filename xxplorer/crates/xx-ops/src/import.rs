//! Import photos and videos from a camera card (MAC-E4), the engine phones will share (PH4).
//!
//! - **What:** the media files under the card's `DCIM` folder, in groups that stay together: a
//!   RAW and its JPEG, a Live Photo's HEIC and MOV, an edit (`IMG_E1234`) and its sidecars
//!   (`.AAE`, `.XMP`, `.THM`).
//! - **Where:** a folder per date taken (`2026/12`, or `2026-12-15`), from the photo's EXIF date
//!   as the caller reads it, else the file's date.
//! - **Only new ones:** a ledger beside the jobs remembers each imported file by card, path, size
//!   and date. A file already at its destination with the same bytes counts as imported, so a
//!   crash between copying and noting it costs nothing.
//! - **Checked:** each file is copied under a hidden name, flushed, then read back and compared
//!   with the card's before it gets its own name, which never replaces anything. A name taken by
//!   another file gets " (2)" for the whole group, so pairs keep matching names.
//! - **Deleting from the card** happens only when asked, file by file, after its copy has been
//!   compared.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

/// Pictures and videos cameras and phones make.
const MEDIA: [&str; 41] = [
    "jpg", "jpeg", "heic", "heif", "hif", "png", "gif", "tif", "tiff", "webp", "avif", "dng",
    "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "orf", "rw2", "raw", "pef", "raf",
    "srw", "erf", "3fr", "iiq", "x3f", "mov", "mp4", "m4v", "avi", "mts", "m2ts", "mpg", "3gp",
    "insv", "insp", "braw",
];
/// Files that belong to a picture or video and are no use alone.
const SIDECARS: [&str; 5] = ["aae", "xmp", "thm", "lrv", "lrf"];
/// Pictures, which say when they were taken better than a video does.
const STILLS: [&str; 11] = [
    "jpg", "jpeg", "heic", "heif", "hif", "png", "tif", "tiff", "webp", "avif", "dng",
];

/// How imported files are sorted into folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    /// `2026/12`.
    #[default]
    YearMonth,
    /// `2026-12-15`.
    Day,
    /// All in the destination itself.
    Flat,
}

impl Layout {
    fn folder(self, date: Date) -> PathBuf {
        match self {
            Layout::YearMonth => {
                PathBuf::from(format!("{:04}", date.year())).join(format!("{:02}", date.month()))
            }
            Layout::Day => PathBuf::from(date.strftime("%Y-%m-%d").to_string()),
            Layout::Flat => PathBuf::new(),
        }
    }
}

/// Files that are imported together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Full paths, the main picture first.
    pub files: Vec<PathBuf>,
}

impl Group {
    /// The file that says when the group was taken.
    pub fn main(&self) -> &Path {
        &self.files[0]
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// The name a group is known by: `IMG_E1234` (an iPhone edit) belongs with `IMG_1234`.
fn group_stem(path: &Path) -> Vec<u8> {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .as_encoded_bytes()
        .to_ascii_uppercase();
    match stem.strip_prefix(b"IMG_E") {
        Some(digits) if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) => {
            [b"IMG_".as_slice(), digits].concat()
        }
        _ => stem,
    }
}

/// Rank for the first file of a group: a picture, then a raw, then a video.
fn rank(path: &Path) -> u8 {
    let ext = extension(path);
    let edited = path
        .file_name()
        .unwrap_or_default()
        .as_encoded_bytes()
        .starts_with(b"IMG_E");
    let video = ["mov", "mp4", "m4v", "avi", "mts", "m2ts", "mpg", "3gp"].contains(&ext.as_str());
    if STILLS.contains(&ext.as_str()) {
        u8::from(edited)
    } else if video {
        3
    } else {
        2
    }
}

/// A card's media in groups, in name order: under its `DCIM` folder if it has one, else all of
/// it. Hidden files and folders are left out.
pub fn find(card: &Path) -> io::Result<Vec<Group>> {
    let dcim = ["DCIM", "dcim"].map(|name| card.join(name));
    let root = dcim
        .into_iter()
        .find(|d| d.is_dir())
        .unwrap_or_else(|| card.to_owned());
    let mut groups: BTreeMap<(PathBuf, Vec<u8>), Vec<PathBuf>> = BTreeMap::new();
    let mut folders = vec![root];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let ext = extension(&path);
                if MEDIA.contains(&ext.as_str()) || SIDECARS.contains(&ext.as_str()) {
                    let key = (folder.clone(), group_stem(&path));
                    groups.entry(key).or_default().push(path);
                }
            }
        }
    }
    Ok(groups
        .into_values()
        .filter(|files| files.iter().any(|f| MEDIA.contains(&extension(f).as_str())))
        .map(|mut files| {
            files.sort_by_key(|f| (rank(f), f.clone()));
            Group { files }
        })
        .collect())
}

/// What the ledger knows a card's file by.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Seen {
    device: String,
    /// Inside the card, as UTF-8, or `hex:` and its bytes.
    path: String,
    size: u64,
    modified: u64,
}

fn path_key(path: &Path) -> String {
    match std::str::from_utf8(path.as_os_str().as_encoded_bytes()) {
        Ok(text) if !text.starts_with("hex:") => text.to_owned(),
        _ => {
            let hex: String = (path.as_os_str().as_encoded_bytes().iter())
                .map(|b| format!("{b:02x}"))
                .collect();
            format!("hex:{hex}")
        }
    }
}

fn seconds(time: Option<SystemTime>) -> u64 {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// The files imported so far, from every card: one JSON line each, added as they are imported.
pub struct Ledger {
    path: PathBuf,
    seen: HashSet<Seen>,
}

impl Ledger {
    /// The ledger in `path`, made when the first file is imported. A line cut short by a crash
    /// is left out.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut seen = HashSet::new();
        match File::open(path) {
            Ok(file) => {
                for line in BufReader::new(file).lines() {
                    if let Ok(entry) = serde_json::from_str::<Seen>(&line?) {
                        seen.insert(entry);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(Self {
            path: path.to_owned(),
            seen,
        })
    }

    fn key(device: &str, card: &Path, file: &Path) -> io::Result<Seen> {
        let meta = fs::metadata(file)?;
        Ok(Seen {
            device: device.to_owned(),
            path: path_key(file.strip_prefix(card).unwrap_or(file)),
            size: meta.len(),
            modified: seconds(meta.modified().ok()),
        })
    }

    /// Whether every file of `group` was imported from this card before.
    pub fn has(&self, device: &str, card: &Path, group: &Group) -> bool {
        group
            .files
            .iter()
            .all(|file| Self::key(device, card, file).is_ok_and(|key| self.seen.contains(&key)))
    }

    fn note(&mut self, keys: Vec<Seen>) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let mut lines = Vec::new();
        for key in &keys {
            serde_json::to_writer(&mut lines, key).map_err(io::Error::other)?;
            lines.push(b'\n');
        }
        // A line cut short before this one would swallow the first new one.
        if file.metadata()?.len() > 0 && !ends_with_newline(&self.path)? {
            file.write_all(b"\n")?;
        }
        file.write_all(&lines)?;
        file.sync_all()?;
        self.seen.extend(keys);
        Ok(())
    }
}

fn ends_with_newline(path: &Path) -> io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let mut file = File::open(path)?;
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

/// What to import, and how.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// The card's root folder.
    pub card: PathBuf,
    /// What the ledger knows the card by: its volume's UUID, else its name.
    pub device: String,
    pub destination: PathBuf,
    pub layout: Layout,
    /// Delete each file from the card once its copy has been compared with it.
    pub delete_after: bool,
}

/// A group to import, and the folder it goes to.
#[derive(Debug, Clone)]
pub struct Planned {
    pub group: Group,
    pub folder: PathBuf,
    pub bytes: u64,
}

/// What an import will do.
#[derive(Debug, Default)]
pub struct Plan {
    pub new: Vec<Planned>,
    /// Groups imported before, with the folder they went to: left alone, or deleted from the
    /// card if asked and their copies are there.
    pub already: Vec<Planned>,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.new.iter().map(|p| p.bytes).sum()
    }
}

/// The local date of `time`.
fn local_date(time: SystemTime) -> Option<Date> {
    let stamp = jiff::Timestamp::try_from(time).ok()?;
    Some(stamp.to_zoned(jiff::tz::TimeZone::system()).date())
}

/// Sort `groups` into new ones, with their folders, and ones imported before. `taken` reads a
/// photo's date (its EXIF date); the file's date is used where it has none.
pub fn plan(
    groups: Vec<Group>,
    ledger: &Ledger,
    options: &ImportOptions,
    taken: impl Fn(&Path) -> Option<Date>,
) -> Plan {
    let mut plan = Plan::default();
    for group in groups {
        let date = taken(group.main())
            .or_else(|| local_date(fs::metadata(group.main()).ok()?.modified().ok()?))
            .unwrap_or(jiff::civil::date(1970, 1, 1));
        let bytes = (group.files.iter())
            .filter_map(|f| fs::metadata(f).ok())
            .map(|m| m.len())
            .sum();
        let planned = Planned {
            folder: options.destination.join(options.layout.folder(date)),
            group,
            bytes,
        };
        if ledger.has(&options.device, &options.card, &planned.group) {
            plan.already.push(planned);
        } else {
            plan.new.push(planned);
        }
    }
    plan
}

/// How an import is going.
#[derive(Debug, Clone, Copy)]
pub enum ImportProgress {
    /// Bytes copied so far, of the plan's.
    Copied(u64),
    /// Groups done (imported, or found already there), of the plan's new ones.
    Group(usize),
}

/// What an import did.
#[derive(Debug, Default)]
pub struct ImportReport {
    /// Groups copied.
    pub imported: usize,
    /// Groups whose files were already at their destination, byte for byte.
    pub found: usize,
    /// Groups imported before, from the ledger.
    pub already: usize,
    /// Files deleted from the card.
    pub deleted: usize,
    /// Files that couldn't be imported (or deleted), and why. Their groups are not noted, so the
    /// next import tries them again.
    pub errors: Vec<(PathBuf, String)>,
    pub cancelled: bool,
    /// The folders imported into.
    pub folders: Vec<PathBuf>,
}

/// Import `plan`. Each group is imported whole or not noted at all.
pub fn import(
    plan: Plan,
    ledger: &mut Ledger,
    options: &ImportOptions,
    cancel: &AtomicBool,
    mut progress: impl FnMut(ImportProgress),
) -> ImportReport {
    let mut report = ImportReport {
        already: plan.already.len(),
        ..ImportReport::default()
    };
    let mut copied = 0;
    for (done, planned) in plan.new.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        match import_group(planned, cancel, &mut |bytes| {
            progress(ImportProgress::Copied(copied + bytes))
        }) {
            Ok(outcome) => {
                copied += planned.bytes;
                let keys = (planned.group.files.iter())
                    .map(|f| Ledger::key(&options.device, &options.card, f))
                    .collect::<io::Result<Vec<_>>>()
                    .and_then(|keys| ledger.note(keys));
                if let Err(e) = keys {
                    report
                        .errors
                        .push((planned.group.main().to_owned(), e.to_string()));
                    continue;
                }
                if outcome == Outcome::Copied {
                    report.imported += 1;
                } else {
                    report.found += 1;
                }
                if !report.folders.contains(&planned.folder) {
                    report.folders.push(planned.folder.clone());
                }
                if options.delete_after {
                    delete(
                        &planned.group,
                        &planned.folder,
                        &outcome_names(planned),
                        &mut report,
                    );
                }
            }
            Err(Stop::Cancelled) => {
                report.cancelled = true;
                break;
            }
            Err(Stop::Failed(file, e)) => report.errors.push((file, e.to_string())),
        }
        progress(ImportProgress::Group(done + 1));
    }
    if options.delete_after && !report.cancelled {
        for planned in &plan.already {
            // Imported before: deleted only where the copies are, under their own names, byte
            // for byte. A renamed copy can't be told from another photo.
            let names: Vec<OsString> = (planned.group.files.iter())
                .map(|f| f.file_name().unwrap_or_default().to_owned())
                .collect();
            let there = (planned.group.files.iter().zip(&names))
                .all(|(file, name)| same_bytes(file, &planned.folder.join(name)).unwrap_or(false));
            if there {
                delete(&planned.group, &planned.folder, &names, &mut report);
            }
        }
    }
    report
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Copied,
    Found,
}

enum Stop {
    Cancelled,
    Failed(PathBuf, io::Error),
}

/// The names `planned`'s files have in its folder: their own, or with the group's " (N)".
fn outcome_names(planned: &Planned) -> Vec<OsString> {
    let n = free_suffix(planned).unwrap_or(1);
    planned.group.files.iter().map(|f| numbered(f, n)).collect()
}

/// `IMG_1234.JPG`, or `IMG_1234 (2).JPG` for `n` = 2.
fn numbered(file: &Path, n: usize) -> OsString {
    let name = file.file_name().unwrap_or_default();
    if n == 1 {
        return name.to_owned();
    }
    let mut out = file.file_stem().unwrap_or_default().to_owned();
    out.push(format!(" ({n})"));
    if let Some(ext) = file.extension() {
        out.push(".");
        out.push(ext);
    }
    out
}

/// The first number under which no file of the group meets a different file of the same name.
fn free_suffix(planned: &Planned) -> io::Result<usize> {
    for n in 1..10_000 {
        let mut free = true;
        for file in &planned.group.files {
            let there = planned.folder.join(numbered(file, n));
            match fs::symlink_metadata(&there) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                Ok(meta) if meta.is_file() && same_bytes(file, &there)? => {}
                Ok(_) => {
                    free = false;
                    break;
                }
            }
        }
        if free {
            return Ok(n);
        }
    }
    Err(io::Error::other("too many files with this name"))
}

fn import_group(
    planned: &Planned,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<Outcome, Stop> {
    let failed = |file: &Path| {
        let file = file.to_owned();
        move |e| Stop::Failed(file, e)
    };
    fs::create_dir_all(&planned.folder).map_err(failed(&planned.folder))?;
    let n = free_suffix(planned).map_err(failed(planned.group.main()))?;
    let mut outcome = Outcome::Found;
    let mut bytes = 0;
    for file in &planned.group.files {
        let name = numbered(file, n);
        let there = planned.folder.join(&name);
        if there.exists() {
            // free_suffix found the same bytes there.
            bytes += fs::metadata(file).map_or(0, |m| m.len());
            continue;
        }
        let before = bytes;
        bytes += copy_checked(file, &planned.folder, &name, cancel, &mut |b| {
            progress(before + b)
        })
        .map_err(|e| match e {
            Copy::Cancelled => Stop::Cancelled,
            Copy::Failed(e) => Stop::Failed(file.clone(), e),
        })?;
        outcome = Outcome::Copied;
    }
    Ok(outcome)
}

enum Copy {
    Cancelled,
    Failed(io::Error),
}

impl From<io::Error> for Copy {
    fn from(e: io::Error) -> Self {
        Copy::Failed(e)
    }
}

/// Copy `file` into `folder` as `name`: under a hidden name, flushed, compared, then named
/// without replacing anything. Its date goes with it. The bytes copied.
fn copy_checked(
    file: &Path,
    folder: &Path,
    name: &OsStr,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<u64, Copy> {
    let mut hidden = OsString::from(".xxpart-import-");
    hidden.push(name);
    let hidden = folder.join(hidden);
    let result = (|| {
        let mut from = File::open(file)?;
        let modified = from.metadata()?.modified().ok();
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&hidden)?;
        let mut buffer = vec![0; 1 << 20];
        let mut total = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Copy::Cancelled);
            }
            let read = from.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            to.write_all(&buffer[..read])?;
            total += read as u64;
            progress(total);
        }
        if let Some(modified) = modified {
            to.set_modified(modified)?;
        }
        to.sync_all()?;
        drop(to);
        if !same_bytes(file, &hidden)? {
            return Err(Copy::Failed(io::Error::other(
                "the copy doesn't match the card; the card may be failing",
            )));
        }
        publish(&hidden, folder, name)?;
        Ok(total)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&hidden);
    }
    result
}

/// Gives the copy at `hidden` its `name` in `folder`, unless that is taken.
#[cfg(unix)]
fn publish(hidden: &Path, folder: &Path, name: &OsStr) -> io::Result<()> {
    crate::publish_noreplace(
        File::open(folder)?,
        hidden.file_name().unwrap(),
        File::open(folder)?,
        Path::new(name),
    )
    .or_else(|e| {
        // exFAT and FAT have no rename that refuses to replace.
        let unsupported = e
            .raw_os_error()
            .map(rustix::io::Errno::from_raw_os_error)
            .is_some_and(crate::tree::rename_flags_unsupported);
        if unsupported && !folder.join(name).exists() {
            fs::rename(hidden, folder.join(name))
        } else {
            Err(e)
        }
    })?;
    File::open(folder)?.sync_all()
}

#[cfg(windows)]
fn publish(hidden: &Path, folder: &Path, name: &OsStr) -> io::Result<()> {
    crate::windows::shell::name_new(hidden, &folder.join(name))
}

/// Whether two files hold the same bytes, read from the disk.
fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; 1 << 20], vec![0; 1 << 20]);
    loop {
        let n = read_full(&mut a, &mut x)?;
        let m = read_full(&mut b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

/// Delete `group`'s files from the card, each only if its copy (named `names` in `folder`)
/// holds the same bytes.
fn delete(group: &Group, folder: &Path, names: &[OsString], report: &mut ImportReport) {
    for (file, name) in group.files.iter().zip(names) {
        let result = same_bytes(file, &folder.join(name)).and_then(|same| {
            if same {
                fs::remove_file(file)
            } else {
                Err(io::Error::other("its copy doesn't match, so it was kept"))
            }
        });
        match result {
            Ok(()) => report.deleted += 1,
            Err(e) => report.errors.push((file.clone(), e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
