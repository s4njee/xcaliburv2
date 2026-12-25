//! Commands and `xdg:` names typed into the location bar (`docs/research.md`, "Commands in
//! the address bar"; plan §11, 2026-12-03).
//!
//! - A command word runs a program in the current folder: `term` (also `terminal`, and
//!   Explorer's `cmd` and `wt`), `code`, `git gui`. Nothing goes through a shell, and nothing
//!   after the word is accepted: the bar isn't a command line.
//! - `xdg:NAME` names a well-known folder, optionally followed by `/more/path`: the XDG user
//!   directories from `user-dirs.dirs` (`xdg:downloads`) and the base directories
//!   (`xdg:config`, `xdg:data`, …).
//! - On Windows `shell:NAME` is the folder Explorer opens for it.
//!
//! A real file or folder of the same name wins over a command word, so a folder called `code`
//! still opens; `xdg:` is checked first because no one names a folder that.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// A program the location bar can start in the current folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// The user's terminal (`launch::terminal_command`).
    Terminal,
    /// Visual Studio Code, or the first of its open-source builds that's installed.
    Code,
    /// `git gui`.
    GitGui,
}

impl Command {
    pub const ALL: [Command; 3] = [Command::Terminal, Command::Code, Command::GitGui];

    /// The words that run this command; the first is the one shown.
    pub fn words(self) -> &'static [&'static str] {
        match self {
            Command::Terminal => &["term", "terminal", "cmd", "wt"],
            Command::Code => &["code"],
            Command::GitGui => &["git gui"],
        }
    }

    /// What a failure notice calls it.
    pub fn label(self) -> &'static str {
        match self {
            Command::Terminal => "a terminal",
            Command::Code => "VS Code",
            Command::GitGui => "git gui",
        }
    }

    /// The word typed, matched case-insensitively with runs of spaces collapsed.
    pub fn parse(typed: &str) -> Option<Command> {
        let typed = typed.split_whitespace().collect::<Vec<_>>().join(" ");
        Command::ALL
            .into_iter()
            .find(|c| c.words().iter().any(|w| w.eq_ignore_ascii_case(&typed)))
    }

    /// The argv to run in `dir`, with `installed` saying whether a program is on `PATH`; None
    /// when the program isn't installed. The terminal is left to `launch::open_terminal`,
    /// which knows each terminal's working-directory flag.
    pub fn argv(self, dir: &Path, installed: impl Fn(&str) -> bool) -> Option<Vec<OsString>> {
        match self {
            Command::Terminal => None,
            Command::Code => ["code", "code-oss", "codium", "vscodium"]
                .into_iter()
                .find(|p| installed(p))
                .map(|p| vec![p.into(), dir.as_os_str().to_owned()]),
            Command::GitGui => installed("git").then(|| vec!["git".into(), "gui".into()]),
        }
    }
}

/// Is `prog` on `PATH`?
pub fn installed(prog: &str) -> bool {
    crate::apps::which(prog)
}

/// The `xdg:` names, in the order Tab completion offers them.
pub const NAMES: &[&str] = &[
    "applications",
    "autostart",
    "cache",
    "config",
    "data",
    "desktop",
    "documents",
    "downloads",
    "home",
    "music",
    "pictures",
    "public",
    "runtime",
    "state",
    "templates",
    "trash",
    "videos",
];

/// The folder `xdg:NAME[/rest]` names. `Some(Err(name))` for an unknown name; None when
/// `typed` doesn't start with `xdg:`. `user_dirs` is `user-dirs.dirs` (None when missing).
pub fn resolve_xdg(
    typed: &str,
    home: &Path,
    user_dirs: Option<&str>,
) -> Option<Result<PathBuf, String>> {
    let rest = strip_prefix_ignore_case(typed, "xdg:")?;
    let (name, more) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i + 1..].trim_start_matches('/')),
        None => (rest, ""),
    };
    let Some(dir) = named_dir(&name.to_ascii_lowercase(), home, user_dirs) else {
        return Some(Err(name.to_string()));
    };
    Some(Ok(if more.is_empty() { dir } else { dir.join(more) }))
}

/// The folder of a name Explorer knows, such as `shell:startup`; none if `typed` isn't one.
#[cfg(windows)]
pub fn resolve_shell(typed: &str) -> Option<std::io::Result<PathBuf>> {
    let named = (typed.get(..6)).is_some_and(|head| head.eq_ignore_ascii_case("shell:"));
    named.then(|| xx_winapi::shell_item::named_folder(typed))
}

