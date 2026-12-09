//! Applying the keymap (plan §4.5, S37, M7): the built-in bindings (the Dolphin preset), with
//! the preset's and the user's changes from `keymap.toml` (`xx_core::keymap`). A changed
//! action keeps the contexts its built-in keys had, so it works where it did before.

use std::rc::Rc;

use gpui::{App, DummyKeyboardMapper, Global, KeyBinding, KeyBindingContextPredicate};
use xx_core::keymap::{Keymap, default_file};

/// The keymap in effect, for the settings pane's editor.
pub struct Current(pub Keymap);
impl Global for Current {}

/// xxplorer's own bindings, before any keymap changes.
pub(crate) fn built_in() -> Vec<KeyBinding> {
    crate::shell::key_bindings()
        .into_iter()
        .chain(crate::workspace::key_bindings())
        .chain(crate::diskusage::key_bindings())
        .chain(crate::palette::key_bindings())
        .collect()
}

fn mkit_bindings(cx: &mut App) {
    cx.bind_keys(mkit::button::default_key_bindings());
    cx.bind_keys(mkit::dialog::default_key_bindings());
    cx.bind_keys(mkit::checkbox::default_key_bindings());
    cx.bind_keys(mkit::segmented_control::default_key_bindings());
    cx.bind_keys(mkit::select::default_key_bindings());
    cx.bind_keys(mkit::split_pane::default_key_bindings());
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys(mkit::search_field::default_key_bindings());
    cx.bind_keys(mkit::context_menu::default_key_bindings());
    cx.bind_keys(mkit::inline_alert::default_key_bindings());
    cx.bind_keys(mkit::tabs::default_key_bindings());
    cx.bind_keys(mkit::switch::default_key_bindings());
    cx.bind_keys(mkit::slider::default_key_bindings());
}

/// Load `keymap.toml` and apply it.
pub fn init(cx: &mut App) -> Vec<String> {
    apply(Keymap::load(default_file()), cx)
}

