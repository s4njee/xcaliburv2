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
        .chain(crate::downloads::key_bindings())
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn platform_binding(binding: KeyBinding) -> Option<KeyBinding> {
    Some(binding)
}

#[cfg(target_os = "macos")]
fn platform_binding(binding: KeyBinding) -> Option<KeyBinding> {
    let action = binding.action().name();
    let source = binding
        .keystrokes()
        .iter()
        .map(|key| key.inner().unparse())
        .collect::<Vec<_>>()
        .join(" ");
    let short = action.strip_prefix("xxplorer::").unwrap_or(action);
    let key = platform_key(short, &source);
    (!key.is_empty()).then(|| {
        KeyBinding::load(
            &key,
            binding.action().boxed_clone(),
            if matches!(short, "Quit" | "NewWindow") {
                None
            } else {
                binding.predicate()
            },
            false,
            None,
            &DummyKeyboardMapper,
        )
        .expect("valid macOS key binding")
    })
}

#[cfg(not(target_os = "macos"))]
fn platform_key(_: &str, key: &str) -> String {
    key.into()
}

#[cfg(target_os = "macos")]
fn platform_key(action: &str, key: &str) -> String {
    match (action, key) {
        ("ToggleHidden", "ctrl-h") => String::new(),
        ("ToggleHidden", "alt-.") => "cmd-shift-.".into(),
        ("OpenSettings", "ctrl-shift-," | "ctrl-<") => "cmd-,".into(),
        ("ToggleSidebar", "f9") => "cmd-alt-s".into(),
        ("ToggleFolders", "f7") => "cmd-alt-t".into(),
        ("TogglePreview", "f11") => "cmd-shift-p".into(),
        ("NextTab" | "PreviousTab" | "MakeAlias", _) => key.into(),
        ("DiskUsageReveal", _) => "cmd-r".into(),
        _ => key.replace("ctrl-", "cmd-"),
    }
}

fn mkit_bindings(cx: &mut App) {
    let bindings = mkit::button::default_key_bindings()
        .into_iter()
        .chain(mkit::dialog::default_key_bindings())
        .chain(mkit::checkbox::default_key_bindings())
        .chain(mkit::segmented_control::default_key_bindings())
        .chain(mkit::select::default_key_bindings())
        .chain(mkit::split_pane::default_key_bindings())
        .chain(mkit::text_field::default_key_bindings())
        .chain(mkit::search_field::default_key_bindings())
        .chain(mkit::combobox::default_key_bindings())
        .chain(mkit::context_menu::default_key_bindings())
        .chain(mkit::inline_alert::default_key_bindings())
        .chain(mkit::tabs::default_key_bindings())
        .chain(mkit::switch::default_key_bindings())
        .chain(mkit::link::default_key_bindings())
        .chain(mkit::slider::default_key_bindings());
    // mkit offers Cmd and Ctrl versions of text shortcuts. On Windows Cmd is the Windows key.
    #[cfg(windows)]
    let bindings = bindings.filter(|binding| !uses_windows_key(binding));
    cx.bind_keys(bindings);
}

#[cfg(windows)]
fn uses_windows_key(binding: &KeyBinding) -> bool {
    binding
        .keystrokes()
        .iter()
        .any(|key| key.inner().modifiers.platform)
}

