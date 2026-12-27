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
    let downloads = settings.config.downloads.clone();
    // A broken file keeps the settings in effect rather than snapping back to defaults.
    if problem.is_none() {
        settings.config = config;
    }
    settings.problem = problem;
    let resort = settings.config.general != sorting;
    let thumbnails = settings.config.previews != previews;
    let gallery = settings.config.gallery != gallery;
    let downloads = settings.config.downloads != downloads;
    crate::theme::refresh(cx);
    crate::hidden::settings_changed(cx);
    if thumbnails {
        crate::thumbnails::settings_changed(cx);
    }
    if gallery {
        crate::gallery::roots_changed(cx);
    }
    if downloads {
        crate::downloads::settings_changed(cx);
    }
    // Sorting rules (S3) and the view for new folders (S16): panes re-read their view
    // settings when Views changes.
    if resort {
        apply_new_folder_view(cx);
    }
}

/// Give the view store the view chosen for folders with none of their own (S16); panes
/// re-read their view settings, as for any change to Views.
pub fn apply_new_folder_view(cx: &mut App) {
    let chosen = general(cx).new_folder_view();
    if cx.has_global::<crate::Views>() {
        cx.update_global::<crate::Views, _>(|views, _| views.0.set_new_folders(chosen));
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

/// Remember that the Gallery offered to make all its thumbnails (`[gallery] offered`).
pub fn set_gallery_offered(cx: &mut App) {
    if !cx.has_global::<Settings>() {
        return;
    }
    let settings = cx.global_mut::<Settings>();
    if settings.config.gallery.offered {
        return;
    }
    settings.config.gallery.offered = true;
    let Some(file) = settings.file.clone() else {
        return;
    };
    cx.background_spawn(async move {
        if let Err(e) = Config::save_gallery_offered(&file) {
            tracing::warn!("saving the Gallery's offer: {e}");
        }
    })
    .detach();
}

/// Remember the Gallery's thumbnail size (`[gallery] size`), as the zoom slider sets it.
pub fn set_gallery_size(size: u16, cx: &mut App) {
    if !cx.has_global::<Settings>() {
        return;
    }
    let settings = cx.global_mut::<Settings>();
    if settings.config.gallery.size == Some(size) {
        return;
    }
    settings.config.gallery.size = Some(size);
    let Some(file) = settings.file.clone() else {
        return;
    };
    cx.background_spawn(async move {
        if let Err(e) = Config::save_gallery_size(&file, size) {
            tracing::warn!("saving the Gallery's size: {e}");
        }
    })
    .detach();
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

/// How many lines an icon's name may wrap to (S18), for the icon grid's layout, which is
/// worked out without an `App` at hand.
static ICON_LABEL_LINES: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

pub fn icon_label_lines() -> u8 {
    ICON_LABEL_LINES.load(std::sync::atomic::Ordering::Relaxed)
}

/// How far apart its icons are (MAC-A14), kept the same way.
static ICON_SPACING: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(xx_core::config::IconSpacing::Normal as u8);

pub fn icon_spacing() -> xx_core::config::IconSpacing {
    use xx_core::config::IconSpacing;
    let now = ICON_SPACING.load(std::sync::atomic::Ordering::Relaxed);
    (IconSpacing::ALL.iter().copied())
        .find(|spacing| *spacing as u8 == now)
        .unwrap_or_default()
}

/// Lay the icon grid out with the chosen lines per name (S18) and spacing.
pub fn apply_icon_grid(cx: &App) {
    let general = general(cx);
    let lines = general.icon_label_lines.clamp(1, 4);
    ICON_LABEL_LINES.store(lines, std::sync::atomic::Ordering::Relaxed);
    ICON_SPACING.store(
        general.icon_spacing as u8,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Write sizes everywhere in the chosen units (S5), Plasma's read from kdeglobals, permissions
/// in the chosen style (S7), and dates in the chosen format (S6). Unit tests share the styles, so they leave it alone.
pub fn apply_size_units(cx: &App) {
    let style = general(cx)
        .size_units
        .style(crate::plasma::size_dialect(cx));
    xx_core::entry::set_size_style(style);
    let general = general(cx);
    xx_core::entry::set_permission_style(general.permissions);
    xx_core::dates::DateFormat::choose(&general.date_format, general.clock);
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
    apply_new_folder_view(cx);
    // Names (S2), sizes (S5) and the tab bar (S12) redraw.
    if !cfg!(test) {
        apply_size_units(cx);
        apply_icon_grid(cx);
    }
    cx.refresh_windows();
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_general(&file, &old, &prefs),
            None => Ok(()),
        }
    })
}

/// The `[downloads]` settings (DL-03.8); the defaults when not set up (tests).
pub fn downloads(cx: &App) -> xx_core::config::DownloadPrefs {
    cx.try_global::<Settings>()
        .map(|s| s.config.downloads.clone())
        .unwrap_or_default()
}

/// Download settings picked in the settings pane: applied now, then the keys that changed are
/// saved.
pub fn set_downloads(
    prefs: xx_core::config::DownloadPrefs,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    if !cx.has_global::<Settings>() {
        return Task::ready(Ok(()));
    }
    let settings = cx.global_mut::<Settings>();
    let old = std::mem::replace(&mut settings.config.downloads, prefs.clone());
    let file = settings.file.clone();
    crate::downloads::settings_changed(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_downloads(&file, &old, &prefs),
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

/// Settings read from `file` and saved there (tests).
#[cfg(test)]
pub(crate) fn install_file(file: PathBuf, cx: &mut App) {
    let (config, problem) = Config::load(&file);
    cx.set_global(Settings {
        config,
        problem,
        env_theme: None,
        file: Some(file),
    });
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
        // On the Mac and Windows System is only in effect when it was picked, so it always applies.
        _ if theme_choice(cx).is_blackbird() && !(crate::words::MAC || cfg!(windows)) => None,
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

/// The theme's spacing, or compact (S31).
pub fn density(cx: &App) -> xx_core::config::Density {
    cx.try_global::<Settings>()
        .map(|s| s.config.density)
        .unwrap_or_default()
}

/// The density picked in the settings pane: every window is laid out again now, then saved.
pub fn set_density(density: xx_core::config::Density, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    settings.config.density = density;
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_density(&file, density),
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

/// The interface (`mono` false) or monospace font family picked in the settings pane (S30),
/// `None` for the theme's own: applied to every window now, then saved.
pub fn set_font(mono: bool, family: Option<String>, cx: &mut App) -> Task<std::io::Result<()>> {
    let settings = cx.global_mut::<Settings>();
    if mono {
        settings.config.mono_font = family.clone();
    } else {
        settings.config.font = family.clone();
    }
    let file = settings.file.clone();
    crate::theme::refresh(cx);
    cx.background_spawn(async move {
        match file {
            Some(file) => Config::save_font(&file, mono, family.as_deref()),
            None => Ok(()),
        }
    })
}

/// Reset the keys of the settings pane's section `token`, or of every section (S40): the file
/// is kept beside itself as `config.toml.bak`, the keys are taken out, and the file is read back
/// so the defaults apply at once. Answers where the backup is (None without a file).
pub fn reset(
    section: Option<&'static str>,
    cx: &mut App,
) -> Task<std::io::Result<Option<PathBuf>>> {
    let file = cx.global::<Settings>().file.clone();
    cx.spawn(async move |cx| {
        let Some(file) = file else {
            return Ok(None);
        };
        let (loaded, backup) = cx
            .background_spawn(async move {
                match section {
                    Some(token) => Config::reset(&file, xx_core::config::section_keys(token))?,
                    None => Config::reset_all(&file)?,
                }
                let backup = xx_core::config::backup_of(&file);
                std::io::Result::Ok((Config::load(&file), backup.exists().then_some(backup)))
            })
            .await?;
        cx.update(|cx| loaded_from_disk(loaded, cx));
        Ok(backup)
    })
}

/// Bring Dolphin's settings over (S39): map them onto the settings in effect, save what
/// changed (the file as it was is kept as `config.toml.bak`) and apply it at once. Answers what
/// changed and what Dolphin has that xxplorer doesn't.
#[cfg(target_os = "linux")]
pub fn import_dolphin(cx: &mut App) -> Task<std::io::Result<xx_desktop::dolphin::Report>> {
    let settings = cx.global::<Settings>();
    let (old, file) = (settings.config.clone(), settings.file.clone());
    cx.spawn(async move |cx| {
        let (new, report) = cx
            .background_spawn(async move {
                let mut new = old.clone();
                let dolphin = xx_desktop::dolphin::Dolphin::read();
                let report =
                    xx_desktop::dolphin::import(&dolphin, &mut new, &xx_core::paths::home());
                if let Some(file) = &file
                    && !report.changed.is_empty()
                {
                    Config::save_changes(file, &old, &new)?;
                }
                std::io::Result::Ok((new, report))
            })
            .await?;
        if !report.changed.is_empty() {
            cx.update(|cx| loaded_from_disk((new, None), cx));
        }
        Ok(report)
    })
}

/// The settings file, `config.toml` (None in tests).
pub fn file(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Settings>().and_then(|s| s.file.clone())
}

/// Open the settings file in the text editor: the default app for plain text on Linux (a
/// `.toml` may belong to anything), TextEdit's role on a Mac (`open -t`).
pub fn open_file_in_editor(cx: &mut App) {
    let Some(file) = file(cx) else { return };
    // The file may not be there yet, with every setting at its default.
    if !file.exists() {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&file, "# xxplorer settings: see Settings in the app.\n");
    }
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        if let Err(e) = std::process::Command::new("/usr/bin/open")
            .arg("-t")
            .arg(&file)
            .spawn()
        {
            tracing::warn!("opening {}: {e}", file.display());
        }
    }
    #[cfg(not(target_os = "macos"))]
    match crate::openers::default(&file, "text/plain", cx) {
        Some(app) => crate::openers::open(&app.id, vec![file], None, cx, |_, _| {}),
        None => crate::shell::open_file(&file, cx),
    }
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
