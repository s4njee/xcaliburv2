//! Freedesktop integration (plan §6.1–6.2): everything here is headless and testable against
//! fixture directories; nothing depends on GPUI.

pub mod address;
pub mod apps;
pub mod assistants;
pub mod dolphin;
pub mod executables;
pub mod folder_look;
pub mod glob;
pub mod icons;
pub mod kde;
pub mod kind_icons;
pub mod launch;
pub mod magic;
pub mod mime;
pub mod places;
pub mod recent;
pub mod servicemenus;
#[cfg(target_os = "macos")]
pub mod uti;
#[cfg(target_os = "linux")]
pub mod wallpaper;
pub mod xdg;

/// Text of an entity reference event (`&amp;`, `&#38;`); quick-xml ≥ 0.38 reports them
/// separately from the surrounding text.
pub(crate) fn xml_ref_text(r: &quick_xml::events::BytesRef<'_>) -> String {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        return c.to_string();
    }
    let name = r.xml10_content();
    quick_xml::escape::resolve_predefined_entity(&name)
        .map(str::to_string)
        .unwrap_or_else(|| format!("&{name};"))
}
