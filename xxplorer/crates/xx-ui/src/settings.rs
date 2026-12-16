//! App settings from `~/.config/xxplorer/config.toml` (plan §4.5, backlog B27), shared by every
//! window. The file is watched, so a hand edit applies at once; the settings pane writes it
//! through [`set_theme`].

use std::path::PathBuf;

use gpui::{App, AppContext, BorrowAppContext, Global, Task};
use xx_core::config::{
    Accent, BackgroundTint, BadgeStyle, Click, Config, Corners, Problem, Scale, Theme,
};
use xx_core::hidden::HiddenPrefs;

use crate::theme::ThemeChoice;

pub struct Settings {
    pub config: Config,
    /// Why `config.toml` can't be used, shown in the settings pane.
    pub problem: Option<Problem>,
    /// `XXPLORER_THEME`, which wins over the file until a theme is picked in the pane.
    env_theme: Option<ThemeChoice>,
    /// Where changes are saved; None in tests.
    file: Option<PathBuf>,
}
impl Global for Settings {}

pub fn config_file() -> PathBuf {
    xx_desktop::xdg::config_home().join("xxplorer/config.toml")
}

pub fn terminal(cx: &App) -> xx_core::terminal::TerminalApp {
    cx.try_global::<Settings>()
        .map(|s| s.config.terminal)
        .unwrap_or_default()
}

pub fn set_terminal(
    app: xx_core::terminal::TerminalApp,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.terminal = app;
    let file = settings.file.clone();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_terminal(&file, app),
            None => Ok(()),
        }
    })
}

pub fn init(cx: &mut App) {
    let file = config_file();
    let (config, problem) = Config::load(&file);
    if let Some(problem) = &problem {
        tracing::warn!("{problem}");
    }
    cx.set_global(Settings {
        config,
        problem,
        env_theme: crate::theme::choice_from_env(),
        file: Some(file.clone()),
    });
    let Some(dir) = file.parent().map(PathBuf::from) else {
        return;
    };
    // Watch the folder (editors and our own saves replace the file by rename).
    let _ = std::fs::create_dir_all(&dir);
    let (tx, rx) = async_channel::unbounded::<()>();
    let name = file.file_name().map(ToOwned::to_owned);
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
            tracing::warn!("settings watcher not started: {e}");
            return;
        }
    };
    watcher.set_dirs([dir.as_path()]);
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while rx.recv().await.is_ok() {
            let file = config_file();
            let loaded = cx
                .background_spawn(async move { Config::load(&file) })
                .await;
            cx.update(|cx| loaded_from_disk(loaded, cx));
        }
    })
    .detach();
}

fn loaded_from_disk((config, problem): (Config, Option<Problem>), cx: &mut App) {
    let settings = cx.global_mut::<Settings>();
    let sorting = settings.config.general.clone();
    let previews = settings.config.previews;
    let gallery = settings.config.gallery.clone();
    // A broken file keeps the settings in effect rather than snapping back to defaults.
    if problem.is_none() {
        settings.config = config;
    }
    settings.problem = problem;
    let resort = settings.config.general != sorting;
    let thumbnails = settings.config.previews != previews;
    let gallery = settings.config.gallery != gallery;
    crate::theme::refresh(cx);
    crate::hidden::settings_changed(cx);
    if thumbnails {
        crate::thumbnails::settings_changed(cx);
    }
    if gallery {
        crate::gallery::roots_changed(cx);
    }
    // Sorting rules (S3): panes re-read their view settings when Views changes.
    if resort && cx.has_global::<crate::Views>() {
        cx.update_global::<crate::Views, _>(|_, _| {});
    }
}

/// The hidden-item settings picked in the settings pane (S1): applied now, then the keys that
/// changed are saved.
pub fn set_hidden(prefs: HiddenPrefs, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.hidden, prefs.clone());
    let file = settings.file.clone();
    crate::hidden::settings_changed(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_hidden(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// The `[archives]` settings (plan-extract §9); the defaults when not set up (tests).
pub fn archives(cx: &App) -> xx_core::config::ArchivePrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.archives.clone())
        .unwrap_or_default()
}

/// Archive settings picked in the settings pane or remembered from the Extract dialog: applied
/// now, then the keys that changed are saved.
pub fn set_archives(
    prefs: xx_core::config::ArchivePrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.archives, prefs.clone());
    let file = settings.file.clone();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_archives(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// The Gallery folders (`[gallery]`); the defaults when not set up (tests).
pub fn gallery(cx: &App) -> xx_core::config::GalleryPrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.gallery.clone())
        .unwrap_or_default()
}

