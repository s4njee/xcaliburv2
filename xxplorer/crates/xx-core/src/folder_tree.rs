//! The sidebar's Folders tree (F7; plan §5, §11 2026-12-03): Nemo's way, the whole sidebar
//! switches between Places and a tree of folders under Home and Root.
//!
//! This is the headless model: which folders are expanded, the subfolders listed for each, and
//! the visible rows. The UI lists folders off the UI thread with [`list_subfolders`] and
//! [`has_subfolders`] and feeds the results back. A folder shows a chevron until it is known
//! to have no subfolders, so a slow or hung mount never blocks the tree.
//!
//! Hidden folders follow the listing rules (settings backlog S1): each folder's own Ctrl+H
//! choice, `.hidden`, the patterns and `hidden_folders`. The folder on the way to the current
//! one is always listed, hidden or not, as in column view.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::fs::ListOptions;
use crate::sort::natural_cmp;

/// What the sidebar shows; F7 switches. Kept in `~/.local/state/xxplorer/sidebar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarMode {
    #[default]
    Places,
    Folders,
}

impl SidebarMode {
    pub fn token(self) -> &'static str {
        match self {
            SidebarMode::Places => "places",
            SidebarMode::Folders => "folders",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        [SidebarMode::Places, SidebarMode::Folders]
            .into_iter()
            .find(|m| m.token() == token)
    }

    pub fn toggled(self) -> Self {
        match self {
            SidebarMode::Places => SidebarMode::Folders,
            SidebarMode::Folders => SidebarMode::Places,
        }
    }

    /// The mode saved in `file`; Places when it is missing or unreadable.
    pub fn load(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|s| Self::from_token(s.trim()))
            .unwrap_or_default()
    }

    /// Write atomically (temp file + rename), as the other state files are.
    pub fn save(self, file: &Path) -> io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, format!("{}\n", self.token()))?;
        std::fs::rename(&tmp, file)
    }
}

/// One subfolder of a listed folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subfolder {
    pub path: PathBuf,
    /// The name as shown (invalid UTF-8 replaced; the path keeps the bytes).
    pub name: String,
    pub hidden: bool,
    /// A symlink to a folder.
    pub link: bool,
    /// Another filesystem is mounted here.
    pub mount_point: bool,
    /// Whether it has subfolders of its own; `None` until probed.
    pub has_children: Option<bool>,
}

/// A tree root: Home, and Root (`/`) or, on Windows, each drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub path: PathBuf,
    pub label: String,
    /// The sidebar icon, as Places draws it.
    pub icon: &'static str,
}

/// One visible line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The folder; for a [`RowKind::Loading`] row, the folder being listed.
    pub path: PathBuf,
    pub label: String,
    /// 0 for the roots.
    pub depth: usize,
    pub kind: RowKind,
    /// Draw a chevron: expanded, or not yet known to be empty.
    pub expandable: bool,
    pub expanded: bool,
    pub hidden: bool,
    pub link: bool,
    pub mount_point: bool,
    /// The root's icon, for depth 0.
    pub root_icon: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Folder,
    /// "Loading…" under an expanded folder whose subfolders aren't listed yet.
    Loading,
}

#[derive(Debug, Clone)]
struct Listed {
    /// `None`: the folder couldn't be read.
    folders: Option<Vec<Subfolder>>,
    /// Listed before something changed: shown until the new listing arrives.
    stale: bool,
}

#[derive(Debug, Clone)]
pub struct FolderTree {
    roots: Vec<Root>,
    expanded: HashSet<PathBuf>,
    listed: HashMap<PathBuf, Listed>,
    /// Folders being listed right now.
    loading: HashSet<PathBuf>,
}

impl FolderTree {
    /// Home and Root, with Home expanded (Root alone when home is `/`). On Windows the drives come
    /// from [`set_drives`](Self::set_drives).
    pub fn new(home: PathBuf) -> Self {
        let mut roots = Vec::new();
        if home != Path::new("/") {
            roots.push(Root {
                path: home.clone(),
                label: "Home".into(),
                icon: "home",
            });
        }
        if cfg!(not(windows)) {
            roots.push(Root {
                path: PathBuf::from("/"),
                label: "Root".into(),
                icon: "drive",
            });
        }
        let expanded = HashSet::from([roots[0].path.clone()]);
        Self {
            roots,
            expanded,
            listed: HashMap::new(),
            loading: HashSet::new(),
        }
    }

