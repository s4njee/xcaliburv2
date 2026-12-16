//! The tags Finder offers (MAC-S1). There is no public list: the favourites, in their order, are
//! in Finder's settings, and the rest are the ones Spotlight finds in use.

/// Finder's favourite tags. The standard ones until the user changes them.
#[cfg(target_os = "macos")]
pub fn favourites() -> Vec<String> {
    use objc2_core_foundation::{CFArray, CFPreferencesCopyAppValue, CFString};
    let names = CFPreferencesCopyAppValue(
        &CFString::from_static_str("FavoriteTagNames"),
        &CFString::from_static_str("com.apple.finder"),
    )
    .and_then(|value| value.downcast::<CFArray>().ok());
    let Some(names) = names else {
        let standard = xx_core::tags::finder::STANDARD.iter();
        return standard.map(|(name, _)| (*name).to_owned()).collect();
    };
    // SAFETY: a property list holds only property lists, and each is checked to be a string.
    let names = unsafe { names.cast_unchecked::<objc2_core_foundation::CFType>() };
    (names.iter())
        .filter_map(|name| Some(name.downcast_ref::<CFString>()?.to_string()))
        // The first is empty: "no tag".
        .filter(|name| !name.trim().is_empty())
        .collect()
}

/// Files with the tag `name`, or with any.
#[cfg(target_os = "macos")]
pub fn files(name: Option<&str>) -> Vec<std::path::PathBuf> {
    const MOST: usize = 5_000;
    let query = match name {
        Some(name) => format!("kMDItemUserTags == {}c", crate::spotlight::quoted(name)),
        None => "kMDItemUserTags == \"*\"".to_owned(),
    };
    let found = crate::spotlight::find(&query, MOST);
    found.into_iter().map(|found| found.path).collect()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn finder_has_favourites() {
        assert!(!super::favourites().is_empty());
        super::files(Some("No such tag, surely"));
    }
}
