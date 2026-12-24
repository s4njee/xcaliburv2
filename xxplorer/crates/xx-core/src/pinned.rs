//! Pinned files (research.md "Pin files", 2026-12-03): files the user keeps at hand on the My
//! Computer page, as Explorer's Favorites. Folders are pinned as places (`user-places.xbel`);
//! this list is files only, xxplorer's own, in `~/.local/share/xxplorer/pinned.toml`:
//!
//! ```toml
//! files = ["/home/me/Documents/budget.ods", "/home/me/plan.md"]
//! hidden_sections = ["drives"]
//! ```
//!
//! Legacy Unix files keep UTF-8 paths. Windows uses tagged native paths instead.

use std::io;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::windows_state;
use toml_edit::{Array, DocumentMut, value};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pinned {
    file: PathBuf,
    /// Newest pin first.
    pub files: Vec<PathBuf>,
    /// Sections of the My Computer page the user hid (their tokens).
    pub hidden_sections: Vec<String>,
}

impl Pinned {
    /// Read `file`; a missing or unreadable file is an empty list.
    #[cfg(unix)]
    pub fn load(file: PathBuf) -> Self {
        let doc = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok());
        let strings = |key: &str| -> Vec<String> {
            doc.as_ref()
                .and_then(|doc| doc.get(key)?.as_array().cloned())
                .map(|array| {
                    array
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut files: Vec<PathBuf> = Vec::new();
        for path in strings("files").into_iter().map(PathBuf::from) {
            if path.is_absolute() && !files.contains(&path) {
                files.push(path);
            }
        }
        Self {
            file,
            files,
            hidden_sections: strings("hidden_sections"),
        }
    }

    #[cfg(windows)]
    pub fn open_in(data_dir: &Path) -> io::Result<Self> {
        Self::open_windows(data_dir.join("pinned.windows-v1.toml"))
    }

    #[cfg(windows)]
    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&crate::dirs::windows::roaming_app_dir()?)
    }

    /// Read `file`, which is [`default_file`]; one that can't be read is empty, and
    /// [`Self::save`] leaves it alone.
    #[cfg(windows)]
    pub fn load(file: PathBuf) -> Self {
        Self::open_windows(file.clone()).unwrap_or_else(|_| Self {
            file,
            ..Self::default()
        })
    }

    #[cfg(windows)]
    fn open_windows(file: PathBuf) -> io::Result<Self> {
        let Some(doc) = windows_state::read_toml(&file)? else {
            return Ok(Self {
                file,
                ..Self::default()
            });
        };
        let mut files = Vec::new();
        for text in windows_array(&doc, "files")? {
            let path = windows_state::decode_path(text)?;
            if !files.contains(&path) {
                files.push(path);
            }
        }
        let hidden_sections = windows_array(&doc, "hidden_sections")?
            .into_iter()
            .map(str::to_owned)
            .collect();
        Ok(Self {
            file,
            files,
            hidden_sections,
        })
    }

    pub fn is_pinned(&self, path: &Path) -> bool {
        self.files.iter().any(|p| p == path)
    }

    /// Pin `path` at the top. False if it cannot be stored on this platform.
    pub fn pin(&mut self, path: &Path) -> bool {
        #[cfg(unix)]
        if !path.is_absolute() || path.to_str().is_none() {
            return false;
        }
        #[cfg(windows)]
        if windows_state::encode_path(path).is_err() {
            return false;
        }
        self.unpin(path);
        self.files.insert(0, path.to_path_buf());
        true
    }

    pub fn unpin(&mut self, path: &Path) {
        self.files.retain(|p| p != path);
    }

