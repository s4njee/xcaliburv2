//! When two file names are the same name (MAC-F5). A name is bytes, and a path keeps the bytes
//! it was given; only comparisons go through here.
//!
//! Every disk format macOS writes takes the composed and decomposed forms of "é" for one name,
//! and all but the case-sensitive ones ignore case (measured on macOS 26 for APFS, HFS+, exFAT
//! and FAT). HFS+, exFAT and FAT also hand back the decomposed form, whichever was written.

use std::borrow::Cow;
use std::ffi::OsStr;
#[cfg(target_os = "macos")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

/// "a.tar.gz" → ("a", "tar.gz"): known double extensions stay together, so a kept copy is
/// "a (2).tar.gz" rather than "a.tar (2).gz". Dotfiles keep their name as the stem.
pub fn split_extension(name: &OsStr) -> (&OsStr, Option<&OsStr>) {
    let bytes = name.as_encoded_bytes();
    let parts = |dot: usize| {
        // SAFETY: both are parts of an `OsStr`, cut right before and after a `.`.
        let part = |bytes| unsafe { OsStr::from_encoded_bytes_unchecked(bytes) };
        (part(&bytes[..dot]), Some(part(&bytes[dot + 1..])))
    };
    let lower = bytes.to_ascii_lowercase();
    for compound in [
        &b".tar.gz"[..],
        b".tar.xz",
        b".tar.zst",
        b".tar.bz2",
        b".tar.lz",
        b".tar.lzma",
    ] {
        if lower.len() > compound.len() && lower.ends_with(compound) {
            return parts(bytes.len() - compound.len());
        }
    }
    match bytes.iter().rposition(|&b| b == b'.') {
        Some(0) | None => (name, None),
        Some(dot) => parts(dot),
    }
}

/// The composed form (NFC).
pub fn composed(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || is_nfc_quick(text.chars()) == IsNormalized::Yes {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// What searches, filters and type-ahead compare: small letters in the composed form.
pub fn matching(text: &str) -> String {
    composed(text).to_lowercase()
}

/// Whether a volume's names differ when only their case, or the way an accent is written, does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    pub case_sensitive: bool,
    /// Composed and decomposed forms are different names.
    pub form_sensitive: bool,
}

impl Rules {
    /// Every different byte string is a different name, as on Linux's own filesystems.
    pub const EXACT: Rules = Rules {
        case_sensitive: true,
        form_sensitive: true,
    };

    /// The rules of the volume `folder` is on. A volume that doesn't say is taken to be exact:
    /// the operations still find out when they write to it.
    #[cfg(target_os = "macos")]
    pub fn of(folder: &Path) -> Rules {
        let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
            return Rules::EXACT;
        };
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        match unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) } {
            -1 => Rules::EXACT,
            sensitive => Rules {
                case_sensitive: sensitive != 0,
                form_sensitive: false,
            },
        }
    }

    /// The rules of the volume `folder` is on. Shares decide by their server, so only FAT and
    /// exFAT are known beforehand.
    #[cfg(target_os = "linux")]
    pub fn of(folder: &Path) -> Rules {
        const MSDOS: i64 = 0x4d44;
        const EXFAT: i64 = 0x2011_bab0;
        match rustix::fs::statfs(folder) {
            Ok(fs) if matches!(fs.f_type, MSDOS | EXFAT) => Rules {
                case_sensitive: false,
                form_sensitive: true,
            },
            _ => Rules::EXACT,
        }
    }

    /// Windows' own disks ignore case and keep accents apart. A single folder can be made to tell
    /// case apart, as WSL does. One that can't be asked is taken to be as most are.
    #[cfg(windows)]
    pub fn of(folder: &Path) -> Rules {
        use xx_winapi::directory::{Directory, rename::NameCase};
        let case = xx_winapi::file_identity::real_path(folder)
            .and_then(|folder| Directory::open_verbatim(&folder)?.name_case());
        Rules {
            case_sensitive: matches!(case, Ok(NameCase::Sensitive)),
            form_sensitive: true,
        }
    }

    /// Two names are the same on this volume when their keys are equal. Capitals are folded a
    /// little further than some formats do ("ß" and "SS"), so equal keys mean "don't count on
    /// both fitting", never "the same file".
    pub fn key(self, name: &OsStr) -> Vec<u8> {
        let Some(text) = name.to_str() else {
            return name.as_encoded_bytes().to_vec();
        };
        let text = if self.form_sensitive {
            Cow::Borrowed(text)
        } else {
            composed(text)
        };
        if self.case_sensitive {
            text.into_owned().into_bytes()
        } else {
            let folded = text.to_uppercase().to_lowercase();
            if self.form_sensitive {
                folded.into_bytes()
            } else {
                composed(&folded).into_owned().into_bytes()
            }
        }
    }

    pub fn same(self, a: &OsStr, b: &OsStr) -> bool {
        a == b || (self != Rules::EXACT && self.key(a) == self.key(b))
    }

    /// Two of `names` that can't both exist in one folder of this volume.
    pub fn clash<'a>(
        self,
        names: impl IntoIterator<Item = &'a OsStr>,
    ) -> Option<(&'a OsStr, &'a OsStr)> {
        if self == Rules::EXACT {
            return None;
        }
        let mut seen = std::collections::HashMap::new();
        names
            .into_iter()
            .find_map(|name| seen.insert(self.key(name), name).map(|first| (first, name)))
    }
}

