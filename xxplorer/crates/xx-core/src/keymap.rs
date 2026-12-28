//! Keymaps (plan §4.5, settings backlog S37, M7): a preset (Dolphin, Finder or Explorer) and
//! the user's own changes, in the platform's xxplorer config directory:
//!
//! ```toml
//! preset = "finder"
//!
//! [bindings]
//! NewTab = ["ctrl-t"]
//! GoUp = ["alt-up", "backspace"]
//! Quit = []            # no key
//! ```
//!
//! Keys are GPUI keystroke text (`ctrl-shift-n`; space-separated for a sequence). The app's
//! base bindings are the Dolphin preset. Windows defaults to applying the Explorer preset.
//! A preset or an entry here replaces every key of that action. Headless: the UI turns the
//! resolved map into key bindings.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{Array, DocumentMut, Item, Table, value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preset {
    /// The built-in bindings, as Dolphin's.
    #[cfg_attr(target_os = "linux", default)]
    Dolphin,
    /// Finder's habits with Cmd as Ctrl: Enter renames, Ctrl+Down opens, Ctrl+I is Properties.
    #[cfg_attr(target_os = "macos", default)]
    Finder,
    /// Windows File Explorer's: Alt+P preview, Ctrl+E or F3 search, Alt+D the location bar,
    /// Ctrl+D Recycle, Ctrl+Shift+2/6 icons/details.
    #[cfg_attr(windows, default)]
    Explorer,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Dolphin, Preset::Finder, Preset::Explorer];

    pub fn token(self) -> &'static str {
        match self {
            Preset::Dolphin => "dolphin",
            Preset::Finder => "finder",
            Preset::Explorer => "explorer",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.token().eq_ignore_ascii_case(token.trim()))
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Dolphin if cfg!(any(target_os = "macos", windows)) => "xxplorer on Linux",
            Preset::Dolphin => "Dolphin",
            Preset::Finder => "Finder",
            Preset::Explorer => "Windows Explorer",
        }
    }

    /// The actions this preset binds differently from the built-in (Dolphin) keys, with all of
    /// their keys.
    pub fn changes(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Preset::Dolphin => &[],
            Preset::Finder => &[
                ("OpenSelected", &["ctrl-down", "ctrl-o"]),
                ("RenameFiles", &["enter", "f2"]),
                ("GoUp", &["ctrl-up"]),
                ("GoBack", &["ctrl-[", "alt-left"]),
                ("GoForward", &["ctrl-]", "alt-right"]),
                ("TrashFiles", &["ctrl-backspace", "delete"]),
                ("DeleteFiles", &["ctrl-alt-backspace", "shift-delete"]),
                ("ShowProperties", &["ctrl-i", "alt-enter"]),
                ("FocusSearch", &["ctrl-f"]),
                ("ShowIcons", &["ctrl-1"]),
                ("ShowList", &["ctrl-2"]),
                ("ShowColumns", &["ctrl-3"]),
                ("ToggleHidden", &["ctrl-shift-.", "ctrl->", "ctrl-h"]),
                ("CopyPath", &["ctrl-alt-c"]),
                ("ConnectToServer", &["ctrl-k"]),
                // Ctrl+K is Connect to Server in Finder; the palette keeps Ctrl+Shift+P.
                ("OpenPalette", &["ctrl-shift-p"]),
            ],
            // Ctrl+Shift+N (new folder) and Ctrl+Shift+C (copy as path) are built-in keys.
            Preset::Explorer => &[
                // The inspector is both of Explorer's panes: Alt+P preview, Alt+Shift+P details.
                ("TogglePreview", &["alt-p", "alt-shift-p", "f11"]),
                ("FocusSearch", &["ctrl-f", "ctrl-e", "f3"]),
                // Ctrl+E is Explorer's search box, so Disconnect has no key here; nor has
                // split view, as F3 is search too.
                ("DisconnectCurrent", &[]),
                ("ToggleSplit", &[]),
                ("EditLocation", &["ctrl-l", "alt-d", "f4"]),
                ("Reload", &["f5", "ctrl-r"]),
                ("NewWindow", &["ctrl-n"]),
                ("TrashFiles", &["delete", "ctrl-d"]),
                // Layouts: Ctrl+Shift+1–4 icon sizes, 5 list and 6 details. With Shift held the
                // digit can arrive as its symbol (US layout), as Settings' Ctrl+< does.
                (
                    "ShowIcons",
                    &[
                        "ctrl-2",
                        "ctrl-shift-1",
                        "ctrl-!",
                        "ctrl-shift-2",
                        "ctrl-@",
                        "ctrl-shift-3",
                        "ctrl-#",
                        "ctrl-shift-4",
                        "ctrl-$",
                    ],
                ),
                (
                    "ShowList",
                    &["ctrl-1", "ctrl-shift-5", "ctrl-%", "ctrl-shift-6", "ctrl-^"],
                ),
            ],
        }
    }
}

