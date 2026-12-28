//! The disk usage view (plan-ncdu.md, milestone D2): a tab that scans a folder and shows it as
//! a treemap beside an ncdu-style list, sharing one zoom root and one selection. The design is
//! `design/DiskUsage.dc.html`. Headless pieces (scanner, layout, flat image) are `xx-du`'s;
//! this module only draws and handles input.

mod actions;
mod current;
mod keys;
pub mod model;
pub mod standalone;

pub use xx_sys::dbus::DiskUsageOverrides as Overrides;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::scale::px;
use gpui::{
    App, BorderStyle, Bounds, Context, Corners, EventEmitter, FocusHandle, Focusable, Hsla,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels,
    Point, Render, RenderImage, Role, ScrollStrategy, ScrollWheelEvent, SharedString, Size, Styled,
    Task, UniformListScrollHandle, Window, actions, canvas, div, point, prelude::*, rgb, size,
    uniform_list,
};
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_core::{format_count, format_count_short, format_size};
use xx_du::{Class, Progress, ScanOptions, SizeMode, Tree};

use crate::theme::palette;
use model::{ListTab, Request, Scheme, Snapshot, SortBy, Update};
use xx_du::treemap::MapPalette;

/// The map's palette and shading for the theme the file views paint with: dark-chrome's map
/// sits in its light content area, and high contrast draws flat (§5.4).
/// The map's look from the theme and `[diskusage]`: palette, cushions (never in high contrast),
/// folder labels and the smallest tile. Re-read on every frame, so changes apply at once.
#[derive(Clone, Copy, PartialEq)]
struct MapStyle {
    palette: MapPalette,
    cushions: bool,
    labels: bool,
    min_tile: u32,
}

