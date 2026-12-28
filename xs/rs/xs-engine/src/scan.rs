//! Walking the source: sorted listings, `statx`-equivalent metadata through
//! `symlink_metadata`, and the root rules of `build_root` in local.cpp.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::filter::FilterList;
use crate::protocol::{self, Attrs, EntryMeta, Options, T_BLK, T_CHR, T_DIR, T_FIFO, T_LNK, T_REG, T_SOCK};

#[derive(Clone, Debug)]
pub struct SourceEntry {
    pub meta: EntryMeta,
    pub path: PathBuf,
    /// Same-named directories from later source arguments, merged into this one as rsync
    /// merges them: their entries are listed with this directory's, the first one winning.
    pub also: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct SelectedDir {
    pub attrs: Option<Attrs>,
    pub entries: Vec<SourceEntry>,
    /// Listed in full, not only implied by a deeper selected path: --delete may act in it.
    pub complete: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub dirs: BTreeMap<Vec<u8>, SelectedDir>,
    pub root_attrs: Option<Attrs>,
    pub root_base: PathBuf,
    /// `--journal`'s new trees: walked whole as without a selection, each with the filter
    /// context of the directory it is in.
    pub walk: BTreeMap<Vec<u8>, std::sync::Arc<FilterList>>,
}

#[derive(Clone, Debug)]
pub struct SourceRoot {
    pub attrs: Option<Attrs>,
    pub entries: Vec<SourceEntry>,
    pub base: PathBuf,
    pub single: bool,
    pub selection: Option<Selection>,
}

impl SourceRoot {
    /// The rules for the entries of the root. A selection is filtered already; sources named
    /// themselves are held against the rules given, not a merge file's beside them, as rsync's.
    pub fn rules(&self, opts: &Options) -> FilterList {
        if self.selection.is_some() {
            FilterList::default()
        } else if self.attrs.is_some() {
            opts.filters.in_directory(&self.base, b"", false)
        } else {
            let first = self.entries.first().and_then(|entry| entry.path.parent());
            opts.filters.at(first.unwrap_or(&self.base))
        }
    }
}

/// Open a source file for reading: with O_NOATIME under `--open-noatime`, and without it
/// when the kernel refuses it (EPERM on a file this user does not own), as rsync does.
pub fn open_source(path: &Path) -> io::Result<fs::File> {
    #[cfg(target_os = "linux")]
    if crate::context::with(|ctx| ctx.open_noatime.load(std::sync::atomic::Ordering::Relaxed)) {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOATIME: i32 = 0o1000000;
        match fs::OpenOptions::new().read(true).custom_flags(O_NOATIME).open(path) {
            Err(error) if error.raw_os_error() == Some(1) => {}
            other => return other,
        }
    }
    fs::File::open(path)
}

/// The whole-file digest used by `-c`.
pub fn file_sum(path: &Path, algorithm: xs_wire::algorithms::FileDigest) -> io::Result<xs_wire::algorithms::Sum> {
    use std::io::Read;
    let mut file = open_source(path)?;
    let mut hash = crate::ffi::file_hasher(algorithm, 0)?;
    let mut buffer = vec![0u8; 256 << 10];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => hash.update(&buffer[..count])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(hash.digest())
}

pub fn attrs_from(m: &fs::Metadata) -> Attrs {
    Attrs {
        mode: m.mode() & 0o7777,
        uid: m.uid(),
        gid: m.gid(),
        mtime: m.mtime(),
        mtime_ns: m.mtime_nsec().clamp(0, 999_999_999) as u32,
        atime: m.atime(),
        crtime: crate::ffi::crtime(m),
        flags: crate::ffi::file_flags(m),
        size: m.len() as i64,
        hdev: m.dev(),
        ino: m.ino(),
        nlink: m.nlink(),
        ctime: m.ctime(),
        ctime_ns: m.ctime_nsec().clamp(0, 999_999_999) as u32,
        xattrs: Default::default(),
        acls: Default::default(),
    }
}

/// A folder's attributes, with what `--fake-super` kept for it.
fn attrs_at(path: &Path, m: &fs::Metadata, opts: &Options) -> Attrs {
    let mut attrs = attrs_from(m);
    if let Some(kept) = crate::fake_super::read(opts, path, true) {
        (attrs.mode, attrs.uid, attrs.gid) = (kept.mode & 0o7777, kept.uid, kept.gid);
    }
    attrs
}

pub(crate) fn kind_of(m: &fs::Metadata) -> u8 {
    let ft = m.file_type();
    if ft.is_file() {
        T_REG
    } else if ft.is_dir() {
        T_DIR
    } else if ft.is_symlink() {
        T_LNK
    } else if ft.is_fifo() {
        T_FIFO
    } else if ft.is_socket() {
        T_SOCK
    } else if ft.is_char_device() {
        T_CHR
    } else if ft.is_block_device() {
        T_BLK
    } else {
        protocol::T_NONE
    }
}

fn stat_for(path: &Path, opts: &Options) -> io::Result<fs::Metadata> {
    if opts.copy_links {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    }
}

fn guarded_directory(path: &Path, dev: u64, ino: u64, opts: &Options) -> bool {
    opts.source_guard.as_ref().is_some_and(|guard| guard.excludes(path, dev, ino, opts.copy_links || opts.files_from_set))
}

fn guarded_entry(entry: &SourceEntry, opts: &Options) -> bool {
    entry.meta.kind == T_DIR && guarded_directory(&entry.path, entry.meta.attrs.hdev, entry.meta.attrs.ino, opts)
}

/// Whether a sender lists an entry of this type: every type for a listing or a receiver
/// that skips them itself (`ALL_TYPES`), else only what `-l`, `--specials` and `--devices`
/// keep.
fn type_listed(opts: &Options, kind: u8) -> bool {
    opts.list_only
        || opts.all_types
        || match kind {
            // -k and --copy-unsafe-links look at each link; scan_dir_filtered drops what is
            // left a link if -l did not ask for links.
            T_LNK => opts.links || opts.copy_links || opts.copy_dirlinks || opts.copy_unsafe_links,
            T_FIFO | T_SOCK => opts.specials,
            T_CHR | T_BLK => opts.devices,
            _ => true,
        }
}

/// `--copy-devices`: a device is sent as a regular file of what it holds, sized as far as
/// it seeks (a character device, which does not, as an empty one).
fn device_as_file(entry: &mut EntryMeta, path: &Path) {
    use std::io::Seek;
    entry.size = fs::File::open(path).and_then(|mut file| file.seek(io::SeekFrom::End(0))).unwrap_or(0) as i64;
    entry.kind = T_REG;
    entry.rdev = 0;
}

pub fn entry_for(path: &Path, name: Vec<u8>, opts: &Options) -> io::Result<SourceEntry> {
    entry_for_followed(path, name, opts, false)
}

pub fn entry_for_followed(path: &Path, name: Vec<u8>, opts: &Options, follow: bool) -> io::Result<SourceEntry> {
    let m = if follow || opts.copy_links { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    entry_from(path, name, &m, opts)
}

/// An entry from its metadata, already looked up; only a symlink's target is read here.
fn entry_from(path: &Path, name: Vec<u8>, m: &fs::Metadata, opts: &Options) -> io::Result<SourceEntry> {
    let kind = kind_of(m);
    let mut link = if kind == T_LNK { fs::read_link(path)?.into_os_string().into_vec() } else { Vec::new() };
    // --munge-links on the sending side: a munged link is sent as it was before.
    if opts.munge_links {
        if let Some(rest) = link.strip_prefix(crate::transfer::MUNGE_PREFIX) {
            link = rest.to_vec();
        }
    }
    let meta = EntryMeta {
        name,
        kind,
        attrs: attrs_from(m),
        size: if kind == T_LNK { link.len() as i64 } else { m.len() as i64 },
        link,
        rdev: if kind == T_CHR || kind == T_BLK { crate::ffi::device_number(m.rdev()) } else { 0 },
        output_source: Vec::new(),
        selected: false,
        sum: None,
    };
    let mut entry = SourceEntry { meta, path: path.to_path_buf(), also: Vec::new() };
    crate::fake_super::see(opts, path, &mut entry.meta);
    if opts.copy_devices && !opts.list_only && (kind == T_CHR || kind == T_BLK) {
        device_as_file(&mut entry.meta, path);
    }
    Ok(entry)
}

/// macOS: list with getattrlistbulk, as `list_dir_fd` does, and take a regular file straight
/// from it; anything else, or a file it could not describe fully, is stat'ed as before. None
/// when the file system does not support it.
#[cfg(target_os = "macos")]
fn scan_bulk(path: &Path, rel: &[u8], opts: &Options, filters: &FilterList) -> Option<Vec<SourceEntry>> {
    if opts.copy_links {
        return None;
    }
    let dir = fs::File::open(path).ok()?;
    let mut listed = Vec::new();
    if !crate::ffi::list_bulk(&dir, &mut listed).ok()? {
        return None;
    }
    let mut entries = Vec::with_capacity(listed.len());
    for item in listed {
        if item.name.is_empty() || item.name == b"." || item.name == b".." {
            continue;
        }
        let child = path.join(OsString::from_vec(item.name.clone()));
        let entry = match item.nlink {
            Some(nlink) if item.complete && item.mode & 0o170000 == 0o100000 => {
                let attrs = Attrs {
                    mode: item.mode & 0o7777,
                    uid: item.uid,
                    gid: item.gid,
                    mtime: item.mtime,
                    mtime_ns: item.mtime_nsec.clamp(0, 999_999_999) as u32,
                    atime: item.atime,
                    crtime: item.crtime,
                    flags: item.flags,
                    size: item.size as i64,
                    hdev: item.dev,
                    ino: item.ino,
                    nlink,
                    ctime: item.ctime,
                    ctime_ns: item.ctime_nsec.clamp(0, 999_999_999) as u32,
                    xattrs: Default::default(),
                    acls: Default::default(),
                };
                let meta = EntryMeta {
                    name: item.name,
                    kind: T_REG,
                    attrs,
                    size: item.size as i64,
                    link: Vec::new(),
                    rdev: 0,
                    output_source: Vec::new(),
                    selected: false,
                    sum: None,
                };
                let mut entry = SourceEntry { meta, path: child, also: Vec::new() };
                crate::fake_super::see(opts, &entry.path, &mut entry.meta);
                entry
            }
            _ => match entry_for(&child, item.name.clone(), opts) {
                Ok(entry) => entry,
                Err(error) => {
                    unlisted(&child, &join_rel(rel, &item.name), &error, opts, filters);
                    continue;
                }
            },
        };
        let keep = type_listed(opts, entry.meta.kind);
        if keep {
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    Some(entries)
}

/// List the directory `path`, whose name relative to the transfer's root is `rel`.
pub fn scan_dir(path: &Path, rel: &[u8], opts: &Options, filters: &FilterList) -> io::Result<Vec<SourceEntry>> {
    #[cfg(target_os = "macos")]
    if let Some(mut entries) = scan_bulk(path, rel, opts, filters) {
        entries.retain(|entry| !guarded_entry(entry, opts));
        return Ok(entries);
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(path)? {
        let item = match item {
            Ok(item) => item,
            Err(error) => {
                crate::errors::opendir_failed(path, Some(rel), &error);
                continue;
            }
        };
        entries.extend(stat_entry(path, rel, &item, opts, filters));
    }
    entries.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    Ok(entries)
}

/// Report an entry that could not be described, unless the rules leave it out anyway.
fn unlisted(path: &Path, rel: &[u8], error: &io::Error, opts: &Options, filters: &FilterList) {
    if !filters.hides(rel, false) {
        crate::errors::stat_failed(path, Some(rel), error, opts.copy_links);
    }
}

/// One entry `scan_dir` lists, or none if it is left out or cannot be stat'ed.
fn stat_entry(path: &Path, rel: &[u8], item: &fs::DirEntry, opts: &Options, filters: &FilterList) -> Option<SourceEntry> {
    let name = item.file_name().as_bytes().to_vec();
    if name.is_empty() || name == b"." || name == b".." {
        return None;
    }
    let child = path.join(item.file_name());
    // DirEntry::metadata does not follow a symlink and, on Linux, is a statx relative to
    // the directory's fd, as linux_scan.cpp does, rather than a walk of the whole path.
    let entry = match if opts.copy_links {
        entry_for(&child, name, opts)
    } else {
        item.metadata().and_then(|m| entry_from(&child, name, &m, opts))
    } {
        Ok(entry) => entry,
        Err(error) => {
            unlisted(&child, &join_rel(rel, item.file_name().as_bytes()), &error, opts, filters);
            return None;
        }
    };
    (type_listed(opts, entry.meta.kind) && !guarded_entry(&entry, opts)).then_some(entry)
}

/// A directory read in runs (OPT-M10): its names first, sorted as `scan_dir` sorts its
/// entries, then a run of them at a time stat'ed and filtered as `scan_dir_filtered` does.
/// A name costs about 60 bytes until its run is taken, against about 500 for a listed
/// entry. On macOS the whole directory is read in bulk, then handed out in runs.
pub enum DirRuns {
    Names {
        path: PathBuf,
        names: std::vec::IntoIter<fs::DirEntry>,
    },
    #[cfg(target_os = "macos")]
    Listed(std::vec::IntoIter<SourceEntry>),
}

impl DirRuns {
    #[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
    pub fn open(path: &Path, rel: &[u8], opts: &Options, filters: &FilterList) -> io::Result<DirRuns> {
        #[cfg(target_os = "macos")]
        if let Some(mut entries) = scan_bulk(path, rel, opts, filters) {
            entries.retain(|entry| !guarded_entry(entry, opts));
            return Ok(DirRuns::Listed(entries.into_iter()));
        }
        let mut names = Vec::new();
        for item in fs::read_dir(path)? {
            match item {
                Ok(item) => names.push(item),
                Err(error) => crate::errors::opendir_failed(path, Some(rel), &error),
            }
        }
        names.sort_by_cached_key(|item| item.file_name());
        Ok(DirRuns::Names { path: path.to_path_buf(), names: names.into_iter() })
    }

    /// How many names are left, before any is left out.
    pub fn len(&self) -> usize {
        match self {
            DirRuns::Names { names, .. } => names.len(),
            #[cfg(target_os = "macos")]
            DirRuns::Listed(entries) => entries.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The next `count` names' entries, without those the options or `filters` leave out.
    pub fn take(&mut self, count: usize, rel: &[u8], opts: &Options, filters: &FilterList) -> Vec<SourceEntry> {
        let mut entries: Vec<SourceEntry> = match self {
            DirRuns::Names { path, names } => {
                names.by_ref().take(count).filter_map(|item| stat_entry(path, rel, &item, opts, filters)).collect()
            }
            #[cfg(target_os = "macos")]
            DirRuns::Listed(entries) => entries.by_ref().take(count).collect(),
        };
        follow_links(&mut entries, rel, opts, filters);
        entries.retain(|entry| !filters.hides(&join_rel(rel, &entry.meta.name), entry.meta.kind == T_DIR));
        entries
    }
}

/// rsync's `skipping directory NAME`: without `-r` or `-d` a directory named as a source is
/// left out, and so is one named with a trailing slash (`.`), contents and all. The sources
/// kept, and a line for each one skipped.
pub fn skip_directories(sources: &[OsString], opts: &Options) -> (Vec<OsString>, Vec<String>) {
    if opts.recursive || opts.dir_requested || opts.relative || opts.files_from_set {
        return (sources.to_vec(), Vec::new());
    }
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for source in sources {
        let path = if source.is_empty() { PathBuf::from(".") } else { PathBuf::from(source) };
        if !stat_for(&path, opts).is_ok_and(|m| m.is_dir()) {
            kept.push(source.clone());
            continue;
        }
        let name = if has_trailing_slash(source) {
            b".".to_vec()
        } else {
            let mut trimmed = source.as_bytes().to_vec();
            while trimmed.len() > 1 && trimmed.ends_with(b"/") {
                trimmed.pop();
            }
            match trimmed.iter().rposition(|&b| b == b'/') {
                Some(at) if trimmed.len() > 1 => trimmed[at + 1..].to_vec(),
                _ => trimmed,
            }
        };
        skipped.push(format!("skipping directory {}", String::from_utf8_lossy(&name)));
    }
    (kept, skipped)
}

fn has_trailing_slash(value: &OsString) -> bool {
    let bytes = value.as_bytes();
    // As rsync, `..` has no name of its own to give what is copied, so its contents are meant.
    bytes.is_empty()
        || bytes == b"."
        || bytes == b".."
        || bytes.ends_with(b"/")
        || bytes.ends_with(b"/.")
        || bytes.ends_with(b"/..")
}

/// A source argument that is not there, for `--delete-missing-args`.
fn missing_entry(path: &Path, name: Vec<u8>) -> SourceEntry {
    SourceEntry {
        meta: EntryMeta {
            name,
            kind: protocol::T_NONE,
            attrs: Attrs::default(),
            size: 0,
            link: Vec::new(),
            rdev: 0,
            output_source: Vec::new(),
            selected: false,
            sum: None,
        },
        path: path.to_path_buf(),
        also: Vec::new(),
    }
}

/// The top-level listing: directory arguments ending in `/` contribute their
/// contents and their own attributes; anything else contributes itself.
pub fn build_root(sources: &[OsString], opts: &Options) -> io::Result<SourceRoot> {
    let mut entries = Vec::new();
    let mut attrs = None;
    let mut base = PathBuf::from(".");
    let mut all_slash = true;
    for source in sources {
        let slash = has_trailing_slash(source);
        all_slash &= slash;
        let path = if source.is_empty() { PathBuf::from(".") } else { PathBuf::from(source) };
        // A source that cannot be read is reported and skipped, as rsync does: the rest
        // still transfers, the exit code is 23, and a root without attributes is sent
        // with DF_NODELETE, so --delete never acts on a listing that is not the source's.
        let m = match stat_for(&path, opts) {
            Ok(m) => m,
            // --ignore-missing-args and --delete-missing-args: named without a trailing slash,
            // it is left out, or listed as gone.
            Err(error) if opts.missing_args > 0 && !slash && error.kind() == io::ErrorKind::NotFound => {
                if opts.missing_args == 2 {
                    entries.extend(path.file_name().map(|name| missing_entry(&path, name.as_bytes().to_vec())));
                }
                continue;
            }
            Err(error) => {
                crate::errors::report_detail(
                    crate::errors::PARTIAL,
                    &format!("link_stat \"{}\" failed: {}", path.display(), crate::errors::describe(&error)),
                    &crate::errors::Detail::new(crate::errors::Side::Sender, Some(source.as_bytes()), Some(&error)),
                );
                continue;
            }
        };
        if m.is_dir() && guarded_directory(&path, m.dev(), m.ino(), opts) {
            crate::errors::report(3, &format!("source directory is inside the destination: \"{}\"", path.display()));
            continue;
        }
        if kind_of(&m) == T_DIR && slash {
            let own = opts.filters.in_directory(&path, b"", false);
            match scan_dir(&path, b"", opts, &own) {
                Ok(mut listed) => {
                    follow_links(&mut listed, b"", opts, &own);
                    // Of several with one name, one left out does not stand in for the others.
                    if sources.len() > 1 {
                        listed.retain(|entry| !own.hides(&entry.meta.name, entry.meta.kind == T_DIR));
                    }
                    entries.extend(listed);
                }
                Err(error) => {
                    crate::errors::opendir_failed(&path, Some(b""), &error);
                    continue;
                }
            }
            if attrs.is_none() {
                attrs = Some(attrs_at(&path, &m, opts));
                base = path.clone();
            }
        } else {
            let mut trimmed = path.as_os_str().as_bytes().to_vec();
            while trimmed.len() > 1 && trimmed.ends_with(b"/") {
                trimmed.pop();
            }
            let name = match trimmed.iter().rposition(|&b| b == b'/') {
                Some(0) => trimmed[1..].to_vec(),
                Some(at) => trimmed[at + 1..].to_vec(),
                None => trimmed.clone(),
            };
            if name.is_empty() || name == b".." {
                continue;
            }
            let mut one = vec![entry_for(&path, name, opts)?];
            follow_links(&mut one, b"", opts, &opts.filters);
            if sources.len() > 1 {
                one.retain(|entry| !opts.filters.hides(&entry.meta.name, entry.meta.kind == T_DIR));
            }
            entries.extend(one);
        }
    }
    let entries = merge_sources(entries);
    let single = sources.len() == 1 && !all_slash && entries.len() == 1 && entries[0].meta.kind != T_DIR;
    Ok(SourceRoot { attrs, entries, base, single, selection: None })
}

/// `build_root` for the sender's walk. A single source directory named with a trailing
/// slash, the usual case, has only its names read here: the walk lists it like any other
/// directory, in parts if it is large (OPT-M10), rather than holding every entry of a huge
/// root at once. Anything else, a root that cannot be read included, is `build_root`'s.
pub fn build_root_for_walk(sources: &[OsString], opts: &Options) -> io::Result<(SourceRoot, Option<DirRuns>)> {
    if let [source] = sources {
        let path = if source.is_empty() { PathBuf::from(".") } else { PathBuf::from(source) };
        if has_trailing_slash(source) {
            if let Ok(m) = stat_for(&path, opts) {
                if kind_of(&m) == T_DIR && !guarded_directory(&path, m.dev(), m.ino(), opts) {
                    if let Ok(runs) = DirRuns::open(&path, b"", opts, &opts.filters.in_directory(&path, b"", false)) {
                        let attrs = Some(attrs_at(&path, &m, opts));
                        let root = SourceRoot { attrs, entries: Vec::new(), base: path, single: false, selection: None };
                        return Ok((root, Some(runs)));
                    }
                }
            }
        }
    }
    build_root(sources, opts).map(|root| (root, None))
}

/// Sort entries listed from several source directories by name and drop duplicates: the
/// first wins (`build_root`), except that a directory met again collects the later path.
pub fn merge_sources(mut entries: Vec<SourceEntry>) -> Vec<SourceEntry> {
    entries.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    let mut merged: Vec<SourceEntry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Some(first) = merged.last_mut().filter(|first| first.meta.name == entry.meta.name) {
            if first.meta.kind == T_DIR && entry.meta.kind == T_DIR {
                first.also.push(entry.path);
                first.also.extend(entry.also);
            } else if entry.meta.kind == T_DIR {
                // As rsync, a folder goes before a file of that name: it may have more in it.
                *first = entry;
            }
            continue;
        }
        merged.push(entry);
    }
    merged
}

pub(crate) fn clean_list_name(text: &[u8]) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in text.split(|&b| b == b'/') {
        if part == b".." {
            parts.pop();
        } else if !part.is_empty() {
            parts.push(part);
        }
    }
    let mut result = Vec::new();
    for part in parts {
        result = join_rel(&result, part);
    }
    if result.is_empty() {
        result.push(b'.');
    }
    if text.ends_with(b"/") {
        result.push(b'/');
    }
    result
}

struct RelativePath {
    base: Vec<u8>,
    logical: Vec<u8>,
    physical: PathBuf,
    contents: bool,
    cut_prefix: bool,
    /// What is sent starts with `./`: rsync sends that directory's own entry too.
    dot: bool,
}

impl RelativePath {
    fn new(argument: &[u8], source: Option<&Path>, relative: bool) -> io::Result<Self> {
        let contents = argument.is_empty() || argument == b"." || argument.ends_with(b"/") || argument.ends_with(b"/.");
        // Of `-R`, a name of `..` is an error below.
        let contents = contents || (!relative && (argument == b".." || argument.ends_with(b"/..")));
        let mut text = if argument.is_empty() { b".".to_vec() } else { argument.to_vec() };
        // Only what follows the first `/./` is sent; a `./` left in front of that goes too, but
        // its directory is sent.
        let mut cut = text.windows(3).position(|w| w == b"/./").map(|at| (at, 3));
        let rest = &text[cut.map_or(0, |(at, dot)| at + dot)..];
        let dot = relative && rest.starts_with(b"./") && rest.split(|&byte| byte == b'/').any(|part| !matches!(part, b"" | b"."));
        if cut.is_none() && text.starts_with(b"./") {
            cut = Some((0, 2));
        }
        let cut_prefix = cut.is_some();
        let mut base;
        if let Some((at, dot)) = cut {
            base = match (at, dot) {
                (0, 3) => b"/".to_vec(),
                (0, _) => b".".to_vec(),
                _ => text[..at].to_vec(),
            };
            text.drain(..at + dot);
        } else {
            base = if text.starts_with(b"/") { b"/".to_vec() } else { b".".to_vec() };
        }
        let mut logical = Vec::new();
        for part in text.split(|&b| b == b'/') {
            if part == b".." {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("found \"..\" dir in relative path: {}", String::from_utf8_lossy(argument)),
                ));
            }
            if !part.is_empty() && part != b"." {
                logical = join_rel(&logical, part);
            }
        }
        if let Some(source) = source {
            if base == b"/" {
                base = source.as_os_str().as_bytes().to_vec();
            } else {
                base = join_rel(source.as_os_str().as_bytes(), &base);
            }
            if !relative && !logical.is_empty() {
                if contents {
                    base = if cut_prefix { join_rel(&join_rel(&base, b"."), &logical) } else { join_rel(&base, &logical) };
                    logical.clear();
                } else if let Some(at) = logical.iter().rposition(|&b| b == b'/') {
                    base = if cut_prefix {
                        join_rel(&join_rel(&base, b"."), &logical[..at])
                    } else {
                        join_rel(&base, &logical[..at])
                    };
                    logical = logical[at + 1..].to_vec();
                }
            }
        }
        let physical = if cut_prefix { join_rel(&join_rel(&base, b"."), &logical) } else { join_rel(&base, &logical) };
        Ok(Self { base, logical, physical: PathBuf::from(OsString::from_vec(physical)), contents, cut_prefix, dot })
    }
}

/// False when the name was there already.
fn insert_entry(selection: &mut Selection, parent: &[u8], entry: SourceEntry) -> bool {
    let entries = &mut selection.dirs.entry(parent.to_vec()).or_default().entries;
    if let Some(existing) = entries.iter_mut().find(|existing| existing.meta.name == entry.meta.name) {
        // A directory passed through on the way to another source, then named itself.
        let was_implied = existing.meta.rdev == protocol::IMPLIED_DIR && entry.meta.rdev != protocol::IMPLIED_DIR;
        if (existing.meta.kind != T_DIR || was_implied) && entry.meta.kind == T_DIR {
            *existing = entry;
        }
        return false;
    }
    entries.push(entry);
    true
}

#[allow(clippy::too_many_arguments)]
fn scan_selected(
    selection: &mut Selection,
    logical: &[u8],
    physical: &Path,
    attrs: &Attrs,
    opts: &Options,
    filters: &FilterList,
    recursive: bool,
    visited: &mut std::collections::HashSet<Vec<u8>>,
) -> io::Result<()> {
    if !visited.insert(logical.to_vec()) {
        return Ok(());
    }
    let context = filters.in_directory(physical, logical, false);
    let mut entries = scan_dir_filtered(physical, opts, &context, logical)?;
    for entry in &mut entries {
        if entry.meta.kind == T_DIR {
            entry.meta.selected = true;
        }
    }
    for entry in &entries {
        if entry.meta.kind == T_DIR {
            let slot = selection.dirs.entry(join_rel(logical, &entry.meta.name)).or_default();
            if slot.attrs.is_none() {
                slot.attrs = Some(entry.meta.attrs.clone());
            }
        }
    }
    let dir = selection.dirs.entry(logical.to_vec()).or_default();
    dir.attrs = Some(attrs.clone());
    dir.complete = true;
    // What another source already named in here is listed once; a folder only passed through on
    // the way to it is now listed for itself.
    let named: std::collections::HashMap<Vec<u8>, usize> =
        dir.entries.iter().enumerate().map(|(at, entry)| (entry.meta.name.clone(), at)).collect();
    for entry in entries {
        match named.get(&entry.meta.name) {
            Some(&at) if entry.meta.kind == T_DIR => dir.entries[at] = entry,
            Some(_) => {}
            None => dir.entries.push(entry),
        }
    }
    if recursive {
        let children: Vec<SourceEntry> =
            selection.dirs[logical].entries.iter().filter(|entry| entry.meta.kind == T_DIR).cloned().collect();
        for child in children {
            let child_rel = join_rel(logical, &child.meta.name);
            scan_selected(selection, &child_rel, &child.path, &child.meta.attrs, opts, &context, true, visited)?;
        }
    }
    Ok(())
}

pub fn scan_dir_filtered(path: &Path, opts: &Options, filters: &FilterList, rel: &[u8]) -> io::Result<Vec<SourceEntry>> {
    let mut entries = scan_dir(path, rel, opts, filters)?;
    follow_links(&mut entries, rel, opts, filters);
    entries.retain(|entry| {
        let child_rel = join_rel(rel, &entry.meta.name);
        !filters.hides(&child_rel, entry.meta.kind == T_DIR)
    });
    Ok(entries)
}

/// `-k` and `--copy-unsafe-links`: a symlink to a directory, or one that points outside the
/// transfer (rsync's lexical test, from `rel`, the directory's place in it), is sent as what it
/// refers to. A link that stays a link is dropped unless `-l` (or a listing) keeps links.
fn follow_links(entries: &mut Vec<SourceEntry>, rel: &[u8], opts: &Options, filters: &FilterList) {
    if opts.copy_links || !(opts.copy_dirlinks || opts.copy_unsafe_links) {
        return;
    }
    entries.retain_mut(|entry| {
        if entry.meta.kind != T_LNK {
            return true;
        }
        let referent = fs::metadata(&entry.path);
        let unsafe_link = opts.copy_unsafe_links && crate::transfer::unsafe_link(&entry.meta.link, rel);
        let dirlink = opts.copy_dirlinks && referent.as_ref().is_ok_and(|m| m.is_dir());
        if unsafe_link || dirlink {
            match referent.and_then(|m| entry_from(&entry.path, entry.meta.name.clone(), &m, opts)) {
                Ok(followed) => {
                    *entry = followed;
                    return true;
                }
                Err(_) if filters.hides(&join_rel(rel, &entry.meta.name), false) => return false,
                Err(error) => {
                    // rsync: `symlink has no referent: "PATH"`, and the link is left out.
                    if error.kind() == io::ErrorKind::NotFound {
                        crate::errors::report_detail(
                            crate::errors::PARTIAL,
                            &format!("symlink has no referent: \"{}\"", entry.path.display()),
                            &crate::errors::Detail::new(
                                crate::errors::Side::Sender,
                                Some(&join_rel(rel, &entry.meta.name)),
                                Some(&error),
                            ),
                        );
                    } else {
                        crate::errors::stat_failed(&entry.path, Some(&join_rel(rel, &entry.meta.name)), &error, true);
                    }
                    return false;
                }
            }
        }
        opts.links || opts.list_only || opts.all_types
    });
}

pub fn build_selection(
    sources: &[OsString],
    names: Option<&[Vec<u8>]>,
    opts: &Options,
    filters: &FilterList,
) -> io::Result<SourceRoot> {
    let mut selection = Selection { root_base: PathBuf::from("."), ..Selection::default() };
    selection.dirs.insert(Vec::new(), SelectedDir::default());
    let arguments: Vec<Vec<u8>> = match names {
        Some(names) => names.iter().map(|name| clean_list_name(name)).collect(),
        None => sources.iter().map(|source| source.as_bytes().to_vec()).collect(),
    };
    let source = sources.first().map(PathBuf::from);
    let mut dotted = false;
    // What the arguments name themselves, and whether one of them names it again.
    let mut named = std::collections::HashSet::new();
    let mut repeated = false;
    let mut visited = std::collections::HashSet::new();
    for argument in &arguments {
        let relative = opts.relative;
        let path = RelativePath::new(argument, if names.is_some() { source.as_deref() } else { None }, relative)?;
        if path.dot && (opts.recursive || opts.dir_requested) && (names.is_some() || !filters.hides(b".", true)) {
            dotted = true;
            if selection.root_attrs.is_none() && !opts.no_implied_dirs {
                let dir = PathBuf::from(OsString::from_vec(path.base.clone()));
                if let Ok(metadata) = fs::metadata(&dir) {
                    selection.root_attrs = Some(attrs_at(&dir, &metadata, opts));
                    selection.root_base = dir;
                }
            }
        }
        let follow = opts.copy_links || path.contents;
        let mut missing = false;
        let metadata = match if follow { fs::metadata(&path.physical) } else { fs::symlink_metadata(&path.physical) } {
            Ok(metadata) => metadata,
            Err(error) if opts.missing_args > 0 && error.kind() == io::ErrorKind::NotFound => {
                // Listed as gone, under the directories on the way to it that are there.
                missing = true;
                let above = |dir: &Path| fs::metadata(if dir.as_os_str().is_empty() { Path::new(".") } else { dir }).ok();
                match path.physical.ancestors().skip(1).find_map(above) {
                    Some(metadata) if opts.missing_args == 2 => metadata,
                    _ => continue,
                }
            }
            Err(error) => {
                crate::errors::report_detail(
                    crate::errors::PARTIAL,
                    &format!("link_stat \"{}\" failed: {}", path.physical.display(), crate::errors::describe(&error)),
                    &crate::errors::Detail::new(crate::errors::Side::Sender, Some(argument), Some(&error)),
                );
                continue;
            }
        };
        let kind = if missing { protocol::T_NONE } else { kind_of(&metadata) };
        if kind == T_DIR && guarded_directory(&path.physical, metadata.dev(), metadata.ino(), opts) {
            if names.is_none() {
                crate::errors::report(3, &format!("source directory is inside the destination: \"{}\"", path.physical.display()));
            }
            continue;
        }
        if kind == T_DIR && !opts.recursive && !opts.dir_requested {
            continue;
        }
        // As rsync, a source is held against the rules given and, below, the merge files of the
        // folders named on the way to it. What --files-from names is not held to any.
        let above = path.physical.join("..");
        if names.is_none() && !path.logical.is_empty() && filters.at(&above).hides(&path.logical, kind == T_DIR) {
            continue;
        }
        let mut context = filters.clone();
        let mut logical = Vec::new();
        let mut physical = if path.cut_prefix {
            PathBuf::from(OsString::from_vec(join_rel(&path.base, b".")))
        } else {
            PathBuf::from(OsString::from_vec(path.base.clone()))
        };
        let mut start = 0;
        while let Some(offset) = path.logical[start..].iter().position(|&b| b == b'/') {
            let end = start + offset;
            let name = path.logical[start..end].to_vec();
            physical = physical.join(OsStr::from_bytes(&name));
            let Ok(implied_meta) = fs::metadata(&physical) else { break };
            if kind_of(&implied_meta) != T_DIR {
                break;
            }
            let implied = SourceEntry {
                meta: EntryMeta {
                    name: name.clone(),
                    kind: T_DIR,
                    attrs: attrs_at(&physical, &implied_meta, opts),
                    size: implied_meta.len() as i64,
                    link: Vec::new(),
                    rdev: if opts.no_implied_dirs { protocol::IMPLIED_DIR } else { 0 },
                    output_source: Vec::new(),
                    selected: true,
                    sum: None,
                },
                path: physical.clone(),
                also: Vec::new(),
            };
            let new = insert_entry(&mut selection, &logical, implied);
            logical = join_rel(&logical, &name);
            repeated |= !new && named.contains(&logical);
            if names.is_none() {
                context = context.in_directory(&physical, &logical, false);
            }
            let slot = selection.dirs.entry(logical.clone()).or_default();
            if slot.attrs.is_none() {
                slot.attrs = Some(attrs_at(&physical, &implied_meta, opts));
            }
            start = end + 1;
        }
        let name = path.logical[start..].to_vec();
        if missing {
            if !name.is_empty() && !name.contains(&b'/') {
                insert_entry(&mut selection, &logical, missing_entry(&path.physical, name));
            }
            continue;
        }
        if name.is_empty() {
            let attrs = attrs_at(&path.physical, &metadata, opts);
            selection.root_attrs = Some(attrs.clone());
            selection.root_base = PathBuf::from(OsString::from_vec(join_rel(path.physical.as_os_str().as_bytes(), b".")));
            scan_selected(&mut selection, b"", &path.physical, &attrs, opts, filters, opts.recursive, &mut visited)?;
            continue;
        }
        let mut entry = entry_for_followed(&path.physical, name.clone(), opts, path.contents)?;
        if entry.meta.kind == T_LNK {
            let mut one = vec![entry];
            follow_links(&mut one, &logical, opts, filters);
            match one.pop() {
                Some(followed) => entry = followed,
                None => continue,
            }
        }
        if entry.meta.kind == T_DIR {
            entry.meta.selected = true;
        }
        let child_rel = join_rel(&logical, &name);
        if names.is_none() && context.at(&above).hides(&child_rel, entry.meta.kind == T_DIR) {
            continue;
        }
        if entry.meta.kind == T_DIR {
            selection.dirs.entry(child_rel.clone()).or_default().attrs = Some(entry.meta.attrs.clone());
            if opts.recursive || path.contents {
                scan_selected(
                    &mut selection,
                    &child_rel,
                    &entry.path,
                    &entry.meta.attrs,
                    opts,
                    &context,
                    opts.recursive,
                    &mut visited,
                )?;
            }
        }
        repeated |= !insert_entry(&mut selection, &logical, entry);
        named.insert(child_rel);
    }
    for dir in selection.dirs.values_mut() {
        dir.entries.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    }
    let root = selection.dirs.get(&Vec::new()).cloned().unwrap_or_default();
    // One entry in all, implied directories too: the destination may be its new name. As in
    // rsync, one that two arguments give is two.
    let single = selection.root_attrs.is_none()
        && !repeated
        && !dotted
        && root.entries.len() == 1
        && root.entries[0].meta.kind != T_DIR
        && selection.dirs.values().map(|dir| dir.entries.len()).sum::<usize>() == 1;
    Ok(SourceRoot {
        attrs: selection.root_attrs.clone(),
        entries: root.entries,
        base: selection.root_base.clone(),
        single,
        selection: Some(selection),
    })
}

/// `--journal`'s and `--watch`'s listing of a source directory `base` (given with its trailing slash):
/// the directories in `complete` are listed in full, the trees in `walk` are walked whole,
/// and every directory on the way to them is implied, listing only that way down, so the
/// receiver leaves the rest of it alone. Everything else is not listed at all. A target
/// that is gone, is no longer a directory or is excluded is skipped: what changed after
/// the snapshot is in the next run's journal, and a watch sees it change again.
pub fn build_partial(
    base: &Path,
    complete: &BTreeSet<Vec<u8>>,
    walk: &BTreeSet<Vec<u8>>,
    opts: &Options,
    filters: &FilterList,
) -> io::Result<SourceRoot> {
    let root_meta = stat_for(base, opts)?;
    let root_attrs = attrs_at(base, &root_meta, opts);
    let mut selection = Selection { root_attrs: Some(root_attrs.clone()), root_base: base.to_path_buf(), ..Selection::default() };
    selection.dirs.insert(Vec::new(), SelectedDir { attrs: Some(root_attrs.clone()), ..SelectedDir::default() });
    // Each directory's filter context, folded down from the root as the walk would.
    let mut contexts: BTreeMap<Vec<u8>, std::sync::Arc<FilterList>> = BTreeMap::new();
    contexts.insert(Vec::new(), std::sync::Arc::new(filters.in_directory(base, b"", false)));
    let physical = |rel: &[u8]| if rel.is_empty() { base.to_path_buf() } else { base.join(OsStr::from_bytes(rel)) };
    // Sorted, a directory comes before everything inside it.
    let targets: BTreeSet<&Vec<u8>> = complete.iter().chain(walk.iter()).collect();
    let mut walked: Vec<&[u8]> = Vec::new();
    'targets: for target in targets {
        let under = |root: &&[u8]| target.starts_with(root) && target.get(root.len()) == Some(&b'/');
        if walked.iter().any(under) {
            continue;
        }
        let walking = walk.contains(target);
        // The way down: each step an implied directory, listed in its parent.
        let mut rel: Vec<u8> = Vec::new();
        for name in target.split(|&b| b == b'/').filter(|name| !name.is_empty()) {
            let child = join_rel(&rel, name);
            let path = physical(&child);
            let Ok(meta) = fs::symlink_metadata(&path) else { continue 'targets };
            if kind_of(&meta) != T_DIR || guarded_directory(&path, meta.dev(), meta.ino(), opts) {
                continue 'targets;
            }
            let context = contexts[&rel].clone();
            if context.excluded(&child, true) {
                continue 'targets;
            }
            let walk_root = walking && child == *target;
            if !walk_root && !contexts.contains_key(&child) {
                contexts.insert(child.clone(), std::sync::Arc::new(context.in_directory(&path, &child, false)));
            }
            let entry = entry_from(&path, name.to_vec(), &meta, opts)?;
            let slot = selection.dirs.entry(child.clone()).or_default();
            if slot.attrs.is_none() {
                slot.attrs = Some(entry.meta.attrs.clone());
            }
            insert_entry(&mut selection, &rel, entry);
            if walk_root {
                selection.dirs.remove(&child);
                selection.walk.insert(child.clone(), context);
            }
            rel = child;
        }
        if walking {
            walked.push(target);
            continue;
        }
        let path = physical(target);
        let listed = match scan_dir_filtered(&path, opts, &contexts[target.as_slice()], target) {
            Ok(listed) => listed,
            Err(error) => {
                crate::errors::opendir_failed(&path, Some(target), &error);
                continue;
            }
        };
        for entry in listed {
            insert_entry(&mut selection, target, entry);
        }
        selection.dirs.entry(target.to_vec()).or_default().complete = true;
    }
    for dir in selection.dirs.values_mut() {
        dir.entries.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
    }
    let entries = selection.dirs.get(&Vec::new()).map(|root| root.entries.clone()).unwrap_or_default();
    Ok(SourceRoot { attrs: Some(root_attrs), entries, base: base.to_path_buf(), single: false, selection: Some(selection) })
}

pub fn join_rel(parent: &[u8], name: &[u8]) -> Vec<u8> {
    if parent.is_empty() {
        return name.to_vec();
    }
    let mut out = Vec::with_capacity(parent.len() + 1 + name.len());
    out.extend_from_slice(parent);
    out.push(b'/');
    out.extend_from_slice(name);
    out
}

/// The names a `--files-from` list asked for: what a receiving client accepts from the
/// sender, as `FileListRequests` in selection.cpp.
pub struct FileRequests {
    exact: HashSet<Vec<u8>>,
    parents: HashSet<Vec<u8>>,
    roots: HashSet<Vec<u8>>,
    recursive: bool,
}

impl FileRequests {
    pub fn new(opts: &Options) -> Self {
        let mut exact = HashSet::new();
        let mut parents = HashSet::new();
        let mut roots = HashSet::new();
        for name in &opts.file_names {
            let mut name = clean_list_name(name);
            if opts.relative {
                if let Some(at) = name.windows(3).position(|w| w == b"/./") {
                    name.drain(..at + 3);
                }
            } else if let Some(at) = name.iter().rposition(|&b| b == b'/') {
                name.drain(..at + 1);
            }
            let mut path = Vec::new();
            for part in name.split(|&b| b == b'/') {
                if !part.is_empty() && part != b"." {
                    path = join_rel(&path, part);
                }
            }
            if !path.is_empty() {
                exact.insert(path.clone());
            }
            if opts.recursive || opts.dir_requested {
                roots.insert(path.clone());
            }
            if opts.relative {
                let mut parent = path;
                while let Some(at) = parent.iter().rposition(|&b| b == b'/') {
                    parent.truncate(at);
                    parents.insert(parent.clone());
                }
            }
        }
        Self { exact, parents, roots, recursive: opts.recursive }
    }

    pub fn permits(&self, path: &[u8], directory: bool) -> bool {
        if path.is_empty() || path == b"." || self.exact.contains(path) || (directory && self.parents.contains(path)) {
            return true;
        }
        let parent = path.iter().rposition(|&b| b == b'/').map(|at| &path[..at]).unwrap_or(&[]);
        if self.roots.contains(parent) {
            return true;
        }
        if self.recursive {
            let mut parent = parent;
            while !parent.is_empty() {
                parent = parent.iter().rposition(|&b| b == b'/').map(|at| &parent[..at]).unwrap_or(&[]);
                if self.roots.contains(parent) {
                    return true;
                }
            }
        }
        false
    }
}
