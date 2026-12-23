//! What the disk usage view shows, built from a [`Tree`] (plan-ncdu.md §5–6): the map's tiles
//! and cushion image, the list's rows (folders or the largest files), and the legend. Built on the scan's thread while it runs (it owns the tree
//! then), and on a background task from the finished `Arc<Tree>` after.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use gpui::RenderImage;
use xx_du::treemap::{Layout, LayoutOptions, MapPalette, Rect, Style, dim, layout, render};
use xx_du::{Class, NodeId, Progress, ROOT, ScanOptions, SizeMode, Tree, devclean};

/// How tiles are coloured (§5.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scheme {
    #[default]
    Type,
    /// Newest to oldest on one ramp.
    Age,
}

/// What the list shows (§6.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListTab {
    #[default]
    Folders,
    /// The 1000 largest files under the zoom root, flattened.
    Largest,
    /// Build output and caches under the zoom root (developer clean-up).
    Clean,
}

/// What the folder list is sorted by (ncdu's `s`, `n`, `C` and `M`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Size,
    Name,
    Items,
    /// By the newest thing inside, for a folder.
    Modified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListSort {
    pub by: SortBy,
    pub descending: bool,
}

impl Default for ListSort {
    fn default() -> Self {
        Self {
            by: SortBy::Size,
            descending: true,
        }
    }
}

impl ListSort {
    /// After asking for `by`: the other way round if it was that already, else names from A
    /// and the rest from the largest or newest.
    pub fn clicked(self, by: SortBy) -> Self {
        Self {
            by,
            descending: if self.by == by {
                !self.descending
            } else {
                by != SortBy::Name
            },
        }
    }
}

/// An arrow key on the map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// What the view wants built: the zoom root, the map's size, the size mode, colours, the
/// list's expanded folders and tab, and the legend's state. Shared with the scan thread.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub zoom: PathBuf,
    /// The map in logical pixels, and device pixels per logical one.
    pub size: (f32, f32),
    pub scale: f32,
    pub mode: SizeMode,
    pub expanded: BTreeSet<PathBuf>,
    pub palette: MapPalette,
    /// Cushion shading; off in high contrast (flat, §5.4).
    pub cushions: bool,
    /// Folder names on header strips (`[diskusage] labels`).
    pub labels: bool,
    /// Pixels; smaller items merge into their folder (`[diskusage] min_tile`).
    pub min_tile: u32,
    pub scheme: Scheme,
    /// The legend row under the pointer: other classes are dimmed while it's there.
    pub highlight: Option<Class>,
    /// A legend row clicked: other classes stay dimmed until it's clicked again.
    pub filter: Option<Class>,
    pub list: ListTab,
    /// The Folders list's order.
    pub sort: ListSort,
    /// Leave hidden items out of the Folders list (ncdu's `e`).
    pub no_hidden: bool,
    /// The legend row whose top extensions are listed.
    pub legend_open: Option<Class>,
}

impl Request {
    pub fn new(zoom: PathBuf, palette: MapPalette, cushions: bool) -> Self {
        Self {
            zoom,
            size: (0.0, 0.0),
            scale: 1.0,
            mode: SizeMode::Allocated,
            expanded: BTreeSet::new(),
            palette,
            cushions,
            labels: true,
            min_tile: 4,
            scheme: Scheme::Type,
            highlight: None,
            filter: None,
            list: ListTab::Folders,
            sort: ListSort::default(),
            no_hidden: false,
            legend_open: None,
        }
    }
}

/// A row of the legend (§6.2): a class's share of the zoom root.
#[derive(Clone, Debug)]
pub struct LegendRow {
    pub class: Class,
    pub size: u64,
    pub files: u64,
    /// Its largest extensions (`mkv`, size, files), for the open row only.
    pub extensions: Vec<(String, u64, u64)>,
}

/// A tile as the view needs it: geometry, and enough to name it without the tree.
#[derive(Clone, Debug)]
pub struct TileView {
    pub rect: Rect,
    pub depth: u16,
    pub is_dir: bool,
    pub class: Class,
    /// The parent tile's index (`u32::MAX` for the root tile).
    pub parent: u32,
    pub name: OsString,
    pub size: u64,
    pub items: u64,
    /// A folder with a header strip: the UI writes its name there.
    pub header: bool,
}

