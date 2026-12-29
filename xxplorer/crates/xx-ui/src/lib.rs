//! xxplorer's GPUI views. Only this crate and the binary depend on GPUI/mkit (plan §4.1).

mod about;
mod app_window;
pub mod assets;
mod convert;
pub use about::{COMMIT, VERSION};
pub use blackbird::csd;
#[cfg(target_os = "macos")]
mod cli_tools;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod default_app;
pub mod diskusage;
mod doctor;
mod downloads;
mod drafts;
pub mod extract;
mod folder_looks;
#[cfg(windows)]
mod folder_opener;
pub mod gallery;
pub mod hidden;
pub mod image_lru;
pub mod imager;
pub mod keymap;
mod keymap_editor;
mod libraries;
pub mod mac_frame;
#[cfg(target_os = "macos")]
mod mac_services;
#[cfg(target_os = "macos")]
mod menu_bar_item;
mod menu_choices;
pub mod menubar;
pub mod motion;
#[cfg(any(target_os = "macos", windows))]
mod notices;
mod openers;
mod operations;
#[cfg(windows)]
pub mod own_files;
pub mod palette;
pub mod pinned;
pub mod places;
pub mod plasma;
pub mod plugged;
pub mod preview_width;
mod quit;
mod recents;
pub mod scale;
pub mod searches;
pub mod send_to;
mod session;
pub mod settings;
mod settings_pane;
pub mod shell;
pub mod sidebar_mode;
mod spring;
pub mod system_icons;
pub mod tags;
mod terminal_panel;
#[cfg(all(target_os = "macos", feature = "test-socket"))]
pub mod test_socket;
pub mod text_keys;
pub mod theme;
pub mod thumbnails;
mod trash_limits;
pub mod visits;
pub mod volumes;
pub mod welcome;
pub mod widgets;
pub mod words;
pub mod workspace;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scale::px;
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, EntityId, Global, TitlebarOptions, WindowBounds,
    WindowDecorations, WindowHandle, WindowId, WindowOptions, point, size,
};
use workspace::Workspace;
use xx_core::ViewStore;
use xx_core::session::{WindowMode, WindowState};
use xx_desktop::apps::AppIndex;
use xx_desktop::icons::IconTheme;
use xx_desktop::mime::MimeDb;
use xx_sys::dbus::{LocationsSnapshot, OpenTarget, Request};

pub const APP_ID: &str = "dev.xxplorer.Xxplorer";

/// Shared, read-mostly desktop data (plan §6.2), loaded once at startup.
#[derive(Clone)]
pub struct Desktop {
    pub mime: Arc<MimeDb>,
    pub apps: Arc<AppIndex>,
}
impl Global for Desktop {}

/// Per-folder view properties shared by all windows (plan §5 "Views").
pub struct Views(pub ViewStore);
impl Global for Views {}