    /// The roots after Home. Returns whether that changes anything.
    pub fn set_drives(&mut self, drives: Vec<Root>) -> bool {
        if self.roots[1..] == drives[..] {
            return false;
        }
        for gone in &self.roots[1..] {
            if !drives.iter().any(|drive| drive.path == gone.path) {
                // Another disk can get the letter next.
                self.expanded.retain(|dir| {
                    !dir.starts_with(&gone.path) || dir.starts_with(&self.roots[0].path)
                });
                self.listed.retain(|dir, _| {
                    !dir.starts_with(&gone.path) || dir.starts_with(&self.roots[0].path)
                });
            }
        }
        self.roots.truncate(1);
        self.roots.extend(drives);
        true
    }

    pub fn roots(&self) -> &[Root] {
        &self.roots
    }

    /// The root `location` is shown under: Home for anything in it, else Root.
    pub fn root_for(&self, location: &Path) -> Option<&Root> {
        self.roots.iter().find(|r| location.starts_with(&r.path))
    }

    /// Expand the folders on the way to `location` so its row is visible. `location` itself
    /// stays as it was; its subfolders are in the view next to the tree.
    pub fn reveal(&mut self, location: &Path) {
        let Some(root) = self.root_for(location).map(|r| r.path.clone()) else {
            return;
        };
        let mut dir = root;
        let Ok(rest) = location.strip_prefix(&dir) else {
            return;
        };
        for part in rest.components() {
            self.expanded.insert(dir.clone());
            dir.push(part);
        }
    }

    pub fn is_expanded(&self, dir: &Path) -> bool {
        self.expanded.contains(dir)
    }

    /// Expand or collapse `dir`. Expanding lists it again (its subfolders may have changed
    /// while it was closed); returns whether it is now expanded.
    pub fn toggle(&mut self, dir: &Path) -> bool {
        if self.expanded.remove(dir) {
            return false;
        }
        self.expanded.insert(dir.to_path_buf());
        self.invalidate(dir);
        true
    }

    /// Something in `dir` changed: list it again when it is next shown, keeping the old
    /// subfolders on screen meanwhile.
    pub fn invalidate(&mut self, dir: &Path) {
        if let Some(listed) = self.listed.get_mut(dir) {
            listed.stale = true;
        }
    }

    /// List every shown folder again (the tree was off screen, or the hidden rules changed).
    pub fn invalidate_all(&mut self) {
        for listed in self.listed.values_mut() {
            listed.stale = true;
        }
    }

    /// Listings in flight no longer apply (the rules changed): let them be asked for again.
    pub fn forget_loading(&mut self) {
        self.loading.clear();
    }

    /// Expanded folders on screen that need listing (never listed, or stale), excluding those
    /// being listed. They are marked as loading; hand each result to [`Self::set_listed`].
    pub fn take_loads(&mut self, location: &Path) -> Vec<PathBuf> {
        let wanted: Vec<PathBuf> = self
            .rows(location)
            .into_iter()
            .filter(|r| r.kind == RowKind::Folder && r.expanded)
            .map(|r| r.path)
            .filter(|p| !self.loading.contains(p) && self.listed.get(p).is_none_or(|l| l.stale))
            .collect();
        self.loading.extend(wanted.iter().cloned());
        wanted
    }

    /// `dir`'s subfolders, listed. What was already probed about a folder listed again is kept
    /// until the new probe arrives, so chevrons don't flicker.
    pub fn set_listed(&mut self, dir: &Path, folders: io::Result<Vec<Subfolder>>) {
        self.loading.remove(dir);
        let old = self.listed.remove(dir);
        let folders = folders.ok().map(|mut new| {
            if let Some(Listed {
                folders: Some(old), ..
            }) = old
            {
                let known: HashMap<&Path, bool> = old
                    .iter()
                    .filter_map(|f| Some((f.path.as_path(), f.has_children?)))
                    .collect();
                for f in &mut new {
                    if f.has_children.is_none() {
                        f.has_children = known.get(f.path.as_path()).copied();
                    }
                }
            }
            new
        });
        self.listed.insert(
            dir.to_path_buf(),
            Listed {
                folders,
                stale: false,
            },
        );
    }