/// A row of the list: the zoom root's children, and the children of expanded folders below.
#[derive(Clone, Debug)]
pub struct Row {
    pub depth: u16,
    pub path: PathBuf,
    pub name: OsString,
    pub size: u64,
    pub items: u64,
    /// The newest time inside, when the list is sorted by it.
    pub modified: Option<SystemTime>,
    pub is_dir: bool,
    pub expanded: bool,
    pub class: Class,
    /// Share of its parent's size, 0–1 (in Largest files: of the zoom root).
    pub of_parent: f32,
    /// Largest files: the folder it's in, relative to the zoom root. Clean up: what it is,
    /// and when its project was last touched.
    pub detail: Option<String>,
    /// Clean up: what acting on the row takes.
    pub cleanup: Option<Cleanup>,
}

/// A Clean up row: the folders it stands for (several for `__pycache__`), and its project's
/// own clean command when that's installed.
#[derive(Clone, Debug)]
pub struct Cleanup {
    pub what: devclean::What,
    pub folders: Vec<PathBuf>,
    pub command: Option<devclean::CleanCommand>,
}

/// Rows past this are left out of one folder's listing (the map still shows the size).
const MAX_ROWS: usize = 20_000;

pub struct Snapshot {
    pub request: Request,
    /// The zoom root actually shown (the requested one, or the scan root if it's gone).
    pub zoom: PathBuf,
    pub zoom_size: u64,
    pub tiles: Vec<TileView>,
    pub layout: Layout,
    pub image: Option<Arc<RenderImage>>,
    pub rows: Vec<Row>,
    pub legend: Vec<LegendRow>,
    /// The oldest and newest drawn file times (the age key's ends), seconds since the epoch.
    pub ages: Option<(i64, i64)>,
}

impl Snapshot {
    /// The full path of tile `i`.
    pub fn tile_path(&self, mut i: usize) -> PathBuf {
        let mut names = Vec::new();
        while let Some(t) = self.tiles.get(i) {
            if t.parent == u32::MAX {
                break;
            }
            names.push(t.name.clone());
            i = t.parent as usize;
        }
        let mut path = self.zoom.clone();
        for n in names.into_iter().rev() {
            path.push(n);
        }
        path
    }

    /// The deepest tile at or above `path` (an item too small to draw shows in its folder).
    pub fn tile_for(&self, path: &Path) -> Option<usize> {
        let rest = path.strip_prefix(&self.zoom).ok()?;
        let mut cur = 0usize;
        'down: for comp in rest.components() {
            for (i, t) in self.tiles.iter().enumerate().skip(cur + 1) {
                if t.parent as usize == cur && t.name.as_os_str() == comp.as_os_str() {
                    cur = i;
                    continue 'down;
                }
            }
            break;
        }
        (!self.tiles.is_empty()).then_some(cur)
    }

    /// The tile an arrow key goes to from tile `from`: the nearest one that way at the same
    /// depth, or less deep where nothing is drawn inside it. The largest one to start with.
    pub fn tile_towards(&self, from: Option<usize>, to: Direction) -> Option<usize> {
        let Some((from, tile)) = from
            .filter(|&i| i > 0)
            .and_then(|i| Some((i, self.tiles.get(i)?)))
        else {
            // The first one after the zoom root's own.
            return (self.tiles.len() > 1).then_some(1);
        };
        let mut holds = vec![false; self.tiles.len()];
        for t in &self.tiles {
            if let Some(parent) = holds.get_mut(t.parent as usize) {
                *parent = true;
            }
        }
        // As if every arrow were Right: `along` is where a tile begins and ends that way, and
        // `across` the same for the other axis.
        let along = |r: &Rect| match to {
            Direction::Right => (r.x, r.x + r.w),
            Direction::Left => (-(r.x + r.w), -r.x),
            Direction::Down => (r.y, r.y + r.h),
            Direction::Up => (-(r.y + r.h), -r.y),
        };
        let across = |r: &Rect| match to {
            Direction::Right | Direction::Left => (r.y, r.y + r.h),
            Direction::Down | Direction::Up => (r.x, r.x + r.w),
        };
        let end = along(&tile.rect).1;
        let (low, high) = across(&tile.rect);
        let middle = (low + high) / 2.;
        let distance = |t: &TileView| {
            let (low, high) = across(&t.rect);
            let aside = (low - middle).max(middle - high).max(0.);
            along(&t.rect).0 - end + 2. * aside
        };
        self.tiles
            .iter()
            .enumerate()
            .skip(1)
            .filter(|&(i, t)| {
                i != from
                    && (t.depth == tile.depth || t.depth < tile.depth && !holds[i])
                    && along(&t.rect).0 >= end - 0.5
            })
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
            .map(|(i, _)| i)
    }
}