/// Kind icons: the design's line glyphs (default), a bundled raster set, or the system icon
/// theme (plan §6.2, §9 M2 Q3).
#[derive(Default)]
pub struct IconPrefs {
    pub style: xx_core::IconStyle,
    /// The desktop's icon theme, loaded in the background at startup: file icons in the System
    /// style, and application icons in every style.
    pub theme: Option<Arc<IconTheme>>,
    pub loading: bool,
    /// Home and the XDG user directories, which get their own folder icon in the bundled sets.
    pub special_folders: Vec<(std::path::PathBuf, &'static str)>,
}
impl Global for IconPrefs {}

/// Switch the icon style. The first call loads the icon theme's index off the UI thread and
/// repaints every window when it's ready.
pub fn set_icon_style(style: xx_core::IconStyle, dark: bool, cx: &mut App) {
    let prefs = cx.default_global::<IconPrefs>();
    prefs.style = style;
    if prefs.theme.is_some() || prefs.loading {
        cx.refresh_windows();
        return;
    }
    prefs.loading = true;
    let task = cx.background_spawn(async move {
        let name = xx_desktop::icons::configured_theme(dark);
        let t = IconTheme::load(&name);
        tracing::info!(
            "icon theme {name}: {}",
            if t.is_empty() { "not found" } else { "loaded" }
        );
        Arc::new(t)
    });
    cx.spawn(async move |cx| {
        let theme = task.await;
        cx.update(|cx| {
            let prefs = cx.default_global::<IconPrefs>();
            prefs.theme = Some(theme);
            prefs.loading = false;
            cx.refresh_windows();
        });
    })
    .detach();
}

/// An application's icon from its desktop entry's `Icon=`, else the theme's generic
/// executable icon; `None` until the theme has loaded. `size` is the drawn size in logical
/// pixels; the lookup asks for twice that so it stays sharp at 2× scale.
pub fn app_icon(
    entry: &xx_desktop::apps::DesktopEntry,
    size: f32,
    cx: &App,
) -> Option<std::path::PathBuf> {
    let theme = cx.try_global::<IconPrefs>()?.theme.as_ref()?;
    let px = (size * 2.).round() as u32;
    entry
        .icon
        .as_deref()
        .and_then(|icon| theme.app_icon(icon, px))
        .or_else(|| theme.lookup("application-x-executable", px))
}

/// Listing lines behind D-Bus `Locations`, selected tabs only, active pane first.
#[derive(Default)]
struct Published {
    lines: BTreeMap<EntityId, String>,
    visible: BTreeMap<WindowId, Vec<EntityId>>,
    snapshot: Option<LocationsSnapshot>,
}
impl Global for Published {}

impl Published {
    fn flush(&self) {
        if let Some(s) = &self.snapshot {
            *s.lock().unwrap() = self
                .visible
                .values()
                .flatten()
                .filter_map(|pane| self.lines.get(pane))
                .cloned()
                .collect();
        }
    }
}

pub(crate) fn publish(id: EntityId, line: String, cx: &mut App) {
    let p = cx.default_global::<Published>();
    p.lines.insert(id, line);
    p.flush();
}

pub(crate) fn unpublish(id: EntityId, cx: &mut App) {
    let p = cx.default_global::<Published>();
    p.lines.remove(&id);
    p.flush();
}

/// Where `Locations` lines go when no xxplorer service is running (the standalone Disk Usage
/// app serves them under its own name).
pub(crate) fn set_locations_snapshot(snapshot: LocationsSnapshot, cx: &mut App) {
    cx.default_global::<Published>().snapshot = Some(snapshot);
}

pub(crate) fn visible_panes(id: WindowId, panes: Vec<EntityId>, cx: &mut App) {
    let published = cx.default_global::<Published>();
    published.visible.insert(id, panes);
    published.flush();
}

#[derive(Default)]
struct RecentWindow(Option<AnyWindowHandle>);
impl Global for RecentWindow {}

pub(crate) fn remember_window(window: AnyWindowHandle, cx: &mut App) {
    cx.default_global::<RecentWindow>().0 = Some(window);
    session::activate(window.window_id(), cx);
}

pub fn workspace_closed(id: WindowId, cx: &mut App) {
    let published = cx.default_global::<Published>();
    published.visible.remove(&id);
    published.flush();
    session::close(id, cx);
    menubar::window_closed(cx);
}

pub fn init_session(cx: &mut App) {
    session::init(cx);
}

/// Process-wide setup: fonts, key bindings, theme, desktop data. Call once inside
/// `Application::run`.
/// Whether another process may own what only one can: the download list, the saved session and
/// the conversion queue.
static BESIDE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn beside_xxplorer() -> bool {
    BESIDE.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var_os("XXPLORER_MULTI_INSTANCE").is_some()
}

/// [`init`] for the apps that ship with xxplorer (`xxdu`, `xximg`), which leave to it what only
/// one process can own, whichever started first.
pub fn init_companion(cx: &mut App) {
    BESIDE.store(true, std::sync::atomic::Ordering::Relaxed);
    init(cx);
}

pub fn init(cx: &mut App) {
    // The installer's shortcut carries it too, so a pinned xxplorer and its windows are one
    // button on the taskbar (WIN-K01).
    #[cfg(windows)]
    if !beside_xxplorer() {
        cx.set_app_identity(APP_ID, "xxplorer");
    }
    assets::load_fonts(cx);
    // The built-in bindings with keymap.toml's preset and changes (plan §4.5).
    keymap::init(cx);
    // A theme must exist before the first frame; windows re-resolve it from the system
    // appearance once they know it.
    settings::init(cx);
    hidden::init(cx);
    plasma::init(cx);
    folder_looks::init(cx);
    #[cfg(not(target_os = "linux"))]
    system_icons::init(cx);
    #[cfg(target_os = "macos")]
    {
        text_keys::init(cx);
        shell::network::init(cx);
    }
    // SFTP and xs:// mounts a killed xxplorer left behind (XXPLORER-N4).
    #[cfg(target_os = "linux")]
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        cx.background_executor()
            .spawn(async move {
                let swept =
                    xx_sys::network::leftovers::sweep(&xx_sys::network::leftovers::roots(&runtime));
                for path in &swept.unmounted {
                    tracing::info!("unmounted a dead remote folder: {}", path.display());
                }
            })
            .detach();
    }
    // Relative dates (B16): "Today" turns into "Yesterday" at midnight without other changes.
    cx.spawn(async |cx| {
        loop {
            let wait = xx_core::dates::until_midnight(&xx_core::dates::now());
            cx.background_executor()
                .timer(wait + std::time::Duration::from_secs(1))
                .await;
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
    scale::set(settings::scale(cx));
    theme::use_fonts(cx);
    theme::apply_with_accent(
        settings::theme_choice(cx),
        gpui::WindowAppearance::Dark,
        settings::accent(cx),
        settings::corners(cx) == xx_core::config::Corners::Sharp,
        settings::tint(cx),
        cx,
    );
    cx.set_global(Desktop {
        mime: Arc::new(MimeDb::load()),
        apps: Arc::new(AppIndex::load()),
    });
    searches::init(cx);
    libraries::init(cx);
    pinned::init(cx);
    tags::init(cx);
    visits::init(cx);
    cx.set_global(Views(ViewStore::load(
        xx_desktop::xdg::state_home()
            .join("xxplorer")
            .join(ViewStore::FILE),
    )));
    settings::apply_new_folder_view(cx);
    let home = xx_desktop::xdg::home();
    let user_dirs =
        std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
    cx.set_global(IconPrefs {
        special_folders: xx_desktop::kind_icons::special_folders(&home, user_dirs.as_deref()),
        ..IconPrefs::default()
    });
    operations::init(cx);
    downloads::init(cx);
    drafts::init(cx);
    quit::init(cx);
    #[cfg(target_os = "macos")]
    notices::init(cx);
    #[cfg(windows)]
    if !beside_xxplorer() {
        // Starting a notifier clears the history for the shared installer identity.
        notices::init(cx);
    }
    convert::presets::init(cx);
    thumbnails::init(cx);
    trash_limits::apply(cx);
    plugged::init(cx);
    volumes::init(cx);
    imager::init(cx);
    shell::watch_wakes(cx);
    places::init(cx);
    sidebar_mode::init(cx);
    preview_width::init(cx);
    send_to::init(cx);
    #[cfg(target_os = "macos")]
    {
        mac_services::init(cx);
        menu_bar_item::init(cx);
    }
    let _ = recents::quick(cx);
    shell::service_menus::init(cx);
    let style = std::env::var("XXPLORER_ICONS")
        .ok()
        .and_then(|v| xx_core::IconStyle::from_token(&v))
        .unwrap_or(cx.global::<Views>().0.icon_style);
    set_icon_style(style, theme::palette(cx).dark, cx);
}

/// Apply an icon style picked in the UI and remember it with the view properties.
pub fn choose_icon_style(style: xx_core::IconStyle, cx: &mut App) {
    if cx.has_global::<Views>() {
        gpui::BorrowAppContext::update_global::<Views, _>(cx, |v, _| {
            v.0.icon_style = style;
            if let Err(e) = v.0.save() {
                tracing::warn!("saving icon style: {e}");
            }
        });
    }
    set_icon_style(style, theme::palette(cx).dark, cx);
}

/// Serve D-Bus requests from `rx` (see `xx_sys::dbus`), and publish window locations into
/// `snapshot`.
pub fn serve_requests(
    rx: async_channel::Receiver<Request>,
    snapshot: LocationsSnapshot,
    cx: &mut App,
) {
    cx.default_global::<Published>().snapshot = Some(snapshot);
    cx.spawn(async move |cx| {
        while let Ok(req) = rx.recv().await {
            cx.update(|cx| handle_request(req, cx));
        }
    })
    .detach();
}

/// Split targets into (folder to show, items to select in it).
fn targets(paths: &[PathBuf], select: bool) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut out: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for p in paths {
        // On a share that isn't mounted, nothing can be looked at yet: go there, which mounts
        // it, and a file is shown selected in its folder then (N15).
        let unmounted = shell::unmounted_share(p).is_some();
        let (dir, item) = if select || (!unmounted && !p.is_dir()) {
            (
                p.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| "/".into()),
                Some(p.clone()),
            )
        } else {
            (p.clone(), None)
        };
        match out.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, items)) => items.extend(item),
            None => out.push((dir, item.into_iter().collect())),
        }
    }
    out
}

