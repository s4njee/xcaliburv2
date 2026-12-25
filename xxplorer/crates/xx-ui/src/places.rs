//! The sidebar's places, shared by every window and kept in step with `user-places.xbel`
//! (backlog B12): edits made here are written there and reloaded at once, and edits made by
//! Dolphin or a KDE file dialog arrive through a watch on the file's folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AppContext, Global, Task};
use xx_desktop::places::Places;
use xx_sys::mounts::VolumeKind;

#[derive(Default)]
pub struct SharedPlaces {
    pub places: Arc<Places>,
    /// Dolphin's "Show All Entries": hidden places and sections are listed, dimmed. Not saved.
    pub show_all: bool,
}
impl Global for SharedPlaces {}

pub fn init(cx: &mut App) {
    #[cfg(target_os = "macos")]
    if let Err(error) = xx_desktop::places::move_old_file() {
        tracing::warn!("moving the places file into xxplorer's folder: {error}");
    }
    cx.set_global(SharedPlaces {
        places: Arc::new(xx_desktop::places::read()),
        show_all: false,
    });
    sync_read_only(cx);
    let file = xx_desktop::places::places_file();
    let Some(dir) = file.parent().map(Path::to_path_buf) else {
        return;
    };
    // xxplorer's own folder on a Mac, which a first start has yet to make: a folder that isn't
    // there can't be watched.
    #[cfg(target_os = "macos")]
    let _ = std::fs::create_dir_all(&dir);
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

/// Add the folders pinned to Explorer's Quick access that aren't in ours (WIN-Q04).
#[cfg(windows)]
pub(crate) fn import_explorer(file: &Path) -> std::io::Result<usize> {
    xx_desktop::places::import_folders(file, &xx_desktop::places::pinned_in_explorer()?)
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
    sync_read_only(cx);
    cx.refresh_windows();
}

/// Addresses kept read-only for this run only: typed in Connect to Server with Read only
/// ticked, and not favourites, which keep the option in their bookmark (N17).
#[derive(Default)]
struct ReadOnlyThisRun(Vec<String>);
impl Global for ReadOnlyThisRun {}

/// Keep `address` read-only for this run, or not.
pub(crate) fn read_only_this_run(address: &str, on: bool, cx: &mut App) {
    let run = &mut cx.default_global::<ReadOnlyThisRun>().0;
    run.retain(|kept| kept != address);
    if on {
        run.push(address.to_owned());
    }
    sync_read_only(cx);
}

/// Tell the write gate (`xx_core::shares`) which shares the user keeps read-only (N17): the
/// favourites with Read only in their options, and those chosen for this run. Again when the
/// places or the mounts change.
pub(crate) fn sync_read_only(cx: &mut App) {
    let mut addresses: Vec<String> = (get(cx).server_options.iter())
        .filter(|(_, options)| options.read_only)
        .map(|(address, _)| address.clone())
        .collect();
    if let Some(run) = cx.try_global::<ReadOnlyThisRun>() {
        addresses.extend(run.0.iter().cloned());
    }
    if addresses.is_empty() {
        xx_core::shares::set_chosen(None);
        return;
    }
    // Shares mounted elsewhere than GVfs's folder (xxplorer's own SFTP and xs mounts, the
    // kernel client's) are known by their mount points, looked up now: the gate is asked on
    // every frame and every write, and mustn't read the mount table each time.
    let mut mounts: Vec<(PathBuf, String)> = crate::shell::own_mounts(cx);
    for volume in crate::volumes::list(cx) {
        let Some(root) = volume
            .mount_point
            .filter(|_| volume.kind == VolumeKind::Network)
        else {
            continue;
        };
        if xx_sys::mounts::gvfs_share_root(&root).is_none()
            && !mounts.iter().any(|(mounted, _)| *mounted == root)
            && let Some(address) =
                xx_sys::share_info::lookup(&root, &|_| None).and_then(|info| info.address)
        {
            mounts.push((root, address));
        }
    }
    xx_core::shares::set_chosen(Some(Arc::new(kept_read_only(addresses, mounts))));
}

/// Whether a path is on one of the shares at `addresses`: a GVfs share folder by its name,
/// another mount by `mounts` (mount point, address). Touches nothing on disk.
fn kept_read_only(
    addresses: Vec<String>,
    mounts: Vec<(PathBuf, String)>,
) -> impl Fn(&Path) -> bool + Send + Sync {
    move |path: &Path| {
        let address = match xx_sys::mounts::gvfs_share_root(path) {
            Some((root, _)) => root
                .file_name()
                .and_then(|name| xx_sys::mounts::gvfs_address(&name.to_string_lossy())),
            None => (mounts.iter())
                .filter(|(root, _)| path.starts_with(root))
                .max_by_key(|(root, _)| root.as_os_str().len())
                .map(|(_, address)| address.clone()),
        };
        address.is_some_and(|address| {
            (addresses.iter()).any(|kept| xx_core::servers::same_share(&address, kept))
        })
    }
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

#[cfg(test)]
mod read_only_tests {
    use super::*;

    /// N17: shares kept read-only are found from a path alone, by GVfs's folder name (any user)
    /// or by a known mount point, and nothing else is.
    #[test]
    fn a_path_on_a_share_kept_read_only_is_found_without_the_disk() {
        let kept = kept_read_only(
            vec!["smb://bob@nas/media/Films".into(), "sftp://mars".into()],
            vec![
                (
                    "/home/me/.cache/xx/mars".into(),
                    "sftp://me@mars/home/me".into(),
                ),
                ("/mnt/other".into(), "nfs://freya/export".into()),
            ],
        );
        let gvfs = Path::new("/run/user/1000/gvfs");
        assert!(kept(
            &gvfs.join("smb-share:server=nas,share=media,user=alice/a.txt")
        ));
        assert!(kept(&gvfs.join("smb-share:server=nas,share=media")));
        assert!(!kept(&gvfs.join("smb-share:server=nas,share=other/a.txt")));
        assert!(kept(&gvfs.join("sftp:host=mars,user=me/home/me/x")));
        assert!(kept(Path::new("/home/me/.cache/xx/mars/notes.txt")));
        assert!(!kept(Path::new("/mnt/other/x")));
        assert!(!kept(Path::new("/home/me/notes.txt")));
    }
}
