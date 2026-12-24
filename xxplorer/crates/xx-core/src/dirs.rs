//! Application directory policy. Platform path lookups never create a directory.

#[cfg(windows)]
pub mod windows {
    use std::{io, path::PathBuf};
    use xx_winapi::known_folders::KnownFolder;

    const APP: &str = "xxplorer";

    pub fn profile() -> io::Result<PathBuf> {
        KnownFolder::Profile.path()
    }

    /// Settings and roaming-safe data, including places and saved searches.
    pub fn roaming_app_dir() -> io::Result<PathBuf> {
        KnownFolder::RoamingAppData
            .path()
            .map(|path| path.join(APP))
    }

    /// Session, machine-specific state, pending operations, cache and logs.
    pub fn local_app_dir() -> io::Result<PathBuf> {
        KnownFolder::LocalAppData.path().map(|path| path.join(APP))
    }

    pub fn config_file() -> io::Result<PathBuf> {
        roaming_app_dir().map(|path| path.join("config.toml"))
    }

    pub fn keymap_file() -> io::Result<PathBuf> {
        roaming_app_dir().map(|path| path.join("keymap.toml"))
    }

    pub fn jobs_dir() -> io::Result<PathBuf> {
        local_app_dir().map(|path| path.join("jobs"))
    }

    pub fn cache_dir() -> io::Result<PathBuf> {
        local_app_dir().map(|path| path.join("cache"))
    }

    pub fn logs_dir() -> io::Result<PathBuf> {
        local_app_dir().map(|path| path.join("logs"))
    }
}