/// The window to answer in: the active one, else the last one used, else any.
pub(crate) fn frontmost_workspace(cx: &App) -> Option<WindowHandle<Workspace>> {
    let windows = cx.windows();
    let recent = cx.try_global::<RecentWindow>().and_then(|w| w.0);
    cx.active_window()
        .into_iter()
        .chain(recent)
        .filter(|w| windows.contains(w))
        .chain(windows.iter().copied())
        .find_map(|w| w.downcast::<Workspace>())
}

pub fn handle_request(req: Request, cx: &mut App) {
    let properties = matches!(req, Request::Properties { .. });
    let (mut paths, select, target) = match req {
        Request::Connect { address, .. } => return connect_request(address, cx),
        Request::Download { links, folder, .. } => return download_request(links, folder, cx),
        Request::Open {
            paths,
            select,
            target,
            ..
        } => (paths, select, target),
        Request::Properties { paths } => (paths, true, OpenTarget::Current),
    };
    if properties && paths.is_empty() {
        return;
    }
    let existing = frontmost_workspace(cx);
    // S12: another app (or `xxplorer PATH`) asking for a folder: this window, a tab or a
    // window. `--tab` and `--new-window` say for themselves.
    let target = if target == OpenTarget::Current && !paths.is_empty() && !properties {
        match crate::settings::general(cx).external_open {
            xx_core::config::ExternalOpen::Reuse => OpenTarget::Current,
            xx_core::config::ExternalOpen::Tab => OpenTarget::Tab,
            xx_core::config::ExternalOpen::Window => OpenTarget::Window,
        }
    } else {
        target
    };
    if paths.is_empty() && !select && target == OpenTarget::Current {
        if let Some(existing) = existing {
            let _ = existing.update(cx, |_, window, _| window.activate_window());
            return;
        }
        // S10: the last session, home, or a chosen folder. The session is saved either way.
        match crate::settings::general(cx).startup {
            xx_core::config::Startup::Session => {
                if session::restore(cx) {
                    return;
                }
            }
            xx_core::config::Startup::Home => {}
            xx_core::config::Startup::Folder(folder) => {
                if folder.is_dir() {
                    paths = vec![folder];
                } else {
                    // Home, with a bar that says why.
                    match open_window(xx_desktop::xdg::home(), cx) {
                        Ok(handle) => {
                            let _ = handle.update(cx, |workspace, _, cx| {
                                workspace.note_problem(
                                    xx_core::problem::Problem::new(
                                        xx_core::problem::Kind::StartupGone,
                                        folder,
                                    ),
                                    cx,
                                )
                            });
                        }
                        Err(e) => tracing::warn!("opening a window: {e}"),
                    }
                    return;
                }
            }
        }
    }
    let mut groups = targets(&paths, select);
    if target == OpenTarget::Tab {
        if let Some(existing) = existing {
            let _ = existing.update(cx, |workspace, window, cx| {
                workspace.open_tabs(groups, window, cx);
                window.activate_window();
            });
        } else {
            let mut groups = groups.into_iter();
            let (first, selection) = groups
                .next()
                .unwrap_or_else(|| (xx_desktop::xdg::home(), Vec::new()));
            match open_window_selecting(first, selection, cx) {
                Ok(handle) => {
                    if groups.len() != 0 {
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.add_background_tabs(groups, window, cx);
                        });
                    }
                }
                Err(e) => tracing::warn!("opening a window: {e}"),
            }
        }
        return;
    }
    if groups.is_empty() {
        groups.push((xx_desktop::xdg::home(), Vec::new()));
    }
    for (i, (dir, items)) in groups.into_iter().enumerate() {
        let property_target = if properties {
            items.first().cloned()
        } else {
            None
        };
        match existing.filter(|_| target == OpenTarget::Current && i == 0) {
            Some(window) => {
                let _ = window.update(cx, |workspace, window, cx| {
                    workspace.reveal(dir, items, window, cx);
                    if let Some(path) = property_target {
                        workspace.show_properties(path, window, cx);
                    }
                });
            }
            None => match open_window_selecting(dir, items, cx) {
                Ok(handle) => {
                    if let Some(path) = property_target {
                        let _ = handle.update(cx, |workspace, window, cx| {
                            workspace.show_properties(path, window, cx);
                        });
                    }
                }
                Err(e) => tracing::warn!("opening a window: {e}"),
            },
        }
    }
}