/// Build what `req` asks for from `tree`.
pub fn build(tree: &Tree, req: &Request) -> Snapshot {
    let zoom = tree
        .find(&req.zoom)
        .filter(|&n| tree.is_dir(n))
        .unwrap_or(ROOT);
    let zoom_path = tree.path(zoom);
    let (w, h) = (
        f64::from(req.size.0.max(1.0)),
        f64::from(req.size.1.max(1.0)),
    );
    let l = layout(
        tree,
        zoom,
        Rect::new(0.0, 0.0, w, h),
        req.mode,
        &LayoutOptions {
            min_area: f64::from(req.min_tile.max(1)).powi(2),
            header_h: if req.labels { 18.0 } else { 0.0 },
            ..LayoutOptions::default()
        },
    );
    let mut index: HashMap<NodeId, u32> = HashMap::with_capacity(l.tiles.len());
    let tiles = l
        .tiles
        .iter()
        .enumerate()
        .map(|(i, t)| {
            index.insert(t.node, i as u32);
            TileView {
                rect: t.rect,
                depth: t.depth,
                is_dir: t.is_dir,
                class: t.class,
                parent: if i == 0 {
                    u32::MAX
                } else {
                    tree.parent(t.node)
                        .and_then(|p| index.get(&p).copied())
                        .unwrap_or(0)
                },
                name: OsString::from(std::ffi::OsStr::from_bytes(tree.name(t.node))),
                size: tree.size(t.node, req.mode),
                items: tree.items(t.node),
                header: t.header,
            }
        })
        .collect();
    let colours = colours(&l, req);
    let style = Style {
        cushions: req.cushions,
        palette: req.palette,
    };
    let scale = f64::from(req.scale.max(0.5));
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    let image = (pw > 0 && ph > 0)
        .then(|| {
            render(
                &l,
                &colours,
                &style,
                pw as usize,
                ph as usize,
                scale,
                threads,
            )
        })
        .and_then(|buf| image::RgbaImage::from_raw(pw, ph, buf))
        .map(|img| Arc::new(RenderImage::new(vec![image::Frame::new(img)])));
    let zoom_size = tree.size(zoom, req.mode);
    let ages = {
        let files = l.tiles.iter().filter(|t| !t.is_dir && t.mtime > 0);
        files
            .clone()
            .map(|t| t.mtime)
            .min()
            .zip(files.map(|t| t.mtime).max())
    };
    let mut rows = Vec::new();
    match req.list {
        ListTab::Folders => add_rows(tree, zoom, &zoom_path, 0, req, &mut rows),
        ListTab::Largest => {
            for f in tree.largest_files(zoom, 1000, req.mode) {
                let path = tree.path(f);
                let size = tree.size(f, req.mode);
                rows.push(Row {
                    depth: 0,
                    detail: path
                        .parent()
                        .and_then(|p| p.strip_prefix(&zoom_path).ok())
                        .map(|p| p.display().to_string())
                        .filter(|p| !p.is_empty()),
                    name: OsString::from(std::ffi::OsStr::from_bytes(tree.name(f))),
                    path,
                    size,
                    items: 0,
                    modified: None,
                    is_dir: false,
                    expanded: false,
                    class: tree.class(f),
                    of_parent: size as f32 / zoom_size.max(1) as f32,
                    cleanup: None,
                });
            }
        }
        ListTab::Clean => clean_rows(tree, zoom, &zoom_path, zoom_size, req.mode, &mut rows),
    }
    Snapshot {
        request: req.clone(),
        zoom: zoom_path,
        zoom_size,
        tiles,
        layout: l,
        image,
        ages,
        rows,
        legend: legend(tree, zoom, req),
    }
}

