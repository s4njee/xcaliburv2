//! Compile app keymap changes through GPUI without depending on a platform shell.

use std::collections::BTreeMap;

use gpui::{DummyKeyboardMapper, KeyBinding};

fn reserved(binding: &KeyBinding) -> bool {
    cfg!(windows)
        && binding.keystrokes().iter().any(|stroke| {
            let key = stroke.inner();
            key.modifiers.platform || key.key == "platform"
        })
}

/// Replace an action's keys in each context in which it already has bindings.
/// Windows keeps the original keys when a nonempty replacement is wholly invalid.
pub fn compile(
    defaults: Vec<KeyBinding>,
    namespace: &str,
    changes: &BTreeMap<String, Vec<String>>,
) -> (Vec<KeyBinding>, Vec<String>) {
    let mut replaced: BTreeMap<String, Vec<KeyBinding>> = BTreeMap::new();
    let mut ready = Vec::new();
    let mut problems = Vec::new();
    for binding in defaults {
        let name = binding.action().name();
        let action = name.strip_prefix(namespace).unwrap_or(name);
        if reserved(&binding) {
            problems.push(format!("{action}: the Windows logo key is reserved"));
        } else if changes.contains_key(action) {
            replaced.entry(action.to_owned()).or_default().push(binding);
        } else {
            ready.push(binding);
        }
    }
    for (action, keys) in changes {
        let Some(original) = replaced.remove(action) else {
            problems.push(format!("{action}: not an xxplorer action with keys"));
            continue;
        };
        let before = ready.len();
        let mut seen = Vec::new();
        for default in &original {
            let predicate = default.predicate();
            if seen.contains(&predicate) {
                continue;
            }
            for key in keys {
                match KeyBinding::load(
                    key,
                    default.action().boxed_clone(),
                    predicate.clone(),
                    false,
                    None,
                    &DummyKeyboardMapper,
                ) {
                    Ok(binding) if reserved(&binding) => {
                        problems.push(format!(
                            "{action}: “{key}” uses the reserved Windows logo key"
                        ));
                    }
                    Ok(binding) => ready.push(binding),
                    Err(error) => problems.push(format!("{action}: “{key}” {error}")),
                }
            }
            seen.push(predicate);
        }
        if cfg!(windows) && !keys.is_empty() && ready.len() == before {
            ready.extend(original);
        }
    }
    (ready, problems)
}
