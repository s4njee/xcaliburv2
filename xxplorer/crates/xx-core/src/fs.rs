//! Directory listing: streamed batches (plan §4.3), `.hidden` files, sorted merges.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::entry::Entry;
use crate::hidden::HiddenRules;
use crate::sort::natural_cmp;

/// What a listing shows: hidden items or not, under which rules (settings backlog S1).
#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    pub show_hidden: bool,
    pub rules: Arc<HiddenRules>,
}

impl ListOptions {
    /// Whether `name` is a hidden item in a folder whose `.hidden` lists `listed`.
    fn hidden(&self, name: &str, listed: &HashSet<String>) -> bool {
        self.rules.is_hidden(name, listed)
    }

    /// Whether an item that is (or isn't) hidden is listed.
    pub fn shown(&self, name: &str, is_dir: bool, hidden: bool) -> bool {
        self.rules.shown(name, is_dir, hidden, self.show_hidden)
    }
}

/// List `dir`, sorted folders first then by natural name order. Entries that vanish or cannot
/// be stat'ed mid-listing are skipped rather than failing the whole listing.
pub fn list_dir(dir: &Path, opts: &ListOptions) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    list_dir_streaming(dir, opts, |batch| {
        out.extend(batch);
        true
    })?;
    sort_entries(&mut out);
    Ok(out)
}

/// Size of the first streamed batch: small, so the view paints before a big folder finishes.
pub const FIRST_BATCH: usize = 256;
pub const BATCH: usize = 4096;

/// The folder Finder shows inside `dir` as if its items were there: since macOS 10.15 Apple's
/// own apps live in `/System/Applications`, and Finder lists them in `/Applications` (and its
/// Utilities in `/Applications/Utilities`). None elsewhere, and on Linux.
pub fn merged_folder(dir: &Path) -> Option<&'static Path> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if dir == Path::new("/Applications") {
        Some(Path::new("/System/Applications"))
    } else if dir == Path::new("/Applications/Utilities") {
        Some(Path::new("/System/Applications/Utilities"))
    } else {
        None
    }
}

/// Stream `dir` in unsorted batches (`FIRST_BATCH`, then `BATCH`). `on_batch` returns `false`
/// to cancel (the user navigated away). Opening the directory is the only hard error. With
/// `dir`'s items come those of its [`merged_folder`], under their own paths.
pub fn list_dir_streaming(
    dir: &Path,
    opts: &ListOptions,
    on_batch: impl FnMut(Vec<Entry>) -> bool,
) -> io::Result<()> {
    stream(dir, merged_folder(dir), opts, on_batch)
}

/// `dir`, then the items of `merged` that `dir` has no item of the same name for.
fn stream(
    dir: &Path,
    merged: Option<&Path>,
    opts: &ListOptions,
    mut on_batch: impl FnMut(Vec<Entry>) -> bool,
) -> io::Result<()> {
    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut limit = FIRST_BATCH;
    let mut names = HashSet::new();
    for (folder, own) in std::iter::once((dir, true)).chain(merged.map(|m| (m, false))) {
        let items = match std::fs::read_dir(folder) {
            Ok(items) => items,
            Err(e) if own => return Err(e),
            // A folder that isn't there (or can't be read) just adds nothing.
            Err(_) => break,
        };
        // The window asks later whether anything can be written here, and can't wait then.
        #[cfg(windows)]
        crate::shares::windows::look(folder);
        let hidden_file = read_hidden_file_for(folder, opts);
        #[cfg(unix)]
        let dir_dev = device(folder);
        for item in items {
            let Ok(item) = item else { continue };
            let name = item.file_name();
            if merged.is_some() {
                if !own && names.contains(&name) {
                    continue;
                }
                if own {
                    names.insert(name.clone());
                }
            }
            let name_lossy = name.to_string_lossy();
            let mut hidden = opts.hidden(&name_lossy, &hidden_file);
            // Hidden items that won't show skip the stat; only dot-folders under "always hide"
            // need their kind first.
            if hidden && !opts.show_hidden {
                continue;
            }
            #[cfg(unix)]
            let entry = stat_entry_in(&item.path(), dir_dev);
            // Windows gave these with the name; asking again would open every item.
            #[cfg(windows)]
            let entry = item.metadata().ok().map(|m| entry_of(item.path(), &m));
            let Some(mut entry) = entry else {
                continue;
            };
            hidden |= entry.hidden;
            if !opts.shown(&name_lossy, entry.is_dir, hidden) {
                continue;
            }
            entry.hidden = hidden;
            batch.push(entry);
            if batch.len() >= limit {
                if !on_batch(std::mem::take(&mut batch)) {
                    return Ok(());
                }
                limit = BATCH;
                batch.reserve(BATCH);
            }
        }
    }
    if !batch.is_empty() {
        on_batch(batch);
    }
    Ok(())
}

