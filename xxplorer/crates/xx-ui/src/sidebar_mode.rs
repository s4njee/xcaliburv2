//! What the sidebar shows, Places or the Folders tree (F7; plan §11 2026-12-03), for every
//! window, kept in `~/.local/state/xxplorer/sidebar`.

use std::path::PathBuf;

use gpui::{App, AppContext, Global};
use xx_core::folder_tree::SidebarMode;

struct Mode {
    mode: SidebarMode,
    file: Option<PathBuf>,
}
impl Global for Mode {}

pub fn init(cx: &mut App) {
    let file = xx_desktop::xdg::state_home().join("xxplorer/sidebar");
    cx.set_global(Mode {
        mode: SidebarMode::load(&file),
        file: Some(file),
    });
}

/// Places when not set up (tests that don't ask for the tree).
pub fn get(cx: &App) -> SidebarMode {
    cx.try_global::<Mode>().map(|m| m.mode).unwrap_or_default()
}

/// Switch every window's sidebar and remember the choice.
pub fn set(mode: SidebarMode, cx: &mut App) {
    if get(cx) == mode {
        return;
    }
    let file = cx.try_global::<Mode>().and_then(|m| m.file.clone());
    cx.set_global(Mode {
        mode,
        file: file.clone(),
    });
    if let Some(file) = file {
        cx.background_spawn(async move {
            if let Err(error) = mode.save(&file) {
                tracing::warn!(
                    "couldn't save the sidebar mode to {}: {error}",
                    file.display()
                );
            }
        })
        .detach();
    }
    cx.refresh_windows();
}