fn map_style(cx: &App) -> MapStyle {
    let p = crate::theme::palette(cx);
    let c = gpui::Rgba::from(p.background);
    let bg = [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
    let prefs = crate::settings::disk_usage(cx);
    MapStyle {
        palette: MapPalette::new(p.dark, bg),
        cushions: prefs.cushions
            && crate::settings::theme_choice(cx) != crate::theme::ThemeChoice::HighContrast,
        labels: prefs.labels,
        min_tile: prefs.min_tile,
    }
}

fn style_of(r: &Request) -> MapStyle {
    MapStyle {
        palette: r.palette,
        cushions: r.cushions,
        labels: r.labels,
        min_tile: r.min_tile,
    }
}

fn apply_style(r: &mut Request, s: MapStyle) {
    r.palette = s.palette;
    r.cushions = s.cushions;
    r.labels = s.labels;
    r.min_tile = s.min_tile;
}

fn hsla(rgb_bytes: [u8; 3]) -> Hsla {
    rgb((u32::from(rgb_bytes[0]) << 16) | (u32::from(rgb_bytes[1]) << 8) | u32::from(rgb_bytes[2]))
        .into()
}

/// A change of the map under way (§5.6): an image that is painted until the time is up.
struct MapAnim {
    image: Arc<RenderImage>,
    change: Change,
    start: std::time::Instant,
    ms: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    /// The old map, scaled so the tile zoomed into grows to fill the map.
    In(xx_du::treemap::Rect),
    /// The new map, scaled so the folder zoomed out of shrinks from the whole map to its tile.
    Out(xx_du::treemap::Rect),
    /// The old map, fading away over the new one, which came from the scan.
    Fade,
}

impl MapAnim {
    fn new(image: Arc<RenderImage>, change: Change, ms: f32) -> Self {
        Self {
            image,
            change,
            start: std::time::Instant::now(),
            ms,
        }
    }

    /// 0–1, eased out.
    fn progress(&self) -> f32 {
        let t = (self.start.elapsed().as_secs_f32() * 1000. / self.ms.max(1.)).min(1.);
        1. - (1. - t) * (1. - t)
    }
}

/// Where an image of a `w` by `h` map goes so that its `tile` fills `part` of the way from its
/// own place (0) to the whole map (1): x, y, width, height.
fn zoomed(tile: xx_du::treemap::Rect, part: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    let lerp = |a: f64, b: f64| a + (b - a) * part;
    let kx = lerp(tile.w, w) / tile.w.max(1.);
    let ky = lerp(tile.h, h) / tile.h.max(1.);
    let (x, y) = (lerp(tile.x, 0.), lerp(tile.y, 0.));
    (x - tile.x * kx, y - tile.y * ky, w * kx, h * ky)
}

actions!(
    xxplorer,
    [
        DiskUsageNext,
        DiskUsagePrevious,
        DiskUsageZoomIn,
        DiskUsageZoomOut,
        DiskUsageExpand,
        DiskUsageToggleSize,
        DiskUsageRescan,
        DiskUsageTrash,
        DiskUsageDelete,
        DiskUsageUndo,
        DiskUsageMenu,
        DiskUsageReveal,
    ]
);

pub const KEY_CONTEXT: &str = "DiskUsage";

/// ncdu's keys (§6.1), in the view's own key context.
pub fn key_bindings() -> Vec<KeyBinding> {
    let c = Some(KEY_CONTEXT);
    let mut keys = vec![
        KeyBinding::new("down", DiskUsageNext, c),
        KeyBinding::new("j", DiskUsageNext, c),
        KeyBinding::new("up", DiskUsagePrevious, c),
        KeyBinding::new("k", DiskUsagePrevious, c),
        KeyBinding::new("enter", DiskUsageZoomIn, c),
        KeyBinding::new("l", DiskUsageZoomIn, c),
        KeyBinding::new("left", DiskUsageZoomOut, c),
        KeyBinding::new("h", DiskUsageZoomOut, c),
        KeyBinding::new("backspace", DiskUsageZoomOut, c),
        KeyBinding::new("alt-left", DiskUsageZoomOut, c),
        KeyBinding::new("right", DiskUsageExpand, c),
        KeyBinding::new("a", DiskUsageToggleSize, c),
        KeyBinding::new("f5", DiskUsageRescan, c),
        KeyBinding::new("delete", DiskUsageTrash, c),
        KeyBinding::new("shift-delete", DiskUsageDelete, c),
        KeyBinding::new("ctrl-z", DiskUsageUndo, c),
        // V4: the item in its folder, as Show original is in the file list.
        KeyBinding::new("ctrl-alt-r", DiskUsageReveal, c),
        KeyBinding::new("shift-f10", DiskUsageMenu, c),
        KeyBinding::new("menu", DiskUsageMenu, c),
    ];
    keys.extend(keys::bindings());
    keys
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanState {
    Scanning,
    Done,
    Cancelled,
    /// Showing the cached scan from this time (§3.5); Rescan scans afresh.
    Cached(std::time::SystemTime),
    /// An ncdu export opened with `xxdu --import` (§3.5).
    Imported,
    /// A folder on a share with no saved scan: asking before reading it all over the network
    /// (N19).
    AskFirst,
}

/// The most threads a scan of a share uses (N19): a server answers a few readers as fast as
/// 32, and others using it aren't starved.
const SHARE_THREADS: usize = 4;

/// Threads for a scan: `[diskusage] threads` (unset: the scanner's own count), at most
/// [`SHARE_THREADS`] on a share (N19).
fn scan_threads(setting: Option<u32>, on_share: bool) -> usize {
    match (setting, on_share) {
        (Some(n), true) => (n as usize).clamp(1, SHARE_THREADS),
        (None, true) => SHARE_THREADS,
        (n, false) => n.map_or(0, |n| n as usize),
    }
}

/// The share a scanned folder is on (N19).
#[derive(Clone, Debug)]
struct OnShare {
    /// The folder's own address (`smb://nas/media/Films`): its scan is kept by it. `None` for
    /// a mount whose address isn't known (another xxplorer's), kept by path as local ones are.
    address: Option<String>,
    protocol: String,
}

/// The share holding `root`, if it is on one.
fn on_share(root: &Path, cx: &App) -> Option<OnShare> {
    let own = crate::shell::own_mounts(cx);
    let own = |p: &Path| own.iter().find(|(m, _)| m == p).map(|(_, uri)| uri.clone());
    let (share, info) = xx_sys::share_info::containing(root, &own)?;
    Some(OnShare {
        address: xx_sys::share_info::folder_address(root, &share, &info),
        protocol: info.protocol_text(),
    })
}

impl ScanState {
    fn token(self) -> &'static str {
        match self {
            ScanState::Scanning => "scanning",
            ScanState::Done => "done",
            ScanState::Cancelled => "cancelled",
            ScanState::Cached(_) => "cached",
            ScanState::Imported => "imported",
            ScanState::AskFirst => "ask",
        }
    }
}

/// Something the workspace reacts to (the tab's title and `Locations`).
pub enum DiskUsageEvent {
    Changed,
    /// "Show in xxplorer" (a file tab with this item selected), or in `xxdu` "Show in file
    /// manager" (whichever answers `org.freedesktop.FileManager1`).
    Reveal(PathBuf),
    Properties(PathBuf),
}

pub struct DiskUsageView {
    root: PathBuf,
    state: ScanState,
    progress: Progress,
    tree: Option<Arc<Tree>>,
    /// What to build; shared with the scan thread while it runs.
    request: Arc<Mutex<Request>>,
    dirty: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    snapshot: Option<Snapshot>,
    /// Images replaced since the last frame, released from the GPU when it paints.
    retired: Vec<Arc<RenderImage>>,
    /// Zoom roots left by zooming out, for zooming back in (the toolbar's ›).
    forward: Vec<PathBuf>,
    selected: Option<PathBuf>,
    selected_tile: Option<usize>,
    /// Show this path's row once the rows include it.
    reveal: Option<PathBuf>,
    /// In `xxdu`'s own window, where reveals go to the default file manager.
    standalone: bool,
    hover: Option<(usize, Point<Pixels>)>,
    map_origin: Rc<Cell<Point<Pixels>>>,
    building: Option<Task<()>>,
    last_wheel: Option<std::time::Instant>,
    /// When the scan started, until the first map is in (§11's 100 ms budget, logged).
    started: Option<std::time::Instant>,
    anim: Option<MapAnim>,
    /// The folder zoomed out of, until the map with it in arrives.
    zoomed_out_of: Option<PathBuf>,
    /// Paths skipped by "Skip in this session's scans" (globs), and `--exclude`s.
    session_excludes: Vec<String>,
    overrides: Overrides,
    menu: Option<(
        gpui::Entity<mkit::context_menu::ContextMenu>,
        Vec<PathBuf>,
        [gpui::Subscription; 3],
    )>,
    confirm: Option<(gpui::Entity<mkit::dialog::Dialog>, gpui::Subscription)>,
    /// The last action's outcome, in the status bar.
    notice: Option<String>,
    /// What the last trash moved, for rescanning where Undo puts it back.
    last_trashed: Vec<PathBuf>,
    /// A folder found changed since the scan (an action was refused): offered for a rescan.
    stale: Option<PathBuf>,
    /// The folder on show, watched, and whether it is no longer what the scan saw (§3.6).
    current: current::Current,
    /// Free space on the scanned drive, re-read after each change.
    free: Option<u64>,
    /// On a Mac's APFS volume (MAC-D8): what the disk says is used, and where the space the
    /// scan didn't count goes.
    disk_note: Option<(u64, String)>,
    /// The share the folder is on: asked about before a scan, scanned gently, its scan kept by
    /// address (N19).
    share: Option<OnShare>,
    /// From the last session: it doesn't scan until asked to.
    ask_first: bool,
    focus: FocusHandle,
    map_focus: FocusHandle,
    legend_focus: FocusHandle,
    /// The legend row the keyboard is on.
    legend_at: Option<Class>,
    share_shown: keys::Share,
    list_scroll: UniformListScrollHandle,
    _updates: Task<()>,
}

impl EventEmitter<DiskUsageEvent> for DiskUsageView {}

impl Focusable for DiskUsageView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for DiskUsageView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl DiskUsageView {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::with(root, Overrides::default(), None, cx)
    }

    /// A tab from the last session (§9.1): the scan kept of `root`, or a question. It never
    /// scans by itself.
    pub fn restored(root: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::build(root, Overrides::default(), None, true, cx)
    }

    /// A view of `root` with command-line `overrides`, scanning it, or showing `imported` (an
    /// ncdu export) without scanning.
    pub fn with(
        root: PathBuf,
        overrides: Overrides,
        imported: Option<Tree>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(root, overrides, imported, false, cx)
    }

    fn build(
        root: PathBuf,
        overrides: Overrides,
        imported: Option<Tree>,
        ask_first: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = match &imported {
            Some(t) => t.plain_path(xx_du::ROOT),
            None => xx_core::paths::canonicalize(&root).unwrap_or(root),
        };
        let style = map_style(cx);
        let prefs = crate::settings::disk_usage(cx);
        let mut req = Request::new(root.clone(), style.palette, style.cushions);
        apply_style(&mut req, style);
        req.mode = match prefs.size {
            xx_core::config::DuSize::Allocated => SizeMode::Allocated,
            xx_core::config::DuSize::Apparent => SizeMode::Apparent,
        };
        if overrides.apparent {
            req.mode = SizeMode::Apparent;
        }
        req.scheme = match prefs.colours {
            xx_core::config::DuColours::Type => Scheme::Type,
            xx_core::config::DuColours::Age => Scheme::Age,
        };
        let request = Arc::new(Mutex::new(req));
        let mut view = Self {
            root,
            state: ScanState::Scanning,
            progress: Progress::default(),
            tree: None,
            request,
            dirty: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
            snapshot: None,
            retired: Vec::new(),
            forward: Vec::new(),
            selected: None,
            selected_tile: None,
            reveal: None,
            standalone: false,
            hover: None,
            map_origin: Rc::new(Cell::new(Point::default())),
            building: None,
            last_wheel: None,
            started: None,
            anim: None,
            zoomed_out_of: None,
            session_excludes: overrides.exclude.clone(),
            overrides,
            menu: None,
            confirm: None,
            notice: None,
            last_trashed: Vec::new(),
            stale: None,
            current: current::Current::default(),
            free: None,
            disk_note: None,
            share: None,
            ask_first,
            focus: cx.focus_handle(),
            map_focus: cx.focus_handle().tab_stop(true),
            legend_focus: cx.focus_handle().tab_stop(true),
            legend_at: None,
            share_shown: keys::Share::default(),
            list_scroll: UniformListScrollHandle::new(),
            _updates: Task::ready(()),
        };
        match imported {
            Some(tree) => {
                view.state = ScanState::Imported;
                view.tree = Some(Arc::new(tree));
                view.tree_changed(cx);
            }
            None => {
                view.share = on_share(&view.root, cx);
                view.open(cx);
            }
        }
        view
    }

    /// The cached scan of the root if there is one for the shared settings, else a scan.
    fn open(&mut self, cx: &mut Context<Self>) {
        if !self.use_scan_cache(cx) {
            self.scan_or_ask(cx);
            return;
        }
        let root = self.root.clone();
        let address = self.share.as_ref().and_then(|s| s.address.clone());
        let task = cx.background_spawn(async move {
            match address {
                Some(address) => xx_du::cache::load_for_share(&cache_dir(), &address, &root),
                None => xx_du::cache::load(&cache_dir(), &root),
            }
        });
        self.started = Some(std::time::Instant::now());
        self._updates = cx.spawn(async move |this, cx| {
            let cached = task.await;
            let _ = this.update(cx, |v, cx| match cached {
                Some((tree, saved)) => {
                    v.state = ScanState::Cached(saved);
                    v.tree = Some(Arc::new(tree));
                    v.tree_changed(cx);
                    v.notice(
                        format!("Scanned {} · Rescan for a fresh scan", ago(saved)),
                        cx,
                    );
                }
                None => v.scan_or_ask(cx),
            });
        });
    }

    /// Scan, or on a share ask first: reading all of it over the network is slow and loads
    /// the server (N19).
    fn scan_or_ask(&mut self, cx: &mut Context<Self>) {
        if self.share.is_none() && !self.ask_first {
            self.start_scan(cx);
            return;
        }
        self.state = ScanState::AskFirst;
        self.started = None;
        self.publish(cx);
        // No map yet to announce the view: the window lists it and takes its title from this.
        cx.emit(DiskUsageEvent::Changed);
        cx.notify();
    }

    fn use_scan_cache(&self, cx: &App) -> bool {
        // Cache entries are keyed by root. Keep per-window scan choices out of the shared cache.
        crate::settings::disk_usage(cx).cache_scans
            && self.overrides.one_filesystem.is_none()
            && self.session_excludes.is_empty()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The tab's title (§9.1).
    pub fn title(&self) -> String {
        let name = self
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| xx_core::paths::root_name(&self.root));
        format!("Disk usage — {name}")
    }

    fn start_scan(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.state = ScanState::Scanning;
        self.progress = Progress::default();
        self.tree = None;
        self.started = Some(std::time::Instant::now());
        let (tx, rx) = async_channel::unbounded();
        let opts = self.scan_options(cx);
        model::spawn_scan(
            self.root.clone(),
            opts,
            self.cancel.clone(),
            self.request.clone(),
            self.dirty.clone(),
            tx,
        );
        self._updates = cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                if this.update(cx, |v, cx| v.apply(update, cx)).is_err() {
                    return;
                }
            }
        });
        self.publish(cx);
    }

    /// How to scan, from `[diskusage]` and this session's skips.
    fn scan_options(&self, cx: &App) -> ScanOptions {
        let prefs = crate::settings::disk_usage(cx);
        ScanOptions {
            one_filesystem: self
                .overrides
                .one_filesystem
                .unwrap_or(prefs.one_filesystem),
            #[cfg(unix)]
            hidden: crate::hidden::rules(cx),
            skip_hidden: prefs.hidden == xx_core::config::DuHidden::Follow,
            exclude: prefs
                .exclude
                .iter()
                .chain(&self.session_excludes)
                .cloned()
                .collect(),
            threads: scan_threads(prefs.threads, self.share.is_some()),
            ..ScanOptions::default()
        }
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Progress(progress, snap) => {
                self.progress = progress;
                if let Some(snap) = snap {
                    self.set_snapshot(*snap, cx);
                }
            }
            Update::Done(tree, progress) => {
                self.state = if tree.info.cancelled {
                    ScanState::Cancelled
                } else {
                    ScanState::Done
                };
                self.progress = progress;
                if self.progress.elapsed.is_zero() {
                    self.progress.elapsed = tree.info.duration;
                }
                if self.state == ScanState::Done && self.use_scan_cache(cx) {
                    let tree = tree.clone();
                    let address = self.share.as_ref().and_then(|s| s.address.clone());
                    cx.background_spawn(async move {
                        let saved = match address {
                            Some(address) => {
                                xx_du::cache::save_for_share(&cache_dir(), &tree, &address)
                            }
                            None => xx_du::cache::save(&cache_dir(), &tree),
                        };
                        if let Err(e) = saved {
                            tracing::warn!("saving the disk usage cache: {e}");
                        }
                    })
                    .detach();
                }
                #[cfg(target_os = "macos")]
                self.explain_disk(tree.clone(), cx);
                self.tree = Some(tree);
                self.free = actions::free_space(&self.root);
                self.notice = None;
                self.watch_shown(cx);
                self.rebuild(cx);
            }
        }
        self.publish(cx);
        cx.notify();
    }

    /// Start `anim`, letting the image of one still under way go.
    fn animate(&mut self, anim: MapAnim) {
        self.end_anim();
        self.anim = Some(anim);
    }

    fn end_anim(&mut self) {
        if let Some(old) = self.anim.take()
            && !(self.snapshot.as_ref())
                .and_then(|s| s.image.as_ref())
                .is_some_and(|shown| Arc::ptr_eq(shown, &old.image))
        {
            self.retired.push(old.image);
        }
    }

    /// How the map changes from the one shown to `snap` (§5.6).
    fn change_to(&mut self, snap: &Snapshot, cx: &Context<Self>) -> Option<MapAnim> {
        let new = snap.image.as_ref()?;
        if let Some(folder) = self.zoomed_out_of.clone()
            && folder.starts_with(&snap.zoom)
            && folder != snap.zoom
        {
            self.zoomed_out_of = None;
            let tile = snap.tile_for(&folder).filter(|tile| *tile > 0)?;
            let ms = crate::plasma::animation_ms(150., cx);
            let change = Change::Out(snap.tiles[tile].rect);
            return (ms > 0.).then(|| MapAnim::new(new.clone(), change, ms));
        }
        // Only what the scan adds fades: anything else was asked for and shows at once.
        let shown = self.snapshot.as_ref()?;
        let old = shown.image.as_ref()?;
        if self.tree.is_some() || self.anim.is_some() || shown.request != snap.request {
            return None;
        }
        let ms = crate::plasma::animation_ms(120., cx);
        (ms > 0.).then(|| MapAnim::new(old.clone(), Change::Fade, ms))
    }

    fn set_snapshot(&mut self, snap: Snapshot, cx: &mut Context<Self>) {
        if let Some(anim) = self.change_to(&snap, cx) {
            self.animate(anim);
        }
        if let Some(old) = self.snapshot.take()
            && let Some(img) = old.image
            // The animation still paints it; it's let go when the animation ends.
            && !self
                .anim
                .as_ref()
                .is_some_and(|a| Arc::ptr_eq(&a.image, &img))
        {
            self.retired.push(img);
        }
        self.hover = None;
        self.selected_tile = self.selected.as_deref().and_then(|p| snap.tile_for(p));
        if let Some(path) = self.reveal.clone()
            && let Some(ix) = snap.rows.iter().position(|r| r.path == path)
        {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Center);
            self.reveal = None;
        }
        if let Some(t) = self.started.take() {
            tracing::info!(
                "disk usage: first map of {} after {} ms ({} tiles)",
                self.root.display(),
                t.elapsed().as_millis(),
                snap.tiles.len()
            );
        }
        self.snapshot = Some(snap);
        cx.emit(DiskUsageEvent::Changed);
        cx.notify();
    }

    /// Change what's shown: during a scan the scan thread builds it next; after, a background
    /// task does.
    fn want(&mut self, change: impl FnOnce(&mut Request), cx: &mut Context<Self>) {
        let changed = {
            let mut req = self.request.lock().unwrap();
            let before = req.clone();
            change(&mut req);
            *req != before
        };
        if !changed {
            return;
        }
        if self.tree.is_some() {
            self.rebuild(cx);
        } else {
            self.dirty.store(true, Ordering::Release);
        }
        self.publish(cx);
        cx.notify();
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let req = self.request.lock().unwrap().clone();
        if req.size.0 <= 0.0 || req.size.1 <= 0.0 {
            return;
        }
        let task = cx.background_spawn(async move { model::build(&tree, &req) });
        self.building = Some(cx.spawn(async move |this, cx| {
            let snap = task.await;
            let _ = this.update(cx, |v, cx| {
                // A newer request replaced this one: its build is on the way.
                if *v.request.lock().unwrap() == snap.request {
                    v.set_snapshot(snap, cx);
                }
            });
        }));
    }

    fn zoom(&self) -> PathBuf {
        self.request.lock().unwrap().zoom.clone()
    }

    fn mode(&self) -> SizeMode {
        self.request.lock().unwrap().mode
    }

    fn zoom_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !path.starts_with(&self.root) {
            return;
        }
        let shown = self.zoom();
        self.zoomed_out_of = (shown != path && shown.starts_with(&path)).then_some(shown);
        self.want(|r| r.zoom = path, cx);
        self.watch_shown(cx);
    }

    fn zoom_in(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.forward.clear();
        self.grow_into(path, cx);
    }

    fn grow_into(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        // Animate from the folder's tile to the whole map (§5.6), unless Plasma's animation
        // speed is "Instant" (reduced motion).
        let ms = crate::plasma::animation_ms(150., cx);
        if ms > 0.
            && let Some(s) = &self.snapshot
            && let (Some(image), Some(i)) = (s.image.clone(), s.tile_for(&path))
            && i > 0
        {
            let tile = s.tiles[i].rect;
            self.animate(MapAnim::new(image, Change::In(tile), ms));
        }
        self.zoom_to(path, cx);
    }

    fn set_scheme(&mut self, scheme: Scheme, cx: &mut Context<Self>) {
        self.want(|r| r.scheme = scheme, cx);
    }

    fn set_list(&mut self, list: ListTab, cx: &mut Context<Self>) {
        self.want(|r| r.list = list, cx);
    }

    /// Up one level, selecting the folder zoomed out of.
    fn zoom_out(&mut self, cx: &mut Context<Self>) {
        let zoom = self.zoom();
        if zoom == self.root {
            return;
        }
        if let Some(parent) = zoom.parent() {
            self.forward.push(zoom.clone());
            self.zoom_to(parent.to_path_buf(), cx);
            self.select(zoom, cx);
        }
    }

    fn zoom_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.forward.pop() {
            self.grow_into(path, cx);
        }
    }

    /// Select `path` in the map and the list, expanding the list down to it.
    fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let zoom = self.zoom();
        let ancestors: Vec<PathBuf> = path
            .ancestors()
            .skip(1)
            .take_while(|a| a.starts_with(&zoom) && *a != zoom)
            .map(Path::to_path_buf)
            .collect();
        self.selected_tile = self.snapshot.as_ref().and_then(|s| s.tile_for(&path));
        self.selected = Some(path.clone());
        self.reveal = Some(path.clone());
        if let Some(ix) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.rows.iter().position(|r| r.path == path))
        {
            self.list_scroll.scroll_to_item(ix, ScrollStrategy::Center);
            self.reveal = None;
        }
        self.want(|r| r.expanded.extend(ancestors), cx);
        self.publish(cx);
        cx.notify();
    }

    fn toggle_expanded(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.want(
            |r| {
                if !r.expanded.remove(&path) {
                    r.expanded.insert(path);
                }
            },
            cx,
        );
    }

    fn toggle_size(&mut self, cx: &mut Context<Self>) {
        self.want(
            |r| {
                r.mode = match r.mode {
                    SizeMode::Allocated => SizeMode::Apparent,
                    SizeMode::Apparent => SizeMode::Allocated,
                }
            },
            cx,
        );
    }

    fn set_mode(&mut self, mode: SizeMode, cx: &mut Context<Self>) {
        self.want(|r| r.mode = mode, cx);
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        self.snapshot = None;
        self.dirty.store(true, Ordering::Release);
        self.start_scan(cx);
        cx.notify();
    }

    fn map_resized(&mut self, size: Size<Pixels>, scale: f32, cx: &mut Context<Self>) {
        let (w, h) = (
            f32::from(size.width).floor(),
            f32::from(size.height).floor(),
        );
        self.want(
            |r| {
                r.size = (w, h);
                r.scale = scale;
            },
            cx,
        );
    }

    /// What an action on `path` takes: a Clean up row's folders (several for `__pycache__`),
    /// else the path itself.
    pub(super) fn targets(&self, path: &Path) -> Vec<PathBuf> {
        self.cleanup_row(path)
            .map_or_else(|| vec![path.to_path_buf()], |c| c.folders.clone())
    }

    /// The Clean up row listed for `path` (its first folder), if the list shows Clean up.
    pub(super) fn cleanup_row(&self, path: &Path) -> Option<&model::Cleanup> {
        self.snapshot
            .as_ref()?
            .rows
            .iter()
            .find(|r| r.path == path)?
            .cleanup
            .as_ref()
    }

    /// The row index of the selection, if it's listed.
    fn selected_row(&self) -> Option<usize> {
        let s = self.snapshot.as_ref()?;
        let sel = self.selected.as_ref()?;
        s.rows.iter().position(|r| &r.path == sel)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(rows) = self.snapshot.as_ref().map(|s| s.rows.len()) else {
            return;
        };
        if rows == 0 {
            return;
        }
        let next = match self.selected_row() {
            Some(i) => (i as isize + delta).clamp(0, rows as isize - 1) as usize,
            None => 0,
        };
        let path = self.snapshot.as_ref().unwrap().rows[next].path.clone();
        self.select(path, cx);
    }

    fn zoom_into_selection(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self
            .selected_row()
            .and_then(|i| self.snapshot.as_ref().map(|s| s.rows[i].clone()))
        else {
            return;
        };
        if row.is_dir {
            self.zoom_in(row.path, cx);
        }
    }

    /// `Locations`' line for this tab (§9.1): `du`, root, state, bytes, items, zoom root,
    /// selection.
    fn publish(&self, cx: &mut Context<Self>) {
        let line = format!(
            "du\t{}\t{}\t{}\t{}\t{}\t{}",
            self.root.display(),
            self.state.token(),
            self.progress.allocated,
            self.progress.items,
            self.zoom().display(),
            self.selected
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
        crate::publish(cx.entity_id(), line, cx);
    }

    // --- rendering -------------------------------------------------------------------------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let zoom = self.zoom();
        let mut crumbs = div()
            .id("du-crumbs")
            .role(Role::Navigation)
            .aria_label("Zoom path")
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_1()
            .min_w_0()
            .overflow_hidden();
        let mut path = self.root.clone();
        let mut parts = vec![(self.root.clone(), display_name(&self.root))];
        if let Ok(rest) = zoom.strip_prefix(&self.root) {
            for c in rest.components() {
                path.push(c);
                parts.push((path.clone(), c.as_os_str().to_string_lossy().into_owned()));
            }
        }
        let last = parts.len() - 1;
        for (i, (target, label)) in parts.into_iter().enumerate() {
            if i > 0 {
                crumbs = crumbs.child(div().text_color(p.text_muted).child("›"));
            }
            crumbs = crumbs.child(
                div()
                    .id(("du-crumb", i))
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_color(if i == last { p.text } else { p.text_muted })
                    .when(i == last, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.forward.clear();
                        v.zoom_to(target.clone(), cx);
                    })),
            );
        }
        let mode = self.mode();
        let scheme = self.request.lock().unwrap().scheme;
        let this = cx.weak_entity();
        let button = |label: &'static str,
                      id: usize,
                      variant: Variant,
                      enabled: bool,
                      f: fn(&mut DiskUsageView, &mut Context<DiskUsageView>)| {
            let this = this.clone();
            Button::new(label)
                .id(id)
                .size(ButtonSize::Small)
                .variant(variant)
                .disabled(!enabled)
                .on_activate(move |_, cx| {
                    let _ = this.update(cx, f);
                })
        };
        let at_root = zoom == self.root;
        div()
            .h(px(48.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .border_b_1()
            .border_color(p.border)
            .child(button("‹", 1, Variant::Ghost, !at_root, |v, cx| {
                v.zoom_out(cx)
            }))
            .child(button(
                "›",
                2,
                Variant::Ghost,
                !self.forward.is_empty(),
                |v, cx| v.zoom_forward(cx),
            ))
            .child(crumbs)
            .child(
                div()
                    .id("du-size-mode")
                    .flex()
                    .gap(px(2.))
                    .role(Role::RadioGroup)
                    .aria_label("Size")
                    .child(button(
                        "On disk",
                        3,
                        if mode == SizeMode::Allocated {
                            Variant::Secondary
                        } else {
                            Variant::Ghost
                        },
                        true,
                        |v, cx| v.set_mode(SizeMode::Allocated, cx),
                    ))
                    .child(button(
                        "Apparent",
                        4,
                        if mode == SizeMode::Apparent {
                            Variant::Secondary
                        } else {
                            Variant::Ghost
                        },
                        true,
                        |v, cx| v.set_mode(SizeMode::Apparent, cx),
                    )),
            )
            .child(
                div()
                    .id("du-scheme")
                    .flex()
                    .gap(px(2.))
                    .role(Role::RadioGroup)
                    .aria_label("Colour by")
                    .child(button(
                        "Type",
                        6,
                        if scheme == Scheme::Type {
                            Variant::Secondary
                        } else {
                            Variant::Ghost
                        },
                        true,
                        |v, cx| v.set_scheme(Scheme::Type, cx),
                    ))
                    .child(button(
                        "Age",
                        7,
                        if scheme == Scheme::Age {
                            Variant::Secondary
                        } else {
                            Variant::Ghost
                        },
                        true,
                        |v, cx| v.set_scheme(Scheme::Age, cx),
                    )),
            )
            .child(button("Rescan", 5, Variant::Outline, true, |v, cx| {
                v.rescan(cx)
            }))
    }

    fn render_map(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let weak = cx.weak_entity();
        let want = self.request.lock().unwrap().size;
        let scale = window.scale_factor();
        let origin = self.map_origin.clone();
        // The animation, once over, lets its image go.
        if self.anim.as_ref().is_some_and(|a| a.progress() >= 1.) {
            self.end_anim();
        }
        // A theme change re-colours the map.
        let style = map_style(cx);
        {
            let r = self.request.lock().unwrap();
            if style_of(&r) != style {
                let weak = cx.weak_entity();
                window.defer(cx, move |_, cx| {
                    let _ = weak.update(cx, |v, cx| v.want(|r| apply_style(r, style), cx));
                });
            }
        }
        let image = self.snapshot.as_ref().and_then(|s| s.image.clone());
        let anim = self
            .anim
            .as_ref()
            .map(|a| (a.image.clone(), a.change, a.progress()));
        // GPUI paints an image with the opacity of the element it is painted in.
        let fading = match &anim {
            Some((old, Change::Fade, t)) => Some((old.clone(), 1. - t)),
            _ => None,
        };
        let zooming = anim.and_then(|(image, change, t)| match change {
            Change::In(tile) => Some((image, tile, t)),
            Change::Out(tile) => Some((image, tile, 1. - t)),
            Change::Fade => None,
        });
        let animating = zooming.is_some();
        let retired = std::mem::take(&mut self.retired);
        let rect_of = |s: &Snapshot, i: usize| s.tiles.get(i).map(|t| t.rect);
        let hover = self
            .snapshot
            .as_ref()
            .zip(self.hover)
            .and_then(|(s, (i, _))| rect_of(s, i));
        let selected = self
            .snapshot
            .as_ref()
            .zip(self.selected_tile)
            .and_then(|(s, i)| rect_of(s, i));
        let (ring, halo) = (p.text, p.background);
        let map = canvas(
            move |bounds, window, cx| {
                origin.set(bounds.origin);
                let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if (w.floor(), h.floor()) != want || scale != window.scale_factor() {
                    let weak = weak.clone();
                    let s = window.scale_factor();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |v, cx| v.map_resized(bounds.size, s, cx));
                    });
                }
            },
            move |bounds, _, window, _| {
                for old in retired {
                    let _ = window.drop_image(old);
                }
                if let Some((img, tile, part)) = zooming {
                    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    let (x, y, w, h) = zoomed(tile, f64::from(part), f64::from(w), f64::from(h));
                    let image_bounds = Bounds::new(
                        bounds.origin + point(gpui::px(x as f32), gpui::px(y as f32)),
                        size(gpui::px(w as f32), gpui::px(h as f32)),
                    );
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        let _ = window.paint_image(
                            image_bounds,
                            image_bounds,
                            Corners::default(),
                            img,
                            0,
                            false,
                        );
                    });
                    window.request_animation_frame();
                    return;
                }
                if let Some(img) = image {
                    // The image is the map's last laid-out size; a resize shows it scaled until
                    // the new one arrives (§5.6).
                    let _ = window.paint_image(bounds, bounds, Corners::default(), img, 0, false);
                }
                let at = |r: xx_du::treemap::Rect, inset: f32| {
                    Bounds::new(
                        bounds.origin
                            + point(gpui::px(r.x as f32 + inset), gpui::px(r.y as f32 + inset)),
                        size(
                            gpui::px((r.w as f32 - 2. * inset).max(1.)),
                            gpui::px((r.h as f32 - 2. * inset).max(1.)),
                        ),
                    )
                };
                if let Some(r) = selected {
                    window.paint_quad(gpui::outline(at(r, 0.), halo, BorderStyle::Solid));
                    window.paint_quad(gpui::outline(at(r, 1.), ring, BorderStyle::Solid));
                    window.paint_quad(gpui::outline(at(r, 2.), ring, BorderStyle::Solid));
                }
                if let Some(r) = hover {
                    window.paint_quad(gpui::outline(at(r, 0.), ring, BorderStyle::Solid));
                }
            },
        )
        .size_full();
        let fade = fading.map(|(old, opacity)| {
            let old = canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), old, 0, false);
                    window.request_animation_frame();
                },
            );
            div()
                .absolute()
                .inset_0()
                .opacity(opacity)
                .child(old.size_full())
        });
        let tooltip = if animating {
            None
        } else {
            self.render_tooltip(cx)
        };
        let accessible = self.map_label();
        let palette_now = self.request.lock().unwrap().palette;
        // Folder names on their header strips (§5.1), over the image.
        let header_text = if palette_now.dark {
            hsla([0xd4, 0xd4, 0xd8])
        } else {
            hsla([0x27, 0x27, 0x2a])
        };
        let headers: Vec<_> = if animating {
            Vec::new()
        } else {
            self.snapshot
                .iter()
                .flat_map(|s| {
                    s.tiles.iter().filter(|t| t.header).map(move |t| {
                        div()
                            .absolute()
                            .left(gpui::px(t.rect.x as f32 + 6.))
                            .top(gpui::px(t.rect.y as f32 + 1.))
                            .w(gpui::px((t.rect.w as f32 - 12.).max(0.)))
                            .h(gpui::px(s.layout.header_h as f32))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(gpui::px(11.))
                            .text_color(header_text)
                            .child(format!(
                                "{} · {}",
                                t.name.to_string_lossy(),
                                format_size(t.size)
                            ))
                    })
                })
                .collect()
        };
        let map_box = self.map_keys(div().id("du-map"), cx);
        map_box
            .role(Role::Image)
            .aria_label(accessible)
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .m(px(8.))
            .bg(hsla(palette_now.background))
            .cursor_pointer()
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                let local = e.position - v.map_origin.get();
                let hit = v.snapshot.as_ref().and_then(|s| {
                    s.layout
                        .hit_index(f64::from(f32::from(local.x)), f64::from(f32::from(local.y)))
                });
                let next = hit.map(|i| (i, local));
                if next.map(|h| h.0) != v.hover.map(|h| h.0) || next.is_some() {
                    v.hover = next;
                    cx.notify();
                }
            }))
            .on_hover(cx.listener(|v, hovered: &bool, _, cx| {
                if !*hovered {
                    v.hover = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    window.focus(&v.map_focus, cx);
                    let Some((i, path, is_dir)) = v.tile_at(e.position) else {
                        return;
                    };
                    if e.click_count >= 2 {
                        // Double-click a folder: zoom into it (a file: into its folder).
                        let target = if is_dir {
                            Some(path)
                        } else {
                            path.parent().map(Path::to_path_buf)
                        };
                        if let Some(t) = target.filter(|t| *t != v.zoom()) {
                            v.zoom_in(t, cx);
                        }
                    } else {
                        let _ = i;
                        v.select(path, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|v, _, _, cx| v.zoom_out(cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    if let Some((_, path, _)) = v.tile_at(e.position) {
                        v.select(path.clone(), cx);
                        v.open_menu(vec![path], e.position, window, cx);
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(|v, e: &ScrollWheelEvent, _, cx| {
                // One level per notch, toward the pointer, as Filelight does.
                let dy = f32::from(e.delta.pixel_delta(gpui::px(20.)).y);
                if dy.abs() < 1.0
                    || v.last_wheel
                        .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(180))
                {
                    return;
                }
                v.last_wheel = Some(std::time::Instant::now());
                if dy > 0.0 {
                    if let Some(target) = v.wheel_target(e.position) {
                        v.zoom_in(target, cx);
                    }
                } else {
                    v.zoom_out(cx);
                }
            }))
            .child(map)
            .children(fade)
            .children(headers)
            // Over the picture, which would hide a shadow.
            .when(
                self.map_focus.is_focused(window) && window.last_input_was_keyboard(),
                |d| d.child(div().absolute().inset_0().border_2().border_color(p.focus)),
            )
            .children(tooltip)
            .when(self.snapshot.is_none(), |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.text_muted)
                        .child("Scanning…"),
                )
            })
    }

    /// The tile under a window position: its index, path and whether it's a folder.
    fn tile_at(&self, position: Point<Pixels>) -> Option<(usize, PathBuf, bool)> {
        let s = self.snapshot.as_ref()?;
        let local = position - self.map_origin.get();
        let i = s
            .layout
            .hit_index(f64::from(f32::from(local.x)), f64::from(f32::from(local.y)))?;
        Some((i, s.tile_path(i), s.tiles[i].is_dir))
    }

    /// Zooming in with the wheel: the folder one level below the zoom root that holds the
    /// tile under the pointer.
    fn wheel_target(&self, position: Point<Pixels>) -> Option<PathBuf> {
        let (i, _, _) = self.tile_at(position)?;
        let s = self.snapshot.as_ref()?;
        let mut cur = i;
        while s.tiles[cur].depth > 1 {
            cur = s.tiles[cur].parent as usize;
        }
        (s.tiles[cur].depth == 1 && s.tiles[cur].is_dir).then(|| s.tile_path(cur))
    }

    fn render_tooltip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let p = palette(cx);
        let s = self.snapshot.as_ref()?;
        let (i, at) = self.hover?;
        let t = s.tiles.get(i)?;
        let pct = |part: u64, whole: u64| {
            if whole == 0 {
                0.0
            } else {
                part as f64 * 100.0 / whole as f64
            }
        };
        let parent = s.tiles.get(t.parent as usize).map_or(t.size, |p| p.size);
        let mut lines = vec![format!(
            "{} · {:.0} % of its folder · {:.0} % of the view",
            format_size(t.size),
            pct(t.size, parent),
            pct(t.size, s.zoom_size)
        )];
        if t.is_dir {
            lines.push(format!("{} items", t.items));
        }
        Some(
            div()
                .absolute()
                .left(at.x + gpui::px(14.))
                .top(at.y + gpui::px(18.))
                .bg(p.surface)
                .border_1()
                .border_color(p.input_border)
                .rounded(p.corner(8.))
                .px(px(10.))
                .py(px(8.))
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.text)
                        .child(t.name.to_string_lossy().into_owned()),
                )
                .children(lines.into_iter().map(|l| div().child(l))),
        )
    }

    fn map_label(&self) -> SharedString {
        let Some(s) = &self.snapshot else {
            return "Treemap, scanning".into();
        };
        // The largest, whatever the list is sorted by.
        let mut top: Vec<_> = s.rows.iter().filter(|r| r.depth == 0).collect();
        top.sort_by_key(|r| std::cmp::Reverse(r.size));
        let top: Vec<String> = top
            .into_iter()
            .take(3)
            .map(|r| format!("{} {}", r.name.to_string_lossy(), format_size(r.size)))
            .collect();
        format!("Treemap of {}: {}", display_name(&s.zoom), top.join(", ")).into()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let count = self.snapshot.as_ref().map_or(0, |s| s.rows.len());
        let selected = self.selected.clone();
        let map_palette = self.request.lock().unwrap().palette;
        let (tab, sort) = {
            let r = self.request.lock().unwrap();
            (r.list, r.sort)
        };
        // Sorted by what the list doesn't show otherwise: shown in place of the share.
        let extra = match sort.by {
            SortBy::Items if tab == ListTab::Folders => Some(("Items", SortBy::Items)),
            SortBy::Modified if tab == ListTab::Folders => Some(("Modified", SortBy::Modified)),
            _ => None,
        };
        let share = self.share_shown;
        let clean_total: u64 = self
            .snapshot
            .as_ref()
            .filter(|_| tab == ListTab::Clean)
            .map_or(0, |s| s.rows.iter().map(|r| r.size).sum());
        let header = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .text_size(px(12.))
            .text_color(p.text_muted)
            .border_b_1()
            .border_color(p.border)
            .when(tab == ListTab::Folders, |d| {
                d.child(self.heading("Name", SortBy::Name, sort, cx).flex_1())
                    .child(
                        self.heading("Size", SortBy::Size, sort, cx)
                            .w(px(72.))
                            .text_right(),
                    )
                    .map(|d| match extra {
                        Some((label, by)) => {
                            d.child(self.heading(label, by, sort, cx).w(px(96.)).text_right())
                        }
                        None => d
                            .child(div().w(px(48.)))
                            .child(div().w(px(40.)).text_right().child("%")),
                    })
            })
            .when(tab == ListTab::Largest, |d| {
                d.child(div().flex_1().child("Name"))
                    .child(div().w(px(72.)).text_right().child("Size"))
                    .child(div().w(px(48.)))
                    .child(div().w(px(40.)).text_right().child("%"))
            })
            .when(tab == ListTab::Clean, |d| {
                d.child(div().flex_1().child(match count {
                    0 => "Project".to_owned(),
                    1 => format!("{} in 1 place", format_size(clean_total)),
                    n => format!("{} in {n} places", format_size(clean_total)),
                }))
                .child(div().w(px(72.)).text_right().child("Size"))
                .child(div().w(px(72.)))
            });
        let list = uniform_list(
            "du-rows",
            count,
            cx.processor(move |v, range: std::ops::Range<usize>, _, cx| {
                let p = palette(cx);
                let Some(s) = &v.snapshot else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| s.rows.get(i).map(|r| (i, r.clone())))
                    .map(|(i, r)| {
                        let is_selected = selected.as_ref() == Some(&r.path);
                        let path = r.path.clone();
                        let menu_path = r.path.clone();
                        let toggle = r.path.clone();
                        let colour = if r.is_dir {
                            p.text_muted
                        } else {
                            hsla(map_palette.class(r.class))
                        };
                        let detail = r.detail.clone();
                        let cleanup = r.cleanup.clone();
                        let menu_targets = cleanup
                            .as_ref()
                            .map_or_else(|| vec![r.path.clone()], |c| c.folders.clone());
                        div()
                            .id(("du-row", i))
                            .w_full()
                            .h(px(if r.detail.is_some() { 40. } else { 28. }))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .pl(px(10. + 18. * f32::from(r.depth)))
                            .pr(px(10.))
                            .cursor_pointer()
                            // As the file list marks its selection (an accent bar on muted).
                            .rounded(px(p.row_radius))
                            .when(is_selected, |d| {
                                d.bg(p.muted)
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .shadow(p.bar())
                            })
                            .when(!is_selected, |d| d.hover(|s| s.bg(p.row_hover)))
                            .child(
                                div()
                                    .id(("du-disclose", i))
                                    .w(px(10.))
                                    .flex_none()
                                    .text_color(p.text_muted)
                                    .child(match (r.is_dir, r.expanded) {
                                        (false, _) => "",
                                        (true, false) => "▸",
                                        (true, true) => "▾",
                                    })
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.toggle_expanded(toggle.clone(), cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(r.name.to_string_lossy().into_owned())
                                    .children(detail.map(|d| {
                                        div()
                                            .text_size(px(11.))
                                            .text_color(p.text_muted)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(d)
                                    })),
                            )
                            .child(div().w(px(72.)).text_right().child(format_size(r.size)))
                            .when_some(cleanup, |d, c| {
                                let this = cx.weak_entity();
                                let folders = c.folders.clone();
                                d.child(
                                    div().w(px(72.)).flex().justify_end().child(
                                        Button::new(crate::words::on_windows("Recycle", "Trash"))
                                            .id(i)
                                            .aria_label(crate::words::bin(format!(
                                                "Move {} to the Trash",
                                                c.what.label()
                                            )))
                                            .size(ButtonSize::Small)
                                            .variant(Variant::Outline)
                                            .on_activate(move |window, cx| {
                                                let folders = folders.clone();
                                                let _ = this.update(cx, |v, cx| {
                                                    v.trash(folders, window, cx)
                                                });
                                            }),
                                    ),
                                )
                            })
                            .when_some(extra.filter(|_| r.cleanup.is_none()), |d, (_, by)| {
                                d.child(
                                    div()
                                        .w(px(96.))
                                        .whitespace_nowrap()
                                        .text_right()
                                        .text_color(p.text_muted)
                                        .child(match by {
                                            SortBy::Modified => {
                                                r.modified.map(ago).unwrap_or_default()
                                            }
                                            _ if r.is_dir => format_count(r.items),
                                            _ => String::new(),
                                        }),
                                )
                            })
                            .when(r.cleanup.is_none() && extra.is_none(), |d| {
                                d.child(
                                    div()
                                        .w(px(48.))
                                        .h(px(6.))
                                        .rounded(p.corner(3.))
                                        .when(share != keys::Share::Percent, |d| d.bg(p.muted))
                                        .children((share != keys::Share::Percent).then(|| {
                                            div()
                                                .h_full()
                                                .rounded(p.corner(3.))
                                                .bg(colour)
                                                .w(px(48. * r.of_parent.clamp(0., 1.)))
                                        })),
                                )
                                .child(
                                    div()
                                        .w(px(40.))
                                        .text_right()
                                        .text_color(p.text_muted)
                                        .children(
                                            (share != keys::Share::Bar)
                                                .then(|| format!("{:.0} %", r.of_parent * 100.)),
                                        ),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, e: &MouseDownEvent, window, cx| {
                                    window.focus(&v.focus, cx);
                                    if e.click_count >= 2 && r.is_dir {
                                        v.zoom_in(path.clone(), cx);
                                    } else {
                                        v.select(path.clone(), cx);
                                    }
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |v, e: &MouseDownEvent, window, cx| {
                                    v.select(menu_path.clone(), cx);
                                    v.open_menu(menu_targets.clone(), e.position, window, cx);
                                }),
                            )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.list_scroll)
        .flex_1();
        let this = cx.weak_entity();
        let tab_button = |label: &'static str, id: usize, which: ListTab| {
            let this = this.clone();
            Button::new(label)
                .id(id)
                .size(ButtonSize::Small)
                .variant(if tab == which {
                    Variant::Secondary
                } else {
                    Variant::Ghost
                })
                .on_activate(move |_, cx| {
                    let _ = this.update(cx, |v, cx| v.set_list(which, cx));
                })
        };
        div()
            .id("du-list")
            .role(Role::TreeGrid)
            .aria_label(match tab {
                ListTab::Folders => format!("Contents of {}", display_name(&self.zoom())),
                ListTab::Largest => format!("Largest files in {}", display_name(&self.zoom())),
                ListTab::Clean => {
                    format!("Build output and caches in {}", display_name(&self.zoom()))
                }
            })
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(
                div()
                    .id("du-list-tabs")
                    .role(Role::TabList)
                    .flex()
                    .gap(px(4.))
                    .px(px(8.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(tab_button("Folders", 20, ListTab::Folders))
                    .child(tab_button("Largest files", 21, ListTab::Largest))
                    .child(tab_button("Clean up", 22, ListTab::Clean)),
            )
            .child(header)
            .when(tab == ListTab::Clean && count == 0, |d| {
                d.child(div().p(px(16.)).text_color(p.text_muted).child(
                    if self.snapshot.is_some() {
                        format!(
                            "No build output or caches in {}.",
                            display_name(&self.zoom())
                        )
                    } else {
                        "Looking for build output…".to_owned()
                    },
                ))
            })
            .child(list)
    }

    /// The legend (§6.2): a class per row with its share; hover highlights it on the map, a
    /// click keeps only it lit (click again to clear), ▸ lists its top extensions.
    fn render_legend(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.leave_legend(window, cx);
        let p = palette(cx);
        let (map_palette, filter, open) = {
            let r = self.request.lock().unwrap();
            (r.palette, r.filter, r.legend_open)
        };
        let total = self.snapshot.as_ref().map_or(0, |s| s.zoom_size).max(1);
        let rows: Vec<_> = self
            .snapshot
            .iter()
            .flat_map(|s| s.legend.iter().cloned())
            .collect();
        let scheme = self.request.lock().unwrap().scheme;
        let ages = self.snapshot.as_ref().and_then(|s| s.ages);
        // Age colours: a key from the oldest drawn file to the newest.
        let age_key = (scheme == Scheme::Age).then(|| {
            let date = |secs: i64| {
                let t = xx_core::dates::from_unix(secs.max(0)).unwrap_or(std::time::UNIX_EPOCH);
                xx_core::dates::format_date(
                    t,
                    &xx_core::dates::now(),
                    xx_core::dates::DateFormat::system(),
                    xx_core::dates::DateStyle::Absolute,
                )
            };
            let (old, new) =
                ages.map_or((String::new(), String::new()), |(a, b)| (date(a), date(b)));
            div()
                .px(px(10.))
                .py(px(6.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(
                    div()
                        .h(px(10.))
                        .rounded(p.corner(2.))
                        .flex()
                        .overflow_hidden()
                        .children((0..24).map(|i| {
                            div()
                                .flex_1()
                                .h_full()
                                .bg(hsla(map_palette.age(i as f32 / 23.)))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(format!("Oldest {old}"))
                        .child(format!("Newest {new}")),
                )
        });
        let at = self.legend_at;
        let spoken = at.map_or("File types".to_owned(), |class| {
            format!("File types, {}", class.label())
        });
        let mut list = self
            .legend_keys(div().id("du-legend"), p, cx)
            .role(Role::ListBox)
            .aria_label(spoken)
            .flex_none()
            .max_h(px(260.))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(p.border)
            .py(px(4.))
            .text_size(px(12.))
            .children(age_key);
        for (i, row) in rows.into_iter().enumerate() {
            let class = row.class;
            let on = filter == Some(class);
            let expanded = open == Some(class);
            list = list.child(
                div()
                    .id(("du-legend-row", i))
                    .role(Role::ListBoxOption)
                    .aria_label(class.label())
                    .aria_selected(on)
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .cursor_pointer()
                    .rounded(px(p.row_radius))
                    .when(on, |d| d.bg(p.muted).shadow(p.bar()))
                    .when(!on && at == Some(class), |d| d.bg(p.row_hover))
                    .when(!on, |d| d.hover(|s| s.bg(p.row_hover)))
                    .on_hover(cx.listener(move |v, hovered: &bool, _, cx| {
                        let h = hovered.then_some(class);
                        v.want(|r| r.highlight = h, cx);
                    }))
                    .on_click(cx.listener(move |v, _, _, cx| v.filter_type(class, cx)))
                    .child(
                        div()
                            .id(("du-legend-open", i))
                            .w(px(10.))
                            .text_color(p.text_muted)
                            .child(if expanded { "▾" } else { "▸" })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                cx.stop_propagation();
                                v.expand_type(class, cx);
                            })),
                    )
                    .child(
                        div()
                            .size(px(12.))
                            .rounded(p.corner(2.))
                            .bg(hsla(map_palette.class(class))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(class.label()),
                    )
                    .child(div().w(px(72.)).text_right().child(format_size(row.size)))
                    .child(
                        div()
                            .w(px(40.))
                            .text_right()
                            .text_color(p.text_muted)
                            .child(format!("{:.0} %", row.size as f64 * 100. / total as f64)),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_right()
                            .text_color(p.text_muted)
                            .child(files_label(format_count_short(row.files), row.files)),
                    ),
            );
            if expanded {
                for (ext, size, files) in row.extensions {
                    list = list.child(
                        div()
                            .h(px(22.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .pl(px(48.))
                            .pr(px(10.))
                            .text_color(p.text_muted)
                            .child(div().flex_1().child(if ext.is_empty() {
                                "(no extension)".to_owned()
                            } else {
                                format!(".{ext}")
                            }))
                            .child(div().w(px(72.)).text_right().child(format_size(size)))
                            .child(
                                div()
                                    .w(px(96.))
                                    .whitespace_nowrap()
                                    .text_right()
                                    .child(files_label(format_count(files), files)),
                            ),
                    );
                }
            }
        }
        list
    }

    /// MAC-D8: read the scanned volume's APFS container off the UI thread, and say where the
    /// space the scan didn't count goes. Only for a volume's root: a folder's scan is a part.
    #[cfg(target_os = "macos")]
    fn explain_disk(&mut self, tree: Arc<Tree>, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let task = cx.background_spawn(async move {
            let space = xx_sys::apfs::read(&root)?;
            let at_root = root == Path::new("/")
                || space
                    .volumes
                    .iter()
                    .any(|v| v.mount.as_deref() == Some(&*root));
            if !at_root {
                return None;
            }
            let counted = tree.size(xx_du::ROOT, SizeMode::Allocated);
            let mut text = xx_sys::apfs::explain(&space, counted, &root, format_size);
            // What was counted differently from its length.
            let (mut clones, mut dataless) = (0u64, 0u64);
            for id in 0..tree.len() as u32 {
                let f = tree.flags(id);
                clones += u64::from(f & xx_du::flags::CLONE != 0);
                dataless += u64::from(f & xx_du::flags::DATALESS != 0);
            }
            if clones > 0 {
                text.push_str(&format!(
                    " {} APFS {} counted for the space only they use.",
                    format_count(clones),
                    if clones == 1 {
                        "clone is"
                    } else {
                        "clones are"
                    }
                ));
            }
            if dataless > 0 {
                text.push_str(&format!(
                    " {} iCloud {} only in the cloud.",
                    format_count(dataless),
                    if dataless == 1 {
                        "file is"
                    } else {
                        "files are"
                    }
                ));
            }
            Some((space.container_used, text))
        });
        cx.spawn(async move |this, cx| {
            let note = task.await;
            this.update(cx, |this, cx| {
                this.disk_note = note;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Before a share is scanned (N19): what scanning it costs, and Scan.
    fn render_ask_first(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (address, protocol) = self
            .share
            .as_ref()
            .map(|s| {
                let place = s
                    .address
                    .clone()
                    .unwrap_or_else(|| self.root.display().to_string());
                (place, s.protocol.clone())
            })
            .unwrap_or_else(|| (self.root.display().to_string(), "not scanned yet".into()));
        let (title, about) = if self.share.is_some() {
            (
                "This folder is on a network share",
                format!(
                    "Scanning reads every folder over the network. It can take a long \
                     time, and slows the server for everyone using it, so xxplorer reads \
                     with {SHARE_THREADS} threads at most. The result is kept, so the \
                     folder opens at once next time."
                ),
            )
        } else {
            (
                "This tab is from your last session",
                "No scan of this folder was kept, so its map has to be made again.".to_owned(),
            )
        };
        let this = cx.weak_entity();
        div()
            .id("du-ask-first")
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .max_w(px(460.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(format!("{address} · {protocol}")),
                    )
                    .child(div().text_size(px(13.)).child(about))
                    .child(
                        Button::new("Scan")
                            .id(40)
                            .variant(Variant::Default)
                            .on_activate(move |_, cx| {
                                let _ = this.update(cx, |v, cx| v.rescan(cx));
                            }),
                    ),
            )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let g = &self.progress;
        let mode = self.mode();
        let total = match mode {
            SizeMode::Allocated => g.allocated,
            SizeMode::Apparent => g.apparent,
        };
        let state = match self.state {
            ScanState::Scanning => format!(
                "Scanning… {} items · {}",
                format_count(g.items),
                format_size(total)
            ),
            ScanState::Done => format!("{} items · {}", format_count(g.items), format_size(total)),
            ScanState::Cancelled => {
                format!(
                    "Cancelled · {} items · {}",
                    format_count(g.items),
                    format_size(total)
                )
            }
            ScanState::Imported => {
                format!(
                    "{} items · {} · from an ncdu export",
                    format_count(g.items),
                    format_size(total)
                )
            }
            ScanState::AskFirst if self.share.is_some() => {
                "Not scanned yet · on a network share".to_owned()
            }
            ScanState::AskFirst => "Not scanned yet".to_owned(),
            ScanState::Cached(at) => {
                format!(
                    "{} items · {} · scanned {}",
                    format_count(g.items),
                    format_size(total),
                    ago(at)
                )
            }
        };
        let notice = self.notice.clone();
        let free = self.free.map(|f| format!("{} free", format_size(f)));
        let path = match (&self.snapshot, self.hover) {
            (Some(s), Some((i, _))) => s.tile_path(i).display().to_string(),
            _ => match (self.state, &self.selected) {
                (ScanState::Scanning, _) => g.current.display().to_string(),
                (_, Some(sel)) => sel.display().to_string(),
                _ => String::new(),
            },
        };
        // The last action's outcome, unless the pointer is on a tile.
        let path = match (notice, self.hover) {
            (Some(n), None) => n,
            _ => path,
        };
        div()
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .border_t_1()
            .border_color(p.border)
            .text_size(px(12.))
            .text_color(p.text_muted)
            .child(div().flex_none().child(state))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(path),
            )
            .when(g.errors > 0, |d| {
                d.child(format!("{} unreadable", g.errors))
            })
            .when(self.current.changed, |d| {
                let zoom = self.zoom();
                d.child(
                    div()
                        .id("du-folder-changed")
                        .flex_none()
                        .cursor_pointer()
                        .text_color(p.text)
                        .hover(|s| s.underline())
                        .child("This folder changed since the scan · Rescan it")
                        .on_click(
                            cx.listener(move |v, _, _, cx| v.rescan_folder(zoom.clone(), cx)),
                        ),
                )
            })
            .children(free)
            .when_some(self.disk_note.clone(), |d, (used, text)| {
                d.child(
                    div()
                        .id("du-disk-note")
                        .cursor_pointer()
                        .hover(|s| s.text_color(p.text))
                        .child(format!("{} used on disk", format_size(used)))
                        .on_click(cx.listener(move |v, _, _, cx| v.notice(text.clone(), cx))),
                )
            })
            .child(format!("{:.1} s", g.elapsed.as_secs_f32()))
    }
}

/// `~/.cache/xxplorer/du` (§3.5).
fn cache_dir() -> PathBuf {
    xx_desktop::xdg::cache_home().join("xxplorer/du")
}

/// "3 days ago", "5 weeks ago", "2 years ago", "just now".
pub(crate) fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map_or(0, |d| d.as_secs());
    let (n, unit) = match s {
        0..60 => return "just now".into(),
        60..3600 => (s / 60, "minute"),
        3600..86_400 => (s / 3600, "hour"),
        // Days up to two weeks, weeks up to two months, months up to two years.
        86_400..1_209_600 => (s / 86_400, "day"),
        1_209_600..5_184_000 => (s / 604_800, "week"),
        5_184_000..63_072_000 => (s / 2_592_000, "month"),
        _ => (s / 31_536_000, "year"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl Render for DiskUsageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        self.list_keys(div().id("disk-usage"), cx)
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|v, _: &DiskUsageNext, _, cx| v.step(1, cx)))
            .on_action(cx.listener(|v, _: &DiskUsagePrevious, _, cx| v.step(-1, cx)))
            .on_action(cx.listener(|v, _: &DiskUsageZoomIn, _, cx| v.zoom_into_selection(cx)))
            .on_action(cx.listener(|v, _: &DiskUsageZoomOut, _, cx| v.zoom_out(cx)))
            .on_action(cx.listener(|v, _: &DiskUsageExpand, _, cx| {
                if let Some(row) = v
                    .selected_row()
                    .and_then(|i| v.snapshot.as_ref().map(|s| s.rows[i].clone()))
                    .filter(|r| r.is_dir)
                {
                    v.toggle_expanded(row.path, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageToggleSize, _, cx| v.toggle_size(cx)))
            .on_action(cx.listener(|v, _: &DiskUsageRescan, _, cx| v.rescan(cx)))
            .on_action(cx.listener(|v, _: &DiskUsageTrash, window, cx| {
                if let Some(p) = v.selected.clone() {
                    v.trash(v.targets(&p), window, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageDelete, window, cx| {
                if let Some(p) = v.selected.clone() {
                    v.confirm_delete(v.targets(&p), window, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageUndo, _, cx| v.undo(cx)))
            .on_action(cx.listener(|v, _: &DiskUsageReveal, _, cx| {
                if let Some(p) = v.selected.clone() {
                    cx.emit(DiskUsageEvent::Reveal(p));
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageMenu, window, cx| {
                if let Some(p) = v.selected.clone() {
                    let at = v.map_origin.get() + point(gpui::px(40.), gpui::px(40.));
                    v.open_menu(v.targets(&p), at, window, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background)
            .text_color(p.text)
            .child(self.render_toolbar(cx))
            .when(self.state == ScanState::AskFirst, |d| {
                d.child(self.render_ask_first(cx))
            })
            .when(self.state != ScanState::AskFirst, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(self.render_map(window, cx))
                        .child(
                            div()
                                .w(px(380.))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .border_l_1()
                                .border_color(palette(cx).border)
                                .child(self.render_list(cx))
                                .child(self.render_legend(window, cx)),
                        ),
                )
            })
            .child(self.render_status(cx))
            .child(self.render_overlays(window))
    }
}

/// "1 file", "438 k files".
fn files_label(count: String, n: u64) -> String {
    if n == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

#[cfg(test)]
mod tests {
    use super::{SHARE_THREADS, scan_threads};
    use crate::theme::ThemeChoice;
    use gpui::WindowAppearance;
    use xx_du::Class;
    use xx_du::treemap::MapPalette;

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
        let lum = |c: [u8; 3]| {
            let ch = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.039_28 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// plan-ncdu.md D3's exit: the map's colours read on the map background of every theme
    /// (light, dark, dark-chrome's light content, high contrast), in both system appearances.
    #[test]
    fn ago_picks_a_readable_unit() {
        use std::time::{Duration, SystemTime};
        let at = |secs: u64| super::ago(SystemTime::now() - Duration::from_secs(secs));
        assert_eq!(at(5), "just now");
        assert_eq!(at(3 * 3600 + 5), "3 hours ago");
        assert_eq!(at(86_400 + 5), "1 day ago");
        assert_eq!(at(13 * 86_400 + 5), "13 days ago");
        assert_eq!(at(5 * 7 * 86_400 + 5), "5 weeks ago");
        assert_eq!(at(200 * 86_400), "6 months ago");
        assert_eq!(at(3 * 365 * 86_400 + 5), "3 years ago");
    }

    #[test]
    fn a_zoomed_tile_goes_from_its_place_to_the_whole_map() {
        let tile = xx_du::treemap::Rect {
            x: 50.,
            y: 20.,
            w: 25.,
            h: 40.,
        };
        assert_eq!(super::zoomed(tile, 0., 100., 80.), (0., 0., 100., 80.));
        // Then the tile's corner is the map's, and it is as large.
        assert_eq!(
            super::zoomed(tile, 1., 100., 80.),
            (-200., -40., 400., 160.)
        );
    }

    #[test]
    fn map_colours_pass_contrast_in_every_theme() {
        for choice in ThemeChoice::ALL {
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                let p = crate::theme::palette_for(choice, appearance);
                let c = gpui::Rgba::from(p.background);
                let bg = [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
                let map = MapPalette::new(p.dark, bg);
                for class in Class::ALL {
                    let r = contrast(map.class(class), bg);
                    assert!(
                        r >= 3.0,
                        "{choice:?}/{appearance:?}: {class:?} {r:.2}:1 on {bg:02x?}"
                    );
                }
                for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let r = contrast(map.age(t), bg);
                    assert!(r >= 3.0, "{choice:?}/{appearance:?}: age {t} {r:.2}:1");
                }
            }
        }
    }

    #[test]
    fn a_share_is_scanned_with_few_threads() {
        assert_eq!(
            scan_threads(None, false),
            0,
            "local: the scanner's own count"
        );
        assert_eq!(scan_threads(Some(12), false), 12);
        assert_eq!(scan_threads(None, true), SHARE_THREADS);
        assert_eq!(scan_threads(Some(32), true), SHARE_THREADS);
        assert_eq!(scan_threads(Some(2), true), 2, "fewer if asked");
        assert_eq!(scan_threads(Some(0), true), 1);
    }
}
