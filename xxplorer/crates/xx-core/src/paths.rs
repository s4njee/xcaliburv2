//! Per-user storage locations shared by the headless crates and the GUI.

use std::path::PathBuf;

fn from_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub fn home() -> PathBuf {
    from_env("HOME").unwrap_or_else(|| "/".into())
}

pub fn config_home() -> PathBuf {
    from_env("XDG_CONFIG_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        })
    })
}

pub fn data_home() -> PathBuf {
    from_env("XDG_DATA_HOME").unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            home().join("Library/Application Support")
        } else {
            home().join(".local/share")
        }
    })
}

pub fn cache_home() -> PathBuf {
    from_env("XDG_CACHE_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Caches"
        } else {
            ".cache"
        })
    })
}

pub fn state_home() -> PathBuf {
    from_env("XDG_STATE_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".local/state"
        })
    })
}
