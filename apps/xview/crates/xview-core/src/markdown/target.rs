//! What a link or a picture's address names, without touching the disk.
use std::{
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A place in the same document.
    Anchor(String),
    /// A file near the document, and a place in it.
    File(PathBuf, Option<String>),
    /// A web or mail address for the desktop to open.
    Web(String),
    /// xview does not open these.
    Unsupported,
}

fn scheme(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once(':')?;
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    is_scheme.then_some(scheme)
}

/// What `address` means in a document in `folder`.
pub fn target(folder: &Path, address: &str) -> Target {
    let address = address.trim();
    if let Some(scheme) = scheme(address) {
        let is_web = ["http", "https", "mailto"]
            .iter()
            .any(|known| scheme.eq_ignore_ascii_case(known));
        return if is_web && !address.contains(char::is_control) {
            Target::Web(address.into())
        } else {
            Target::Unsupported
        };
    }
    if let Some(anchor) = address.strip_prefix('#') {
        return Target::Anchor(anchor.into());
    }
    let (path, anchor) = match address.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor.to_owned())),
        None => (address, None),
    };
    local_path(folder, path).map_or(Target::Unsupported, |path| Target::File(path, anchor))
}

/// The file that a picture's address names. None if it isn't a file near the document.
pub fn picture_file(folder: &Path, address: &str) -> Option<PathBuf> {
    match target(folder, address) {
        Target::File(path, _) => Some(path),
        _ => None,
    }
}

/// A relative path only, and one that stays under the same folder of the disk's top. A document
/// cannot have xview look in `/net`, where looking alone goes to the network.
fn local_path(folder: &Path, address: &str) -> Option<PathBuf> {
    let address = address.split('?').next().unwrap_or(address);
    if address.is_empty() || address.starts_with(['/', '\\']) {
        return None;
    }
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(address).collect();
    if bytes.contains(&0) {
        return None;
    }
    #[cfg(unix)]
    let relative: OsString = std::os::unix::ffi::OsStringExt::from_vec(bytes);
    #[cfg(not(unix))]
    let relative = OsString::from(String::from_utf8(bytes).ok()?);
    let mut path = folder.to_owned();
    for part in Path::new(&relative).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::ParentDir => drop(path.pop()),
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    let top = |path: &Path| path.components().take(2).collect::<PathBuf>();
    (top(&path) == top(folder)).then_some(path)
}