/// An `smb://` or `nfs://` link from another app, or `xxplorer smb://…` (share backlog N10):
/// Connect to Server with that address in the most recent window, or a new one at Home.
/// The front window, or a new one at home.
fn some_workspace(cx: &mut App) -> Option<WindowHandle<Workspace>> {
    frontmost_workspace(cx).or_else(|| {
        open_window(xx_desktop::xdg::home(), cx)
            .inspect_err(|e| tracing::warn!("opening a window: {e}"))
            .ok()
    })
}

/// Whether `text` is one link that can be downloaded.
pub fn is_download_link(text: &str) -> bool {
    downloads::only_links(text).is_some_and(|links| links == [text])
}

/// `xxplorer --download` (DL-04.3): the links join the list, in the front window's panel.
fn download_request(links: Vec<String>, folder: Option<PathBuf>, cx: &mut App) {
    let folder = folder.unwrap_or_else(|| downloads::downloads_folder(&settings::downloads(cx)));
    let Some(window) = some_workspace(cx) else {
        return;
    };
    let _ = window.update(cx, |workspace, window, cx| {
        window.activate_window();
        workspace.download_links(links, folder, window, cx);
    });
}

fn connect_request(address: String, cx: &mut App) {
    let Some(window) = some_workspace(cx) else {
        return;
    };
    let _ = window.update(cx, |workspace, window, cx| {
        window.activate_window();
        workspace.connect(&address, window, cx);
    });
}