/// Stat one path into an `Entry`, following symlinks for kind and size (Dolphin shows a link to
/// a folder as a folder); a dangling link is still listed, as a file.
#[cfg(unix)]
pub fn stat_entry(path: &Path) -> Option<Entry> {
    stat_entry_in(path, path.parent().and_then(device))
}

/// The device (`st_dev`) the item at `path` is on.
#[cfg(unix)]
fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

/// Stat one path into an `Entry`. Links are not followed (see [`entry_of`]).
#[cfg(windows)]
pub fn stat_entry(path: &Path) -> Option<Entry> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some(entry_of(path.to_path_buf(), &meta))
}

/// An item as Windows lists it. A link says itself whether it is one to a folder; where it leads
/// isn't looked at, because that may be another computer, which would be sent the user's sign-in
/// (WIN-P06). So its size and dates are the link's own.
#[cfg(windows)]
fn entry_of(path: PathBuf, meta: &std::fs::Metadata) -> Entry {
    use std::os::windows::fs::MetadataExt;
    const DIRECTORY: u32 = 0x10;
    let is_dir = meta.file_attributes() & DIRECTORY != 0;
    let mut e = Entry::new(path, is_dir, meta.len(), meta.modified().ok());
    // A cloud provider's mark says nothing that the user has to know: its items aren't links.
    const REPARSE: u32 = 0x400;
    e.attributes = meta.file_attributes();
    // Rust calls a folder with a drive mounted in it a link too.
    e.mount_point = is_dir && meta.file_type().is_symlink() && leads_to_a_drive(&e.path);
    e.is_symlink = meta.file_type().is_symlink() && !e.mount_point;
    if !e.is_symlink {
        e.attributes &= !REPARSE;
    }
    e.is_alias = crate::alias::is_alias(&e.path, meta);
    // Only what kind of item it is: Windows has no permission bits.
    e.mode = if is_dir { 0o040_000 } else { 0o100_000 };
    e.created = meta.created().ok();
    e.accessed = meta.accessed().ok();
    e.online_only = crate::cloud::is_online_only(&e.path, meta);
    e.hidden = platform_hidden(&e.path, meta) || e.display_name.starts_with('.');
    e
}

/// Whether the link at `path` is a drive mounted in a folder, which leads to a whole volume. A
/// junction leads to a folder. Only the link itself is read.
#[cfg(windows)]
pub(crate) fn leads_to_a_drive(path: &Path) -> bool {
    std::fs::read_link(path).is_ok_and(|to| is_volume_root(&to))
}

