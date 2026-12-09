//! Hidden items across windows (settings backlog S1): the `[files]` settings compiled into
//! listing rules, and Ctrl+H's remembered choices (`~/.local/state/xxplorer/hidden`). Panes
//! observe this global and relist when what they show changes.

use std::path::Path;
use std::sync::Arc;

use gpui::{App, BorrowAppContext, Global};
use xx_core::hidden::{HiddenPrefs, HiddenRules, HiddenStore};

pub struct Hidden {
    prefs: HiddenPrefs,
    rules: Arc<HiddenRules>,
    store: HiddenStore,
}
impl Global for Hidden {}

/// Load the remembered choices; the settings come from [`crate::settings`], set up first.
pub fn init(cx: &mut App) {
    let file = xx_desktop::xdg::state_home().join("xxplorer/hidden");
    install(HiddenStore::load(file), cx);
}

pub(crate) fn install(store: HiddenStore, cx: &mut App) {
    let prefs = current_prefs(cx);
    cx.set_global(Hidden {
        rules: Arc::new(HiddenRules::new(&prefs)),
        prefs,
        store,
    });
}

fn current_prefs(cx: &App) -> HiddenPrefs {
    cx.try_global::<crate::settings::Settings>()
        .map(|s| s.config.hidden.clone())
        .unwrap_or_default()
}

/// The settings changed (the pane, or a hand edit of `config.toml`): recompile the rules and
/// let every pane relist if what it shows changed.
pub fn settings_changed(cx: &mut App) {
    let prefs = current_prefs(cx);
    if cx
        .try_global::<Hidden>()
        .is_none_or(|hidden| hidden.prefs == prefs)
    {
        return;
    }
    cx.update_global::<Hidden, _>(|hidden, _| {
        hidden.rules = Arc::new(HiddenRules::new(&prefs));
        hidden.prefs = prefs;
    });
}

pub fn prefs(cx: &App) -> HiddenPrefs {
    cx.try_global::<Hidden>()
        .map(|h| h.prefs.clone())
        .unwrap_or_default()
}

/// The rules listings use; the defaults' when not set up (tests).
pub fn rules(cx: &App) -> Arc<HiddenRules> {
    cx.try_global::<Hidden>()
        .map(|h| h.rules.clone())
        .unwrap_or_default()
}

/// Whether `dir` shows hidden items; `None` when not set up (tests keep a pane's own toggle).
pub fn shown(dir: &Path, cx: &App) -> Option<bool> {
    let hidden = cx.try_global::<Hidden>()?;
    Some(hidden.store.shown(dir, &hidden.prefs))
}

/// Ctrl+H in `dir`: remember the choice and save it. Panes showing a folder this affects
/// relist through their observer. False when not set up.
pub fn set_shown(dir: &Path, on: bool, cx: &mut App) -> bool {
    if !cx.has_global::<Hidden>() {
        return false;
    }
    cx.update_global::<Hidden, _>(|hidden, _| {
        let prefs = hidden.prefs.clone();
        hidden.store.set(dir, on, &prefs);
        if let Err(e) = hidden.store.save() {
            tracing::warn!("saving hidden-item choices: {e}");
        }
    });
    true
}