/// Tab completion of an `xdg:` name: `xdg:dow` becomes `xdg:downloads/`; several matches
/// complete as far as they agree. None when there is nothing to add.
pub fn complete_xdg(typed: &str) -> Option<String> {
    let prefix = strip_prefix_ignore_case(typed, "xdg:")?;
    if prefix.contains('/') {
        return None;
    }
    let prefix = prefix.to_ascii_lowercase();
    let matches: Vec<&str> = NAMES
        .iter()
        .copied()
        .filter(|n| n.starts_with(&prefix))
        .collect();
    let first = *matches.first()?;
    let common = matches.iter().fold(first.len(), |len, n| {
        first
            .bytes()
            .zip(n.bytes())
            .take(len)
            .take_while(|(a, b)| a == b)
            .count()
    });
    let done = if matches.len() == 1 {
        format!("xdg:{first}/")
    } else {
        format!("xdg:{}", &first[..common])
    };
    (done.len() > typed.len()).then_some(done)
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn named_dir(name: &str, home: &Path, user_dirs: Option<&str>) -> Option<PathBuf> {
    let user_dir = |icon: &str| {
        // A user directory set to $HOME is disabled; xdg-user-dir prints $HOME for it too.
        crate::kind_icons::special_folders(home, user_dirs)
            .into_iter()
            .find(|(_, i)| *i == icon)
            .map(|(p, _)| p)
            .unwrap_or_else(|| home.to_path_buf())
    };
    Some(match name {
        "home" => home.to_path_buf(),
        "desktop" => user_dir("user-desktop"),
        "documents" => user_dir("folder-documents"),
        "downloads" | "download" => user_dir("folder-download"),
        "music" => user_dir("folder-music"),
        "pictures" => user_dir("folder-pictures"),
        "public" | "publicshare" => user_dir("folder-publicshare"),
        "templates" => user_dir("folder-templates"),
        "videos" => user_dir("folder-videos"),
        "config" => crate::xdg::config_home(),
        "data" => crate::xdg::data_home(),
        "cache" => crate::xdg::cache_home(),
        "state" => crate::xdg::state_home(),
        "runtime" => std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())?,
        "applications" => crate::xdg::data_home().join("applications"),
        "autostart" => crate::xdg::config_home().join("autostart"),
        "trash" => crate::places::trash_files_dir(),
        _ => return None,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn command_words() {
        assert_eq!(Command::parse("term"), Some(Command::Terminal));
        assert_eq!(Command::parse(" WT "), Some(Command::Terminal));
        assert_eq!(Command::parse("cmd"), Some(Command::Terminal));
        assert_eq!(Command::parse("code"), Some(Command::Code));
        assert_eq!(Command::parse("git   gui"), Some(Command::GitGui));
        assert_eq!(Command::parse("git"), None);
        assert_eq!(Command::parse("code ."), None, "no arguments");
        assert_eq!(Command::parse("rm -rf"), None);
    }

    #[test]
    fn command_argv_uses_what_is_installed() {
        let dir = Path::new("/w/a b");
        let only = |name: &'static str| move |p: &str| p == name;
        assert_eq!(
            Command::Code.argv(dir, only("codium")),
            Some(vec!["codium".into(), "/w/a b".into()])
        );
        assert_eq!(Command::Code.argv(dir, |_| false), None);
        assert_eq!(
            Command::GitGui.argv(dir, only("git")),
            Some(vec!["git".into(), "gui".into()])
        );
        assert_eq!(Command::GitGui.argv(dir, |_| false), None);
    }

    #[test]
    fn names_are_sorted_and_all_resolve() {
        assert!(NAMES.windows(2).all(|w| w[0] < w[1]), "keep NAMES sorted");
        let home = Path::new("/home/u");
        for name in NAMES {
            if *name == "runtime" {
                continue; // depends on the environment
            }
            assert!(
                matches!(resolve_xdg(&format!("xdg:{name}"), home, None), Some(Ok(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn xdg_names_follow_user_dirs() {
        let home = Path::new("/home/u");
        let dirs = "XDG_DOWNLOAD_DIR=\"$HOME/Incoming\"\nXDG_MUSIC_DIR=\"$HOME\"\n";
        assert_eq!(
            resolve_xdg("xdg:downloads", home, Some(dirs)),
            Some(Ok(PathBuf::from("/home/u/Incoming")))
        );
        assert_eq!(
            resolve_xdg("XDG:Downloads/sub/dir", home, Some(dirs)),
            Some(Ok(PathBuf::from("/home/u/Incoming/sub/dir")))
        );
        // Disabled (set to $HOME): home, as xdg-user-dir answers.
        assert_eq!(
            resolve_xdg("xdg:music", home, Some(dirs)),
            Some(Ok(PathBuf::from("/home/u")))
        );
        // Not in the file: xdg-user-dirs' default.
        assert_eq!(
            resolve_xdg("xdg:pictures/", home, Some(dirs)),
            Some(Ok(PathBuf::from("/home/u/Pictures")))
        );
        assert_eq!(
            resolve_xdg("xdg:nope", home, None),
            Some(Err("nope".into()))
        );
        assert_eq!(resolve_xdg("downloads", home, None), None);
        assert_eq!(resolve_xdg("xd", home, None), None);
    }

    #[test]
    fn xdg_completion() {
        assert_eq!(complete_xdg("xdg:dow").as_deref(), Some("xdg:downloads/"));
        assert_eq!(complete_xdg("xdg:d"), None, "data/desktop/… share only d");
        assert_eq!(complete_xdg("xdg:de").as_deref(), Some("xdg:desktop/"));
        assert_eq!(complete_xdg("xdg:c"), None, "cache/config share only c");
        assert_eq!(complete_xdg("xdg:co").as_deref(), Some("xdg:config/"));
        assert_eq!(complete_xdg("xdg:tr").as_deref(), Some("xdg:trash/"));
        assert_eq!(complete_xdg("xdg:downloads/"), None);
        assert_eq!(complete_xdg("xdg:zz"), None);
        assert_eq!(complete_xdg("~/x"), None);
    }
}
