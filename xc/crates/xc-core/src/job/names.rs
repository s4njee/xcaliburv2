//! Matching destination names with the naming rules of its volume.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Default)]
pub(crate) struct NameRules {
    pub(super) fold_case: bool,
    pub(super) normalize: bool,
}

impl NameRules {
    pub(crate) fn for_directory(path: &Path) -> Self {
        #[cfg(target_os = "macos")]
        {
            use std::ffi::CString;

            let Ok(path) = CString::new(path.as_os_str().as_encoded_bytes()) else {
                return Self::default();
            };
            // SAFETY: the path is a NUL-terminated string.
            let fold_case = unsafe { libc::pathconf(path.as_ptr(), libc::_PC_CASE_SENSITIVE) } == 0;
            let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
            // SAFETY: statfs receives writable space for one output struct.
            let normalize = unsafe {
                if libc::statfs(path.as_ptr(), stats.as_mut_ptr()) == 0 {
                    let stats = stats.assume_init();
                    let name = stats.f_fstypename.map(|byte| byte as u8);
                    matches!(name.split(|&byte| byte == 0).next(), Some(b"apfs" | b"hfs"))
                } else {
                    false
                }
            };
            Self {
                fold_case,
                normalize,
            }
        }
        #[cfg(windows)]
        {
            use std::fs::OpenOptions;
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
                FileCaseSensitiveInfo, GetFileInformationByHandleEx,
            };
            let sensitive = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .is_ok_and(|file| {
                    let mut info = FILE_CASE_SENSITIVE_INFO::default();
                    // SAFETY: the directory is open and the buffer matches the requested class.
                    let ok = unsafe {
                        GetFileInformationByHandleEx(
                            file.as_raw_handle(),
                            FileCaseSensitiveInfo,
                            (&raw mut info).cast(),
                            size_of_val(&info) as u32,
                        )
                    };
                    const CASE_SENSITIVE_DIRECTORY: u32 = 1;
                    ok != 0 && info.Flags & CASE_SENSITIVE_DIRECTORY != 0
                });
            Self {
                fold_case: !sensitive,
                normalize: false,
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = path;
            Self::default()
        }
    }

    pub(crate) fn key(self, path: &Path) -> Cow<'_, Path> {
        if !self.fold_case && !self.normalize {
            return Cow::Borrowed(path);
        }
        let path: PathBuf = path.iter().map(|part| self.component(part)).collect();
        Cow::Owned(path)
    }

    pub(super) fn remainder<'a>(self, path: &'a Path, prefix: &Path) -> Option<&'a Path> {
        if let Ok(path) = path.strip_prefix(prefix) {
            return Some(path);
        }
        if !self.fold_case && !self.normalize {
            return None;
        }
        let mut remainder = path.components();
        for component in prefix.components() {
            let next = remainder.next()?;
            if self.component(component.as_os_str()) != self.component(next.as_os_str()) {
                return None;
            }
        }
        Some(remainder.as_path())
    }

    fn component(self, part: &OsStr) -> Cow<'_, OsStr> {
        let Some(text) = part.to_str() else {
            return Cow::Borrowed(part);
        };
        let case = if self.fold_case {
            Cow::Owned(text.to_lowercase())
        } else {
            Cow::Borrowed(text)
        };
        let canonical = if self.normalize {
            case.nfd().collect::<String>()
        } else {
            case.into_owned()
        };
        Cow::Owned(canonical.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_alias_rules_apply_to_nested_paths_and_moved_directories() {
        let insensitive = NameRules {
            fold_case: true,
            normalize: true,
        };
        let original = Path::new("Café/Album");
        let other = Path::new("CAFE\u{301}/album");
        assert_eq!(insensitive.key(original), insensitive.key(other));
        let member = other.join("Photo.JPG");
        assert_eq!(
            insensitive.remainder(&member, original),
            Some(Path::new("Photo.JPG"))
        );
        assert!(NameRules::default().remainder(&member, original).is_none());
        assert_ne!(
            NameRules::default().key(original),
            NameRules::default().key(other)
        );
    }
}
