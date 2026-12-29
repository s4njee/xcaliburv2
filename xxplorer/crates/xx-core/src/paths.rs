//! Per-user storage locations shared by the headless crates and the GUI.

use std::path::PathBuf;

/// The absolute path a `file:` URL names. On Windows, `url` itself makes `C:` of `file:///C:`,
/// which is wherever a program last was on that drive, and half a share of `file://server`.
pub fn from_file_url(url: &url::Url) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut segments = url.path_segments()?;
        let first = segments.next()?.to_ascii_lowercase();
        let complete = match url.host() {
            Some(_) => !first.is_empty() && !first.starts_with("%2f") && !first.starts_with("%5c"),
            None => segments.next().is_some(),
        };
        if !complete {
            return None;
        }
    }
    url.to_file_path().ok().filter(|path| path.is_absolute())
}

#[cfg(unix)]
fn from_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
pub use known_folders::{cache_home, config_home, data_home, home, state_home};

/// The same places on Windows (WIN-C02): settings and lists of the user's own roam with their
/// account, the rest stays on this computer. Nothing here makes a folder.
#[cfg(windows)]
mod known_folders {
    use std::path::PathBuf;

    use xx_winapi::known_folders::KnownFolder;

    /// Every account has these folders. Without them nothing kept would last, so the temporary
    /// folder does.
    fn folder(known: KnownFolder) -> PathBuf {
        known.path().unwrap_or_else(|_| std::env::temp_dir())
    }

    pub fn home() -> PathBuf {
        folder(KnownFolder::Profile)
    }

    pub fn config_home() -> PathBuf {
        folder(KnownFolder::RoamingAppData)
    }

    pub fn data_home() -> PathBuf {
        folder(KnownFolder::RoamingAppData)
    }

    pub fn state_home() -> PathBuf {
        folder(KnownFolder::LocalAppData)
    }

    /// Beside the state, so clearing the cache can't take that with it. The app adds its name
    /// once more.
    pub fn cache_home() -> PathBuf {
        folder(KnownFolder::LocalAppData)
            .join("xxplorer")
            .join("cache")
    }
}

/// Where the disk or share that `path` is on begins: `/`, or `C:\\` and `\\\\server\\share` on Windows.
pub fn root_of(path: &std::path::Path) -> PathBuf {
    (path.ancestors().last())
        .filter(|root| root.has_root())
        .map_or_else(|| "/".into(), PathBuf::from)
}

/// What to call [`root_of`] a path: `/`, `C:` or `\\\\server\\share`.
pub fn root_name(path: &std::path::Path) -> String {
    let root = root_of(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        root.trim_end_matches('\\').to_owned()
    } else {
        root
    }
}

/// [`std::fs::canonicalize`], spelled as the app spells paths: on Windows without the prefix the
/// system's answer has.
pub fn canonicalize(path: impl AsRef<std::path::Path>) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    return xx_winapi::file_identity::real_path(path.as_ref()).map(crate::windows_path::ordinary);
    #[cfg(not(windows))]
    std::fs::canonicalize(path)
}

/// Keep a console program from flashing a window up on Windows.
pub fn no_window(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(unix)]
pub fn home() -> PathBuf {
    from_env("HOME").unwrap_or_else(|| "/".into())
}

#[cfg(unix)]
pub fn config_home() -> PathBuf {
    from_env("XDG_CONFIG_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        })
    })
}

#[cfg(unix)]
pub fn data_home() -> PathBuf {
    from_env("XDG_DATA_HOME").unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            home().join("Library/Application Support")
        } else {
            home().join(".local/share")
        }
    })
}

#[cfg(unix)]
pub fn cache_home() -> PathBuf {
    from_env("XDG_CACHE_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Caches"
        } else {
            ".cache"
        })
    })
}

#[cfg(unix)]
pub fn state_home() -> PathBuf {
    from_env("XDG_STATE_HOME").unwrap_or_else(|| {
        home().join(if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".local/state"
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        let root = |path: &str| {
            let path = std::path::Path::new(path);
            (root_of(path).display().to_string(), root_name(path))
        };
        let is = |root: &str, name: &str| (root.to_owned(), name.to_owned());
        #[cfg(unix)]
        {
            assert_eq!(root("/usr/lib"), is("/", "/"));
            assert_eq!(root("/"), is("/", "/"));
        }
        #[cfg(windows)]
        {
            assert_eq!(root(r"C:\Users\me"), is(r"C:\", "C:"));
            assert_eq!(root(r"D:\"), is(r"D:\", "D:"));
            let (at, name) = root(r"\\nas\media\films");
            assert_eq!(name, r"\\nas\media");
            assert!(std::path::Path::new(r"\\nas\media\films").starts_with(at));
        }
    }
}

#[cfg(test)]
mod file_url_tests {
    use super::*;

    #[test]
    fn a_file_url_names_an_absolute_path_or_none() {
        let path = |url: &str| from_file_url(&url::Url::parse(url).unwrap());
        #[cfg(unix)]
        for (url, expected) in [("file:///a%20b", "/a b"), ("file:///", "/")] {
            assert_eq!(path(url), Some(expected.into()), "{url}");
        }
        #[cfg(windows)]
        for (url, expected) in [
            ("file:///C:/", r"C:\"),
            ("file:///C:/a%20b", r"C:\a b"),
            ("file://server/share", r"\\server\share"),
        ] {
            assert_eq!(path(url), Some(expected.into()), "{url}");
        }
        #[cfg(windows)]
        for url in [
            "file:///C:",
            "file:///a",
            "file://server",
            "file://server/%5Cshare",
        ] {
            assert_eq!(path(url), None, "{url}");
        }
    }
}
