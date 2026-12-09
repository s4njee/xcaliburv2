//! Directory listing: streamed batches (plan §4.3), `.hidden` files, sorted merges.

use std::collections::HashSet;
use std::io;
use std::path::Path;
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

/// Stream `dir` in unsorted batches (`FIRST_BATCH`, then `BATCH`). `on_batch` returns `false`
/// to cancel (the user navigated away). Opening the directory is the only hard error.
pub fn list_dir_streaming(
    dir: &Path,
    opts: &ListOptions,
    mut on_batch: impl FnMut(Vec<Entry>) -> bool,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let hidden_file = read_hidden_file_for(dir, opts);
    let dir_dev = std::fs::metadata(dir).ok().map(|m| m.dev());
    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut limit = FIRST_BATCH;
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        let name_lossy = name.to_string_lossy();
        let hidden = opts.hidden(&name_lossy, &hidden_file);
        // Hidden items that won't show skip the stat; only dot-folders under "always hide"
        // need their kind first.
        if hidden && !opts.show_hidden {
            continue;
        }
        let Some(mut entry) = stat_entry_in(&item.path(), dir_dev) else {
            continue;
        };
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
    if !batch.is_empty() {
        on_batch(batch);
    }
    Ok(())
}

/// Stat one path into an `Entry`, following symlinks for kind and size (Dolphin shows a link to
/// a folder as a folder); a dangling link is still listed, as a file.
pub fn stat_entry(path: &Path) -> Option<Entry> {
    use std::os::unix::fs::MetadataExt;
    let parent = path
        .parent()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.dev());
    stat_entry_in(path, parent)
}

/// [`stat_entry`] for an item of a folder whose device (`st_dev`) is `parent_dev`, which marks
/// mount points without a stat of the parent per item. Dotfiles are marked hidden; names in
/// `.hidden` are marked by the caller, who has read it.
fn stat_entry_in(path: &Path, parent_dev: Option<u64>) -> Option<Entry> {
    use std::os::unix::fs::MetadataExt;
    let lmeta = std::fs::symlink_metadata(path).ok()?;
    let is_symlink = lmeta.file_type().is_symlink();
    let meta = if is_symlink {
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
    e.hidden = e.display_name.starts_with('.');
    e.mount_point = e.is_dir && !is_symlink && parent_dev.is_some_and(|dev| dev != meta.dev());
    Some(e)
}

/// Whether `name` in `dir` is a hidden item under `opts`' rules, and whether it is listed
/// (watch events use the same rules as listings).
pub fn hidden_state(dir: &Path, name: &str, is_dir: bool, opts: &ListOptions) -> (bool, bool) {
    let hidden = opts.hidden(name, &read_hidden_file_for(dir, opts));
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
    let old = std::mem::take(entries);
    let mut out = Vec::with_capacity(old.len() + batch.len());
    let mut a = old.into_iter().peekable();
    let mut b = batch.into_iter().peekable();
    loop {
        match (a.peek(), b.peek()) {
            (Some(x), Some(y)) => {
                if entry_order(y, x) == std::cmp::Ordering::Less {
                    out.push(b.next().unwrap());
                } else {
                    out.push(a.next().unwrap());
                }
            }
            (Some(_), None) => out.extend(a.by_ref()),
            (None, Some(_)) => out.extend(b.by_ref()),
            (None, None) => break,
        }
    }
    *entries = out;
}

/// Items a folder would show under `opts` (the icon view's "14 items"). `None` if unreadable.
pub fn count_visible(dir: &Path, opts: &ListOptions) -> Option<u32> {
    let rd = std::fs::read_dir(dir).ok()?;
    let listed = read_hidden_file_for(dir, opts);
    Some(
        rd.flatten()
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                let hidden = opts.hidden(&n, &listed);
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
    std::fs::read_to_string(dir.join(".hidden"))
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// (available, total) bytes on the filesystem holding `path`.
pub fn free_space(path: &Path) -> io::Result<(u64, u64)> {
    let st = rustix::fs::statvfs(path)?;
    Ok((st.f_bavail * st.f_frsize, st.f_blocks * st.f_frsize))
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

    #[test]
    fn dangling_symlink_is_listed() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/nonexistent/xx", dir.path().join("dangling")).unwrap();
        let v = list_dir(dir.path(), &ListOptions::default()).unwrap();
        assert_eq!(v.len(), 1);
        assert!(!v[0].is_dir);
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

    #[test]
    fn free_space_of_tmp() {
        let (avail, total) = free_space(Path::new("/tmp")).unwrap();
        assert!(total > 0 && avail <= total);
    }
}