/// Each tile's colour: by class or by age, dimmed outside the legend's highlighted or
/// filtered class.
fn colours(l: &Layout, req: &Request) -> Vec<[u8; 3]> {
    let p = &req.palette;
    // Age: a file's rank among the drawn files' times, so a few ancient files don't flatten
    // the rest into one colour.
    let mut times: Vec<i64> = l
        .tiles
        .iter()
        .filter(|t| !t.is_dir && t.mtime > 0)
        .map(|t| t.mtime)
        .collect();
    times.sort_unstable();
    // Files with the same time share the middle of their run (all equal: the ramp's middle).
    let rank = |m: i64| {
        if times.len() < 2 {
            return 0.5;
        }
        let lo = times.partition_point(|&t| t < m);
        let hi = times.partition_point(|&t| t <= m).max(lo + 1) - 1;
        (lo + hi) as f32 / 2. / (times.len() - 1) as f32
    };
    let only = req.highlight.or(req.filter);
    l.tiles
        .iter()
        .map(|t| {
            let base = if t.is_dir {
                p.folder
            } else {
                match req.scheme {
                    Scheme::Type => p.class(t.class),
                    Scheme::Age => p.age(rank(t.mtime)),
                }
            };
            match only {
                Some(c) if t.is_dir || t.class != c => dim(base, p.background),
                _ => base,
            }
        })
        .collect()
}

/// The legend (§6.2): every class with a share of the zoom root, largest first, and the open
/// row's top extensions.
fn legend(tree: &Tree, zoom: NodeId, req: &Request) -> Vec<LegendRow> {
    let totals = tree.class_totals(zoom, req.mode);
    let mut rows: Vec<LegendRow> = Class::ALL
        .iter()
        .map(|&class| LegendRow {
            class,
            size: totals[class as usize].0,
            files: totals[class as usize].1,
            extensions: Vec::new(),
        })
        .filter(|r| r.files > 0)
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.size));
    if let Some(open) = req.legend_open
        && let Some(row) = rows.iter_mut().find(|r| r.class == open)
    {
        let mut by_ext: HashMap<Vec<u8>, (u64, u64)> = HashMap::new();
        let mut stack = vec![zoom];
        while let Some(n) = stack.pop() {
            for c in tree.children(n) {
                if tree.is_dir(c) {
                    stack.push(c);
                } else if tree.class(c) == open {
                    let name = tree.name(c);
                    let ext = name
                        .iter()
                        .rposition(|&b| b == b'.')
                        .filter(|&i| i > 0)
                        .map(|i| name[i + 1..].to_ascii_lowercase())
                        .unwrap_or_default();
                    let e = by_ext.entry(ext).or_default();
                    e.0 += tree.size(c, req.mode);
                    e.1 += 1;
                }
            }
        }
        let mut exts: Vec<_> = by_ext
            .into_iter()
            .map(|(e, (s, n))| (String::from_utf8_lossy(&e).into_owned(), s, n))
            .collect();
        exts.sort_by_key(|a| std::cmp::Reverse(a.1));
        exts.truncate(6);
        row.extensions = exts;
    }
    rows
}

