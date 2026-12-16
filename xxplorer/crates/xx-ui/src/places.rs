//! The sidebar's places, shared by every window and kept in step with `user-places.xbel`
//! (backlog B12): edits made here are written there and reloaded at once, and edits made by
//! Dolphin or a KDE file dialog arrive through a watch on the file's folder.

use std::path::Path;
use std::sync::Arc;

use gpui::{App, AppContext, Global, Task};
use xx_desktop::places::Places;

#[derive(Default)]
pub struct SharedPlaces {
    pub places: Arc<Places>,
    /// Dolphin's "Show All Entries": hidden places and sections are listed, dimmed. Not saved.
    pub show_all: bool,
}
impl Global for SharedPlaces {}

pub fn init(cx: &mut App) {
    cx.set_global(SharedPlaces {
        places: Arc::new(xx_desktop::places::read()),
        show_all: false,
    });
    let file = xx_desktop::places::places_file();
    let Some(dir) = file.parent().map(Path::to_path_buf) else {
        return;
    };
    let (tx, rx) = async_channel::unbounded::<()>();
    let name = file.file_name().map(ToOwned::to_owned);
    // Writers (Dolphin, KDE dialogs, us) replace the file by rename: watch its folder.
    let watcher = xx_watch::DirWatcher::new(move |changes| {
        let ours = changes.iter().any(|change| match change {
            xx_watch::Change::Path(path) => path.file_name() == name.as_deref(),
            xx_watch::Change::Rescan(_) => true,
        });
        if ours {
            let _ = tx.send_blocking(());
        }
    });
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(e) => {
            tracing::warn!("places watcher not started: {e}");
            return;
        }
    };
    watcher.set_dirs([dir.as_path()]);
    #[cfg(target_os = "macos")]
    if !file.exists() {
        let first = change(|file| Ok(import_finder(file)? > 0), cx);
        cx.background_spawn(async move {
            if let Err(error) = first.await {
                tracing::warn!("Finder's favourites: {error}");
            }
        })
        .detach();
    }
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while rx.recv().await.is_ok() {
            let places = cx
                .background_spawn(async { xx_desktop::places::read() })
                .await;
            cx.update(|cx| set(places, cx));
        }
    })
    .detach();
}

/// Add the folders of Finder's sidebar that aren't in ours: by itself when there is no list of
/// places yet, and from the sidebar's menu (MAC-S5). iCloud Drive has a section of its own.
#[cfg(target_os = "macos")]
pub(crate) fn import_finder(file: &Path) -> std::io::Result<usize> {
    let cloud = xx_desktop::xdg::home().join("Library/Mobile Documents");
    let folders: Vec<_> = (xx_sys::finder_sidebar::favourites().into_iter())
        .filter(|path| !path.starts_with(&cloud))
        .collect();
    xx_desktop::places::import_folders(file, &folders)
}

pub fn get(cx: &App) -> Arc<Places> {
    cx.try_global::<SharedPlaces>()
        .map(|s| s.places.clone())
        .unwrap_or_default()
}

pub fn show_all(cx: &App) -> bool {
    cx.try_global::<SharedPlaces>().is_some_and(|s| s.show_all)
}

pub fn set_show_all(on: bool, cx: &mut App) {
    cx.default_global::<SharedPlaces>().show_all = on;
    cx.refresh_windows();
}

pub fn set(places: Places, cx: &mut App) {
    let shared = cx.default_global::<SharedPlaces>();
    if *shared.places == places {
        return;
    }
    shared.places = Arc::new(places);
    // Nothing hidden any more: leave Show All, as there is nothing for it to show.
    if !shared.places.any_hidden() {
        shared.show_all = false;
    }
    cx.refresh_windows();
}

/// Run `edit` on the places file off the UI thread, then show the result in every window.
pub fn change(
    edit: impl FnOnce(&Path) -> std::io::Result<bool> + Send + 'static,
    cx: &mut App,
) -> Task<std::io::Result<()>> {
    let task = cx.background_spawn(async move {
        edit(&xx_desktop::places::places_file())?;
        Ok::<_, std::io::Error>(xx_desktop::places::read())
    });
    cx.spawn(async move |cx| {
        let places = task.await?;
        cx.update(|cx| set(places, cx));
        Ok(())
    })
}

/// A place's title, in the user's language if it is still the folder's own name (MAC-F11).
pub(crate) fn label(place: &xx_desktop::places::Place) -> String {
    if let xx_desktop::places::PlaceTarget::Path(path) = &place.target
        && path.file_name() == Some(std::ffi::OsStr::new(&place.title))
        && let Some(name) = xx_core::localized::shown_folder_name(path)
    {
        return name;
    }
    place.title.clone()
}
