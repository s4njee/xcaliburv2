//! Files used lately, by any app: what Linux desktops record, on a Mac what Spotlight knows
//! (MAC-S9), and Windows' own list (WIN-Q05). Newest first. Reads files or asks the index; not for the UI thread.

use std::path::Path;

use xx_desktop::recent::Recent;

#[cfg(target_os = "linux")]
pub fn all(by_activity: bool) -> Vec<Recent> {
    let activity = by_activity
        .then(xx_sys::plasma_activities::session)
        .flatten()
        .and_then(|activities| activities.current().ok());
    xx_desktop::recent::all(&xx_desktop::xdg::data_home(), activity.as_deref())
}

#[cfg(windows)]
pub fn all(_: bool) -> Vec<Recent> {
    let recent = xx_desktop::recent::all_windows();
    if let Ok(mut last) = LAST.lock() {
        last.clone_from(&recent);
    }
    recent
}

/// Whether to list `path` without looking at it: Windows lists files on other computers too, and
/// waits long for one that is off.
pub fn unread(path: &Path) -> bool {
    cfg!(windows) && xx_core::fs::on_network_mount(path)
}

/// Without what is [`unread`], for where each one is looked at.
pub fn readable(mut recent: Vec<Recent>) -> Vec<Recent> {
    recent.retain(|recent| !unread(&recent.path));
    recent
}

/// What [`all`] needs to know from the settings: whether to follow Plasma's current activity.
pub fn by_activity(cx: &gpui::App) -> bool {
    crate::settings::general(cx).recent_by_activity
}

/// For where the user is waiting: what was found last time, while it is asked for again.
#[cfg(any(target_os = "macos", windows))]
pub fn quick(cx: &gpui::App) -> Vec<Recent> {
    use gpui::AppContext;
    cx.background_spawn(async { drop(all(false)) }).detach();
    readable(LAST.lock().map(|last| last.clone()).unwrap_or_default())
}

#[cfg(target_os = "linux")]
pub fn quick(cx: &gpui::App) -> Vec<Recent> {
    all(by_activity(cx))
}

#[cfg(any(target_os = "macos", windows))]
static LAST: std::sync::Mutex<Vec<Recent>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "macos")]
pub fn all(_: bool) -> Vec<Recent> {
    /// Finder's Recents goes back about as far.
    const DAYS: u32 = 90;
    let query = format!(
        "kMDItemLastUsedDate >= $time.now(-{}) && kMDItemContentTypeTree != \"com.apple.application\"",
        DAYS * 24 * 60 * 60
    );
    let home = xx_desktop::xdg::home();
    let library = home.join("Library");
    let kept = ["Mobile Documents", "CloudStorage"].map(|folder| library.join(folder));
    let found = xx_sys::spotlight::find(&query, 5_000);
    let mut recent: Vec<Recent> = (found.into_iter())
        .filter(|found| {
            !found.path.starts_with(&library) || kept.iter().any(|k| found.path.starts_with(k))
        })
        // Spotlight has no type for some apps, such as one that was just built.
        .filter(|found| found.path.extension() != Some("app".as_ref()))
        .filter_map(|found| {
            Some(Recent {
                path: found.path,
                used: found.used?,
                app: None,
            })
        })
        .collect();
    recent.sort_by_key(|recent| std::cmp::Reverse(recent.used));
    if let Ok(mut last) = LAST.lock() {
        last.clone_from(&recent);
    }
    recent
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn newest_first_and_never_an_app() {
        let recent = super::all(false);
        assert!(recent.is_sorted_by(|a, b| a.used >= b.used));
        assert!(
            recent
                .iter()
                .all(|r| r.path.extension() != Some("app".as_ref()))
        );
    }
}
