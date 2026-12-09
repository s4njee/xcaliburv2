//! Plasma's appearance settings the theme follows (backlog B13): the accent colour and the
//! general font's size from `kdeglobals`, re-read whenever System Settings rewrites the file. The light/dark switch
//! itself arrives through the desktop portal, which GPUI already follows.

use std::path::PathBuf;

use gpui::{App, AppContext, Global};
use xx_desktop::kde::{KdeGlobals, Rgb};

#[derive(Default, Clone, PartialEq)]
pub struct Plasma {
    pub accent: Option<Rgb>,
    /// The general font's size in points; None for Plasma's default.
    pub font_points: Option<f32>,
    /// Whether a single click opens items (B14).
    pub single_click: bool,
    /// Plasma's animation speed factor; 0 turns animations off (reduced motion).
    pub animation_factor: f32,
}

fn read() -> Plasma {
    let globals = KdeGlobals::load();
    Plasma {
        accent: globals.accent(),
        font_points: globals.font_points(),
        single_click: globals.single_click(),
        animation_factor: globals.animation_factor(),
    }
}
impl Global for Plasma {}

pub fn init(cx: &mut App) {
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
            cx.update(|cx| {
                if *cx.global::<Plasma>() != plasma {
                    cx.set_global(plasma);
                    crate::theme::refresh(cx);
                }
            });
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

pub fn font_points(cx: &App) -> Option<f32> {
    cx.try_global::<Plasma>().and_then(|p| p.font_points)
}