/// Finder's shortcuts for which xxplorer has no key elsewhere (MAC-A4): keys as a Mac has them,
/// the action and where it applies. `docs/mac-keys.md` goes through all of Finder's.
const FINDER: &[(&str, &str, Option<&str>)] = &[
    ("cmd-d", "DuplicateFiles", Some("FileList")),
    ("cmd-y", "ToggleQuickLook", Some("FileList")),
    ("cmd-y", "CloseQuickLook", Some("QuickLook")),
    ("cmd-alt-y", "Slideshow", Some("FileList")),
    ("cmd-j", "ShowViewOptions", Some("Shell")),
    ("ctrl-cmd-n", "NewFolderWithSelection", Some("FileList")),
    ("cmd-shift-backspace", "EmptyTrash", Some("Shell")),
    ("cmd-shift-h", "GoHome", Some("Shell")),
    ("cmd-shift-c", "GoComputer", Some("Shell")),
    ("cmd-shift-f", "GoRecents", Some("Shell")),
    ("cmd-shift-d", "GoDesktop", Some("Shell")),
    ("cmd-shift-o", "GoDocuments", Some("Shell")),
    ("cmd-alt-l", "GoDownloads", Some("Shell")),
    ("cmd-shift-a", "GoApplications", Some("Shell")),
    ("cmd-shift-u", "GoUtilities", Some("Shell")),
    ("ctrl-cmd-up", "OpenParentInWindow", Some("Shell")),
    ("cmd-shift-w", "CloseWindow", Some("Workspace")),
    ("cmd-alt-w", "CloseAllWindows", None),
    ("cmd-shift-]", "NextTab", Some("Workspace")),
    ("cmd-}", "NextTab", Some("Workspace")),
    ("cmd-shift-[", "PreviousTab", Some("Workspace")),
    ("cmd-{", "PreviousTab", Some("Workspace")),
];

/// [`FINDER`]'s bindings where they apply, for the actions not in `changed`.
fn finder_bindings(keymap: &Keymap, changed: &[&String], cx: &App) -> Vec<KeyBinding> {
    let applies = cfg!(target_os = "macos") && keymap.preset == xx_core::keymap::Preset::Finder;
    FINDER
        .iter()
        .filter(|(_, action, _)| applies && !changed.iter().any(|name| name == action))
        .map(|(key, action, context)| {
            let action = cx
                .build_action(&format!("xxplorer::{action}"), None)
                .expect("an action of ours");
            let context = context.map(|context| {
                Rc::new(KeyBindingContextPredicate::parse(context).expect("a valid context"))
            });
            KeyBinding::load(key, action, context, false, None, &DummyKeyboardMapper)
                .expect("a valid key")
        })
        .collect()
}

/// A key as a menu shows it: on the Mac with the keys' own symbols, as Apple's menus do.
fn label(key: &str) -> String {
    let mut label = mkit::key_hint::shortcut_label(key);
    if cfg!(target_os = "macos") {
        for (name, symbol) in [
            ("Backspace", "⌫"),
            ("Delete", "⌦"),
            ("Enter", "↩"),
            ("Tab", "⇥"),
        ] {
            if let Some(held) = label.strip_suffix(name) {
                label = format!("{held}{symbol}");
            }
        }
    }
    label
}

/// The first key of `action` as it is drawn: `⇧⌘N`, or `Ctrl+Shift+N` on Linux.
pub(crate) fn shown(action: &str, cx: &App) -> Option<String> {
    let full = format!("xxplorer::{action}");
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let binding = keymap.bindings().find(|b| b.action().name() == full)?;
    let keys: Vec<String> = (binding.keystrokes().iter())
        .map(|key| label(&key.inner().unparse()))
        .collect();
    Some(keys.join(" "))
}

/// A tooltip naming the key: "Back (⌘[)". Linux keeps the text of the design, `keys`.
pub(crate) fn hint(label: &str, action: &str, keys: &str, cx: &App) -> String {
    let keys = if cfg!(target_os = "macos") {
        shown(action, cx)
    } else {
        Some(keys.to_owned())
    };
    match keys {
        Some(keys) => format!("{label} ({keys})"),
        None => label.to_owned(),
    }
}

/// The key of `action` within a sentence, where there is always one on Linux.
pub(crate) fn name_of(action: &str, keys: &'static str, cx: &App) -> String {
    if cfg!(target_os = "macos") {
        shown(action, cx).unwrap_or_else(|| "the menu command".into())
    } else {
        keys.to_owned()
    }
}

