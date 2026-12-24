//! Folder names in the user's language (MAC-F11). macOS keeps the real names in English and shows
//! others for folders marked with an item called `.localized`: "Programme" for `/Applications`.
//!
//! The system would translate them for us, but only with a setting that also puts its dialogs in
//! the user's language, while the rest of xxplorer is in English. So this reads the same tables.
//! Linux has nothing of the kind.

use std::path::Path;

/// The name to show for a folder, if it isn't its real one. A few file lookups at most, and none on
/// other disks and shares: they rarely have such folders, and asking a server takes long.
#[cfg(not(target_os = "macos"))]
pub fn folder_name(_: &Path) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
pub fn folder_name(folder: &Path) -> Option<String> {
    use std::sync::OnceLock;
    if folder.starts_with("/Volumes") {
        return None;
    }
    static LANGUAGES: OnceLock<Vec<String>> = OnceLock::new();
    let languages = LANGUAGES.get_or_init(|| {
        objc2::rc::autoreleasepool(|_| {
            let preferred = objc2_foundation::NSLocale::preferredLanguages();
            preferred.iter().map(|one| one.to_string()).collect()
        })
    });
    mac::name_in(folder, languages)
}

/// [`folder_name`] for drawing: an answer is good for a few seconds, so it can be asked for with
/// every frame.
pub fn shown_folder_name(folder: &Path) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};
    type Known = HashMap<PathBuf, (Instant, Option<String>)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(10);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let known = known.get_or_insert_default();
    if let Some((when, name)) = known.get(folder)
        && when.elapsed() < FRESH
    {
        return name.clone();
    }
    if known.len() > 500 {
        known.clear();
    }
    let name = folder_name(folder);
    known.insert(folder.to_path_buf(), (Instant::now(), name.clone()));
    name
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, PoisonError};

    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSString, NSURL};

    /// Every language's names for the folders that come with macOS.
    const SYSTEM: &str = "/System/Library/CoreServices/SystemFolderLocalizations";

    type Table = Arc<HashMap<String, String>>;

    pub(super) fn name_in(folder: &Path, languages: &[String]) -> Option<String> {
        let real = folder.file_name()?.to_str()?;
        let mark = folder.join(".localized");
        let meta = std::fs::symlink_metadata(&mark).ok()?;
        let name = if meta.is_dir() {
            // It brings its own names, and says so in its own.
            let plain = real.strip_suffix(".localized")?;
            let file = best(&mark, "strings", languages)?;
            read(&file)?.get(plain)?.clone()
        } else {
            system(languages)?.get(real)?.clone()
        };
        (name != real && !name.is_empty()).then_some(name)
    }

    fn system(languages: &[String]) -> Option<Table> {
        type Known = HashMap<Vec<String>, Option<Table>>;
        static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.get_or_insert_default();
        known
            .entry(languages.to_vec())
            .or_insert_with(|| {
                let folder = best(Path::new(SYSTEM), "lproj", languages)?;
                read(&folder.join("SystemFolderLocalizations.strings"))
            })
            .clone()
    }

    /// The item in `folder`, named after a language, that suits `languages` best. The system
    /// decides: it knows that `zh-Hant-HK` can do with `zh_TW`.
    fn best(folder: &Path, extension: &str, languages: &[String]) -> Option<PathBuf> {
        let items: Vec<String> = std::fs::read_dir(folder)
            .ok()?
            .flatten()
            .filter_map(|item| {
                let name = item.file_name().into_string().ok()?;
                Some(name.strip_suffix(extension)?.strip_suffix('.')?.to_owned())
            })
            .collect();
        let chosen = autoreleasepool(|_| {
            let strings = |list: &[String]| {
                let list: Vec<_> = list.iter().map(|one| NSString::from_str(one)).collect();
                NSArray::from_retained_slice(&list)
            };
            NSBundle::preferredLocalizationsFromArray_forPreferences(
                &strings(&items),
                Some(&strings(languages)),
            )
            .iter()
            .next()
            .map(|one| one.to_string())
        })?;
        // It answers with some item even if none is in a language the user knows.
        let same = |one: &String| {
            let language = |tag: &str| tag.split(['-', '_']).next().map(str::to_ascii_lowercase);
            language(one) == language(&chosen)
        };
        languages
            .iter()
            .any(same)
            .then(|| folder.join(format!("{chosen}.{extension}")))
    }

    fn read(file: &Path) -> Option<Table> {
        autoreleasepool(|_| {
            let url = NSURL::from_file_path(file)?;
            let table: objc2::rc::Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
                // SAFETY: the keys of a strings file are strings.
                unsafe { NSDictionary::dictionaryWithContentsOfURL_error(&url) }.ok()?;
            let (keys, values) = table.to_vecs();
            let pairs = keys.iter().zip(values).filter_map(|(key, value)| {
                let value = value.downcast::<NSString>().ok()?;
                Some((key.to_string(), value.to_string()))
            });
            Some(Arc::new(pairs.collect()))
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;

        #[test]
        fn folders_are_named_as_finder_names_them() {
            let name = |path: &str, languages: &[&str]| {
                let languages: Vec<_> = languages.iter().map(|one| (*one).to_owned()).collect();
                name_in(Path::new(path), &languages)
            };
            let some = |name: &str| Some(name.to_owned());
            assert_eq!(name("/Applications", &["de-DE", "en"]), some("Programme"));
            assert_eq!(name("/Applications", &["zh-Hant-TW"]), some("應用程式"));
            assert_eq!(name("/Applications", &["pt-PT"]), some("Aplicações"));
            // The first language that macOS has wins, and English is the real name.
            assert_eq!(name("/Users", &["xx", "de"]), some("Benutzer:innen"));
            assert_eq!(name("/Applications", &["en-US", "de"]), None);
            assert_eq!(name("/Applications", &["xx"]), None);
            // Not marked.
            assert_eq!(name("/usr", &["de"]), None);

            let dir = tempfile::tempdir().unwrap();
            let own = dir.path().join("Mine.localized");
            fs::create_dir_all(own.join(".localized")).unwrap();
            fs::write(own.join(".localized/de.strings"), "\"Mine\" = \"Meins\";").unwrap();
            let own = own.to_str().unwrap();
            assert_eq!(name(own, &["de-AT"]), some("Meins"));
            assert_eq!(name(own, &["fr"]), None);
            // Marked, but not a name that macOS knows; and one the user made and marked.
            let other = dir.path().join("Projects");
            fs::create_dir(&other).unwrap();
            fs::write(other.join(".localized"), "").unwrap();
            assert_eq!(name(other.to_str().unwrap(), &["de"]), None);
        }
    }
}