    /// Whether each of `dir`'s subfolders has subfolders of its own.
    pub fn set_probed(&mut self, dir: &Path, probed: &[(PathBuf, bool)]) {
        let Some(Listed {
            folders: Some(folders),
            ..
        }) = self.listed.get_mut(dir)
        else {
            return;
        };
        for (path, has) in probed {
            if let Some(f) = folders.iter_mut().find(|f| &f.path == path) {
                f.has_children = Some(*has);
            }
        }
    }

    /// `dir`'s listed subfolders whose subfolders aren't known yet.
    pub fn unprobed(&self, dir: &Path) -> Vec<PathBuf> {
        match self.listed.get(dir) {
            Some(Listed {
                folders: Some(folders),
                ..
            }) => folders
                .iter()
                .filter(|f| f.has_children.is_none())
                .map(|f| f.path.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The visible rows, depth first. The folder on the way to `location` is listed under its
    /// parent even when the parent's listing hides it.
    pub fn rows(&self, location: &Path) -> Vec<Row> {
        let mut rows = Vec::new();
        for root in &self.roots {
            let label = root.label.clone();
            self.push_row(
                &mut rows,
                &root.path,
                label,
                0,
                Some(root.icon),
                None,
                location,
            );
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn push_row(
        &self,
        rows: &mut Vec<Row>,
        path: &Path,
        label: String,
        depth: usize,
        root_icon: Option<&'static str>,
        folder: Option<&Subfolder>,
        location: &Path,
    ) {
        let expanded = self.expanded.contains(path);
        let listed = self.listed.get(path);
        let children = listed.and_then(|l| l.folders.as_deref());
        let expandable = match (listed, folder) {
            // Listed: has it any subfolders (or is the way to the current folder through it)?
            (Some(l), _) => {
                l.folders.as_ref().is_some_and(|f| !f.is_empty())
                    || next_in_chain(path, location).is_some()
            }
            (None, Some(f)) => f.has_children != Some(false),
            (None, None) => true,
        };
        rows.push(Row {
            path: path.to_path_buf(),
            label,
            depth,
            kind: RowKind::Folder,
            expandable,
            expanded: expanded && expandable,
            hidden: folder.is_some_and(|f| f.hidden),
            link: folder.is_some_and(|f| f.link),
            mount_point: folder.is_some_and(|f| f.mount_point),
            root_icon,
        });
        if !expanded || !expandable {
            return;
        }
        if listed.is_none() {
            rows.push(Row {
                path: path.to_path_buf(),
                label: "Loading…".into(),
                depth: depth + 1,
                kind: RowKind::Loading,
                expandable: false,
                expanded: false,
                hidden: false,
                link: false,
                mount_point: false,
                root_icon: None,
            });
            return;
        }
        // The way down to the current folder, if its parent's listing left it out (hidden).
        let extra = next_in_chain(path, location)
            .filter(|next| children.is_none_or(|c| !c.iter().any(|f| &f.path == next)))
            .map(|next| Subfolder {
                name: next
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: next,
                hidden: true,
                link: false,
                mount_point: false,
                has_children: None,
            });
        let mut all: Vec<&Subfolder> = children.unwrap_or_default().iter().collect();
        if let Some(extra) = &extra {
            let at = all
                .iter()
                .position(|f| natural_cmp(&f.name, &extra.name).is_gt())
                .unwrap_or(all.len());
            all.insert(at, extra);
        }
        for f in all {
            self.push_row(
                rows,
                &f.path,
                f.name.clone(),
                depth + 1,
                None,
                Some(f),
                location,
            );
        }
    }
}

/// A key pressed in the tree (the WAI-ARIA tree pattern, as mkit `tree` binds it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeKey {
    Down,
    Up,
    /// Expand a closed folder, or step into an open one.
    Right,
    /// Collapse an open folder, or step out to its parent.
    Left,
    First,
    Last,
    /// Page Down and Page Up, by this many rows.
    PageDown(usize),
    PageUp(usize),
}

/// What a [`TreeKey`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeMove {
    /// Move the keyboard cursor to this folder.
    To(PathBuf),
    Expand(PathBuf),
    Collapse(PathBuf),
    Stay,
}

/// Where `key` takes the keyboard cursor from the folder `at`, over the visible `rows`. A folder
/// that isn't visible (a branch above it was collapsed) counts as its nearest visible ancestor.
/// "Loading…" rows are skipped.
pub fn key_move(rows: &[Row], at: &Path, key: TreeKey) -> TreeMove {
    let folders: Vec<usize> = (0..rows.len())
        .filter(|&i| rows[i].kind == RowKind::Folder)
        .collect();
    let (Some(&first), Some(&last)) = (folders.first(), folders.last()) else {
        return TreeMove::Stay;
    };
    let to = |i: usize| TreeMove::To(rows[i].path.clone());
    let current = folders
        .iter()
        .position(|&i| rows[i].path == at)
        .or_else(|| {
            // The deepest visible ancestor.
            folders
                .iter()
                .enumerate()
                .filter(|(_, i)| at.starts_with(&rows[**i].path))
                .max_by_key(|(_, i)| rows[**i].path.components().count())
                .map(|(k, _)| k)
        });
    let Some(k) = current else {
        return to(first);
    };
    let here = folders[k];
    let step = |n: isize| {
        let k = (k as isize + n).clamp(0, folders.len() as isize - 1) as usize;
        to(folders[k])
    };
    let moved = match key {
        TreeKey::Down => step(1),
        TreeKey::Up => step(-1),
        TreeKey::PageDown(n) => step(n.max(1) as isize),
        TreeKey::PageUp(n) => step(-(n.max(1) as isize)),
        TreeKey::First => to(first),
        TreeKey::Last => to(last),
        TreeKey::Right => {
            let row = &rows[here];
            if !row.expandable {
                TreeMove::Stay
            } else if !row.expanded {
                TreeMove::Expand(row.path.clone())
            } else {
                match rows.get(here + 1) {
                    Some(next) if next.depth > row.depth && next.kind == RowKind::Folder => {
                        to(here + 1)
                    }
                    _ => TreeMove::Stay,
                }
            }
        }
        TreeKey::Left => {
            let row = &rows[here];
            if row.expanded {
                TreeMove::Collapse(row.path.clone())
            } else {
                match (0..here).rev().find(|&i| rows[i].depth < row.depth) {
                    Some(parent) => to(parent),
                    None => TreeMove::Stay,
                }
            }
        }
    };
    match moved {
        TreeMove::To(path) if path == at => TreeMove::Stay,
        other => other,
    }
}

/// The child of `dir` on the way down to `location`.
fn next_in_chain(dir: &Path, location: &Path) -> Option<PathBuf> {
    let rest = location.strip_prefix(dir).ok()?;
    let first = rest.components().next()?;
    Some(dir.join(first))
}

#[cfg(unix)]
fn device(meta: &std::fs::Metadata) -> Option<u64> {
    Some(std::os::unix::fs::MetadataExt::dev(meta))
}

/// `dir`'s subfolders as the tree shows them under `opts`, in natural name order. Symlinks to
/// folders count as folders; mount points are marked. Opening `dir` is the only hard error.
pub fn list_subfolders(dir: &Path, opts: &ListOptions) -> io::Result<Vec<Subfolder>> {
    let listed = crate::fs::hidden_names(dir, opts);
    #[cfg(unix)]
    let dir_dev = std::fs::metadata(dir).ok().and_then(|m| device(&m));
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        let shown_name = name.to_string_lossy();
        let hidden = opts.rules.is_hidden(&shown_name, &listed);
        if hidden && !opts.show_hidden {
            continue;
        }
        let Ok(kind) = item.file_type() else { continue };
        let link = kind.is_symlink();
        // What a link leads to isn't looked at: it may be on another computer (WIN-P06). A drive
        // mounted in a folder isn't a link.
        #[cfg(windows)]
        let (link, drive) = {
            use std::os::windows::fs::FileTypeExt;
            if link && !kind.is_symlink_dir() {
                continue;
            }
            let drive = link && crate::fs::leads_to_a_drive(&item.path());
            (link && !drive, drive)
        };
        #[cfg(unix)]
        let meta = if link {
            match std::fs::metadata(item.path()) {
                Ok(m) if m.is_dir() => m,
                _ => continue,
            }
        } else if kind.is_dir() {
            match item.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            continue;
        };
        #[cfg(windows)]
        let meta = match item.metadata() {
            Ok(meta) if link || drive || kind.is_dir() => meta,
            _ => continue,
        };
        // Windows keeps "hidden" with the item, not in its name.
        #[cfg(windows)]
        let hidden = hidden || crate::fs::platform_hidden(&item.path(), &meta);
        #[cfg(windows)]
        if hidden && !opts.show_hidden {
            continue;
        }
        if !opts.shown(&shown_name, true, hidden) {
            continue;
        }
        out.push(Subfolder {
            name: shown_name.into_owned(),
            path: dir.join(&name),
            hidden,
            link,
            #[cfg(unix)]
            mount_point: !link && dir_dev.is_some() && dir_dev != device(&meta),
            #[cfg(windows)]
            mount_point: drive,
            has_children: None,
        });
    }
    out.sort_by(|a, b| {
        natural_cmp(&a.name, &b.name).then_with(|| {
            a.path
                .as_os_str()
                .as_encoded_bytes()
                .cmp(b.path.as_os_str().as_encoded_bytes())
        })
    });
    Ok(out)
}

/// Stop looking for a subfolder after this many entries and assume there is one.
const PROBE_LIMIT: usize = 5_000;

/// Whether `dir` has a subfolder the tree would show under `opts` (for its chevron). An
/// unreadable folder has none; a huge one is assumed to have some after [`PROBE_LIMIT`], and so
/// is one that is online only, which opening downloads, and a link on Windows.
pub fn has_subfolders(dir: &Path, opts: &ListOptions) -> bool {
    let _local = crate::cloud::no_downloads();
    if crate::cloud::online_only(dir) {
        return true;
    }
    // Looking into a link could reach another computer.
    #[cfg(windows)]
    if std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink())
        && !crate::fs::leads_to_a_drive(dir)
    {
        return true;
    }
    let Ok(items) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut listed = None;
    for (i, item) in items.enumerate() {
        if i >= PROBE_LIMIT {
            return true;
        }
        let Ok(item) = item else { continue };
        let Ok(kind) = item.file_type() else { continue };
        #[cfg(unix)]
        let is_dir = kind.is_dir()
            || (kind.is_symlink() && std::fs::metadata(item.path()).is_ok_and(|m| m.is_dir()));
        #[cfg(windows)]
        let is_dir = kind.is_dir() || std::os::windows::fs::FileTypeExt::is_symlink_dir(&kind);
        if !is_dir {
            continue;
        }
        let name = item.file_name();
        let name = name.to_string_lossy();
        let listed = listed.get_or_insert_with(|| crate::fs::hidden_names(dir, opts));
        let hidden = opts.rules.is_hidden(&name, listed);
        if opts.shown(&name, true, hidden) {
            return true;
        }
    }
    false
}

/// A path's name for a row (the root's label for a root).
pub fn display_name(path: &Path) -> String {
    path.file_name()
        .map(OsStr::to_string_lossy)
        .map(|n| n.into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::hidden::{HiddenFolders, HiddenPrefs, HiddenRules};
    use std::sync::Arc;

    fn mkdirs(root: &Path, dirs: &[&str]) {
        for d in dirs {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
    }

    fn opts(show_hidden: bool) -> ListOptions {
        ListOptions {
            show_hidden,
            rules: Arc::default(),
        }
    }

    fn names(folders: &[Subfolder]) -> Vec<&str> {
        folders.iter().map(|f| f.name.as_str()).collect()
    }

    fn labels(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.label))
            .collect()
    }

    /// List every expanded folder the tree asks for, as the UI does.
    fn load_all(tree: &mut FolderTree, location: &Path, show_hidden: bool) {
        loop {
            let loads = tree.take_loads(location);
            if loads.is_empty() {
                return;
            }
            for dir in loads {
                tree.set_listed(&dir, list_subfolders(&dir, &opts(show_hidden)));
                let probed: Vec<(PathBuf, bool)> = tree
                    .unprobed(&dir)
                    .into_iter()
                    .map(|p| {
                        let has = has_subfolders(&p, &opts(show_hidden));
                        (p, has)
                    })
                    .collect();
                tree.set_probed(&dir, &probed);
            }
        }
    }

    #[test]
    fn subfolders_only_in_natural_order_with_hidden_rules() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        mkdirs(r, &["b10", "b2", "A", ".cache", "secret", "node_modules"]);
        std::fs::write(r.join("file.txt"), "x").unwrap();
        std::fs::write(r.join(".hidden"), "secret\n").unwrap();
        std::os::unix::fs::symlink(r.join("A"), r.join("to-a")).unwrap();
        std::os::unix::fs::symlink(r.join("file.txt"), r.join("to-file")).unwrap();

        let shown = list_subfolders(r, &opts(false)).unwrap();
        assert_eq!(names(&shown), ["A", "b2", "b10", "node_modules", "to-a"]);
        assert!(shown[4].link && !shown[0].link);

        let all = list_subfolders(r, &opts(true)).unwrap();
        assert_eq!(
            names(&all),
            [".cache", "A", "b2", "b10", "node_modules", "secret", "to-a"]
        );
        assert!(all[0].hidden && all[5].hidden && !all[1].hidden);

        // hidden_folders = "hide" keeps dot-folders out even with hidden items shown, and a
        // pattern hides node_modules.
        let rules = HiddenRules::new(&HiddenPrefs {
            folders: HiddenFolders::Hide,
            patterns: vec!["node_*".into()],
            ..HiddenPrefs::default()
        });
        let strict = ListOptions {
            show_hidden: true,
            rules: Arc::new(rules),
        };
        let some = list_subfolders(r, &strict).unwrap();
        assert_eq!(
            names(&some),
            ["A", "b2", "b10", "node_modules", "secret", "to-a"]
        );
        assert!(some[3].hidden);
        assert!(list_subfolders(&r.join("nope"), &opts(false)).is_err());
    }