/// Rebuild every key binding from `keymap`. Returns what couldn't be applied (an unknown
/// action, a key GPUI can't parse), for the settings pane to show.
pub fn apply(keymap: Keymap, cx: &mut App) -> Vec<String> {
    let changes = keymap.resolved();
    let mut problems = Vec::new();
    let mut kept = Vec::new();
    // The contexts each changed action is bound in, from its built-in keys.
    let mut contexts: Vec<(String, Vec<Option<Rc<KeyBindingContextPredicate>>>)> = Vec::new();
    for binding in built_in() {
        let name = binding.action().name();
        let short = name.strip_prefix("xxplorer::").unwrap_or(name);
        if !changes.contains_key(short) {
            kept.push(binding);
            continue;
        }
        let predicate = binding.predicate();
        let at = match contexts.iter().position(|(action, _)| action == short) {
            Some(at) => at,
            None => {
                contexts.push((short.to_owned(), Vec::new()));
                contexts.len() - 1
            }
        };
        let list = &mut contexts[at].1;
        if !list
            .iter()
            .any(|have| have.as_deref() == predicate.as_deref())
        {
            list.push(predicate);
        }
    }
    for (action, keys) in &changes {
        let Some((_, predicates)) = contexts.iter().find(|(name, _)| name == action) else {
            problems.push(format!("{action}: not an xxplorer action with keys"));
            continue;
        };
        for key in keys {
            for predicate in predicates {
                let built = match cx.build_action(&format!("xxplorer::{action}"), None) {
                    Ok(built) => built,
                    Err(error) => {
                        problems.push(format!("{action}: {error}"));
                        continue;
                    }
                };
                match KeyBinding::load(
                    key,
                    built,
                    predicate.clone(),
                    false,
                    None,
                    &DummyKeyboardMapper,
                ) {
                    Ok(binding) => kept.push(binding),
                    Err(error) => problems.push(format!("{action}: “{key}” {error}")),
                }
            }
        }
    }
    for problem in &problems {
        tracing::warn!("keymap: {problem}");
    }
    cx.clear_key_bindings();
    cx.bind_keys(kept);
    mkit_bindings(cx);
    cx.set_global(Current(keymap));
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_core::keymap::Preset;

    fn keys_of(action: &str, cx: &App) -> Vec<String> {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        keymap
            .bindings()
            .filter(|b| b.action().name() == format!("xxplorer::{action}"))
            .map(|b| {
                b.keystrokes()
                    .iter()
                    .map(|k| k.inner().unparse())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    }

    #[gpui::test]
    fn every_preset_applies_cleanly(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for preset in Preset::ALL {
                let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
                map.preset = preset;
                let problems = apply(map, cx);
                assert!(problems.is_empty(), "{preset:?}: {problems:?}");
            }
        });
    }

    #[gpui::test]
    fn no_preset_binds_one_key_to_two_actions_in_one_context(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            for preset in Preset::ALL {
                let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
                map.preset = preset;
                assert!(apply(map, cx).is_empty());
                let changed: Vec<&str> = preset
                    .changes()
                    .iter()
                    .flat_map(|(_, keys)| keys.iter().copied())
                    .collect();
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let mut seen: Vec<(String, Option<Rc<KeyBindingContextPredicate>>, &str)> =
                    Vec::new();
                for binding in keymap.bindings() {
                    let Some(action) = binding.action().name().strip_prefix("xxplorer::") else {
                        continue;
                    };
                    let key = binding
                        .keystrokes()
                        .iter()
                        .map(|k| k.inner().unparse())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !changed.contains(&key.as_str()) {
                        continue;
                    }
                    let predicate = binding.predicate();
                    if let Some((_, _, other)) = seen.iter().find(|(k, p, a)| {
                        *k == key && p.as_deref() == predicate.as_deref() && *a != action
                    }) {
                        panic!("{preset:?}: {key} is both {other} and {action}");
                    }
                    seen.push((key, predicate, action));
                }
            }
        });
    }

    #[gpui::test]
    fn explorer_keys(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
            map.preset = Preset::Explorer;
            assert!(apply(map, cx).is_empty());
            assert!(keys_of("TogglePreview", cx).contains(&"alt-shift-p".to_owned()));
            assert!(keys_of("FocusSearch", cx).contains(&"f3".to_owned()));
            assert!(keys_of("ToggleSplit", cx).is_empty(), "F3 is search");
            assert!(keys_of("TrashFiles", cx).contains(&"ctrl-d".to_owned()));
            assert!(keys_of("ShowList", cx).contains(&"ctrl-shift-6".to_owned()));
            // Built-in keys Explorer shares.
            assert_eq!(keys_of("NewFolder", cx), ["ctrl-shift-n"]);
            assert_eq!(keys_of("CopyPath", cx), ["ctrl-shift-c"]);
        });
    }

    #[gpui::test]
    fn finder_moves_enter_from_open_to_rename(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
            assert!(apply(map.clone(), cx).is_empty());
            assert_eq!(keys_of("OpenSelected", cx), ["enter"]);
            map.preset = Preset::Finder;
            assert!(apply(map.clone(), cx).is_empty());
            assert!(keys_of("RenameFiles", cx).contains(&"enter".to_owned()));
            assert!(!keys_of("OpenSelected", cx).contains(&"enter".to_owned()));
            assert!(keys_of("OpenSelected", cx).contains(&"ctrl-down".to_owned()));
            // A user's own change on top, and an unbound action.
            map.set("GoUp", vec!["alt-up".into()]);
            map.set("Quit", Vec::new());
            map.set("NoSuchAction", vec!["ctrl-j".into()]);
            let problems = apply(map, cx);
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert_eq!(keys_of("GoUp", cx), ["alt-up"]);
            assert!(keys_of("Quit", cx).is_empty());
            // Bindings that never change are all still there.
            assert_eq!(keys_of("NewTab", cx), ["ctrl-t"]);
        });
    }
}
