//! The Gallery's index, shared by every window (2026-12-03; `xx_gallery`): cached items show
//! at once, then one scan at a time refreshes them. Changing the Gallery folders (Settings
//! or a hand edit of `[gallery] folders`) starts a new scan.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui::{App, AppContext, Global};
use xx_gallery::{Cache, Item};

#[derive(Default)]
struct Index {
    items: Arc<Vec<Item>>,
    roots: Vec<PathBuf>,
    scanning: bool,
    found: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
    generation: u64,
    started: bool,
}
impl Global for Index {}

/// What a Gallery view draws from.
pub struct Snapshot {
    pub items: Arc<Vec<Item>>,
    pub roots: Vec<PathBuf>,
    pub scanning: bool,
    /// Items found so far by the scan running now.
    pub found: usize,
    /// Changes whenever `items` does.
    pub generation: u64,
}

/// The XDG Pictures folder (`user-dirs.dirs`, else `~/Pictures`).
pub fn pictures_dir() -> PathBuf {
    let home = xx_desktop::xdg::home();
    let dirs = std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
    xx_desktop::kind_icons::special_folders(&home, dirs.as_deref())
        .into_iter()
        .find(|(_, icon)| *icon == "folder-pictures")
        .map(|(path, _)| path)
        .unwrap_or_else(|| home.join("Pictures"))
}

/// The Gallery folders: the setting, else Pictures.
pub fn roots(cx: &App) -> Vec<PathBuf> {
    crate::settings::gallery(cx)
        .folders
        .unwrap_or_else(|| vec![pictures_dir()])
}

pub fn snapshot(cx: &App) -> Snapshot {
    match cx.try_global::<Index>() {
        Some(index) => Snapshot {
            items: index.items.clone(),
            roots: index.roots.clone(),
            scanning: index.scanning,
            found: index.found.load(Ordering::Relaxed),
            generation: index.generation,
        },
        None => Snapshot {
            items: Arc::default(),
            roots: roots(cx),
            scanning: false,
            found: 0,
            generation: 0,
        },
    }
}

/// A Gallery view opened: scan for what changed since (the cache makes that cheap: about
/// 15 ms for 7,000 items), unless a scan of these folders is running.
pub fn ensure(cx: &mut App) {
    let roots = roots(cx);
    if cx
        .try_global::<Index>()
        .is_some_and(|index| index.scanning && index.roots == roots)
    {
        return;
    }
    start(roots, cx);
}

/// The Gallery folders changed: scan again if the Gallery has been opened.
pub fn roots_changed(cx: &mut App) {
    if cx.try_global::<Index>().is_some_and(|index| index.started) {
        start(roots(cx), cx);
    }
}

/// Scan again (a folder may have changed while xxplorer wasn't looking).
pub fn rescan(cx: &mut App) {
    start(roots(cx), cx);
}

fn start(roots: Vec<PathBuf>, cx: &mut App) {
    if !cx.has_global::<Index>() {
        cx.set_global(Index::default());
    }
    let index = cx.global_mut::<Index>();
    index.cancel.store(true, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    let found = Arc::new(AtomicUsize::new(0));
    index.cancel = cancel.clone();
    index.found = found.clone();
    index.generation += 1;
    index.scanning = true;
    index.started = true;
    index.roots = roots.clone();
    let generation = index.generation;
    let current = move |cx: &App| {
        cx.try_global::<Index>()
            .is_some_and(|index| index.generation == generation)
    };
    let load = cx.background_spawn({
        let roots = roots.clone();
        async move {
            let cache = load_index();
            let items = cache.items(&roots);
            (cache, items)
        }
    });
    cx.spawn(async move |cx| {
        let (cache, cached) = load.await;
        cx.update(|cx| {
            if current(cx) {
                cx.global_mut::<Index>().items = Arc::new(cached);
                cx.refresh_windows();
            }
        });
        // The status bar's count while scanning.
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let scanning = cx.update(|cx| {
                    let scanning = current(cx) && cx.global::<Index>().scanning;
                    if scanning {
                        cx.refresh_windows();
                    }
                    scanning
                });
                if !scanning {
                    break;
                }
            }
        })
        .detach();
        let scan = cx.background_spawn(async move {
            let tz = jiff::tz::TimeZone::system();
            let items = xx_gallery::scan(&roots, &cache, &tz, &cancel, &|n| {
                found.store(n, Ordering::Relaxed)
            });
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if let Err(e) = save_index(&items) {
                tracing::warn!("saving the gallery index: {e}");
            }
            Some(items)
        });
        let items = scan.await;
        cx.update(|cx| {
            if current(cx) {
                let index = cx.global_mut::<Index>();
                if let Some(items) = items {
                    index.items = Arc::new(items);
                    index.generation += 1;
                }
                index.scanning = false;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

#[cfg(unix)]
fn load_index() -> Cache {
    Cache::load(&xx_gallery::default_cache())
}

#[cfg(windows)]
fn load_index() -> Cache {
    Cache::load_default().unwrap_or_default()
}

#[cfg(unix)]
fn save_index(items: &[xx_gallery::Item]) -> std::io::Result<()> {
    Cache::save(&xx_gallery::default_cache(), items)
}

#[cfg(windows)]
fn save_index(items: &[xx_gallery::Item]) -> std::io::Result<()> {
    Cache::save_default(items)
}
