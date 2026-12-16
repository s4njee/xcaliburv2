//! What macOS knows about file types (MAC-Q3): the types installed apps declare, and the names
//! Finder's Kind column uses. Both are asked once per extension; a new app's types show up the
//! next time xxplorer starts. macOS only.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use objc2::rc::autoreleasepool;
use objc2_foundation::{NSString, NSURL, NSURLLocalizedTypeDescriptionKey};
use objc2_uniform_type_identifiers::UTType;

/// A type in the words the rest of xxplorer uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemType {
    pub mime: String,
    pub comment: Option<String>,
    pub parents: Vec<String>,
}

/// What a type is, by the most telling type it belongs to; first match wins.
const FAMILIES: &[(&str, &str, Option<&str>)] = &[
    ("public.image", "image", None),
    ("public.movie", "video", None),
    ("public.audio", "audio", None),
    ("public.font", "font", None),
    ("public.3d-content", "model", None),
    ("public.xml", "application", Some("application/xml")),
    ("public.json", "application", Some("application/json")),
    ("public.text", "text", Some("text/plain")),
];

fn type_of(extension: &str) -> Option<objc2::rc::Retained<UTType>> {
    let found = UTType::typeWithFilenameExtension(&NSString::from_str(extension))?;
    (!found.isDynamic()).then_some(found)
}

/// The type an app or the system declares for files with this extension.
pub fn for_extension(extension: &str) -> Option<SystemType> {
    autoreleasepool(|_| {
        let found = type_of(extension)?;
        let family = FAMILIES.iter().find(|(id, ..)| {
            UTType::typeWithIdentifier(&NSString::from_str(id))
                .is_some_and(|family| found.conformsToType(&family))
        });
        let media = family.map_or("application", |(_, media, _)| *media);
        let given = found.preferredMIMEType().map(|mime| mime.to_string());
        Some(SystemType {
            mime: (given.filter(|mime| mime.split_once('/').is_some()))
                .unwrap_or_else(|| format!("{media}/x-uti.{}", found.identifier())),
            comment: found
                .localizedDescription()
                .map(|text| capital(&text.to_string())),
            parents: (family.and_then(|(_, _, parent)| *parent).into_iter())
                .map(String::from)
                .collect(),
        })
    })
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Whether Finder shows folders with this extension as one item. Asked while drawing, so the
/// answers are kept.
pub fn is_package(extension: &str) -> bool {
    static KNOWN: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let mut known = (KNOWN.get_or_init(Default::default).lock()).unwrap_or_else(|e| e.into_inner());
    if let Some(known) = known.get(extension) {
        return *known;
    }
    let answer = autoreleasepool(|_| {
        let package = UTType::typeWithIdentifier(&NSString::from_str("com.apple.package"));
        package.is_some_and(|package| {
            let extension = NSString::from_str(extension);
            UTType::typeWithFilenameExtension_conformingToType(&extension, &package)
                .is_some_and(|found| !found.isDynamic())
        })
    });
    known.insert(extension.to_owned(), answer);
    answer
}

/// Finder's word for the kind of this one item. It doesn't open the file, but does ask the disk.
pub fn kind(path: &Path) -> Option<String> {
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path)?;
        let mut value = None;
        // SAFETY: a constant of Foundation, whose value is a string.
        unsafe {
            url.getResourceValue_forKey_error(&mut value, NSURLLocalizedTypeDescriptionKey)
                .ok()?;
        }
        let kind = value?.downcast::<NSString>().ok()?.to_string();
        (!kind.is_empty()).then_some(kind)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_the_system_declares() {
        let raw = for_extension("cr3").unwrap();
        assert!(raw.mime.starts_with("image/"), "{raw:?}");
        let script = for_extension("applescript").unwrap();
        assert!(script.parents.contains(&"text/plain".into()), "{script:?}");
        assert_eq!(for_extension("surely-nobody-has-this"), None);
        assert!(is_package("app") && is_package("xcodeproj") && is_package("photoslibrary"));
        assert!(!is_package("txt") && !is_package("d") && !is_package("surely-nobody"));
    }

    #[test]
    fn kinds_as_finder_says_them() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        std::fs::write(&file, "x").unwrap();
        assert!(kind(&file).is_some_and(|kind| kind.contains("PNG")));
        assert_eq!(kind(&folder.path().join("gone")), None);
    }
}