/// The action behind a context menu's command, where it has one with keys.
const MENU_ACTIONS: &[(&str, &str)] = &[
    ("view:list", "ShowList"),
    ("view:icons", "ShowIcons"),
    ("view:columns", "ShowColumns"),
    ("view:gallery", "ShowGalleryView"),
    ("zoom-in", "ZoomIn"),
    ("zoom-out", "ZoomOut"),
    ("zoom-reset", "ZoomReset"),
    ("split-view", "ToggleSplit"),
    ("downloads", "ShowDownloads"),
    ("new-window", "NewWindow"),
    ("analyze-disk-usage", "AnalyzeDiskUsage"),
    ("hidden", "ToggleHidden"),
    ("select-all", "SelectAll"),
    ("invert-selection", "InvertSelection"),
    ("select-matching", "SelectMatching"),
    ("settings", "OpenSettings"),
    ("shortcuts", "ShowShortcuts"),
    ("paste-files", "PasteFiles"),
    ("terminal", "OpenTerminalHere"),
    ("open", "OpenSelected"),
    ("show-original", "ShowOriginal"),
    ("new-tab", "OpenInTab"),
    ("cut-files", "CutFiles"),
    ("copy-files", "CopyFiles"),
    ("copy-path", "CopyPath"),
    ("duplicate-files", "DuplicateFiles"),
    ("rename-files", "RenameFiles"),
    ("make-alias", "MakeAlias"),
    ("folder-with-selection", "NewFolderWithSelection"),
    ("copy-other-pane", "CopyToOtherPane"),
    ("move-other-pane", "MoveToOtherPane"),
    ("trash-files", "TrashFiles"),
    ("properties", "ShowProperties"),
    ("new-folder", "NewFolder"),
    ("trash", "DiskUsageTrash"),
    ("delete", "DiskUsageDelete"),
    ("reveal", "DiskUsageReveal"),
];

