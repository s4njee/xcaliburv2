//! Where the xcalibur tools keep their files, and what their environment variables are called
//! (plan.md §5.4, XC-CONFIG).
//!
//! | What | Where |
//! |---|---|
//! | Settings | `$XDG_CONFIG_HOME/xcalibur/<tool>.toml` (`~/.config/xcalibur/xdis.toml`) |
//! | The suite's machines | `$XDG_CONFIG_HOME/xcalibur/hosts.toml` (x-hosts) |
//! | State: ledgers, history | `$XDG_STATE_HOME/xcalibur/<tool>/` (`~/.local/state/xcalibur/xdis/`) |
//! | Caches: safe to delete | `$XDG_CACHE_HOME/xcalibur/<tool>/` (`~/.cache/xcalibur/xc/`) |
//!
//! An `XDG_*` variable that is unset, empty or not an absolute path is ignored, as the XDG Base
//! Directory spec says, and the usual folder under `$HOME` is used.
//!
//! A tool's setting is read from `XCAL_<TOOL>_<SETTING>` (`XCAL_XDIS_DB`); a setting the whole
//! suite shares is `XCAL_<SETTING>` (`XCAL_COLORS`, `XCAL_HOSTS`). A name a tool used before the
//! suite had one (`XDIS_DB`, `XS_XC`) keeps working, below the suite's name.
//!
//! Files are never moved. A tool whose file had another home names it with [`prefer_existing`]:
//! the old file is read while it is the only one, and the new place is used once anything is there
//! or nothing was before.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The suite's folder name, under each XDG base directory.
pub const SUITE: &str = "xcalibur";

/// The environment, as the functions here read it; tests pass their own.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// The process's environment.
pub fn process_env(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// The XDG base directories, resolved once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `$XDG_CONFIG_HOME`, else `~/.config`.
    pub config_home: PathBuf,
    /// `$XDG_STATE_HOME`, else `~/.local/state`.
    pub state_home: PathBuf,
    /// `$XDG_CACHE_HOME`, else `~/.cache`.
    pub cache_home: PathBuf,
}

impl Dirs {
    /// The directories from the process's environment; `None` without `$HOME` (or every
    /// `XDG_*` set).
    pub fn new() -> Option<Dirs> {
        Dirs::with_env(&process_env)
    }

    /// The directories from `env`.
    pub fn with_env(env: Env) -> Option<Dirs> {
        Some(Dirs {
            config_home: config_home_in(env)?,
            state_home: base(env, "XDG_STATE_HOME", ".local/state")?,
            cache_home: cache_home_in(env)?,
        })
    }

    /// The suite's settings folder: `~/.config/xcalibur`.
    pub fn config(&self) -> PathBuf {
        self.config_home.join(SUITE)
    }

    /// `tool`'s settings file: `~/.config/xcalibur/<tool>.toml`.
    pub fn config_file(&self, tool: &str) -> PathBuf {
        self.config().join(format!("{tool}.toml"))
    }

    /// `tool`'s state folder: `~/.local/state/xcalibur/<tool>`.
    pub fn state(&self, tool: &str) -> PathBuf {
        self.state_home.join(SUITE).join(tool)
    }

    /// `tool`'s cache folder: `~/.cache/xcalibur/<tool>`.
    pub fn cache(&self, tool: &str) -> PathBuf {
        self.cache_home.join(SUITE).join(tool)
    }
}

/// `$XDG_CONFIG_HOME`, else `~/.config`, from `env`: for a tool that needs only its settings
/// (and so works with `XDG_CONFIG_HOME` alone).
pub fn config_home_in(env: Env) -> Option<PathBuf> {
    base(env, "XDG_CONFIG_HOME", ".config")
}

/// `$XDG_CACHE_HOME`, else `~/.cache`, from `env`.
pub fn cache_home_in(env: Env) -> Option<PathBuf> {
    base(env, "XDG_CACHE_HOME", ".cache")
}

/// `$XDG_DATA_HOME`, else `~/.local/share`, from `env`.
pub fn data_home_in(env: Env) -> Option<PathBuf> {
    base(env, "XDG_DATA_HOME", ".local/share")
}

/// An XDG base directory: `name` if it is an absolute path, else `under_home` in `$HOME`.
fn base(env: Env, name: &str, under_home: &str) -> Option<PathBuf> {
    env(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            env("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join(under_home))
        })
}

/// The first of `places` where something exists; the first of them when none does. A file that
/// moved lists its new place first, then where it used to be.
///
/// # Panics
///
/// If `places` is empty.
pub fn prefer_existing(places: &[PathBuf]) -> PathBuf {
    places
        .iter()
        .find(|p| p.exists())
        .unwrap_or(&places[0])
        .clone()
}

