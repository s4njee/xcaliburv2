//! Apply the shared presets to the actions this native preview actually implements.

use crate::keymap_bindings::compile;
use gpui::{App, KeyBinding};
use xx_core::{dirs, keymap::Keymap};

use super::{
    FocusNext, FocusPrevious, GoBack, GoForward, GoUp, KEY_CONTEXT, NewWindow, OpenSelected,
    Reload, RenameFiles, SelectAll, SelectNext, SelectPrevious, ShowNewMenu, TrashFiles,
    UndoFileOperation, ZoomIn, ZoomOut, ZoomReset,
};

const NAMESPACE: &str = "windows_browser::";

fn built_in() -> Vec<KeyBinding> {
    let cx = Some(KEY_CONTEXT);
    vec![
        KeyBinding::new("alt-up", GoUp, cx),
        KeyBinding::new("alt-left", GoBack, cx),
        KeyBinding::new("backspace", GoBack, cx),
        KeyBinding::new("alt-right", GoForward, cx),
        KeyBinding::new("up", SelectPrevious, cx),
        KeyBinding::new("down", SelectNext, cx),
        KeyBinding::new("enter", OpenSelected, cx),
        KeyBinding::new("shift-tab", FocusPrevious, cx),
        KeyBinding::new("tab", FocusNext, cx),
        KeyBinding::new("shift-f10", ShowNewMenu, cx),
        KeyBinding::new("ctrl-a", SelectAll, cx),
        KeyBinding::new("f2", RenameFiles, cx),
        KeyBinding::new("delete", TrashFiles, cx),
        KeyBinding::new("ctrl-z", UndoFileOperation, cx),
        KeyBinding::new("ctrl-=", ZoomIn, cx),
        KeyBinding::new("ctrl-+", ZoomIn, cx),
        KeyBinding::new("ctrl--", ZoomOut, cx),
        KeyBinding::new("ctrl-0", ZoomReset, cx),
        KeyBinding::new("f5", Reload, cx),
        KeyBinding::new("ctrl-n", NewWindow, cx),
    ]
}

fn preview_bindings(map: &Keymap) -> (Vec<KeyBinding>, Vec<String>) {
    let built_in = built_in();
    let preset = map
        .preset
        .changes()
        .iter()
        .filter(|(action, _)| {
            built_in
                .iter()
                .any(|binding| binding.action().name().strip_prefix(NAMESPACE) == Some(*action))
        })
        .map(|(action, keys)| {
            (
                (*action).to_owned(),
                keys.iter().map(ToString::to_string).collect(),
            )
        })
        .collect();
    let (base, mut problems) = compile(built_in, NAMESPACE, &preset);
    let (bindings, warnings) = compile(base, NAMESPACE, &map.overrides);
    problems.extend(warnings);
    (bindings, problems)
}

pub(super) fn init(cx: &mut App) {
    let map = dirs::windows::keymap_file()
        .map(Keymap::load)
        .unwrap_or_default();
    let (bindings, problems) = preview_bindings(&map);
    for problem in problems {
        eprintln!("xxplorer: keymap: {problem}");
    }
    cx.bind_keys(bindings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{DummyKeyboardMapper, NoAction};
    use xx_core::keymap::Preset;

    fn key(binding: &KeyBinding) -> String {
        binding
            .keystrokes()
            .iter()
            .map(|stroke| stroke.inner().unparse())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn keys_of(bindings: &[KeyBinding], action: &str) -> Vec<String> {
        bindings
            .iter()
            .filter(|binding| binding.action().name().strip_prefix(NAMESPACE) == Some(action))
            .map(key)
            .collect()
    }

    #[gpui::test]
    fn every_preset_applies_cleanly(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for preset in Preset::ALL {
                // Check GPUI's Windows parser on the entire preset, even for shell features
                // not yet present in this preview.
                for (action, keys) in preset.changes() {
                    for key in *keys {
                        let binding = KeyBinding::load(
                            key,
                            Box::new(NoAction),
                            None,
                            false,
                            None,
                            &DummyKeyboardMapper,
                        )
                        .unwrap_or_else(|error| panic!("{preset:?} {action}: {error}"));
                        assert!(
                            binding
                                .keystrokes()
                                .iter()
                                .all(|stroke| !stroke.inner().modifiers.platform)
                        );
                    }
                }
                let mut map = Keymap::default();
                map.preset = preset;
                let (bindings, problems) = preview_bindings(&map);
                assert!(problems.is_empty(), "{preset:?}: {problems:?}");
                cx.clear_key_bindings();
                cx.bind_keys(bindings);
                let stored = cx.key_bindings();
                let stored = stored.borrow();
                let mut seen = Vec::new();
                for binding in stored.bindings() {
                    let chord = key(binding);
                    let predicate = binding.predicate();
                    let action = binding.action().name();
                    assert!(
                        !seen
                            .iter()
                            .any(|(k, p, a)| *k == chord && *p == predicate && *a != action),
                        "{preset:?}: {chord} collides with {action}"
                    );
                    seen.push((chord, predicate, action));
                }
            }
        });
    }

    #[test]
    fn explorer_is_the_missing_file_default_and_finder_moves_enter_to_rename() {
        let temp = tempfile::tempdir().unwrap();
        let mut map = Keymap::load(temp.path().join("keymap.toml"));
        assert_eq!(map.preset, Preset::Explorer);
        let (bindings, problems) = preview_bindings(&map);
        assert!(problems.is_empty());
        assert_eq!(keys_of(&bindings, "OpenSelected"), ["enter"]);
        assert_eq!(keys_of(&bindings, "RenameFiles"), ["f2"]);
        assert_eq!(keys_of(&bindings, "TrashFiles"), ["delete", "ctrl-d"]);
        assert_eq!(keys_of(&bindings, "Reload"), ["f5", "ctrl-r"]);
        assert_eq!(keys_of(&bindings, "NewWindow"), ["ctrl-n"]);
        map.preset = Preset::Finder;
        map.save().unwrap();
        let (bindings, problems) = preview_bindings(&Keymap::load(map.file().to_owned()));
        assert!(problems.is_empty());
        assert_eq!(keys_of(&bindings, "OpenSelected"), ["ctrl-down", "ctrl-o"]);
        assert_eq!(keys_of(&bindings, "RenameFiles"), ["enter", "f2"]);
    }

    #[test]
    fn logo_keys_use_no_app_binding_and_invalid_overrides_keep_the_preset() {
        let mut map = Keymap::default();
        map.set(
            "TrashFiles",
            vec!["win-d".into(), "ctrl-k win-e".into(), "super-e".into()],
        );
        map.set("Reload", Vec::new());
        let (bindings, problems) = preview_bindings(&map);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(
            problems
                .iter()
                .all(|warning| warning.contains("reserved Windows logo key"))
        );
        assert_eq!(keys_of(&bindings, "TrashFiles"), ["delete", "ctrl-d"]);
        assert!(keys_of(&bindings, "Reload").is_empty());
    }
}