/// On a Mac, show the keys in effect beside a menu's commands instead of the design's Linux
/// ones (MAC-A5).
pub(crate) fn mac_menu(
    mut items: Vec<mkit::context_menu::MenuItem>,
    cx: &App,
) -> Vec<mkit::context_menu::MenuItem> {
    if cfg!(target_os = "macos") {
        for item in &mut items {
            item.shortcut = (MENU_ACTIONS.iter())
                .find(|(id, _)| *id == item.id)
                .and_then(|(_, action)| shown(action, cx));
            item.children = mac_menu(std::mem::take(&mut item.children), cx);
        }
    }
    items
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
            kept.extend(platform_binding(binding));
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
    let changed: Vec<&String> = changes.keys().collect();
    kept.extend(finder_bindings(&keymap, &changed, cx));
    for (_, action, context) in FINDER {
        if changes.contains_key(*action) && !contexts.iter().any(|(name, _)| name == action) {
            let context = context.map(|context| {
                Rc::new(KeyBindingContextPredicate::parse(context).expect("a valid context"))
            });
            contexts.push(((*action).to_owned(), vec![context]));
        }
    }
    for (action, keys) in &changes {
        let Some((_, predicates)) = contexts.iter().find(|(name, _)| name == action) else {
            problems.push(format!("{action}: not an xxplorer action with keys"));
            continue;
        };
        for key in keys {
            let translated = if keymap.overrides.contains_key(action) {
                key.clone()
            } else {
                platform_key(action, key)
            };
            if translated.is_empty() {
                continue;
            }
            for predicate in predicates {
                let built = match cx.build_action(&format!("xxplorer::{action}"), None) {
                    Ok(built) => built,
                    Err(error) => {
                        problems.push(format!("{action}: {error}"));
                        continue;
                    }
                };
                match KeyBinding::load(
                    &translated,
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
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-h", crate::menubar::HideApplication, None),
        KeyBinding::new("cmd-alt-h", crate::menubar::HideOtherApplications, None),
        KeyBinding::new("cmd-m", crate::menubar::MinimizeWindow, None),
        KeyBinding::new("ctrl-cmd-f", crate::menubar::ToggleFullScreen, None),
    ]);
    cx.set_global(Current(keymap));
    crate::menubar::keys_changed(cx);
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_core::keymap::Preset;

    fn expected(action: &str, key: &str) -> String {
        gpui::Keystroke::parse(&platform_key(action, key))
            .unwrap()
            .unparse()
    }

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
            let dir = tempfile::tempdir().unwrap();
            let default = Keymap::load(dir.path().join("keymap.toml"));
            #[cfg(windows)]
            assert_eq!(default.preset, Preset::Explorer);
            for preset in Preset::ALL {
                let mut map = default.clone();
                map.preset = preset;
                let problems = apply(map, cx);
                assert!(problems.is_empty(), "{preset:?}: {problems:?}");
                #[cfg(windows)]
                for binding in cx.key_bindings().borrow().bindings() {
                    assert!(
                        !uses_windows_key(binding),
                        "{preset:?} binds the Windows key to {}",
                        binding.action().name()
                    );
                }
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
                let changed: Vec<String> = preset
                    .changes()
                    .iter()
                    .flat_map(|(action, keys)| keys.iter().map(|key| platform_key(action, key)))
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
                    if !changed.contains(&key) {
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
            assert!(keys_of("TrashFiles", cx).contains(&expected("TrashFiles", "ctrl-d")));
            assert!(keys_of("ShowList", cx).contains(&expected("ShowList", "ctrl-shift-6")));
            // Built-in keys Explorer shares.
            assert_eq!(
                keys_of("NewFolder", cx),
                [expected("NewFolder", "ctrl-shift-n")]
            );
            assert_eq!(
                keys_of("CopyPath", cx),
                [expected("CopyPath", "ctrl-shift-c")]
            );
        });
    }

    #[gpui::test]
    fn finder_moves_enter_from_open_to_rename(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
            map.preset = Preset::Dolphin;
            assert!(apply(map.clone(), cx).is_empty());
            assert_eq!(keys_of("OpenSelected", cx), ["enter"]);
            map.preset = Preset::Finder;
            assert!(apply(map.clone(), cx).is_empty());
            assert!(keys_of("RenameFiles", cx).contains(&"enter".to_owned()));
            assert!(!keys_of("OpenSelected", cx).contains(&"enter".to_owned()));
            assert!(keys_of("OpenSelected", cx).contains(&expected("OpenSelected", "ctrl-down")));
            // A user's own change on top, and an unbound action.
            map.set("GoUp", vec!["alt-up".into()]);
            map.set("Quit", Vec::new());
            map.set("NoSuchAction", vec!["ctrl-j".into()]);
            let problems = apply(map, cx);
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert_eq!(keys_of("GoUp", cx), ["alt-up"]);
            assert!(keys_of("Quit", cx).is_empty());
            // Bindings that never change are all still there.
            assert_eq!(keys_of("NewTab", cx), [expected("NewTab", "ctrl-t")]);
        });
    }

    /// A key as `docs/mac-keys.md` writes it, as keystroke text.
    fn from_symbols(key: &str) -> String {
        let mut held = Vec::new();
        let mut rest = key;
        let symbols = [
            ("⌃", "ctrl-"),
            ("⌥", "alt-"),
            ("⇧", "shift-"),
            ("⌘", "cmd-"),
        ];
        while let Some((modifier, after)) = symbols
            .iter()
            .find_map(|(symbol, name)| Some((*name, rest.strip_prefix(symbol)?)))
        {
            held.push(modifier);
            rest = after;
        }
        let key = match rest {
            "⌫" => "backspace",
            "↑" => "up",
            "↓" => "down",
            "←" => "left",
            "→" => "right",
            "Return" => "enter",
            other => other,
        };
        let text = format!("{}{}", held.concat(), key.to_lowercase());
        gpui::Keystroke::parse(&text)
            .unwrap_or_else(|error| panic!("{key}: {error}"))
            .unparse()
    }

    /// The keys of the Finder preset: the action's name, its keystroke and where it applies.
    #[cfg(target_os = "macos")]
    fn finder_on_a_mac(cx: &mut App) -> Vec<(String, String, String)> {
        let mut map = Keymap::load(std::path::PathBuf::from("/nonexistent"));
        map.preset = Preset::Finder;
        let problems = apply(map, cx);
        assert!(problems.is_empty(), "{problems:?}");
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        keymap
            .bindings()
            .filter_map(|b| {
                let action = b.action().name().strip_prefix("xxplorer::")?;
                let keys: Vec<String> = (b.keystrokes().iter())
                    .map(|key| key.inner().unparse())
                    .collect();
                let context = b.predicate().map_or_else(String::new, |p| p.to_string());
                Some((action.to_owned(), keys.join(" "), context))
            })
            .collect()
    }

    fn table() -> Vec<(String, String, String)> {
        let text = include_str!("../../../docs/mac-keys.md");
        text.lines()
            .filter(|line| line.starts_with("| ") && !line.contains("---"))
            .map(|line| {
                let cells: Vec<&str> = line.split('|').map(str::trim).collect();
                let action = cells[cells.len() - 2].to_owned();
                (
                    cells[1].to_owned(),
                    cells[cells.len() - 3].to_owned(),
                    action,
                )
            })
            .filter(|(key, _, _)| key != "Key")
            .collect()
    }

    #[test]
    fn the_mac_table_says_something_for_every_key() {
        let rows = table();
        assert!(rows.len() > 70);
        for (key, what, action) in rows {
            from_symbols(&key);
            assert!(
                !action.is_empty()
                    || what.starts_with("None:")
                    || what.contains("the system's own"),
                "{key}: {what}"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn finder_keys_are_those_in_the_table(cx: &mut gpui::TestAppContext) {
        let bound = cx.update(finder_on_a_mac);
        let mut wrong = Vec::new();
        for (key, what, action) in table() {
            let keystroke = from_symbols(&key);
            let has = |name: &str| bound.iter().any(|(a, k, _)| *k == keystroke && a == name);
            match action.as_str() {
                // Not actions of the window's, so not in the list.
                "" => {
                    let other: Vec<_> = bound.iter().filter(|(_, k, _)| *k == keystroke).collect();
                    if !other.is_empty() {
                        wrong.push(format!("{key} ({what}) is {other:?}"));
                    }
                }
                // Space is type-ahead's while a name is being typed, so the list handles it.
                "ToggleQuickLook" if key == "Space" => {}
                name if has(name) => {}
                name => wrong.push(format!("{key} isn't {name}")),
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn finder_keys_do_not_clash(cx: &mut gpui::TestAppContext) {
        let bound = cx.update(finder_on_a_mac);
        let mut wrong = Vec::new();
        for (i, (action, key, context)) in bound.iter().enumerate() {
            // The app's own contexts are inside one another: a key in two of them would only
            // ever reach the innermost. Those elsewhere (Quick Look, a field) are apart.
            let inside = ["", "Workspace", "Shell", "FileList"];
            for (other, k, c) in &bound[i + 1..] {
                let same = c == context
                    || (inside.contains(&context.as_str()) && inside.contains(&c.as_str()));
                if k == key && same && other != action {
                    wrong.push(format!("{key}: {action} ({context}) and {other} ({c})"));
                }
            }
        }
        let systems = [
            "cmd-space",
            "cmd-alt-space",
            "ctrl-cmd-space",
            "cmd-tab",
            "cmd-alt-escape",
            "ctrl-cmd-q",
            "cmd-shift-q",
            "cmd-shift-3",
            "cmd-shift-4",
            "cmd-shift-5",
            "ctrl-up",
            "ctrl-down",
            "ctrl-left",
            "ctrl-right",
            "cmd-alt-d",
            "cmd-`",
        ]
        .map(|key| gpui::Keystroke::parse(key).unwrap().unparse());
        for (action, key, _) in &bound {
            if systems.contains(key) {
                wrong.push(format!("{action} takes the system's {key}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
