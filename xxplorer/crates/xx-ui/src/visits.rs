//! Folders opened in xxplorer, ranked by frecency (`xx_core::frecency`), for the command
//! palette's jump-to-folder (M7, research.md idea 25).

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, BorrowAppContext, Global};
use xx_core::frecency::{Frecency, default_file};

pub(crate) struct Visits(Frecency);
impl Global for Visits {}

pub fn init(cx: &mut App) {
    cx.set_global(Visits(Frecency::load(default_file())));
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Count a visit to `folder` and save.
pub fn visit(folder: &Path, cx: &mut App) {
    if !cx.has_global::<Visits>() {
        return;
    }
    cx.update_global::<Visits, _>(|visits, _| {
        visits.0.visit(folder, now());
        if let Err(error) = visits.0.save() {
            tracing::warn!("saving folder visits: {error}");
        }
    });
}

/// The `n` best folders that still exist.
pub fn top(n: usize, cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Visits>()
        .map(|visits| visits.0.top(n * 2, now()))
        .unwrap_or_default()
        .into_iter()
        .filter(|path| path.is_dir())
        .take(n)
        .collect()
}

/// The `n` folders opened last, newest first. Not checked for existence: a menu built while the
/// window draws mustn't wait for a share.
pub fn latest(n: usize, cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Visits>()
        .map(|visits| visits.0.latest(n))
        .unwrap_or_default()
}