/// `\\?\Volume{…}\`, with nothing after it.
#[cfg(windows)]
fn is_volume_root(path: &Path) -> bool {
    path.to_str()
        .and_then(|path| path.strip_prefix(r"\\?\Volume{"))
        .and_then(|rest| rest.strip_suffix(r"}\"))
        .is_some_and(|id| id.len() == 36 && !id.contains('\\'))
}

/// What a listing shows once the watcher has named `path`: the item there now, or `None` if it's
/// gone. After "notes" became "Notes" a Mac still finds it by the old name, which would list it
/// twice (MAC-T6): then the old name is gone, and the item is there under the name it has.
pub fn stat_changed(path: PathBuf) -> Vec<(PathBuf, Option<Entry>)> {
    match crate::names::respelled(&path) {
        Some(real) => {
            let entry = stat_entry(&real);
            vec![(path, None), (real, entry)]
        }
        None => {
            let entry = stat_entry(&path);
            vec![(path, entry)]
        }
    }
}

/// [`stat_entry`] for an item of a folder whose device (`st_dev`) is `parent_dev`, which marks
/// mount points without a stat of the parent per item. Dotfiles are marked hidden; names in
/// `.hidden` are marked by the caller, who has read it.
#[cfg(unix)]
fn stat_entry_in(path: &Path, parent_dev: Option<u64>) -> Option<Entry> {
    use std::os::unix::fs::MetadataExt;
    let lmeta = std::fs::symlink_metadata(path).ok()?;
    let hidden = platform_hidden(path, &lmeta);
    // One question about its attributes spares most files the rest.
    #[cfg(target_os = "macos")]
    let (noted, tagged) = crate::tags::finder::kept(path);
    #[cfg(target_os = "linux")]
    let noted = true;
    let is_alias = noted && crate::alias::is_alias(path, &lmeta);
    let is_symlink = lmeta.file_type().is_symlink();
    let meta = if is_symlink {
        // What it leads to may be inside a folder that isn't on this computer.
        let _local = crate::cloud::no_downloads();
        std::fs::metadata(path).unwrap_or(lmeta)
    } else {
        lmeta
    };
    let mut e = Entry::new(
        path.to_path_buf(),
        meta.is_dir(),
        meta.len(),
        meta.modified().ok(),
    );
    e.mode = meta.mode();
    e.created = meta.created().ok();
    e.accessed = meta.accessed().ok();
    e.owner = Some(meta.uid());
    e.group = Some(meta.gid());
    e.is_symlink = is_symlink;
    e.is_alias = is_alias;
    #[cfg(target_os = "macos")]
    {
        if tagged {
            e.tags = crate::tags::of(path);
        }
        const HIDDEN_EXTENSION: u8 = 0x10;
        e.hides_extension = noted
            && (crate::alias::finder_info(path))
                .is_some_and(|info| info[9] & HIDDEN_EXTENSION != 0);
    }
    if is_alias {
        let _local = crate::cloud::no_downloads();
        if let Ok(original) = crate::alias::resolve(path, false) {
            let name = original.file_name().unwrap_or_default().to_string_lossy();
            e.kind = crate::EntryKind::from_name(&name, original.is_dir());
        }
    }
    e.online_only = crate::cloud::is_online_only(path, &meta);
    e.hidden = hidden || e.display_name.starts_with('.');
    if e.is_dir
        && !is_symlink
        && !e.online_only
        && let Some(name) = crate::localized::folder_name(path)
    {
        e.display_name = name;
    }
    e.mount_point = e.is_dir && !is_symlink && parent_dev.is_some_and(|dev| dev != meta.dev());
    Some(e)
}

/// Whether the system itself hides this item, whatever its name: on a Mac, by the flag that
/// `~/Library` has, and the system folders of `/`.
#[cfg(target_os = "linux")]
pub fn platform_hidden(_: &Path, _: &std::fs::Metadata) -> bool {
    false
}

/// Windows' Hidden and System attributes.
#[cfg(windows)]
pub fn platform_hidden(_: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & (0x2 | 0x4) != 0
}

#[cfg(target_os = "macos")]
pub fn platform_hidden(path: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    meta.st_flags() & libc::UF_HIDDEN != 0
        || (path.parent() == Some(Path::new("/"))
            && path.file_name().is_some_and(|name| {
                matches!(
                    name.to_str(),
                    Some(
                        "bin"
                            | "cores"
                            | "dev"
                            | "etc"
                            | "opt"
                            | "private"
                            | "sbin"
                            | "tmp"
                            | "usr"
                            | "var"
                            | "Volumes"
                    )
                )
            }))
}

/// Whether `name` in `dir` is a hidden item under `opts`' rules, and whether it is listed
/// (watch events use the same rules as listings).
pub fn hidden_state(dir: &Path, name: &str, is_dir: bool, opts: &ListOptions) -> (bool, bool) {
    hidden_entry_state(dir, name, is_dir, false, opts)
}

pub fn hidden_entry_state(
    dir: &Path,
    name: &str,
    is_dir: bool,
    native_hidden: bool,
    opts: &ListOptions,
) -> (bool, bool) {
    let hidden = native_hidden || opts.hidden(name, &read_hidden_file_for(dir, opts));
    (hidden, opts.shown(name, is_dir, hidden))
}

pub fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(entry_order);
}

/// Folders first, then natural name order (the default [`crate::view::SortSpec`]).
pub fn entry_order(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| natural_cmp(&a.display_name, &b.display_name))
}

