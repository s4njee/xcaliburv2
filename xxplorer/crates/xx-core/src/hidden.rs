//! Hidden items (settings backlog S1): which names count as hidden, which of those stay out of
//! sight even when hidden items are shown, and where Ctrl+H's choice is remembered.
//!
//! A name is hidden when it starts with a dot, is listed in its folder's `.hidden` file (the
//! freedesktop convention Dolphin honours; can be turned off), or matches one of the owner's
//! patterns (such as `*~` or `node_modules`). Ctrl+H shows hidden items, except dot-folders when
//! `hidden_folders = "hide"`: then `~` can show `.bashrc` without `.cache` and `.local`.
//!
//! Ctrl+H's choice is remembered per folder (as Dolphin's view properties do) or once for every
//! folder, in `~/.local/state/xxplorer/hidden`. Folders without a choice of their own follow
//! the `show_hidden` setting.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Where Ctrl+H's choice is remembered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Remember {
    /// Each folder keeps its own, as Dolphin's view properties do.
    #[default]
    Folder,
    /// One choice for every folder.
    Global,
}

impl Remember {
    pub const ALL: [Remember; 2] = [Remember::Folder, Remember::Global];

    pub fn token(self) -> &'static str {
        match self {
            Remember::Folder => "folder",
            Remember::Global => "global",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Remember::Folder => "Per folder",
            Remember::Global => "For all folders",
        }
    }
}

/// What showing hidden items does to dot-folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HiddenFolders {
    /// Shown along with hidden files.
    #[default]
    WithFiles,
    /// Kept hidden even when hidden files are shown.
    Hide,
}

impl HiddenFolders {
    pub const ALL: [HiddenFolders; 2] = [HiddenFolders::WithFiles, HiddenFolders::Hide];

    pub fn token(self) -> &'static str {
        match self {
            HiddenFolders::WithFiles => "with-files",
            HiddenFolders::Hide => "hide",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|h| h.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            HiddenFolders::WithFiles => "Show with hidden files",
            HiddenFolders::Hide => "Always hide",
        }
    }
}

/// The `[files]` settings about hidden items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenPrefs {
    /// Whether folders without a Ctrl+H choice of their own show hidden items.
    pub show: bool,
    pub remember: Remember,
    pub folders: HiddenFolders,
    /// Whether names in a folder's `.hidden` file count as hidden.
    pub honour_hidden_file: bool,
    /// Sort hidden items after the others (within folders-first groups), as Dolphin can.
    pub last: bool,
    /// Globs matched against names; a match counts as hidden.
    pub patterns: Vec<String>,
    /// Mac: Ctrl+H also shows macOS's own files ([`system_file`]).
    pub system_files: bool,
}

impl Default for HiddenPrefs {
    fn default() -> Self {
        Self {
            show: false,
            remember: Remember::Folder,
            folders: HiddenFolders::WithFiles,
            honour_hidden_file: true,
            last: true,
            patterns: Vec::new(),
            system_files: false,
        }
    }
}

/// [`HiddenPrefs`] compiled for listing: what counts as hidden and what never shows.
#[derive(Debug)]
pub struct HiddenRules {
    folders: HiddenFolders,
    honour_hidden_file: bool,
    patterns: Vec<glob::Pattern>,
    system_files: bool,
}

/// The default settings' rules: dotfiles and `.hidden`, dot-folders shown with the rest.
impl Default for HiddenRules {
    fn default() -> Self {
        Self::new(&HiddenPrefs::default())
    }
}

impl HiddenRules {
    /// Patterns that aren't valid globs are skipped (the settings pane flags them).
    pub fn new(prefs: &HiddenPrefs) -> Self {
        Self {
            folders: prefs.folders,
            honour_hidden_file: prefs.honour_hidden_file,
            patterns: prefs
                .patterns
                .iter()
                .filter_map(|p| glob::Pattern::new(p).ok())
                .collect(),
            system_files: prefs.system_files || !cfg!(target_os = "macos"),
        }
    }

    /// Whether `.hidden` files need reading at all.
    pub fn reads_hidden_file(&self) -> bool {
        self.honour_hidden_file
    }

