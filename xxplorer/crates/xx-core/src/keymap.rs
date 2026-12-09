//! Keymaps (plan §4.5, settings backlog S37, M7): a preset (Dolphin, Finder or Explorer) and
//! the user's own changes, in `~/.config/xxplorer/keymap.toml`:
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
//! built-in bindings are the Dolphin preset; a preset or an entry here replaces every key of
//! that action. Headless: the UI turns the resolved map into key bindings.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{Array, DocumentMut, Item, Table, value};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Preset {
    /// The built-in bindings, as Dolphin's.
    #[default]
    Dolphin,
    /// Finder's habits with Cmd as Ctrl: Enter renames, Ctrl+Down opens, Ctrl+I is Properties.
    Finder,
    /// Windows File Explorer's: Alt+P preview, Ctrl+E or F3 search, Alt+D the location bar,
    /// Ctrl+D Recycle, Ctrl+Shift+2/6 icons/details.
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keymap {
    file: PathBuf,
    pub preset: Preset,
    /// The user's own keys for an action (empty: no key), on top of the preset.
    pub overrides: BTreeMap<String, Vec<String>>,
}

impl Keymap {
    /// Read `file`; a missing or unreadable file is the Dolphin preset with no changes.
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
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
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
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, doc.to_string())?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// The default file: `$XDG_CONFIG_HOME/xxplorer/keymap.toml`.
pub fn default_file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("xxplorer/keymap.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_dolphin_with_no_changes() {
        let map = Keymap::load(PathBuf::from("/nonexistent/keymap.toml"));
        assert_eq!(map.preset, Preset::Dolphin);
        assert!(map.resolved().is_empty());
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