/// Where the Finder preset goes further on a Mac, whose Cmd leaves room for every one of
/// Finder's own shortcuts (MAC-A4). `ctrl` stands for Cmd, as in [`Preset::changes`].
/// With Shift held a symbol can arrive as itself, so both spellings are given.
const FINDER_ON_MAC: &[(&str, &[&str])] = &[
    // ⇧⌘A, ⇧⌘F, ⇧⌘U, ⇧⌘G and ⇧⌘P are Finder's Applications, Recents, Utilities, Go to Folder
    // and preview; what had those keys moves over.
    ("ClearSelection", &["ctrl-alt-a", "escape"]),
    ("InvertSelection", &["ctrl-alt-shift-a"]),
    ("SearchBelow", &["ctrl-alt-f"]),
    ("AnalyzeDiskUsage", &["ctrl-alt-u"]),
    ("EditLocation", &["ctrl-shift-g", "ctrl-l"]),
    ("TogglePreview", &["ctrl-shift-p", "ctrl-alt-i"]),
    ("OpenPalette", &["ctrl-shift-k"]),
    // F5 copies to the other pane while the view is split, and a menu can show it once.
    ("Reload", &["ctrl-alt-r", "f5"]),
    // ⌘I is Get Info, and ⌘R shows an alias's original.
    ("FocusSearch", &["ctrl-f"]),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    file: PathBuf,
    pub preset: Preset,
    /// The user's own keys for an action (empty: no key), on top of the preset.
    pub overrides: BTreeMap<String, Vec<String>>,
}