fn add_rows(
    tree: &Tree,
    node: NodeId,
    path: &Path,
    depth: u16,
    req: &Request,
    rows: &mut Vec<Row>,
) {
    let parent_size = tree.size(node, req.mode).max(1) as f32;
    // Largest first, so that equal ones stay in that order.
    let mut children: Vec<(NodeId, Option<SystemTime>)> = tree
        .sorted_children(node, req.mode)
        .into_iter()
        .filter(|&c| !req.no_hidden || !tree.name(c).starts_with(b"."))
        .map(|c| {
            let modified = (req.sort.by == SortBy::Modified).then(|| tree.newest(c));
            (c, modified.flatten())
        })
        .collect();
    match req.sort.by {
        SortBy::Size => {}
        SortBy::Name => children.sort_by_cached_key(|&(c, _)| {
            let name = String::from_utf8_lossy(tree.name(c)).to_lowercase();
            (
                std::cmp::Reverse(name),
                std::cmp::Reverse(tree.name(c).to_vec()),
            )
        }),
        SortBy::Items => children.sort_by_key(|&(c, _)| std::cmp::Reverse(tree.items(c))),
        SortBy::Modified => children.sort_by_key(|&(_, time)| std::cmp::Reverse(time)),
    }
    if !req.sort.descending {
        children.reverse();
    }
    for (c, modified) in children.into_iter().take(MAX_ROWS) {
        let name = OsString::from(std::ffi::OsStr::from_bytes(tree.name(c)));
        let child = path.join(&name);
        let is_dir = tree.is_dir(c);
        let expanded = is_dir && req.expanded.contains(&child);
        let size = tree.size(c, req.mode);
        rows.push(Row {
            depth,
            path: child.clone(),
            name,
            size,
            items: tree.items(c),
            modified,
            is_dir,
            expanded,
            class: tree.class(c),
            of_parent: size as f32 / parent_size,
            detail: None,
            cleanup: None,
        });
        if expanded {
            add_rows(tree, c, &child, depth + 1, req, rows);
        }
    }
}

/// Clean up's rows: each project's build output (named by the project's path under the zoom
/// root) and each shared cache, largest first.
fn clean_rows(
    tree: &Tree,
    zoom: NodeId,
    zoom_path: &Path,
    zoom_size: u64,
    mode: SizeMode,
    rows: &mut Vec<Row>,
) {
    for item in devclean::find(tree, zoom, mode) {
        let folders: Vec<PathBuf> = item.folders.iter().map(|&f| tree.path(f)).collect();
        let command =
            devclean::CleanCommand::for_item(tree, &item).filter(|c| c.resolve().is_some());
        let when = item.touched.map(super::ago);
        let (name, detail) = match item.project.map(|p| tree.path(p)) {
            Some(project) => {
                let name = match project.strip_prefix(zoom_path) {
                    Ok(rel) if !rel.as_os_str().is_empty() => rel.as_os_str().to_owned(),
                    _ => OsString::from(super::display_name(&project)),
                };
                let inside = match folders.as_slice() {
                    [one] => one.strip_prefix(&project).map_or_else(
                        |_| one.display().to_string(),
                        |r| format!("{}/", r.display()),
                    ),
                    many => format!("{} folders", many.len()),
                };
                let mut detail = format!("{} · {inside}", item.what.label());
                if let Some(when) = when {
                    detail.push_str(&format!(" · touched {when}"));
                }
                (name, detail)
            }
            None => {
                let mut detail = match folders.as_slice() {
                    [one] => crate::shell::tilde(one),
                    many if item.what == devclean::What::OldDiskImages => {
                        format!("{} files", many.len())
                    }
                    many => format!("{} folders", many.len()),
                };
                if let Some(when) = when {
                    detail.push_str(&format!(" · written {when}"));
                }
                // MAC-D9: say what doesn't come back by itself.
                if !item.what.rebuilt() {
                    detail.push_str(" · can't be rebuilt");
                }
                (OsString::from(item.what.label()), detail)
            }
        };
        rows.push(Row {
            depth: 0,
            path: folders[0].clone(),
            name,
            size: item.size,
            items: item.items,
            modified: None,
            is_dir: true,
            expanded: false,
            class: Class::Build,
            of_parent: item.size as f32 / zoom_size.max(1) as f32,
            detail: Some(detail),
            cleanup: Some(Cleanup {
                what: item.what,
                folders,
                command,
            }),
        });
    }
}

/// What the scan thread sends.
pub enum Update {
    /// About every 250 ms: totals, and a snapshot when the map's size is known.
    Progress(Progress, Option<Box<Snapshot>>),
    /// The scan ended (finished or cancelled).
    Done(Arc<Tree>, Progress),
}

