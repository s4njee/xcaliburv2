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

/// For the tests of the column: the name of the item's folder.
#[cfg(not(windows))]
pub fn name(path: &Path) -> Arc<str> {
    let folder = path.parent().and_then(Path::file_name);
    folder.unwrap_or_default().to_string_lossy().into()
}
