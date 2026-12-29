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
    // S36: nothing is written while recording is off.
    if !cx.has_global::<Visits>() || !crate::settings::general(cx).record_recent {
        return;
    }
    cx.update_global::<Visits, _>(|visits, _| {
        visits.0.visit(folder, now());
        if let Err(error) = visits.0.save() {
            tracing::warn!("saving folder visits: {error}");
        }
    });
}

/// Forget them all (S36).
pub fn clear(cx: &mut App) -> std::io::Result<()> {
    if !cx.has_global::<Visits>() {
        return Ok(());
    }
    cx.update_global::<Visits, _>(|visits, _| {
        visits.0.clear();
        visits.0.save()
    })
}

/// The `n` best folders that still exist.
pub fn top(n: usize, cx: &App) -> Vec<PathBuf> {
    ranked(n * 2, cx)
        .into_iter()
        .filter(|path| path.is_dir())
        .take(n)
        .collect()
}

/// Ranked candidates without checking that their disks or servers are reachable.
pub(crate) fn ranked(n: usize, cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Visits>()
        .map(|visits| visits.0.top(n, now()))
        .unwrap_or_default()
}

/// The `n` folders opened last, newest first. Not checked for existence: a menu built while the
/// window draws mustn't wait for a share.
pub fn latest(n: usize, cx: &App) -> Vec<PathBuf> {
    cx.try_global::<Visits>()
        .map(|visits| visits.0.latest(n))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S36: turned off, a visit writes nothing; forgetting empties the file.
    #[gpui::test]
    fn recording_can_be_turned_off_and_forgotten(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("frecency");
        let one = dir.path().join("one");
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            cx.set_global(Visits(Frecency::load(file.clone())));
            visit(&one, cx);
            assert_eq!(ranked(5, cx), std::slice::from_ref(&one));
            assert!(top(5, cx).is_empty(), "ranking does not check the path");
            let kept = std::fs::read(&file).unwrap();
            let mut prefs = crate::settings::general(cx);
            prefs.record_recent = false;
            crate::settings::set_general(prefs, cx).detach();
            visit(&dir.path().join("two"), cx);
            assert_eq!(std::fs::read(&file).unwrap(), kept);
            assert_eq!(latest(5, cx), [one]);
            clear(cx).unwrap();
            assert!(latest(5, cx).is_empty());
            assert!(Frecency::load(file).latest(5).is_empty());
        });
    }
}