/// Scan `root` on a thread of its own, sending [`Update`]s. Snapshots are built from the live
/// tree as `request` asks; set `dirty` to have the next one built at once.
pub fn spawn_scan(
    root: PathBuf,
    opts: ScanOptions,
    cancel: Arc<AtomicBool>,
    request: Arc<Mutex<Request>>,
    dirty: Arc<AtomicBool>,
    tx: async_channel::Sender<Update>,
) {
    std::thread::Builder::new()
        .name("xxplorer-du-scan".into())
        .spawn(move || {
            let mut last: Option<Instant> = None;
            let mut final_progress = Progress::default();
            let tree = xx_du::scan_path(&root, &opts, &cancel, |tree, progress| {
                final_progress = progress.clone();
                // First publish fast (the map should fill in within 100 ms), then every
                // 250 ms (§5.6), or at once when the view changed what it wants.
                let due = last.is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
                    || dirty.swap(false, Ordering::AcqRel);
                if !due || progress.done {
                    return;
                }
                last = Some(Instant::now());
                let req = request.lock().unwrap().clone();
                let snap =
                    (req.size.0 > 0.0 && req.size.1 > 0.0).then(|| Box::new(build(tree, &req)));
                let _ = tx.send_blocking(Update::Progress(progress.clone(), snap));
            });
            final_progress.done = true;
            let _ = tx.send_blocking(Update::Done(Arc::new(tree), final_progress));
        })
        .expect("spawning the scan thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    /// The legend adds up and is largest first; Largest files is sorted; a legend filter dims
    /// every other class on the map, and Age colours by time.
    #[test]
    fn legend_largest_files_and_colours() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("v/film.mkv"), 900_000);
        write(&d.path().join("v/clip.mp4"), 300_000);
        write(&d.path().join("m/song.flac"), 500_000);
        write(&d.path().join("doc.pdf"), 100_000);
        let root = d.path().canonicalize().unwrap();
        let tree = xx_du::scan_path(
            &root,
            &ScanOptions::default(),
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let palette = MapPalette::new(true, [0, 0, 0]);
        let mut req = Request {
            size: (400.0, 300.0),
            mode: SizeMode::Apparent,
            legend_open: Some(Class::Video),
            ..Request::new(root.clone(), palette, true)
        };
        let snap = build(&tree, &req);
        let classes: Vec<_> = snap.legend.iter().map(|r| r.class).collect();
        assert_eq!(classes, [Class::Video, Class::Audio, Class::Document]);
        assert_eq!(snap.legend[0].size, 1_200_000);
        assert_eq!(snap.legend[0].files, 2);
        let exts: Vec<_> = snap.legend[0]
            .extensions
            .iter()
            .map(|e| e.0.clone())
            .collect();
        assert_eq!(exts, ["mkv", "mp4"]);
        req.list = ListTab::Largest;
        let snap = build(&tree, &req);
        let names: Vec<_> = snap.rows.iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, ["film.mkv", "song.flac", "clip.mp4", "doc.pdf"]);
        assert_eq!(snap.rows[0].detail.as_deref(), Some("v"));
        // A filter: the video tiles keep their colour, the rest fade toward the background.
        req.filter = Some(Class::Video);
        let snap = build(&tree, &req);
        let cs = colours(&snap.layout, &req);
        for (t, c) in snap.layout.tiles.iter().zip(&cs) {
            if !t.is_dir && t.class == Class::Video {
                assert_eq!(*c, palette.class(Class::Video));
            } else if !t.is_dir {
                assert_eq!(*c, dim(palette.class(t.class), palette.background));
            }
        }
        // Age: every file gets a colour from the ramp.
        req.filter = None;
        req.scheme = Scheme::Age;
        let cs = colours(&snap.layout, &req);
        let ramp: Vec<_> = (0..=100).map(|i| palette.age(i as f32 / 100.)).collect();
        for (t, c) in snap.layout.tiles.iter().zip(&cs) {
            if !t.is_dir {
                assert!(
                    ramp.iter()
                        .any(|r| r.iter().zip(c).all(|(a, b)| a.abs_diff(*b) <= 2))
                );
            }
        }
    }

    #[test]
    fn rows_tiles_and_paths_agree() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("big/a.bin"), 400_000);
        write(&d.path().join("big/inner/b.bin"), 200_000);
        write(&d.path().join("small.txt"), 10_000);
        let root = d.path().canonicalize().unwrap();
        let tree = xx_du::scan_path(
            &root,
            &ScanOptions::default(),
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let mut req = Request {
            size: (400.0, 300.0),
            mode: SizeMode::Apparent,
            ..Request::new(root.clone(), MapPalette::new(true, [0, 0, 0]), true)
        };
        let snap = build(&tree, &req);
        assert_eq!(snap.zoom, root);
        // Rows: the root's children, biggest first; nothing expanded.
        let names: Vec<_> = snap.rows.iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, ["big", "small.txt"]);
        assert!(snap.rows[0].of_parent > 0.9);
        // Every tile's path resolves back to its tile.
        for i in 0..snap.tiles.len() {
            let p = snap.tile_path(i);
            assert_eq!(snap.tile_for(&p), Some(i), "{}", p.display());
        }
        // An item too small to draw maps to the deepest tile above it.
        let deep = root.join("big/inner/b.bin/nonexistent");
        assert!(snap.tile_for(&deep).is_some());
        // Expanding "big" lists its children under it; zooming into it re-roots both.
        req.expanded.insert(root.join("big"));
        let snap = build(&tree, &req);
        let rows: Vec<_> = snap
            .rows
            .iter()
            .map(|r| (r.depth, r.name.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                (0, "big".into()),
                (1, "a.bin".into()),
                (1, "inner".into()),
                (0, "small.txt".into())
            ]
        );
        req.zoom = root.join("big");
        let snap = build(&tree, &req);
        assert_eq!(snap.zoom, root.join("big"));
        assert_eq!(snap.tile_path(0), root.join("big"));
        // A zoom root that isn't there (deleted, or a file) falls back to the scan root.
        req.zoom = root.join("small.txt");
        assert_eq!(build(&tree, &req).zoom, root);
    }

    /// Clean up lists each project's build output by its path under the zoom root, one row
    /// for a project's scattered `__pycache__` folders, and acts on the row's folders.
    #[test]
    fn the_folder_list_sorts_as_asked() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("b.bin"), 90_000);
        write(&d.path().join("A/1"), 100);
        write(&d.path().join("A/2"), 100);
        write(&d.path().join(".hidden"), 40_000);
        let root = d.path().canonicalize().unwrap();
        let tree = xx_du::scan_path(
            &root,
            &ScanOptions::default(),
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let mut req = Request {
            size: (400.0, 300.0),
            mode: SizeMode::Apparent,
            ..Request::new(root, MapPalette::new(true, [0, 0, 0]), true)
        };
        let names = |req: &Request| -> Vec<String> {
            (build(&tree, req).rows.iter())
                .map(|r| r.name.to_string_lossy().into_owned())
                .collect()
        };
        // A folder's own size counts too, and differs between disks: only these two matter.
        let by_size = names(&req);
        let at = |list: &[String], name: &str| list.iter().position(|n| n == name).unwrap();
        assert!(at(&by_size, "b.bin") < at(&by_size, ".hidden"));
        req.sort = req.sort.clicked(SortBy::Size);
        let smallest_first = names(&req);
        assert!(at(&smallest_first, "b.bin") > at(&smallest_first, ".hidden"));
        req.sort = req.sort.clicked(SortBy::Name);
        assert_eq!(names(&req), [".hidden", "A", "b.bin"]);
        req.no_hidden = true;
        assert_eq!(names(&req), ["A", "b.bin"]);
        req.sort = req.sort.clicked(SortBy::Name);
        assert_eq!(names(&req), ["b.bin", "A"]);
        req.sort = req.sort.clicked(SortBy::Items);
        assert_eq!(names(&req)[0], "A");
        req.sort = req.sort.clicked(SortBy::Modified);
        assert!(build(&tree, &req).rows.iter().all(|r| r.modified.is_some()));
    }

    #[test]
    fn arrows_go_to_the_tile_beside() {
        // A folder with two files on the left; on the right a file over another.
        let tile = |x, y, w, h, depth, parent, name: &str| TileView {
            rect: Rect::new(x, y, w, h),
            depth,
            is_dir: name.starts_with("dir"),
            class: Class::Other,
            parent,
            name: name.into(),
            size: 1,
            items: 0,
            header: false,
        };
        let tiles = vec![
            tile(0., 0., 100., 100., 0, u32::MAX, "dir"),
            tile(0., 0., 60., 100., 1, 0, "dir-left"),
            tile(0., 0., 60., 50., 2, 1, "upper"),
            tile(0., 50., 60., 50., 2, 1, "lower"),
            tile(60., 0., 40., 30., 1, 0, "top"),
            tile(60., 30., 40., 70., 1, 0, "bottom"),
        ];
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let tree = xx_du::scan_path(
            &root,
            &ScanOptions::default(),
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let request = Request::new(root, MapPalette::new(true, [0, 0, 0]), true);
        let snap = Snapshot {
            tiles,
            ..build(&tree, &request)
        };
        let go = |from: Option<usize>, to| snap.tile_towards(from, to);
        use Direction::*;
        assert_eq!(go(None, Left), Some(1), "somewhere to start");
        assert_eq!(
            go(Some(1), Right),
            Some(5),
            "the one across from its middle"
        );
        assert_eq!(go(Some(5), Up), Some(4));
        assert_eq!(go(Some(5), Left), Some(1));
        assert_eq!(go(Some(4), Right), None);
        // Inside the folder, and out of it to a file beside it.
        assert_eq!(go(Some(2), Down), Some(3));
        assert_eq!(go(Some(2), Right), Some(4));
        assert_eq!(go(Some(3), Right), Some(5));
    }

    #[test]
    fn clean_up_rows() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("code/app/Cargo.toml"), 10);
        write(&d.path().join("code/app/src/main.rs"), 10);
        write(&d.path().join("code/app/target/debug/app"), 500_000);
        write(&d.path().join("code/py/setup.py"), 10);
        write(&d.path().join("code/py/a/__pycache__/x.pyc"), 20_000);
        write(&d.path().join("code/py/b/__pycache__/y.pyc"), 20_000);
        let root = d.path().canonicalize().unwrap();
        let tree = xx_du::scan_path(
            &root,
            &ScanOptions::default(),
            &Arc::new(AtomicBool::new(false)),
            |_, _| {},
        );
        let req = Request {
            size: (400.0, 300.0),
            mode: SizeMode::Apparent,
            list: ListTab::Clean,
            ..Request::new(root.clone(), MapPalette::new(true, [0, 0, 0]), true)
        };
        let snap = build(&tree, &req);
        let names: Vec<_> = snap.rows.iter().map(|r| r.name.clone()).collect();
        assert_eq!(names, ["code/app", "code/py"]);
        let rust = &snap.rows[0];
        assert_eq!(rust.path, root.join("code/app/target"));
        let detail = rust.detail.as_deref().unwrap();
        assert!(
            detail.starts_with("Rust build output · target/ · touched "),
            "{detail}"
        );
        let c = rust.cleanup.as_ref().unwrap();
        assert_eq!(c.folders, [root.join("code/app/target")]);
        let py = snap.rows[1].cleanup.as_ref().unwrap();
        assert_eq!(py.folders.len(), 2);
        assert!(py.command.is_none(), "bytecode has no clean command");
        assert!(
            snap.rows[1]
                .detail
                .as_deref()
                .unwrap()
                .starts_with("Python bytecode · 2 folders")
        );
        // Zoomed into a project, its row is named after it.
        let req = Request {
            zoom: root.join("code/app"),
            ..req
        };
        let snap = build(&tree, &req);
        assert_eq!(snap.rows.len(), 1);
        assert_eq!(snap.rows[0].name, "app");
    }
}
