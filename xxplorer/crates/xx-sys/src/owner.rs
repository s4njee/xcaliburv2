//! Names of the accounts that own files on Windows. On Linux and the Mac, an item's own numbers
//! come with it.

use std::path::Path;
use std::sync::Arc;

/// Who owns `path`; empty if Windows won't say. Each account is asked for once.
#[cfg(windows)]
pub fn name(path: &Path) -> Arc<str> {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use xx_winapi::owner::{Sid, of};
    static NAMES: LazyLock<Mutex<HashMap<Sid, Arc<str>>>> = LazyLock::new(Mutex::default);
    let Ok(owner) = of(path) else {
        return "".into();
    };
    // Held while asking, so that others who want the same name wait for it.
    let mut names = NAMES.lock().unwrap_or_else(|error| error.into_inner());
    let name = (names.entry(owner)).or_insert_with_key(|owner| owner.name().into());
    name.clone()
}

/// What this account may do with `path`, in words. None where Windows won't say.
#[cfg(windows)]
pub fn rights(path: &Path) -> Option<String> {
    // A server decides by groups that this computer doesn't know.
    if xx_winapi::volumes::is_remote(path) {
        return None;
    }
    let rights = xx_winapi::refusal::rights(path).ok()?;
    Some(said(rights.read, rights.change, rights.delete))
}

/// On Linux and the Mac, Properties shows the permissions themselves.
#[cfg(not(windows))]
pub fn rights(_: &Path) -> Option<String> {
    None
}

#[cfg(any(windows, test))]
fn said(read: bool, change: bool, delete: bool) -> String {
    let words = |wanted| {
        let all = [(read, "read"), (change, "change"), (delete, "delete")];
        let words: Vec<_> = (all.iter())
            .filter(|(may, _)| *may == wanted)
            .map(|(_, word)| *word)
            .collect();
        words
    };
    let may = match words(true)[..] {
        [] => return "You can't read, change or delete it".to_owned(),
        [a] => a.to_owned(),
        [a, b] => format!("{a} and {b}"),
        _ => return "You can read, change and delete it".to_owned(),
    };
    format!("You can {may} it, but not {}", words(false).join(" or "))
}

#[cfg(test)]
#[test]
fn rights_are_said_in_words() {
    assert_eq!(said(true, true, true), "You can read, change and delete it");
    assert_eq!(
        said(true, false, false),
        "You can read it, but not change or delete"
    );
    assert_eq!(
        said(true, true, false),
        "You can read and change it, but not delete"
    );
    assert_eq!(
        said(false, false, false),
        "You can't read, change or delete it"
    );
}

/// For the tests of the column: the name of the item's folder.
#[cfg(not(windows))]
pub fn name(path: &Path) -> Arc<str> {
    let folder = path.parent().and_then(Path::file_name);
    folder.unwrap_or_default().to_string_lossy().into()
}