impl Keymap {
    /// Read `file`; missing or unreadable settings use the platform's default preset.
    pub fn load(file: PathBuf) -> Self {
        let doc = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok());
        let preset = doc
            .as_ref()
            .and_then(|doc| doc.get("preset")?.as_str().and_then(Preset::from_token))
            .unwrap_or_default();
        let overrides = doc
            .as_ref()
            .and_then(|doc| doc.get("bindings")?.as_table())
            .map(|table| {
                table
                    .iter()
                    .filter_map(|(action, keys)| {
                        let keys = keys
                            .as_array()?
                            .iter()
                            .filter_map(|k| k.as_str())
                            .map(|k| k.trim().to_owned())
                            .filter(|k| !k.is_empty())
                            .collect();
                        Some((action.to_owned(), keys))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            file,
            preset,
            overrides,
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Every action whose keys differ from the built-in ones: the preset's changes, then the
    /// user's overrides on top.
    pub fn resolved(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = self
            .preset
            .changes()
            .iter()
            .chain(
                FINDER_ON_MAC
                    .iter()
                    .filter(|_| cfg!(target_os = "macos") && self.preset == Preset::Finder),
            )
            .map(|(action, keys)| {
                (
                    (*action).to_owned(),
                    keys.iter().map(|k| (*k).to_owned()).collect(),
                )
            })
            .collect();
        for (action, keys) in &self.overrides {
            out.insert(action.clone(), keys.clone());
        }
        out
    }

    /// Give `action` exactly these keys (none: unbound).
    pub fn set(&mut self, action: &str, keys: Vec<String>) {
        self.overrides.insert(action.to_owned(), keys);
    }

    /// Back to the preset's (or built-in) keys for `action`.
    pub fn reset(&mut self, action: &str) {
        self.overrides.remove(action);
    }

    pub fn save(&self) -> io::Result<()> {
        let mut doc = DocumentMut::new();
        doc.insert("preset", value(self.preset.token()));
        let mut table = Table::new();
        for (action, keys) in &self.overrides {
            let mut array = Array::new();
            for key in keys {
                array.push(key.as_str());
            }
            table.insert(action, value(array));
        }
        doc.insert("bindings", Item::Table(table));
        #[cfg(windows)]
        {
            crate::windows_state::replace(&self.file, &doc.to_string())
        }
        #[cfg(unix)]
        {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = self.file.with_extension("toml.tmp");
            std::fs::write(&tmp, doc.to_string())?;
            std::fs::rename(&tmp, &self.file)
        }
    }
}

/// The default file: `$XDG_CONFIG_HOME/xxplorer/keymap.toml`.
pub fn default_file() -> PathBuf {
    crate::paths::config_home()
        .join("xxplorer")
        .join("keymap.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_uses_the_platform_default_without_user_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let map = Keymap::load(dir.path().join("keymap.toml"));
        assert!(map.overrides.is_empty());
        #[cfg(target_os = "linux")]
        assert_eq!(map.preset, Preset::Dolphin);
        #[cfg(target_os = "macos")]
        assert_eq!(map.preset, Preset::Finder);
        #[cfg(windows)]
        assert_eq!(map.preset, Preset::Explorer);
    }

    #[test]
    fn overrides_win_over_the_preset_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/keymap.toml");
        let mut map = Keymap::load(file.clone());
        map.preset = Preset::Finder;
        map.set("GoUp", vec!["alt-up".into(), "backspace".into()]);
        map.set("Quit", Vec::new());
        map.save().unwrap();
        let again = Keymap::load(file);
        assert_eq!(again, map);
        let resolved = again.resolved();
        assert_eq!(
            resolved["GoUp"],
            ["alt-up", "backspace"],
            "the user's keys win"
        );
        assert_eq!(
            resolved["RenameFiles"],
            ["enter", "f2"],
            "Finder's Return renames"
        );
        assert!(resolved["Quit"].is_empty(), "unbound");
        let mut map = again;
        map.reset("GoUp");
        assert_eq!(map.resolved()["GoUp"], ["ctrl-up"]);
        map.save().unwrap();
        assert_eq!(Keymap::load(map.file().to_owned()), map);
    }

    #[test]
    fn presets_parse_and_never_bind_one_key_twice() {
        for preset in Preset::ALL {
            assert_eq!(Preset::from_token(preset.token()), Some(preset));
            let mut seen = std::collections::HashSet::new();
            for (action, keys) in preset.changes() {
                for key in *keys {
                    assert!(
                        seen.insert(*key),
                        "{preset:?}: {key} is bound twice ({action})"
                    );
                }
            }
        }
        assert_eq!(Preset::from_token(" Finder "), Some(Preset::Finder));
        assert_eq!(Preset::from_token("emacs"), None);
    }

    #[test]
    fn hand_written_files_are_read_leniently() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("keymap.toml");
        std::fs::write(
            &file,
            "# mine\npreset = \"explorer\"\n[bindings]\nNewTab = [\"ctrl-t\", \" \"]\nBad = 3\n",
        )
        .unwrap();
        let map = Keymap::load(file);
        assert_eq!(map.preset, Preset::Explorer);
        assert_eq!(map.overrides.len(), 1);
        assert_eq!(map.overrides["NewTab"], ["ctrl-t"]);
    }
}
