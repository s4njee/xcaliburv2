//! Pinned files (research.md "Pin files", 2026-12-03): files the user keeps at hand on the My
//! Computer page, as Explorer's Favorites. Folders are pinned as places (`user-places.xbel`);
//! this list is files only, xxplorer's own, in `~/.local/share/xxplorer/pinned.toml`:
//!
//! ```toml
//! files = ["/home/me/Documents/budget.ods", "/home/me/plan.md"]
//! hidden_sections = ["drives"]
//! ```
//!
//! Paths are stored as bytes where they are valid UTF-8 and skipped otherwise (TOML strings
//! are UTF-8); a file pinned under a name that isn't is refused by [`Pinned::pin`].

use std::io;
use std::path::{Path, PathBuf};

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

    pub fn is_pinned(&self, path: &Path) -> bool {
        self.files.iter().any(|p| p == path)
    }

    /// Pin `path` at the top. False if it can't be stored (relative, or not UTF-8).
    pub fn pin(&mut self, path: &Path) -> bool {
        if !path.is_absolute() || path.to_str().is_none() {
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
        if to.to_str().is_none() {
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
}

/// The default file: `$XDG_DATA_HOME/xxplorer/pinned.toml`.
pub fn default_file() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("xxplorer/pinned.toml")
}

#[cfg(test)]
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