/// Change the Gallery folders: rescan now, then save `[gallery] folders`.
pub fn set_gallery(
    prefs: xx_core::config::GalleryPrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    settings.config.gallery = prefs.clone();
    let file = settings.file.clone();
    crate::gallery::roots_changed(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_gallery(&file, &prefs),
            None => Ok(()),
        }
    })
}

/// Thumbnail settings (S26); the defaults when not set up (tests).
pub fn previews(cx: &App) -> xx_core::config::PreviewPrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.previews)
        .unwrap_or_default()
}

/// Apply S26 settings now (views ask for thumbnails again), then save the keys that changed.
pub fn set_previews(
    prefs: xx_core::config::PreviewPrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.previews, prefs);
    let file = settings.file.clone();
    crate::thumbnails::settings_changed(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_previews(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// How names show their extension (S2).
pub fn extensions(cx: &App) -> xx_core::config::Extensions {
    cx.try_global::<Settings>()
        .map(|s| s.config.general.extensions)
        .unwrap_or_default()
}

/// Startup, sorting rules and typing (S10, S3, S20); the defaults when not set up (tests).
pub fn general(cx: &App) -> xx_core::config::GeneralPrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.general.clone())
        .unwrap_or_default()
}

/// Apply S3/S10/S20 settings now (open listings re-sort), then save the keys that changed.
pub fn set_general(
    prefs: xx_core::config::GeneralPrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.general, prefs.clone());
    let file = settings.file.clone();
    // Panes re-read their view settings (and so the sorting rules) when Views changes.
    if cx.has_global::<crate::Views>() {
        cx.update_global::<crate::Views, _>(|_, _| {});
    }
    // Names (S2) and the tab bar (S12) redraw.
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_general(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// The `[diskusage]` settings (plan-ncdu §10); the defaults when not set up (tests).
pub fn disk_usage(cx: &App) -> xx_core::config::DiskUsagePrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.disk_usage.clone())
        .unwrap_or_default()
}

/// Disk usage settings picked in the settings pane: applied now, then the keys that changed
/// are saved.
pub fn set_disk_usage(
    prefs: xx_core::config::DiskUsagePrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.disk_usage, prefs.clone());
    let file = settings.file.clone();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_disk_usage(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// Settings without a file behind them (tests).
#[cfg(test)]
pub(crate) fn install(config: Config, cx: &mut App) {
    cx.set_global(Settings {
        config,
        problem: None,
        env_theme: None,
        file: None,
    });
}

pub fn get(cx: &App) -> &Settings {
    cx.global::<Settings>()
}

/// The theme to paint with: `XXPLORER_THEME` if set, else the setting.
pub fn theme_choice(cx: &App) -> ThemeChoice {
    match cx.try_global::<Settings>() {
        Some(s) => s
            .env_theme
            .unwrap_or_else(|| crate::theme::choice_of(s.config.theme)),
        None => crate::theme::choice_from_env()
            .unwrap_or_else(|| crate::theme::choice_of(Theme::default())),
    }
}

/// The accent setting in effect: the one picked, else the default red, which is for the themes
/// drawn round it. Dark keeps OpenCode's blue, and the macOS themes the system's blue, until a
/// colour is picked.
pub fn accent_setting(cx: &App) -> Accent {
    let (accent, chosen) = cx
        .try_global::<Settings>()
        .map(|s| (s.config.accent, s.config.accent_chosen))
        .unwrap_or_default();
    if !chosen && (crate::theme::in_dark(cx) || theme_choice(cx).is_mac()) {
        return Accent::Theme;
    }
    accent
}

/// The accent colour to paint with: one picked in Settings, or Plasma's (B13) if the setting
/// follows Plasma and Plasma has one; None for the theme's own.
pub fn accent(cx: &App) -> Option<[u8; 3]> {
    match accent_setting(cx) {
        Accent::Custom(colour) => Some(colour),
        Accent::Theme => None,
        // Blackbird's amber is the theme: Plasma's colour doesn't replace it (a hand pick does).
        // On the Mac System is only in effect when it was picked, so it always applies.
        _ if theme_choice(cx).is_blackbird() && !crate::words::MAC => None,
        Accent::Plasma => crate::plasma::accent(cx),
    }
}

/// The UI scale to lay out at (B13): Plasma's font size relative to its default, or the
/// percentage set with the slider.
pub fn scale(cx: &App) -> f32 {
    if let Some(scale) = crate::scale::from_env() {
        return scale;
    }
    match cx.try_global::<Settings>().map(|s| s.config.scale) {
        Some(Scale::Percent(percent)) => f32::from(percent) / 100.,
        Some(Scale::Plasma) | None => crate::scale::for_font_points(crate::plasma::font_points(cx)),
    }
}

/// Whether a single click opens items (B14): Plasma's setting, unless one is chosen here.
pub fn single_click(cx: &App) -> bool {
    match cx.try_global::<Settings>().map(|s| s.config.click) {
        Some(Click::Single) => true,
        Some(Click::Double) => false,
        Some(Click::Plasma) | None => crate::plasma::single_click(cx),
    }
}

/// How listings write dates (B16).
pub fn date_style(cx: &App) -> xx_core::dates::DateStyle {
    cx.try_global::<Settings>()
        .map(|s| s.config.dates)
        .unwrap_or_default()
}

/// The date style picked in the settings pane: applied now, then saved.
pub fn set_date_style(style: xx_core::dates::DateStyle, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.dates = style;
    let file = settings.file.clone();
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_dates(&file, style),
            None => Ok(()),
        }
    })
}

