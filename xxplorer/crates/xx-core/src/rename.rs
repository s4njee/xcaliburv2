//! Rules for renaming in place (polish backlog B4): which names can be edited as text, which
//! part of a name is preselected, and whether a typed name can be used.

pub mod batch;

use std::ffi::OsStr;

/// Suffixes that belong together, so `backup.tar.gz` preselects `backup`.
const COMPOUND: &[&str] = &[
    ".tar.gz",
    ".tar.bz2",
    ".tar.xz",
    ".tar.zst",
    ".tar.lz",
    ".tar.lzma",
    ".tar.z",
];

/// The name as editable text, or `None` when it isn't plain UTF-8 without control characters;
/// those names keep the escaped rename dialog so no byte is lost.
pub fn editable(name: &OsStr) -> Option<&str> {
    name.to_str()
        .filter(|text| !text.contains(char::is_control))
}

/// End of the preselected part of `name`, in UTF-16 units (what text fields count in).
/// Folders and names whose only dot leads (`.bashrc`) select everything; files select the
/// name without its extension.
pub fn stem_end_utf16(name: &str, is_dir: bool) -> usize {
    let len = |s: &str| s.encode_utf16().count();
    if is_dir {
        return len(name);
    }
    let lower = name.to_ascii_lowercase();
    if let Some(suffix) = COMPOUND.iter().find(|s| lower.ends_with(*s))
        && name.len() > suffix.len()
    {
        return len(&name[..name.len() - suffix.len()]);
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => len(&name[..dot]),
        _ => len(name),
    }
}

/// Why a typed name can't be used, in words for the user.
pub fn problem(name: &str) -> Option<&'static str> {
    if name.contains('/') {
        Some("A name can't contain “/”")
    } else if name == "." || name == ".." {
        Some("“.” and “..” are reserved names")
    } else if name.contains('\0') {
        Some("A name can't contain a null character")
    } else if name.len() > 255 {
        Some("That name is too long")
    } else {
        #[cfg(windows)]
        return windows_problem(name);
        #[cfg(not(windows))]
        None
    }
}

/// What Windows allows less of than the others.
#[cfg(windows)]
fn windows_problem(name: &str) -> Option<&'static str> {
    use crate::windows_path::NameError;
    match crate::windows_path::validate_new_name(name.as_ref()).err()? {
        NameError::ForbiddenCharacter => {
            Some("A name can't contain < > : \" / \\ | ? * or control characters")
        }
        NameError::TrailingSpaceOrDot => Some("A name can't end with a space or a dot"),
        NameError::ReservedDevice => Some("Windows keeps that name for a device"),
        NameError::TooLong => Some("That name is too long"),
        // For the callers, which know what to do without a name.
        NameError::Empty | NameError::DotComponent => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn names_that_windows_refuses_say_why() {
        for (name, why) in [
            (r"a\b", "< >"),
            ("a:b", "< >"),
            ("what?", "< >"),
            ("end.", "end with"),
            ("end ", "end with"),
            ("CON", "device"),
            ("nul.txt", "device"),
        ] {
            let problem = problem(name).unwrap_or_default();
            assert!(problem.contains(why), "{name:?}: {problem}");
        }
        for name in ["", "a b", "console", ".hidden", "naïve 日本"] {
            assert_eq!(problem(name), None, "{name:?}");
        }
    }

    #[test]
    fn preselects_the_name_without_its_extension() {
        assert_eq!(stem_end_utf16("report.pdf", false), 6);
        assert_eq!(stem_end_utf16("backup.TAR.GZ", false), 6);
        assert_eq!(stem_end_utf16("a.b.c", false), 3);
        assert_eq!(
            stem_end_utf16("café.txt", false),
            4,
            "UTF-16 units, not bytes"
        );
        assert_eq!(
            stem_end_utf16("😀.png", false),
            2,
            "an emoji is two UTF-16 units"
        );
    }

    #[test]
    fn folders_dotfiles_and_bare_names_select_everything() {
        assert_eq!(stem_end_utf16("photos.2024", true), 11);
        assert_eq!(stem_end_utf16(".bashrc", false), 7);
        assert_eq!(stem_end_utf16("Makefile", false), 8);
        assert_eq!(stem_end_utf16("trailing.", false), 9);
        assert_eq!(
            stem_end_utf16(".tar.gz", false),
            4,
            "a dotfile named .tar, extension .gz"
        );
        assert_eq!(stem_end_utf16(".config.toml", false), 7);
    }

    #[test]
    fn only_plain_text_names_are_edited_in_place() {
        assert_eq!(editable(OsStr::new("notes.md")), Some("notes.md"));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(editable(OsStr::from_bytes(b"bad-\xff")), None);
        }
        #[cfg(windows)]
        {
            use std::{ffi::OsString, os::windows::ffi::OsStringExt};
            assert_eq!(editable(&OsString::from_wide(&[0x62, 0xd800])), None);
        }
        assert_eq!(editable(OsStr::new("tab\there")), None);
    }

    #[test]
    fn rejects_names_the_filesystem_cant_take() {
        assert!(problem("a/b").is_some());
        assert!(problem(".").is_some() && problem("..").is_some());
        assert!(problem(&"x".repeat(256)).is_some());
        assert_eq!(problem("fine name.txt"), None);
        assert_eq!(problem("..hidden"), None);
    }
}