/// How a name can come back from a volume it was written to: macOS may respell its accents.
pub const STORED: Rules = Rules {
    case_sensitive: true,
    form_sensitive: !cfg!(target_os = "macos"),
};

/// The widest idea of one name that any volume has.
pub const FOLDED: Rules = Rules {
    case_sensitive: false,
    form_sensitive: false,
};

/// `path` spelled as it is on disk: "/users/Me/documents" is "/Users/Me/Documents" on a volume
/// that ignores case. Links stay links. A part that isn't there, and everything below it, keeps
/// the spelling it has.
#[cfg(target_os = "macos")]
pub fn on_disk(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut missing = false;
    for part in path.components() {
        out.push(part);
        if missing || !matches!(part, std::path::Component::Normal(_)) {
            continue;
        }
        match stored_name(&out) {
            // A file with several hard links can answer with the name of another one.
            Some(name) if FOLDED.same(&name, part.as_os_str()) => {
                out.pop();
                out.push(name);
            }
            Some(_) => {}
            None => missing = true,
        }
    }
    out
}

#[cfg(not(target_os = "macos"))]
pub fn on_disk(path: &Path) -> PathBuf {
    path.to_owned()
}

/// The last part of `path` as its folder has it, if that isn't how `path` spells it. The folders
/// above are left as they are.
#[cfg(target_os = "macos")]
pub fn respelled(path: &Path) -> Option<PathBuf> {
    let given = path.file_name()?;
    let name = stored_name(path)?;
    // See `on_disk` about hard links.
    (name != given && FOLDED.same(&name, given)).then(|| path.with_file_name(name))
}

/// The last part of `path` as its folder has it, if that isn't how `path` spells it: in another
/// case, or by its short name.
#[cfg(windows)]
pub fn respelled(path: &Path) -> Option<PathBuf> {
    let name = xx_winapi::names::on_disk(path).ok()?;
    (name != path.file_name()?).then(|| path.with_file_name(name))
}

#[cfg(target_os = "linux")]
pub fn respelled(_: &Path) -> Option<PathBuf> {
    None
}