/// The system draws the title bar and its buttons. On Windows that stays so until the owner has
/// chosen between it and our header (WIN-DEC2).
pub(crate) const SYSTEM_TITLE_BAR: bool = cfg!(any(target_os = "macos", windows));

pub fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(centered(
            // The compositor's logical pixels; the minimum below grows with the UI scale.
            size(gpui::px(1280.), gpui::px(800.)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(400.))),
        titlebar: Some(TitlebarOptions {
            // Replaced by "‹folder› — xxplorer" on the first render.
            title: Some("xxplorer".into()),
            // The header is the title bar (MAC-A2).
            appears_transparent: cfg!(target_os = "macos"),
            traffic_light_position: cfg!(target_os = "macos")
                .then(|| mac_frame::lights(theme::panels())),
        }),
        // KWin otherwise draws its own title bar above our header bar (plan §2.2).
        window_decorations: Some(if SYSTEM_TITLE_BAR {
            WindowDecorations::Server
        } else {
            WindowDecorations::Client
        }),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

pub fn open_window(location: PathBuf, cx: &mut App) -> anyhow::Result<WindowHandle<Workspace>> {
    open_window_selecting(location, Vec::new(), cx)
}

pub fn open_window_selecting(
    location: PathBuf,
    select: Vec<PathBuf>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let handle = open_workspace(WindowState::single(location), select, cx)?;
    // S10: new windows (not restored ones) can begin in split view.
    if crate::settings::general(cx).startup_split {
        let _ = handle.update(cx, |workspace, window, cx| {
            workspace.toggle_split(window, cx)
        });
    }
    Ok(handle)
}

/// A window of this size in the middle of the screen, or as much of it as the screen has.
pub(crate) fn centered(opens: gpui::Size<gpui::Pixels>, cx: &App) -> Bounds<gpui::Pixels> {
    let bounds = Bounds::centered(None, opens, cx);
    match cx.primary_display() {
        Some(display) => fit(bounds, room(&*display)),
        None => bounds,
    }
}

/// Where a window's contents can be on `display`. A window on Windows has its title bar and edges
/// around them, which GPUI counts half above and half below.
fn room(display: &dyn gpui::PlatformDisplay) -> Bounds<gpui::Pixels> {
    let space = display.visible_bounds();
    if !cfg!(windows) {
        return space;
    }
    let edge = point(gpui::px(8.), gpui::px(20.));
    Bounds::from_corners(space.origin + edge, space.bottom_right() - edge)
}

/// `window` moved and shrunk as little as it takes to be all on a display's `space`.
fn fit(window: Bounds<gpui::Pixels>, space: Bounds<gpui::Pixels>) -> Bounds<gpui::Pixels> {
    let within = window.size.min(&space.size);
    let far = space.bottom_right() - point(within.width, within.height);
    let origin = window.origin.max(&space.origin).min(&far);
    Bounds::new(origin, within)
}

pub(crate) fn open_workspace(
    state: WindowState,
    select: Vec<PathBuf>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let (geometry, native) = (state.geometry, state.native.clone());
    open_window_with(geometry, native, cx, move |window, cx| {
        Workspace::new(state, select, window, cx)
    })
}

/// How many file windows are open.
pub(crate) fn workspace_windows(cx: &App) -> usize {
    (cx.windows().into_iter())
        .filter(|window| window.downcast::<Workspace>().is_some())
        .count()
}

/// The size of the window used last, for the next new one (S13).
pub(crate) struct LastWindowSize(pub gpui::Size<gpui::Pixels>);
impl Global for LastWindowSize {}

/// The bounds for a new window: the last one's size if Settings says so, on the screen.
fn new_window_bounds(cx: &App) -> Option<WindowBounds> {
    use xx_core::config::NewWindowSize;
    let last = cx.try_global::<LastWindowSize>()?.0;
    if crate::settings::general(cx).new_window_size != NewWindowSize::Last {
        return None;
    }
    Some(WindowBounds::Windowed(centered(last, cx)))
}

/// A window at `geometry` with the workspace `build` makes.
pub(crate) fn open_window_with(
    geometry: Option<xx_core::session::Geometry>,
    mut native: Option<Vec<u8>>,
    cx: &mut App,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<Workspace>) -> Workspace + 'static,
) -> anyhow::Result<WindowHandle<Workspace>> {
    let mut options = window_options(cx);
    if geometry.is_none()
        && let Some(bounds) = new_window_bounds(cx)
    {
        options.window_bounds = Some(bounds);
    }
    if let Some(g) = geometry {
        let bounds = Bounds::new(
            // The saved geometry is the compositor's logical pixels, not design units.
            point(gpui::px(g.x as f32), gpui::px(g.y as f32)),
            size(gpui::px(g.width as f32), gpui::px(g.height as f32)),
        );
        // On the Mac the position is the display's, which may have gone since.
        let bounds = if cfg!(target_os = "macos") {
            let display = (cx.displays().into_iter())
                .find(|display| display.uuid().ok().map(|id| id.as_u128()) == g.display);
            if display.is_none() {
                native = None;
            }
            let display = display.or_else(|| cx.primary_display());
            options.display_id = display.as_ref().map(|display| display.id());
            display.map_or(bounds, |display| fit(bounds, display.visible_bounds()))
        } else if cfg!(windows) {
            // A screen may have been unplugged, or be smaller now.
            (cx.displays().into_iter())
                .find(|display| display.bounds().intersects(&bounds))
                .or_else(|| cx.primary_display())
                .map_or(bounds, |display| fit(bounds, room(&*display)))
        } else {
            bounds
        };
        options.window_bounds = Some(match g.mode {
            WindowMode::Normal => WindowBounds::Windowed(bounds),
            WindowMode::Maximized => WindowBounds::Maximized(bounds),
            WindowMode::Fullscreen => WindowBounds::Fullscreen(bounds),
        });
    }
    let handle = cx.open_window(options, move |window, cx| {
        theme::system_appearance(window.appearance(), cx);
        window
            .observe_window_appearance(|window, cx| {
                theme::system_appearance(window.appearance(), cx)
            })
            .detach();
        // Puts the window back on its Space (MAC-A12).
        if let Some(native) = native {
            window.restore_native_window_state(&native);
        }
        // Files that aren't on disk, and links, can be dropped too (WIN-D02).
        #[cfg(windows)]
        if let Err(error) = xx_sys::dropped::accept(window) {
            eprintln!("xxplorer: only files on disk can be dropped here: {error:#}");
        }
        cx.new(|cx| build(window, cx))
    })?;
    remember_window(*handle, cx);
    Ok(handle)
}

