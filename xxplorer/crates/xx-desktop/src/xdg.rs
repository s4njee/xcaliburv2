//! XDG base directories, read from the environment each call so tests can override them.

use std::path::PathBuf;

pub use xx_core::paths::{cache_home, config_home, data_home, home, state_home};

fn split(var: &str, default: &str) -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    std::env::var(var)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_string())
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect()
}

pub fn data_dirs() -> Vec<PathBuf> {
    split("XDG_DATA_DIRS", "/usr/local/share:/usr/share")
}

pub fn config_dirs() -> Vec<PathBuf> {
    split("XDG_CONFIG_DIRS", "/etc/xdg")
}

/// Data home first, then system data dirs: the lookup order for "first wins" files.
pub fn data_search_path() -> Vec<PathBuf> {
    let mut v = vec![data_home()];
    v.extend(data_dirs());
    v
}

/// Lower-cased `XDG_CURRENT_DESKTOP` entries ("kde"), for desktop-specific mimeapps lists.
pub fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}