/// The name the item at `path` has in its folder.
#[cfg(target_os = "macos")]
fn stored_name(path: &Path) -> Option<std::ffi::OsString> {
    use std::os::unix::ffi::OsStringExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero `attrlist` asks for nothing.
    let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
    wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    wanted.commonattr = libc::ATTR_CMN_NAME;
    // Length, then where the name is (relative to that field) and how long with its NUL.
    let mut reply = [0u8; 2048];
    // SAFETY: both structures outlive the call, and it writes at most `reply.len()` bytes.
    let failed = unsafe {
        libc::getattrlist(
            path.as_ptr(),
            (&raw mut wanted).cast(),
            reply.as_mut_ptr().cast(),
            reply.len(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    if failed != 0 {
        return None;
    }
    let word = |at: usize| u32::from_ne_bytes(reply[at..at + 4].try_into().unwrap());
    let offset = i32::from_ne_bytes(reply[4..8].try_into().unwrap());
    let start = usize::try_from(4 + offset).ok()?;
    let end = start.checked_add(word(8) as usize)?.checked_sub(1)?;
    let name = reply.get(start..end)?;
    (!name.is_empty() && !name.contains(&b'/')).then(|| std::ffi::OsString::from_vec(name.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSED: &str = "caf\u{e9}";
    const DECOMPOSED: &str = "cafe\u{301}";
    const MAC: Rules = Rules {
        case_sensitive: false,
        form_sensitive: false,
    };

    fn same(rules: Rules, a: &str, b: &str) -> bool {
        rules.same(OsStr::new(a), OsStr::new(b))
    }

    #[test]
    fn rules_decide_what_is_one_name() {
        let sensitive = Rules {
            case_sensitive: true,
            ..MAC
        };
        let fat = Rules {
            form_sensitive: true,
            ..MAC
        };
        for (rules, case, form) in [
            (MAC, true, true),
            (sensitive, false, true),
            (fat, true, false),
            (Rules::EXACT, false, false),
        ] {
            assert!(same(rules, "Foo", "Foo"));
            assert!(!same(rules, "Foo", "Food"));
            assert_eq!(same(rules, "Foo", "foo"), case, "{rules:?}");
            assert_eq!(same(rules, COMPOSED, DECOMPOSED), form, "{rules:?}");
        }
        assert!(same(MAC, "CAF\u{c9}", DECOMPOSED));
        assert!(same(MAC, "\u{3a3}", "\u{3c2}"), "the two small sigmas");
        // Not text: only the same bytes are the same name.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let (a, b) = (OsStr::from_bytes(b"A\xff"), OsStr::from_bytes(b"a\xff"));
            assert!(MAC.same(a, a) && !MAC.same(a, b));
        }
    }

    #[test]
    fn clashes_name_both_items() {
        let names = ["a", "Foo", "b", "foo"].map(OsStr::new);
        assert_eq!(MAC.clash(names), Some((names[1], names[3])));
        assert_eq!(Rules::EXACT.clash(names), None);
        assert_eq!(MAC.clash(["a", "b"].map(OsStr::new)), None);
    }

    #[test]
    fn matching_ignores_case_and_form() {
        assert_eq!(matching("CAFE\u{301}"), COMPOSED);
        assert_eq!(matching("README"), "readme");
        assert!(matches!(composed("plain"), Cow::Borrowed(_)));
        // Compatibility characters are other characters, not other forms.
        assert_eq!(composed("\u{fb01}"), "\u{fb01}");
    }

    #[cfg(unix)]
    #[test]
    fn missing_parts_keep_their_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        std::fs::create_dir(dir.join("Docs")).unwrap();
        std::os::unix::fs::symlink("Docs", dir.join("Link")).unwrap();
        let typed = dir.join("docs/Not/There");
        let found = on_disk(&typed);
        if Rules::of(&dir).case_sensitive {
            assert_eq!(found, typed);
        } else {
            assert_eq!(found, dir.join("Docs/Not/There"));
            assert_eq!(on_disk(&dir.join("LINK")), dir.join("Link"), "not followed");
        }
        assert_eq!(on_disk(Path::new("/")), Path::new("/"));
    }
}