/// Merge a batch into a listing sorted by [`entry_order`].
pub fn merge_sorted(entries: &mut Vec<Entry>, batch: Vec<Entry>) {
    merge_sorted_by(entries, batch, entry_order);
}

/// Merge a batch into an already-sorted listing in one O(n + k log k) pass. Inserting one at a
/// time costs a full memmove per entry, which drops frames at 100k entries (spikes/big-list).
pub fn merge_sorted_by(
    entries: &mut Vec<Entry>,
    mut batch: Vec<Entry>,
    entry_order: impl Fn(&Entry, &Entry) -> std::cmp::Ordering,
) {
    if batch.is_empty() {
        return;
    }
    batch.sort_by(&entry_order);
    // In place, from the end: a new buffer for each batch of a big folder left hundreds of
    // megabytes of old ones with the allocator (MAC-T5).
    let mut end = entries.len();
    let mut gap = batch.len();
    entries.resize_with(end + gap, Entry::default);
    for item in batch.into_iter().rev() {
        // After its equals, which came first.
        let at = entries[..end].partition_point(|e| entry_order(&item, e).is_ge());
        for i in (at..end).rev() {
            entries.swap(i, i + gap);
        }
        entries[at + gap - 1] = item;
        end = at;
        gap -= 1;
    }
}

/// Items a folder would show under `opts` (the icon view's "14 items"). `None` if unreadable,
/// or if its list would have to be downloaded.
pub fn count_visible(dir: &Path, opts: &ListOptions) -> Option<u32> {
    let _local = crate::cloud::no_downloads();
    crate::cloud::local(dir).ok()?;
    let rd = std::fs::read_dir(dir).ok()?;
    let listed = read_hidden_file_for(dir, opts);
    Some(
        rd.flatten()
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                let hidden = opts.hidden(&n, &listed);
                #[cfg(not(target_os = "linux"))]
                let hidden =
                    hidden || (e.metadata()).is_ok_and(|meta| platform_hidden(&e.path(), &meta));
                if !hidden {
                    return true;
                }
                if !opts.show_hidden {
                    return false;
                }
                // Follow a link to see whether it is a folder, as listings do.
                let is_dir = opts.rules.needs_kind(&n) && e.path().is_dir();
                opts.shown(&n, is_dir, hidden)
            })
            .count() as u32,
    )
}

/// The names `dir`'s `.hidden` file lists, unless the rules ignore `.hidden` files (for
/// [`crate::hidden::HiddenRules::is_hidden`]).
pub fn hidden_names(dir: &Path, opts: &ListOptions) -> HashSet<String> {
    read_hidden_file_for(dir, opts)
}

/// Whether `path` is on a network filesystem (NFS, SMB, FUSE such as sshfs, Coda, AFS), where
/// reading ahead is slow and can hang on a dead server.
#[cfg(target_os = "linux")]
pub fn on_network_mount(path: &Path) -> bool {
    const NFS: i64 = 0x6969;
    const SMB: i64 = 0x517b;
    const CIFS: i64 = 0xff53_4d42u32 as i64;
    const SMB2: i64 = 0xfe53_4d42u32 as i64;
    const FUSE: i64 = 0x6573_5546;
    const CODA: i64 = 0x7375_7245;
    const AFS: i64 = 0x5346_414f;
    // `f_type`'s integer type differs between architectures.
    #[allow(clippy::unnecessary_cast)]
    let kind = rustix::fs::statfs(path).map_or(0, |s| s.f_type as i64);
    [NFS, SMB, CIFS, SMB2, FUSE, CODA, AFS].contains(&kind)
}

#[cfg(target_os = "macos")]
pub fn on_network_mount(path: &Path) -> bool {
    rustix::fs::statfs(path).is_ok_and(|stat| stat.f_flags & libc::MNT_LOCAL as u32 == 0)
}

#[cfg(windows)]
pub fn on_network_mount(path: &Path) -> bool {
    xx_winapi::volumes::is_remote(path)
}

#[cfg(target_os = "macos")]
pub struct SystemMount {
    pub path: std::path::PathBuf,
    pub kind: String,
    pub source: String,
    pub local: bool,
    pub browsable: bool,
    /// Mounted read-only: NTFS on a Mac, a card with its lock switch on.
    pub read_only: bool,
}