    /// Whether `name` is a hidden item in a folder whose `.hidden` file lists `listed`.
    pub fn is_hidden(&self, name: &str, listed: &HashSet<String>) -> bool {
        name.starts_with('.')
            || (self.honour_hidden_file && listed.contains(name))
            || self.patterns.iter().any(|p| p.matches(name))
    }

    /// Whether a hidden item stays out of sight even while hidden items are shown: a dot-folder
    /// under `hidden_folders = "hide"`.
    pub fn always_hidden(&self, name: &str, is_dir: bool) -> bool {
        self.folders == HiddenFolders::Hide && is_dir && name.starts_with('.')
    }

    /// Whether the always-hidden rule can apply to `name`, so its kind must be known first.
    pub fn needs_kind(&self, name: &str) -> bool {
        self.folders == HiddenFolders::Hide && name.starts_with('.')
    }

    /// Whether an item is listed: not hidden, or hidden items are shown and it isn't one of the
    /// always-hidden. A share's placeholder for a deleted file still open is never listed, and
    /// macOS's own files only if asked for.
    pub fn shown(&self, name: &str, is_dir: bool, hidden: bool, show_hidden: bool) -> bool {
        (!hidden || (show_hidden && !self.always_hidden(name, is_dir)))
            && !share_placeholder(name)
            && (self.system_files || !system_file(name))
    }
}

/// A file macOS keeps for itself in the user's folders (MAC-F6): how Finder shows a folder, the
/// attributes of the file beside it (`._name`), a disk's search index and the like.
pub fn system_file(name: &str) -> bool {
    name.starts_with("._")
        || matches!(
            name,
            ".DS_Store"
                | ".localized"
                | ".Spotlight-V100"
                | ".fseventsd"
                | ".Trashes"
                | ".TemporaryItems"
                | ".DocumentRevisions-V100"
                | ".apdisk"
        )
}

/// A name a network filesystem gives a file that was deleted while still open, until it is
/// closed (share backlog N9): `.fuse_hidden` and hex digits (FUSE, GVfs) and `.nfs` and hex
/// digits (the kernel NFS client's silly rename). Never shown: they aren't the user's files and
/// vanish by themselves.
pub fn share_placeholder(name: &str) -> bool {
    let hex_tail = |rest: &str| rest.len() >= 8 && rest.bytes().all(|b| b.is_ascii_hexdigit());
    name.strip_prefix(".fuse_hidden").is_some_and(hex_tail)
        || name.strip_prefix(".nfs").is_some_and(hex_tail)
}

/// Names matched by any of some globs. Ones that aren't valid globs are skipped.
#[derive(Clone, Debug, Default)]
pub struct NameGlobs(Vec<glob::Pattern>);

impl NameGlobs {
    pub fn new(patterns: &[String]) -> Self {
        let patterns = patterns.iter();
        Self(
            patterns
                .filter_map(|p| glob::Pattern::new(p).ok())
                .collect(),
        )
    }

    pub fn matches(&self, name: &OsStr) -> bool {
        !self.0.is_empty() && {
            let name = name.to_string_lossy();
            self.0.iter().any(|pattern| pattern.matches(&name))
        }
    }
}

/// The first of `patterns` that isn't a valid glob (listings skip it).
pub fn first_invalid(patterns: &[String]) -> Option<&str> {
    patterns
        .iter()
        .find(|p| glob::Pattern::new(p).is_err())
        .map(String::as_str)
}

/// A folder as the file has it: its bytes, or on Windows the tagged form that keeps any name.
#[cfg(unix)]
fn text_of(folder: &Path) -> Option<Vec<u8>> {
    Some(folder.as_os_str().as_bytes().to_vec())
}

#[cfg(unix)]
fn folder_in(text: &[u8]) -> Option<PathBuf> {
    (text.first() == Some(&b'/')).then(|| PathBuf::from(OsStr::from_bytes(text)))
}

#[cfg(windows)]
fn text_of(folder: &Path) -> Option<Vec<u8>> {
    let text = crate::windows_state::encode_path(folder).ok()?;
    Some(text.into_bytes())
}

#[cfg(windows)]
fn folder_in(text: &[u8]) -> Option<PathBuf> {
    crate::windows_state::decode_path(std::str::from_utf8(text).ok()?).ok()
}

/// Ctrl+H's remembered choices: per folder, and the one for all folders.
#[derive(Debug, Default)]
pub struct HiddenStore {
    global: Option<bool>,
    folders: BTreeMap<PathBuf, bool>,
    file: Option<PathBuf>,
}