    #[test]
    fn probing_for_subfolders_follows_the_rules() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        mkdirs(r, &["full/sub", "files", "dots/.git", "linked"]);
        std::fs::write(r.join("files/a"), "x").unwrap();
        std::os::unix::fs::symlink(r.join("full"), r.join("linked/to-full")).unwrap();
        assert!(has_subfolders(&r.join("full"), &opts(false)));
        assert!(!has_subfolders(&r.join("files"), &opts(false)));
        assert!(!has_subfolders(&r.join("dots"), &opts(false)));
        assert!(has_subfolders(&r.join("dots"), &opts(true)));
        assert!(has_subfolders(&r.join("linked"), &opts(false)));
        assert!(!has_subfolders(&r.join("gone"), &opts(false)));
    }

    #[test]
    fn reveal_expands_the_way_down_and_rows_follow() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        mkdirs(&home, &["Docs/Work/2026", "Music", "empty", ".config/kde"]);
        let mut tree = FolderTree::new(home.clone());
        assert_eq!(tree.roots().len(), 2);

        // Before anything is listed, Home is expanded and waiting.
        let rows = tree.rows(&home);
        assert_eq!(labels(&rows), ["Home", "  Loading…", "Root"]);
        assert_eq!(rows[1].kind, RowKind::Loading);

        let here = home.join("Docs/Work");
        tree.reveal(&here);
        load_all(&mut tree, &here, false);
        let rows = tree.rows(&here);
        assert_eq!(
            labels(&rows),
            ["Home", "  Docs", "    Work", "  empty", "  Music", "Root"]
        );
        // Work (the current folder) isn't expanded, but has a chevron; empty has none.
        assert!(rows[2].expandable && !rows[2].expanded);
        assert!(!rows[3].expandable);
        assert!(rows[1].expanded && rows[0].expanded);
        assert!(!rows[5].expanded, "Root stays closed for a folder in Home");

        // Collapsing hides the branch; expanding lists it again.
        assert!(!tree.toggle(&home.join("Docs")));
        assert_eq!(
            labels(&tree.rows(&here)),
            ["Home", "  Docs", "  empty", "  Music", "Root"]
        );
        assert!(tree.toggle(&home.join("Docs")));
        assert_eq!(tree.take_loads(&here), vec![home.join("Docs")]);
        assert!(tree.take_loads(&here).is_empty(), "already loading");
        assert_eq!(
            labels(&tree.rows(&here)),
            ["Home", "  Docs", "    Work", "  empty", "  Music", "Root"],
            "the old listing shows while the new one loads"
        );
    }

    #[test]
    fn a_hidden_folder_on_the_way_down_is_listed() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        mkdirs(&home, &["Docs", ".config/kde/plasma"]);
        let mut tree = FolderTree::new(home.clone());
        let here = home.join(".config/kde");
        tree.reveal(&here);
        load_all(&mut tree, &here, false);
        let rows = tree.rows(&here);
        assert_eq!(
            labels(&rows),
            ["Home", "  .config", "    kde", "  Docs", "Root"]
        );
        assert!(rows[1].hidden && rows[1].expanded);
        // Away from it, it's gone again.
        let rows = tree.rows(&home.join("Docs"));
        assert_eq!(labels(&rows), ["Home", "  Docs", "Root"]);
    }

    #[test]
    fn folders_outside_home_open_under_root() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        mkdirs(&home, &["a"]);
        let mut tree = FolderTree::new(home.clone());
        assert_eq!(tree.root_for(&home.join("a")).unwrap().label, "Home");
        assert_eq!(
            tree.root_for(Path::new("/usr/share")).unwrap().label,
            "Root"
        );
        tree.reveal(Path::new("/usr/share"));
        assert!(tree.is_expanded(Path::new("/")) && tree.is_expanded(Path::new("/usr")));
        assert!(!tree.is_expanded(Path::new("/usr/share")));
        let only_root = FolderTree::new(PathBuf::from("/"));
        assert_eq!(only_root.roots().len(), 1);
    }

    #[test]
    fn changes_relist_without_losing_what_was_probed() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        mkdirs(&home, &["a/x", "b"]);
        let mut tree = FolderTree::new(home.clone());
        load_all(&mut tree, &home, false);
        assert_eq!(labels(&tree.rows(&home)), ["Home", "  a", "  b", "Root"]);
        assert!(tree.take_loads(&home).is_empty());

        mkdirs(&home, &["c"]);
        tree.invalidate(&home);
        assert_eq!(tree.take_loads(&home), vec![home.clone()]);
        tree.set_listed(&home, list_subfolders(&home, &opts(false)));
        let rows = tree.rows(&home);
        assert_eq!(labels(&rows), ["Home", "  a", "  b", "  c", "Root"]);
        assert!(
            rows[1].expandable && !rows[2].expandable,
            "a's and b's probes kept"
        );
        assert!(rows[3].expandable, "c isn't probed yet");
        assert_eq!(tree.unprobed(&home), vec![home.join("c")]);

        // An unreadable folder shows no subfolders and no chevron.
        tree.set_listed(&home, Err(io::Error::other("gone")));
        let rows = tree.rows(&home);
        assert_eq!(labels(&rows), ["Home", "Root"]);
        assert!(!rows[0].expandable);
    }

    #[test]
    fn keys_move_through_the_visible_rows() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        mkdirs(&home, &["Docs/Work/2026", "Music", "empty"]);
        let mut tree = FolderTree::new(home.clone());
        let here = home.join("Docs/Work");
        tree.reveal(&here);
        load_all(&mut tree, &here, false);
        // Home, Docs, Work, empty, Music, Root
        let rows = tree.rows(&here);
        let mv = |at: &Path, key| key_move(&rows, at, key);
        let to = |p: &Path| TreeMove::To(p.to_path_buf());
        assert_eq!(mv(&here, TreeKey::Down), to(&home.join("empty")));
        assert_eq!(mv(&here, TreeKey::Up), to(&home.join("Docs")));
        assert_eq!(mv(&home, TreeKey::Up), TreeMove::Stay, "no wrapping");
        assert_eq!(mv(&here, TreeKey::First), to(&home));
        assert_eq!(mv(&here, TreeKey::Last), to(Path::new("/")));
        assert_eq!(mv(&here, TreeKey::PageDown(10)), to(Path::new("/")));
        assert_eq!(mv(&here, TreeKey::PageUp(2)), to(&home));
        // Right opens a closed folder, then steps into it; Left closes, then steps out.
        assert_eq!(mv(&here, TreeKey::Right), TreeMove::Expand(here.clone()));
        assert_eq!(mv(&home.join("Docs"), TreeKey::Right), to(&here));
        assert_eq!(mv(&home.join("empty"), TreeKey::Right), TreeMove::Stay);
        assert_eq!(
            mv(&home.join("Docs"), TreeKey::Left),
            TreeMove::Collapse(home.join("Docs"))
        );
        assert_eq!(mv(&here, TreeKey::Left), to(&home.join("Docs")));
        assert_eq!(mv(&home, TreeKey::Left), TreeMove::Collapse(home.clone()));
        assert_eq!(mv(Path::new("/"), TreeKey::Left), TreeMove::Stay);
        // A folder inside a collapsed branch moves from its visible ancestor.
        assert_eq!(
            mv(&here.join("2026"), TreeKey::Down),
            to(&home.join("empty"))
        );

        // A branch still loading: Right on it stays, Down skips "Loading…".
        tree.toggle(&here);
        let rows = tree.rows(&here);
        assert_eq!(rows[3].kind, RowKind::Loading);
        assert_eq!(key_move(&rows, &here, TreeKey::Right), TreeMove::Stay);
        assert_eq!(
            key_move(&rows, &here, TreeKey::Down),
            to(&home.join("empty"))
        );
        assert_eq!(key_move(&[], &here, TreeKey::Down), TreeMove::Stay);
    }

    #[test]
    fn sidebar_mode_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("state/sidebar");
        assert_eq!(SidebarMode::load(&file), SidebarMode::Places);
        SidebarMode::Folders.save(&file).unwrap();
        assert_eq!(SidebarMode::load(&file), SidebarMode::Folders);
        std::fs::write(&file, "bogus").unwrap();
        assert_eq!(SidebarMode::load(&file), SidebarMode::Places);
        assert_eq!(SidebarMode::Places.toggled(), SidebarMode::Folders);
    }
}

#[cfg(test)]
mod drive_tests {
    use super::*;

    #[test]
    fn drives_come_and_go_after_home() {
        let home = PathBuf::from("/media/a/home");
        let mut tree = FolderTree::new(home.clone());
        let drive = |path: &str| Root {
            path: path.into(),
            label: path.to_uppercase(),
            icon: "drive",
        };
        assert!(tree.set_drives(vec![drive("/media/a"), drive("/media/b")]));
        assert!(!tree.set_drives(vec![drive("/media/a"), drive("/media/b")]));
        let labels: Vec<_> = tree
            .roots()
            .iter()
            .map(|root| root.label.as_str())
            .collect();
        assert_eq!(labels, ["Home", "/MEDIA/A", "/MEDIA/B"]);
        tree.reveal(Path::new("/media/b/x/y"));
        tree.reveal(Path::new("/media/a/x/y"));
        assert!(tree.set_drives(vec![drive("/media/a")]));
        assert!(!tree.is_expanded(Path::new("/media/b")));
        assert!(!tree.is_expanded(Path::new("/media/b/x")));
        assert!(tree.is_expanded(Path::new("/media/a/x")) && tree.is_expanded(&home));
        assert_eq!(tree.root_for(Path::new("/media/b/x")), None);
    }
}