/// `XCAL_<TOOL>_<SETTING>`, or `XCAL_<SETTING>` for the suite (`tool` empty): upper case, with
/// anything but letters and digits as `_`. `var_name("xdis", "db")` is `XCAL_XDIS_DB`.
pub fn var_name(tool: &str, setting: &str) -> String {
    let mut name = String::from("XCAL_");
    for part in [tool, setting].into_iter().filter(|p| !p.is_empty()) {
        if name.len() > 5 {
            name.push('_');
        }
        name.extend(part.chars().map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        }));
    }
    name
}

/// A setting from the environment: `XCAL_<TOOL>_<SETTING>`, else the first of `older` names that
/// is set. An empty value counts as unset. Returns the name it was read from, for messages.
pub fn var_in(env: Env, tool: &str, setting: &str, older: &[&str]) -> Option<(String, OsString)> {
    let suite = var_name(tool, setting);
    std::iter::once(suite.as_str())
        .chain(older.iter().copied())
        .find_map(|name| {
            env(name)
                .filter(|v| !v.is_empty())
                .map(|v| (name.to_string(), v))
        })
}

/// [`var_in`] on the process's environment, without the name.
pub fn var(tool: &str, setting: &str, older: &[&str]) -> Option<OsString> {
    var_in(&process_env, tool, setting, older).map(|(_, v)| v)
}

/// [`var`] as text; a value that is not UTF-8 counts as unset.
pub fn var_string(tool: &str, setting: &str, older: &[&str]) -> Option<String> {
    var(tool, setting, older).and_then(|v| v.into_string().ok())
}

/// `path` with the home folder written as `~`, for messages.
pub fn tilde(path: &Path) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty())
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.into()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn folders_follow_xdg_and_fall_back_to_home() {
        let dirs = Dirs::with_env(&env_of(&[("HOME", "/home/a")])).unwrap();
        assert_eq!(
            dirs.config_file("xdis"),
            Path::new("/home/a/.config/xcalibur/xdis.toml")
        );
        assert_eq!(
            dirs.state("xdis"),
            Path::new("/home/a/.local/state/xcalibur/xdis")
        );
        assert_eq!(dirs.cache("xc"), Path::new("/home/a/.cache/xcalibur/xc"));
        let dirs = Dirs::with_env(&env_of(&[
            ("HOME", "/home/a"),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("XDG_STATE_HOME", "relative"),
            ("XDG_CACHE_HOME", ""),
        ]))
        .unwrap();
        assert_eq!(dirs.config(), Path::new("/cfg/xcalibur"));
        assert_eq!(
            dirs.state_home,
            Path::new("/home/a/.local/state"),
            "relative is ignored"
        );
        assert_eq!(
            dirs.cache_home,
            Path::new("/home/a/.cache"),
            "empty is ignored"
        );
        assert_eq!(
            Dirs::with_env(&env_of(&[("XDG_CONFIG_HOME", "/cfg")])),
            None
        );
        assert_eq!(
            config_home_in(&env_of(&[("XDG_CONFIG_HOME", "/cfg")])),
            Some("/cfg".into())
        );
    }

    #[test]
    fn settings_read_the_suite_name_then_older_ones() {
        assert_eq!(var_name("xdis", "db"), "XCAL_XDIS_DB");
        assert_eq!(var_name("xs-rs", "data streams"), "XCAL_XS_RS_DATA_STREAMS");
        assert_eq!(var_name("", "colors"), "XCAL_COLORS");
        let env = env_of(&[
            ("XDIS_DB", "/old"),
            ("XCAL_XDIS_CONFIG", ""),
            ("XDIS_CONFIG", "/c"),
        ]);
        assert_eq!(
            var_in(&env, "xdis", "db", &["XDIS_DB"]),
            Some(("XDIS_DB".into(), "/old".into()))
        );
        assert_eq!(
            var_in(&env, "xdis", "config", &["XDIS_CONFIG"]).unwrap().0,
            "XDIS_CONFIG",
            "empty is unset"
        );
        let env = env_of(&[("XDIS_DB", "/old"), ("XCAL_XDIS_DB", "/new")]);
        assert_eq!(var_in(&env, "xdis", "db", &["XDIS_DB"]).unwrap().1, "/new");
        assert_eq!(var_in(&env, "xdis", "ssh", &[]), None);
    }

    #[test]
    fn an_old_file_is_read_until_the_new_place_has_one() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (
            dir.path().join("xcalibur/xdis.toml"),
            dir.path().join("xdis/xdis.toml"),
        );
        let places = [new.clone(), old.clone()];
        assert_eq!(prefer_existing(&places), new, "neither: the new place");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "").unwrap();
        assert_eq!(prefer_existing(&places), old);
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::write(&new, "").unwrap();
        assert_eq!(prefer_existing(&places), new, "both: the new one wins");
    }
}