    /// A pinned file moved or was renamed: keep its place in the list.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        #[cfg(unix)]
        if to.to_str().is_none() {
            return;
        }
        #[cfg(windows)]
        if windows_state::encode_path(to).is_err() {
            return;
        }
        for p in &mut self.files {
            if p == from {
                *p = to.to_path_buf();
            }
        }
    }

    pub fn section_hidden(&self, token: &str) -> bool {
        self.hidden_sections.iter().any(|s| s == token)
    }

    pub fn set_section_hidden(&mut self, token: &str, hidden: bool) {
        self.hidden_sections.retain(|s| s != token);
        if hidden {
            self.hidden_sections.push(token.to_owned());
        }
    }

    /// Write the file atomically (a temporary next to it, then rename).
    pub fn save(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let mut doc = DocumentMut::new();
            let mut files = Array::new();
            for path in self.files.iter().filter_map(|p| p.to_str()) {
                files.push(path);
            }
            doc.insert("files", value(files));
            let mut hidden = Array::new();
            for token in &self.hidden_sections {
                hidden.push(token.as_str());
            }
            doc.insert("hidden_sections", value(hidden));
            let tmp = self.file.with_extension("toml.tmp");
            std::fs::write(&tmp, doc.to_string())?;
            std::fs::rename(&tmp, &self.file)
        }
        #[cfg(windows)]
        {
            Self::open_windows(self.file.clone())?;
            let mut doc = windows_state::new_toml();
            let mut files = Array::new();
            for path in &self.files {
                files.push(windows_state::encode_path(path)?);
            }
            let mut hidden = Array::new();
            for section in &self.hidden_sections {
                hidden.push(section.as_str());
            }
            doc.insert("files", value(files));
            doc.insert("hidden_sections", value(hidden));
            windows_state::replace(&self.file, &doc.to_string())
        }
    }
}

#[cfg(windows)]
fn windows_array<'doc>(doc: &'doc DocumentMut, key: &str) -> io::Result<Vec<&'doc str>> {
    let bad_array = || windows_state::invalid("Invalid Windows pinned file array");
    doc.get(key)
        .and_then(toml_edit::Item::as_array)
        .ok_or_else(bad_array)?
        .iter()
        .map(|item| item.as_str().ok_or_else(bad_array))
        .collect()
}

/// The default file: `$XDG_DATA_HOME/xxplorer/pinned.toml`.
pub fn default_file() -> PathBuf {
    crate::paths::data_home()
        .join("xxplorer")
        .join(if cfg!(windows) {
            "pinned.windows-v1.toml"
        } else {
            "pinned.toml"
        })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn pins_newest_first_round_trip_and_unpin() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/pinned.toml");
        let mut pinned = Pinned::load(file.clone());
        assert!(pinned.files.is_empty());
        assert!(pinned.pin(Path::new("/home/u/a.txt")));
        assert!(pinned.pin(Path::new("/home/u/b.ods")));
        assert!(
            pinned.pin(Path::new("/home/u/a.txt")),
            "pinning again moves it up"
        );
        pinned.set_section_hidden("drives", true);
        pinned.save().unwrap();
        let mut again = Pinned::load(file);
        assert_eq!(again, pinned);
        assert_eq!(
            again.files,
            [
                PathBuf::from("/home/u/a.txt"),
                PathBuf::from("/home/u/b.ods")
            ]
        );
        assert!(again.section_hidden("drives") && !again.section_hidden("recent"));
        again.unpin(Path::new("/home/u/a.txt"));
        assert!(!again.is_pinned(Path::new("/home/u/a.txt")));
        again.set_section_hidden("drives", false);
        assert!(again.hidden_sections.is_empty());
    }

    #[test]
    fn refuses_what_it_cannot_store_and_follows_moves() {
        use std::os::unix::ffi::OsStrExt;
        let mut pinned = Pinned::default();
        assert!(!pinned.pin(Path::new("relative.txt")));
        let odd = Path::new(std::ffi::OsStr::from_bytes(b"/home/u/\xff.txt"));
        assert!(!pinned.pin(odd), "not UTF-8: TOML can't hold it");
        assert!(pinned.pin(Path::new("/home/u/old.txt")));
        pinned.moved(
            Path::new("/home/u/old.txt"),
            Path::new("/home/u/docs/new.txt"),
        );
        assert_eq!(pinned.files, [PathBuf::from("/home/u/docs/new.txt")]);
    }

    #[test]
    fn hand_written_files_are_read_leniently() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pinned.toml");
        std::fs::write(
            &file,
            "# mine\nfiles = [\"/a\", \"rel\", \"/a\", 3]\nhidden_sections = [\"recent\"]\n",
        )
        .unwrap();
        let pinned = Pinned::load(file);
        assert_eq!(pinned.files, [PathBuf::from("/a")]);
        assert_eq!(pinned.hidden_sections, ["recent"]);
    }
}