impl HiddenStore {
    /// Read `file`; a missing or unreadable one is empty. Saves go back to it.
    pub fn load(file: PathBuf) -> Self {
        let mut store = std::fs::read(&file)
            .map(|bytes| Self::parse(&bytes))
            .unwrap_or_default();
        store.file = Some(file);
        store
    }

    /// One line per choice: `show` or `hide`, a tab, then the folder's path (escaped as in the
    /// views file) or `@global`. Unknown lines are skipped.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut store = Self::default();
        for line in bytes.split(|&b| b == b'\n') {
            let Some(tab) = line.iter().position(|&b| b == b'\t') else {
                continue;
            };
            let on = match &line[..tab] {
                b"show" => true,
                b"hide" => false,
                _ => continue,
            };
            let path = crate::view::unescape(&line[tab + 1..]);
            if path == b"@global" {
                store.global = Some(on);
            } else if let Some(path) = folder_in(&path) {
                store.folders.insert(path, on);
            }
        }
        store
    }

    pub fn serialize(&self) -> Vec<u8> {
        let word = |on: bool| if on { &b"show"[..] } else { &b"hide"[..] };
        let mut out = Vec::new();
        if let Some(on) = self.global {
            out.extend_from_slice(word(on));
            out.extend_from_slice(b"\t@global\n");
        }
        for (path, &on) in &self.folders {
            let Some(text) = text_of(path) else { continue };
            out.extend_from_slice(word(on));
            out.push(b'\t');
            crate::view::escape(&text, &mut out);
            out.push(b'\n');
        }
        out
    }

    /// Whether `dir` shows hidden items: its own choice (or the global one), else the setting.
    pub fn shown(&self, dir: &Path, prefs: &HiddenPrefs) -> bool {
        match prefs.remember {
            Remember::Folder => self.folders.get(dir).copied(),
            Remember::Global => self.global,
        }
        .unwrap_or(prefs.show)
    }

    /// Remember Ctrl+H's choice for `dir` (or for every folder). A choice equal to the setting
    /// is forgotten, so the folder follows the setting again if it changes.
    pub fn set(&mut self, dir: &Path, on: bool, prefs: &HiddenPrefs) {
        let choice = (on != prefs.show).then_some(on);
        match prefs.remember {
            Remember::Folder => match choice {
                Some(on) => {
                    self.folders.insert(dir.to_path_buf(), on);
                }
                None => {
                    self.folders.remove(dir);
                }
            },
            Remember::Global => self.global = choice,
        }
    }

    /// Write atomically (temp file + rename), as the views file is.
    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        std::fs::write(&tmp, self.serialize())?;
        std::fs::rename(&tmp, file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn system_files_show_only_when_asked_on_a_mac() {
        let mac = cfg!(target_os = "macos");
        let quiet = HiddenRules::default();
        let asked = HiddenRules::new(&HiddenPrefs {
            system_files: true,
            ..HiddenPrefs::default()
        });
        for name in ["._photo.jpg", ".DS_Store", ".localized", ".Spotlight-V100"] {
            assert_eq!(quiet.shown(name, false, true, true), !mac, "{name}");
            assert!(asked.shown(name, false, true, true), "{name}");
            assert!(!asked.shown(name, false, true, false), "{name}");
        }
        for name in [".bashrc", ".DS_Store.txt", "_photo.jpg"] {
            assert!(quiet.shown(name, false, true, true), "{name}");
        }
    }

    #[test]
    fn dotfiles_hidden_file_and_patterns_count_as_hidden() {
        let prefs = HiddenPrefs {
            patterns: vec!["*~".into(), "node_modules".into(), "[".into()],
            ..HiddenPrefs::default()
        };
        let rules = HiddenRules::new(&prefs);
        let dot_hidden = listed(&["secret"]);
        assert!(rules.is_hidden(".bashrc", &dot_hidden));
        assert!(rules.is_hidden("secret", &dot_hidden));
        assert!(rules.is_hidden("notes.txt~", &dot_hidden));
        assert!(rules.is_hidden("node_modules", &dot_hidden));
        assert!(!rules.is_hidden("notes.txt", &dot_hidden));
        assert!(
            !rules.is_hidden("[", &dot_hidden),
            "an invalid glob is skipped"
        );
        assert_eq!(first_invalid(&prefs.patterns), Some("["));
        assert_eq!(first_invalid(&prefs.patterns[..2]), None);

        let ignore_list = HiddenRules::new(&HiddenPrefs {
            honour_hidden_file: false,
            ..HiddenPrefs::default()
        });
        assert!(!ignore_list.is_hidden("secret", &dot_hidden));
        assert!(!ignore_list.reads_hidden_file());
    }

    #[test]
    fn share_placeholders_never_show() {
        let rules = HiddenRules::default();
        for name in [
            ".fuse_hidden0000002a00000001",
            ".nfs000000000123abcd00000001",
        ] {
            assert!(share_placeholder(name), "{name}");
            assert!(!rules.shown(name, false, true, true), "{name}");
        }
        for name in [
            ".nfsrc",
            ".nfs",
            ".fuse_hidden",
            ".fuse_hiddenXYZ12345",
            "nfs00000000",
        ] {
            assert!(!share_placeholder(name), "{name}");
        }
        assert!(rules.shown(".nfsrc", false, true, true));
    }

    #[test]
    fn dot_folders_can_stay_hidden_while_dotfiles_show() {
        let with_files = HiddenRules::new(&HiddenPrefs::default());
        assert!(with_files.shown(".cache", true, true, true));
        assert!(!with_files.shown(".cache", true, true, false));

        let hide = HiddenRules::new(&HiddenPrefs {
            folders: HiddenFolders::Hide,
            ..HiddenPrefs::default()
        });
        assert!(
            !hide.shown(".cache", true, true, true),
            "dot-folder stays hidden"
        );
        assert!(hide.shown(".bashrc", false, true, true), "dotfile shows");
        assert!(hide.shown("listed-dir", true, true, true), "only dot-names");
        assert!(
            hide.shown("docs", true, false, false),
            "visible items always show"
        );
        assert!(hide.needs_kind(".cache") && !hide.needs_kind("docs"));
        assert!(!with_files.needs_kind(".cache"));
    }

    #[test]
    fn choices_are_remembered_per_folder_or_globally() {
        let dir = Path::new("/home/u");
        let sub = Path::new("/home/u/src");
        let prefs = HiddenPrefs::default();
        let mut store = HiddenStore::default();
        assert!(!store.shown(dir, &prefs));
        store.set(dir, true, &prefs);
        assert!(store.shown(dir, &prefs));
        assert!(
            !store.shown(sub, &prefs),
            "other folders follow the setting"
        );

        // A choice equal to the setting is forgotten: the folder follows the setting again.
        let show_all = HiddenPrefs {
            show: true,
            ..prefs.clone()
        };
        assert!(store.shown(sub, &show_all));
        store.set(dir, false, &prefs);
        assert!(store.folders.is_empty());

        let global = HiddenPrefs {
            remember: Remember::Global,
            ..prefs.clone()
        };
        store.set(dir, true, &global);
        assert!(store.shown(sub, &global), "one choice for every folder");
        assert!(
            !store.shown(sub, &prefs),
            "per-folder mode ignores the global choice"
        );

        // Round trip, with a path that needs escaping and a non-UTF-8 byte.
        #[cfg(unix)]
        store.set(Path::new("/tmp/a\tb"), true, &prefs);
        #[cfg(unix)]
        let odd = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff"));
        #[cfg(windows)]
        let odd = PathBuf::from(r"C:\tmp")
            .join(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xd800]));
        store.set(&odd, true, &prefs);
        let back = HiddenStore::parse(&store.serialize());
        assert_eq!(back.global, Some(true));
        assert_eq!(back.folders, store.folders);
        assert!(back.shown(&odd, &prefs));
        assert!(
            HiddenStore::parse(b"bogus\t/x\nshow\trelative\n")
                .folders
                .is_empty()
        );
    }

    #[test]
    fn save_writes_the_file_it_was_loaded_from() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("state/hidden");
        let prefs = HiddenPrefs::default();
        let mut store = HiddenStore::load(file.clone());
        store.set(Path::new("/srv"), true, &prefs);
        store.save().unwrap();
        assert!(HiddenStore::load(file).shown(Path::new("/srv"), &prefs));
    }
}
