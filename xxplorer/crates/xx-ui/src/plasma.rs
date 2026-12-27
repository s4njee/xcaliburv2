//! Plasma's appearance settings the theme follows (backlog B13): the accent colour and the
//! general font's size from `kdeglobals`, re-read whenever System Settings rewrites the file. The light/dark switch
//! itself arrives through the desktop portal, which GPUI already follows.
//!
//! On the Mac the same choices follow System Settings instead (MAC-A6), and on Windows its
//! Settings (WIN-X02, WIN-X03).

use gpui::{App, Global};
#[cfg(target_os = "linux")]
use xx_desktop::kde::KdeGlobals;
use xx_desktop::kde::Rgb;

/// Whether the desktop is Plasma.
pub fn is_session() -> bool {
    cfg!(target_os = "linux")
        && xx_desktop::xdg::current_desktops()
            .iter()
            .any(|name| name == "kde")
}

#[derive(Default, Clone, PartialEq)]
pub struct Plasma {
    pub accent: Option<Rgb>,
    /// The general font's size in points; None for Plasma's default.
    pub font_points: Option<f32>,
    /// Whether a single click opens items (B14).
    pub single_click: bool,
    /// Plasma's animation speed factor; 0 turns animations off (reduced motion).
    pub animation_factor: f32,
    /// KFormat's size unit dialect, when kdeglobals sets one (S5).
    pub size_dialect: Option<u8>,
    /// The rest is the Mac's; elsewhere it keeps its defaults, except that a contrast theme of
    /// Windows is the Mac's "Increase contrast".
    pub mac: xx_sys::appearance::Appearance,
}

#[cfg(target_os = "macos")]
fn read() -> Plasma {
    let mac = xx_sys::appearance::read();
    Plasma {
        accent: mac.accent,
        font_points: None,
        single_click: false,
        animation_factor: if mac.reduce_motion { 0. } else { 1. },
        size_dialect: None,
        mac,
    }
}

#[cfg(windows)]
fn look(now: xx_sys::appearance::Windows) -> Plasma {
    let normal = xx_desktop::kde::DEFAULT_FONT_POINTS;
    Plasma {
        accent: now.accent,
        font_points: (now.text_scale != 1.).then_some(normal * now.text_scale as f32),
        single_click: xx_sys::appearance::single_click(),
        animation_factor: if now.animations { 1. } else { 0. },
        size_dialect: None,
        mac: xx_sys::appearance::Appearance {
            increase_contrast: now.contrast.is_some(),
            ..Default::default()
        },
    }
}

#[cfg(target_os = "linux")]
fn read() -> Plasma {
    let globals = KdeGlobals::load();
    Plasma {
        accent: globals.accent(),
        font_points: globals.font_points(),
        single_click: globals.single_click(),
        animation_factor: globals.animation_factor(),
        size_dialect: globals.binary_unit_dialect(),
        mac: Default::default(),
    }
}
impl Global for Plasma {}

fn changed(now: Plasma, cx: &mut App) {
    if *cx.global::<Plasma>() != now {
        cx.set_global(now);
        crate::theme::refresh(cx);
    }
}

#[cfg(target_os = "macos")]
pub fn init(cx: &mut App) {
    cx.set_global(read());
    let (tx, rx) = async_channel::unbounded::<()>();
    xx_sys::appearance::watch(move || {
        let _ = tx.try_send(());
    });
    cx.spawn(async move |cx| {
        while rx.recv().await.is_ok() {
            while rx.try_recv().is_ok() {}
            cx.update(|cx| changed(read(), cx));
        }
    })
    .detach();
}

#[cfg(windows)]
struct Ask(std::sync::mpsc::Sender<()>);
#[cfg(windows)]
impl Global for Ask {}

/// A window came to the front: look again at what Windows doesn't announce, such as the text
/// size and Explorer's one or two clicks.
#[cfg(windows)]
pub fn look_again(cx: &App) {
    if let Some(ask) = cx.try_global::<Ask>() {
        let _ = ask.0.send(());
    }
}

#[cfg(windows)]
pub fn init(cx: &mut App) {
    use std::time::Duration;

    let (tx, rx) = async_channel::unbounded();
    let followed = xx_sys::appearance::follow(move |now| {
        let _ = tx.try_send(look(now));
    });
    match followed {
        Ok(ask) => cx.set_global(Ask(ask)),
        Err(error) => tracing::warn!("Windows' settings aren't followed: {error}"),
    }
    // The first window has the right colours at once, unless Windows takes long to answer.
    let first = (0..100).find_map(|_| {
        rx.try_recv()
            .inspect_err(|_| std::thread::sleep(Duration::from_millis(3)))
            .ok()
    });
    cx.set_global(first.unwrap_or(Plasma {
        animation_factor: 1.,
        ..Default::default()
    }));
    cx.spawn(async move |cx| {
        while let Ok(now) = rx.recv().await {
            cx.update(|cx| changed(now, cx));
        }
    })
    .detach();
}

#[cfg(target_os = "linux")]
pub fn init(cx: &mut App) {
    use gpui::AppContext;
    use std::path::PathBuf;

    cx.set_global(read());
    let file = xx_desktop::kde::user_file();
    let Some(dir) = file.parent().map(PathBuf::from) else {
        return;
    };
    let (tx, rx) = async_channel::unbounded::<()>();
    let name = file.file_name().map(ToOwned::to_owned);
    // KConfig replaces the file by rename: watch its folder.
    let watcher = xx_watch::DirWatcher::new(move |changes| {
        if changes.iter().any(|change| match change {
            xx_watch::Change::Path(path) => path.file_name() == name.as_deref(),
            xx_watch::Change::Rescan(_) => true,
        }) {
            let _ = tx.send_blocking(());
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!("kdeglobals watcher not started: {e}");
            return;
        }
    };
    watcher.set_dirs([dir.as_path()]);
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while rx.recv().await.is_ok() {
            let plasma = cx.background_spawn(async { read() }).await;
            cx.update(|cx| changed(plasma, cx));
        }
    })
    .detach();
}

/// How long an animation of `ms` milliseconds should take under Plasma's animation speed;
/// 0 when animations are off.
pub fn animation_ms(ms: f32, cx: &App) -> f32 {
    ms * cx.try_global::<Plasma>().map_or(1., |p| p.animation_factor)
}

pub fn accent(cx: &App) -> Option<Rgb> {
    cx.try_global::<Plasma>().and_then(|p| p.accent)
}

pub fn single_click(cx: &App) -> bool {
    cx.try_global::<Plasma>().is_some_and(|p| p.single_click)
}

pub fn size_dialect(cx: &App) -> Option<u8> {
    cx.try_global::<Plasma>().and_then(|p| p.size_dialect)
}

pub fn font_points(cx: &App) -> Option<f32> {
    cx.try_global::<Plasma>().and_then(|p| p.font_points)
}

/// What System Settings says; the defaults on Linux.
pub fn mac(cx: &App) -> xx_sys::appearance::Appearance {
    cx.try_global::<Plasma>()
        .map(|p| p.mac.clone())
        .unwrap_or_default()
}