#[cfg(all(test, any(unix, windows)))]
mod cloud_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_returns_to_where_it_can_be_reached() {
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Bounds::new(
                point(gpui::px(x), gpui::px(y)),
                size(gpui::px(w), gpui::px(h)),
            )
        };
        let laptop = at(0., 34., 1440., 800.);
        let there = at(100., 80., 900., 600.);
        assert_eq!(fit(there, laptop), there);
        // From a larger display that is no longer there.
        assert_eq!(
            fit(at(2000., 900., 900., 600.), laptop),
            at(540., 234., 900., 600.)
        );
        assert_eq!(fit(at(-50., 0., 2500., 1300.), laptop), laptop);
    }

    #[test]
    fn targets_group_by_parent() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.txt");
        let b = d.path().join("b.txt");
        let sub = d.path().join("sub");
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();
        std::fs::create_dir(&sub).unwrap();
        let t = targets(&[a.clone(), b.clone(), sub.clone()], false);
        assert_eq!(
            t,
            vec![
                (d.path().to_path_buf(), vec![a.clone(), b.clone()]),
                (sub.clone(), vec![])
            ]
        );
        let t = targets(std::slice::from_ref(&sub), true);
        assert_eq!(t, vec![(d.path().to_path_buf(), vec![sub])]);
    }
}