#[cfg(target_os = "macos")]
pub fn system_mounts() -> io::Result<Vec<SystemMount>> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::ptr::null_mut;

    // SAFETY: a null buffer asks getfsstat for the mount count.
    let count = unsafe { libc::getfsstat(null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut mounts = Vec::<libc::statfs>::with_capacity(count as usize + 16);
    let bytes = (mounts.capacity() * std::mem::size_of::<libc::statfs>())
        .try_into()
        .map_err(io::Error::other)?;
    // SAFETY: the buffer has the advertised capacity and getfsstat reports initialized records.
    let count = unsafe { libc::getfsstat(mounts.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: getfsstat initialized the number of entries it copied into the buffer.
    unsafe { mounts.set_len((count as usize).min(mounts.capacity())) };
    Ok(mounts
        .iter()
        .map(|stat| {
            // SAFETY: the statfs name arrays contain NUL-terminated strings.
            let path = unsafe { CStr::from_ptr(stat.f_mntonname.as_ptr()) };
            let kind = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) };
            let source = unsafe { CStr::from_ptr(stat.f_mntfromname.as_ptr()) };
            SystemMount {
                path: OsStr::from_bytes(path.to_bytes()).into(),
                kind: kind.to_string_lossy().into_owned(),
                source: source.to_string_lossy().into_owned(),
                local: stat.f_flags & libc::MNT_LOCAL as u32 != 0,
                browsable: stat.f_flags & libc::MNT_DONTBROWSE as u32 == 0,
                read_only: stat.f_flags & libc::MNT_RDONLY as u32 != 0,
            }
        })
        .collect())
}

/// The folder's `.hidden` names, unless the rules ignore `.hidden` files.
fn read_hidden_file_for(dir: &Path, opts: &ListOptions) -> HashSet<String> {
    if opts.rules.reads_hidden_file() {
        read_hidden_file(dir)
    } else {
        HashSet::new()
    }
}

/// Names listed in the folder's `.hidden` file (freedesktop/GNOME convention Dolphin honours).
fn read_hidden_file(dir: &Path) -> HashSet<String> {
    let _local = crate::cloud::no_downloads();
    let file = dir.join(".hidden");
    crate::cloud::local(&file)
        .and_then(|()| std::fs::read_to_string(&file))
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// (available, total) bytes on the filesystem holding `path`. On a Mac what is available
/// includes the space macOS would free for something the user asks for, as Finder's does.
pub fn free_space(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(windows)]
    {
        xx_winapi::volumes::free_space(path)
    }
    #[cfg(target_os = "linux")]
    {
        let st = rustix::fs::statvfs(path)?;
        Ok((st.f_bavail * st.f_frsize, st.f_blocks * st.f_frsize))
    }
    #[cfg(target_os = "macos")]
    {
        // Not `statvfs`, which counts blocks in 32 bits here and wraps at 16 TB.
        let st = rustix::fs::statfs(path)?;
        let size = u64::from(st.f_bsize);
        let (free, total) = (st.f_bavail * size, st.f_blocks * size);
        let free = free.saturating_add(purgeable::on(path, &st, free));
        Ok((free.min(total), total))
    }
}

/// Space taken by what macOS can do without: caches, old snapshots, files that are in iCloud.
#[cfg(target_os = "macos")]
mod purgeable {
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSNumber, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey};

    /// **Measured:** asking takes 14 ms, against almost nothing for the free space itself. This
    /// part changes slowly, so it is remembered for a while.
    const FRESH: Duration = Duration::from_secs(10);

    /// When each volume was asked about, by where it is mounted, and its answer.
    type Known = HashMap<Vec<u8>, (Instant, u64)>;

    pub(super) fn on(path: &Path, volume: &rustix::fs::StatFs, free: u64) -> u64 {
        // Only the Mac's own disks have any, and asking about a share could hang.
        let local = volume.f_flags & libc::MNT_LOCAL as u32 != 0;
        let name = volume.f_fstypename.iter().map(|c| *c as u8);
        if !local || !name.take(5).eq(*b"apfs\0") {
            return 0;
        }
        static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
        let key: Vec<u8> = (volume.f_mntonname.iter())
            .map(|c| *c as u8)
            .take_while(|c| *c != 0)
            .collect();
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.get_or_insert_default();
        if let Some((when, bytes)) = known.get(&key)
            && when.elapsed() < FRESH
        {
            return *bytes;
        }
        // 0 where macOS has nothing to say.
        let bytes = for_important_use(path).unwrap_or(0).saturating_sub(free);
        known.insert(key, (Instant::now(), bytes));
        bytes
    }

    fn for_important_use(path: &Path) -> Option<u64> {
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(path)?;
            let mut value = None;
            // SAFETY: the key is a constant, and its value is documented to be an NSNumber,
            // which is checked below.
            unsafe {
                url.getResourceValue_forKey_error(
                    &mut value,
                    NSURLVolumeAvailableCapacityForImportantUsageKey,
                )
                .ok()?;
            }
            let number = value?.downcast::<NSNumber>().ok()?;
            u64::try_from(number.as_i64()).ok()
        })
    }
}