/// Whether items show a tooltip after a hover (B15).
pub fn tooltips(cx: &App) -> bool {
    cx.try_global::<Settings>()
        .is_none_or(|s| s.config.tooltips)
}

/// The tooltip switch in the settings pane: applied now, then saved.
pub fn set_tooltips(on: bool, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.tooltips = on;
    let file = settings.file.clone();
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_tooltips(&file, on),
            None => Ok(()),
        }
    })
}

/// Whether empty folders show a tip line (UI-41).
pub fn tips(cx: &App) -> bool {
    cx.try_global::<Settings>().is_none_or(|s| s.config.tips)
}

/// The tips switch in the settings pane: applied now, then saved.
pub fn set_tips(on: bool, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.tips = on;
    let file = settings.file.clone();
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_tips(&file, on),
            None => Ok(()),
        }
    })
}

/// The click behaviour picked in the settings pane: applied now, then saved.
pub fn set_click(click: Click, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.click = click;
    let file = settings.file.clone();
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_click(&file, click),
            None => Ok(()),
        }
    })
}

/// The scale set in the settings pane: applied to every window now, then saved.
pub fn set_scale(scale: Scale, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.scale = scale;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_scale(&file, scale),
            None => Ok(()),
        }
    })
}

/// The accent source picked in the settings pane: applied now, then saved.
pub fn set_accent(accent: Accent, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.accent = accent;
    settings.config.accent_chosen = true;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_accent(&file, accent),
            None => Ok(()),
        }
    })
}

/// How the cloud and lock badges are drawn.
pub fn badges(cx: &App) -> BadgeStyle {
    cx.try_global::<Settings>()
        .map(|s| s.config.badges)
        .unwrap_or_default()
}

/// The badge style picked in the settings pane: applied to every window now, then saved.
pub fn set_badges(badges: BadgeStyle, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.badges = badges;
    let file = settings.file.clone();
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_badges(&file, badges),
            None => Ok(()),
        }
    })
}

/// Rounded or square corners.
pub fn corners(cx: &App) -> Corners {
    cx.try_global::<Settings>()
        .map(|s| s.config.corners)
        .unwrap_or_default()
}

pub fn tint(cx: &App) -> BackgroundTint {
    cx.try_global::<Settings>()
        .map(|s| s.config.tint)
        .unwrap_or_default()
}

/// The background tint picked in the settings pane: applied to every window now, then saved.
pub fn set_tint(tint: BackgroundTint, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.tint = tint;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_tint(&file, tint),
            None => Ok(()),
        }
    })
}

/// The corners picked in the settings pane: applied to every window now, then saved.
pub fn set_corners(corners: Corners, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.corners = corners;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_corners(&file, corners),
            None => Ok(()),
        }
    })
}

/// The theme picked in the settings pane: applied to every window now, then saved.
pub fn set_theme(theme: Theme, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.theme = theme;
    settings.env_theme = None;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_theme(&file, theme),
            None => Ok(()),
        }
    })
}
