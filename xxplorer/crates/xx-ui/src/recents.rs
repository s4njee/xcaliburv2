//! Files used lately, by any app: what Linux desktops record, and on a Mac what Spotlight knows
//! (MAC-S9). Newest first. Reads files or asks the index; not for the UI thread.

use xx_desktop::recent::Recent;

#[cfg(target_os = "linux")]
pub fn all() -> Vec<Recent> {
    xx_desktop::recent::all(&xx_desktop::xdg::data_home())
}

/// For where the user is waiting: what was found last time, while it is asked for again.
#[cfg(target_os = "macos")]
pub fn quick(cx: &gpui::App) -> Vec<Recent> {
    use gpui::AppContext;
    cx.background_spawn(async { drop(all()) }).detach();
    LAST.lock().map(|last| last.clone()).unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub fn quick(_: &gpui::App) -> Vec<Recent> {
    all()
}

#[cfg(target_os = "macos")]
static LAST: std::sync::Mutex<Vec<Recent>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "macos")]
pub fn all() -> Vec<Recent> {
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
        let recent = super::all();
        assert!(recent.is_sorted_by(|a, b| a.used >= b.used));
        assert!(
            recent
                .iter()
                .all(|r| r.path.extension() != Some("app".as_ref()))
        );
    }
}
