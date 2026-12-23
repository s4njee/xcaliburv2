//! Draft mode (LAB-1): one draft for the whole app, shown by every pane while it is on.
//! [`xx_core::draft`] is the model; [`xx_ops::draft`] applies it. The draft is saved after every
//! change (`~/.local/state/xxplorer/draft.json`), and one that was left with changes in it is on
//! again at the next start.

use std::path::{Path, PathBuf};

use gpui::{App, BorrowAppContext, Global};
use xx_core::draft::{Draft, Origin, Refused};

#[derive(Default)]
pub(crate) struct Drafting {
    pub draft: Draft,
    pub on: bool,
    /// While Apply runs: steps done and how many there were.
    pub applying: Option<(usize, usize)>,
    /// Where it is saved; tests keep theirs in memory.
    pub file: Option<PathBuf>,
}

impl Global for Drafting {}

fn file() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/draft.json")
}

pub(crate) fn init(cx: &mut App) {
    let draft = std::fs::read_to_string(file())
        .ok()
        .and_then(|text| Draft::from_json(&text).ok())
        .unwrap_or_default();
    cx.set_global(Drafting {
        on: !draft.is_empty(),
        draft,
        applying: None,
        file: Some(file()),
    });
}

/// Write the draft where the next start finds it; an empty one leaves no file.
pub(crate) fn save(path: Option<&Path>, draft: &Draft) {
    let Some(path) = path else { return };
    if draft.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    // Written beside it, then put in its place. Saved as it changes, in order, so on the UI
    // thread: it is small, and not worth a flush (a draft lost to a power cut is redone).
    let temp = path.with_extension("json.new");
    if std::fs::write(&temp, draft.to_json()).is_ok() {
        let _ = std::fs::rename(&temp, path);
    }
}

/// Whether panes show the draft.
pub(crate) fn on(cx: &App) -> bool {
    cx.try_global::<Drafting>().is_some_and(|d| d.on)
}

/// The draft, to list a folder with, while it is on.
pub(crate) fn active(cx: &App) -> Option<Draft> {
    cx.try_global::<Drafting>()
        .filter(|d| d.on)
        .map(|d| d.draft.clone())
}

pub(crate) fn state(cx: &App) -> Option<&Drafting> {
    cx.try_global::<Drafting>().filter(|d| d.on)
}

/// Where a drafted path really is, to open it; the path itself when not drafting.
pub(crate) fn real_path(path: &Path, cx: &App) -> Option<PathBuf> {
    match state(cx) {
        None => Some(path.to_path_buf()),
        Some(d) => match d.draft.real_of(path)? {
            Origin::Real(real) => Some(real),
            Origin::New(_) => None,
        },
    }
}

pub(crate) fn start(cx: &mut App) {
    if cx.has_global::<Drafting>() {
        cx.update_global::<Drafting, _>(|d, _| d.on = true);
    }
}

/// Throw the draft away and show the disk again.
pub(crate) fn discard(cx: &mut App) {
    let Some(d) = cx.try_global::<Drafting>() else {
        return;
    };
    if d.applying.is_some() {
        return;
    }
    save(d.file.as_deref(), &Draft::default());
    cx.update_global::<Drafting, _>(|d, _| {
        d.draft = Draft::default();
        d.on = false;
    });
}

/// Change the draft with `edit`, then save it. Refused while it is being applied.
pub(crate) fn edit<R>(
    cx: &mut App,
    edit: impl FnOnce(&mut Draft) -> Result<R, Refused>,
) -> Result<R, String> {
    let Some(d) = cx.try_global::<Drafting>() else {
        return Err("Drafts aren't available".into());
    };
    if d.applying.is_some() {
        return Err("The draft is being applied".into());
    }
    let mut draft = d.draft.clone();
    let result = edit(&mut draft).map_err(|refused| refused.to_string())?;
    save(d.file.as_deref(), &draft);
    cx.update_global::<Drafting, _>(|d, _| d.draft = draft);
    Ok(result)
}