/// The full date and time in the local time zone and the session's locale ("Nov 20, 2026,
/// 21:14", the design's format, in the C locale). Listings may show relative dates instead
/// ([`crate::dates`]); this stays exact.
pub fn format_modified(t: Option<SystemTime>) -> String {
    crate::dates::absolute(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hidden::{HiddenFolders, HiddenPrefs};
    use std::fs;

    fn showing() -> ListOptions {
        ListOptions {
            show_hidden: true,
            ..ListOptions::default()
        }
    }

    #[test]
    fn rules_hide_patterns_and_can_keep_dot_folders_out() {
        let dir = tempfile::tempdir().unwrap();
        for f in [".bashrc", "notes.txt", "notes.txt~", "listed"] {
            fs::write(dir.path().join(f), b"x").unwrap();
        }
        for d in [".cache", "node_modules", "src"] {
            fs::create_dir(dir.path().join(d)).unwrap();
        }
        fs::write(dir.path().join(".hidden"), "listed\n").unwrap();
        let names = |opts: &ListOptions| {
            let mut v: Vec<_> = list_dir(dir.path(), opts)
                .unwrap()
                .into_iter()
                .map(|e| e.display_name)
                .collect();
            v.sort();
            v
        };
        let prefs = HiddenPrefs {
            folders: HiddenFolders::Hide,
            honour_hidden_file: false,
            patterns: vec!["*~".into(), "node_modules".into()],
            ..HiddenPrefs::default()
        };
        let rules = Arc::new(HiddenRules::new(&prefs));
        let hiding = ListOptions {
            show_hidden: false,
            rules: rules.clone(),
        };
        assert_eq!(names(&hiding), ["listed", "notes.txt", "src"]);
        let shown = ListOptions {
            show_hidden: true,
            rules,
        };
        // Every hidden item but the dot-folder; .hidden itself is a dotfile.
        assert_eq!(
            names(&shown),
            [
                ".bashrc",
                ".hidden",
                "listed",
                "node_modules",
                "notes.txt",
                "notes.txt~",
                "src"
            ]
        );
        assert_eq!(count_visible(dir.path(), &hiding), Some(3));
        assert_eq!(count_visible(dir.path(), &shown), Some(7));
        assert_eq!(
            hidden_state(dir.path(), ".cache", true, &shown),
            (true, false)
        );
        assert_eq!(
            hidden_state(dir.path(), "notes.txt~", false, &shown),
            (true, true)
        );
        assert_eq!(
            hidden_state(dir.path(), "notes.txt", false, &hiding),
            (false, true)
        );
    }

    #[test]
    fn hidden_and_mount_points_are_marked() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".dot"), b"").unwrap();
        fs::write(dir.path().join("listed"), b"").unwrap();
        fs::write(dir.path().join("plain"), b"").unwrap();
        fs::write(dir.path().join(".hidden"), b"listed\n").unwrap();
        let mut all = Vec::new();
        list_dir_streaming(dir.path(), &showing(), |batch| {
            all.extend(batch);
            true
        })
        .unwrap();
        let hidden = |name: &str| all.iter().find(|e| e.display_name == name).unwrap().hidden;
        assert!(hidden(".dot") && hidden("listed") && !hidden("plain"));
        assert!(all.iter().all(|e| !e.mount_point));
        // procfs is its own filesystem under / on every Linux system.
        #[cfg(target_os = "linux")]
        assert!(stat_entry(Path::new("/proc")).unwrap().mount_point);
    }

    #[test]
    fn lists_folders_first_naturally_and_hides_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["file10.txt", "file2.txt", ".secret", "listed-hidden"] {
            fs::write(dir.path().join(f), b"x").unwrap();
        }
        fs::create_dir(dir.path().join("zeta")).unwrap();
        fs::write(dir.path().join(".hidden"), "listed-hidden\n").unwrap();

        let names: Vec<_> = list_dir(dir.path(), &ListOptions::default())
            .unwrap()
            .into_iter()
            .map(|e| e.display_name)
            .collect();
        assert_eq!(names, ["zeta", "file2.txt", "file10.txt"]);

        let all = list_dir(dir.path(), &showing()).unwrap();
        assert_eq!(all.len(), 6);
        assert_eq!(count_visible(dir.path(), &ListOptions::default()), Some(3));
        assert_eq!(count_visible(dir.path(), &showing()), Some(6));
        assert_eq!(
            count_visible(&dir.path().join("nope"), &ListOptions::default()),
            None
        );
    }

    #[test]
    fn streaming_batches_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..(FIRST_BATCH + 10) {
            fs::write(dir.path().join(format!("f{i}")), b"").unwrap();
        }
        let mut sizes = Vec::new();
        list_dir_streaming(dir.path(), &ListOptions::default(), |b| {
            sizes.push(b.len());
            true
        })
        .unwrap();
        assert_eq!(sizes, [FIRST_BATCH, 10]);

        let mut calls = 0;
        list_dir_streaming(dir.path(), &ListOptions::default(), |_| {
            calls += 1;
            false
        })
        .unwrap();
        assert_eq!(calls, 1);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/nonexistent/xx", dir.path().join("dangling")).unwrap();
        let v = list_dir(dir.path(), &ListOptions::default()).unwrap();
        assert_eq!(v.len(), 1);
        assert!(!v[0].is_dir);
    }

    #[cfg(windows)]
    #[test]
    fn hidden_and_system_items_and_links_are_known_from_the_listing() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["seen", "hidden", "system"] {
            fs::write(dir.path().join(name), b"xyz").unwrap();
        }
        fs::create_dir(dir.path().join("folder")).unwrap();
        let mark = |flag: &str, name: &str| {
            let mut attrib = std::process::Command::new("attrib");
            assert!(
                (attrib.arg(flag).arg(dir.path().join(name)))
                    .status()
                    .unwrap()
                    .success()
            );
        };
        mark("+h", "hidden");
        mark("+s", "system");
        // A junction needs no rights of its own, and this one leads nowhere.
        let link = dir.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/j"])
            .args([&link, &dir.path().join("gone")])
            .status()
            .unwrap();
        assert!(made.success());
        let names = |opts: &ListOptions| -> Vec<String> {
            let entries = list_dir(dir.path(), opts).unwrap();
            entries.into_iter().map(|e| e.display_name).collect()
        };
        assert_eq!(names(&ListOptions::default()), ["folder", "link", "seen"]);
        assert_eq!(count_visible(dir.path(), &ListOptions::default()), Some(3));
        assert_eq!(
            names(&showing()),
            ["folder", "link", "hidden", "seen", "system"]
        );
        let found = stat_entry(&link).unwrap();
        assert!(found.is_dir && found.is_symlink);
        let file = stat_entry(&dir.path().join("seen")).unwrap();
        assert!(file.is_regular_file() && file.size == 3 && !file.hidden);
        assert!(file.readable_by(&crate::entry::Identity::current()));
        let (free, total) = free_space(dir.path()).unwrap();
        assert!(free > 0 && free <= total);
    }

    #[test]
    fn merge_keeps_order() {
        let mk = |n: &str, d: bool| Entry::new(n.into(), d, 0, None);
        let mut v = vec![mk("b", true), mk("a1", false), mk("a10", false)];
        merge_sorted(&mut v, vec![mk("a2", false), mk("a", true), mk("z", false)]);
        let names: Vec<_> = v.iter().map(|e| e.display_name.as_str()).collect();
        assert_eq!(names, ["a", "b", "a1", "a2", "a10", "z"]);
    }

    #[test]
    fn merging_batches_is_a_stable_sort_of_all() {
        // Sizes repeat; the name tells which came first.
        let all: Vec<Entry> = (0..1000u64)
            .map(|i| Entry::new(i.to_string().into(), false, i * 7919 % 37, None))
            .collect();
        let by_size = |a: &Entry, b: &Entry| a.size.cmp(&b.size);
        let mut merged = Vec::new();
        let mut rest = all.as_slice();
        for n in [1, 250, 3, 0, 700, 46] {
            let (batch, after) = rest.split_at(n);
            merge_sorted_by(&mut merged, batch.to_vec(), by_size);
            rest = after;
        }
        let mut sorted = all.clone();
        sorted.sort_by(by_size);
        let names = |v: &[Entry]| v.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&merged), names(&sorted));
    }

    #[cfg(unix)]
    #[test]
    fn stat_records_mode_and_links() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("d")).unwrap();
        std::os::unix::fs::symlink("d", dir.path().join("l")).unwrap();
        let l = stat_entry(&dir.path().join("l")).unwrap();
        assert!(l.is_dir && l.is_symlink);
        assert!(l.permissions().starts_with('d'));
        let d = stat_entry(&dir.path().join("d")).unwrap();
        assert!(!d.is_symlink && !d.is_regular_file());
    }

    /// Apple's own apps show in Applications, as in Finder (2026-12-16); a name in both is the
    /// folder's own.
    #[test]
    fn a_merged_folder_adds_what_the_folder_lacks() {
        let temp = tempfile::tempdir().unwrap();
        let (apps, system) = (temp.path().join("Applications"), temp.path().join("System"));
        for (dir, names) in [
            (&apps, &["Firefox.app", "Safari.app", "Utilities"][..]),
            (
                &system,
                &["Mail.app", "Safari.app", "Utilities", ".hidden-app"][..],
            ),
        ] {
            for name in names {
                fs::create_dir_all(dir.join(name)).unwrap();
            }
        }
        let mut all = Vec::new();
        let opts = ListOptions::default();
        stream(&apps, Some(&system), &opts, |batch| {
            all.extend(batch);
            true
        })
        .unwrap();
        sort_entries(&mut all);
        let paths: Vec<_> = all.iter().map(|e| e.path.clone()).collect();
        assert_eq!(
            paths,
            [
                apps.join("Firefox.app"),
                system.join("Mail.app"),
                apps.join("Safari.app"),
                apps.join("Utilities"),
            ]
        );
        // Only the folder itself must be there.
        let gone = temp.path().join("gone");
        assert!(stream(&apps, Some(&gone), &opts, |_| true).is_ok());
        assert!(stream(&gone, Some(&apps), &opts, |_| true).is_err());
        assert_eq!(merged_folder(Path::new("/tmp")), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn applications_has_apples_own_apps() {
        let all = list_dir(Path::new("/Applications"), &ListOptions::default()).unwrap();
        let calculator = Path::new("/System/Applications/Calculator.app");
        assert!(all.iter().any(|e| e.path == calculator));
        let names: HashSet<_> = all.iter().map(|e| e.path.file_name().unwrap()).collect();
        assert_eq!(names.len(), all.len(), "each name once");
        let utilities = list_dir(Path::new("/Applications/Utilities"), &Default::default());
        let terminal = Path::new("/System/Applications/Utilities/Terminal.app");
        assert!(utilities.unwrap().iter().any(|e| e.path == terminal));
    }

    #[test]
    fn free_space_of_tmp() {
        let (avail, total) = free_space(&std::env::temp_dir()).unwrap();
        assert!(total > 0 && avail <= total);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn free_space_counts_what_macos_would_free() {
        let path = Path::new("/System/Volumes/Data");
        let plain = rustix::fs::statfs(path).unwrap();
        let plain = plain.f_bavail * u64::from(plain.f_bsize);
        let (free, total) = free_space(path).unwrap();
        eprintln!("free {plain}, with purgeable {free} of {total}");
        // The two are asked one after the other, on a disk in use.
        assert!(free + (1 << 30) >= plain);
        // The second answer remembers one part and is as good.
        assert!(free_space(path).unwrap().0.abs_diff(free) < 1 << 30);
    }
}
