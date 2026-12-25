//! Saved searches (plan §6.8, M7): a name, the folder searched and the query, listed in the
//! sidebar's Searches section like Finder's smart folders. Kept in
//! `~/.local/share/xxplorer/searches.toml`:
//!
//! ```toml
//! [[search]]
//! name = "Big videos"
//! folder = "/home/me"
//! query = "kind:video size:>1GB"
//! ```

use std::io;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::windows_state;
#[cfg(unix)]
use toml_edit::DocumentMut;
use toml_edit::{ArrayOfTables, Item, Table, value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSearch {
    pub name: String,
    pub folder: PathBuf,
    pub query: String,
}

#[derive(Clone, Debug, Default)]
pub struct SavedSearches {
    file: PathBuf,
    pub list: Vec<SavedSearch>,
}

impl SavedSearches {
    /// Read `file`; missing or unreadable entries are skipped, a missing file is an empty list.
    #[cfg(unix)]
    pub fn load(file: PathBuf) -> Self {
        let list = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .map(|doc| parse(&doc))
            .unwrap_or_default();
        Self { file, list }
    }

    #[cfg(windows)]
    pub fn open_in(data_dir: &Path) -> io::Result<Self> {
        let file = data_dir.join("searches.windows-v1.toml");
        let list = read_windows(&file)?;
        Ok(Self { file, list })
    }

    #[cfg(windows)]
    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&crate::dirs::windows::roaming_app_dir()?)
    }

    /// Read `file`, which is [`default_file`]; one that can't be read is empty, and
    /// [`Self::save`] leaves it alone.
    #[cfg(windows)]
    pub fn load(file: PathBuf) -> Self {
        let list = read_windows(&file).unwrap_or_default();
        Self { file, list }
    }

    /// Save a search under `name`, replacing one with the same name (ignoring case).
    pub fn add(&mut self, search: SavedSearch) {
        match self
            .list
            .iter_mut()
            .find(|have| have.name.eq_ignore_ascii_case(&search.name))
        {
            Some(have) => *have = search,
            None => self.list.push(search),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.list.retain(|have| have.name != name);
    }

    /// Write the file atomically (a temporary next to it, then rename).
    #[cfg(unix)]
    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, render(&self.list))?;
        std::fs::rename(&tmp, &self.file)
    }

    #[cfg(windows)]
    pub fn save(&self) -> io::Result<()> {
        read_windows(&self.file)?;
        let mut doc = windows_state::new_toml();
        let mut tables = ArrayOfTables::new();
        for search in &self.list {
            if search.name.trim().is_empty() {
                return Err(windows_state::invalid("Empty saved search name"));
            }
            let mut table = Table::new();
            table.insert("name", value(search.name.as_str()));
            table.insert("folder", value(windows_state::encode_path(&search.folder)?));
            table.insert("query", value(search.query.as_str()));
            tables.push(table);
        }
        doc.insert("search", Item::ArrayOfTables(tables));
        windows_state::replace(&self.file, &doc.to_string())
    }

    pub fn file(&self) -> &Path {
        &self.file
    }
}

/// The sidebar's "Search for" group (V13): an icon and a search of `folder` for each kind of
/// file people look for most. Ordinary searches, which `searches.toml` does not hold.
pub fn search_for(folder: &Path) -> Vec<(&'static str, SavedSearch)> {
    [
        ("file-text", "Documents", "kind:document"),
        ("image", "Images", "kind:image"),
        ("music", "Audio", "kind:audio"),
        ("video", "Videos", "kind:video"),
        ("clock", "Modified today", "kind:file modified:today"),
    ]
    .into_iter()
    .map(|(icon, name, query)| {
        let search = SavedSearch {
            name: name.into(),
            folder: folder.into(),
            query: query.into(),
        };
        (icon, search)
    })
    .collect()
}

/// The default file: `$XDG_DATA_HOME/xxplorer/searches.toml`.
pub fn default_file() -> PathBuf {
    crate::paths::data_home()
        .join("xxplorer")
        .join(if cfg!(windows) {
            "searches.windows-v1.toml"
        } else {
            "searches.toml"
        })
}

#[cfg(unix)]
fn parse(doc: &DocumentMut) -> Vec<SavedSearch> {
    let Some(tables) = doc.get("search").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    tables
        .iter()
        .filter_map(|table| {
            let text = |key: &str| table.get(key)?.as_str().map(str::to_owned);
            let search = SavedSearch {
                name: text("name")?,
                folder: PathBuf::from(text("folder")?),
                query: text("query")?,
            };
            (!search.name.trim().is_empty() && search.folder.is_absolute()).then_some(search)
        })
        .collect()
}

#[cfg(unix)]
fn render(list: &[SavedSearch]) -> String {
    let mut doc = DocumentMut::new();
    let mut tables = ArrayOfTables::new();
    for search in list {
        let mut table = Table::new();
        table.insert("name", value(search.name.as_str()));
        table.insert("folder", value(search.folder.to_string_lossy().as_ref()));
        table.insert("query", value(search.query.as_str()));
        tables.push(table);
    }
    doc.insert("search", Item::ArrayOfTables(tables));
    doc.to_string()
}

#[cfg(windows)]
fn read_windows(path: &Path) -> io::Result<Vec<SavedSearch>> {
    let Some(doc) = windows_state::read_toml(path)? else {
        return Ok(Vec::new());
    };
    let Some(searches) = doc.get("search") else {
        return Ok(Vec::new());
    };
    let bad_entry = || windows_state::invalid("Invalid Windows saved search");
    searches
        .as_array_of_tables()
        .ok_or_else(bad_entry)?
        .iter()
        .map(|entry| {
            let text = |key: &str| entry.get(key).and_then(Item::as_str).ok_or_else(bad_entry);
            let name = text("name")?;
            if name.trim().is_empty() {
                return Err(bad_entry());
            }
            Ok(SavedSearch {
                name: name.to_owned(),
                folder: windows_state::decode_path(text("folder")?)?,
                query: text("query")?.to_owned(),
            })
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn search(name: &str, query: &str) -> SavedSearch {
        SavedSearch {
            name: name.into(),
            folder: PathBuf::from("/home/u"),
            query: query.into(),
        }
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/searches.toml");
        let mut saved = SavedSearches::load(file.clone());
        assert!(saved.list.is_empty());
        saved.add(search("Big videos", "kind:video size:>1GB"));
        saved.add(search("Invoices", "tag:invoice \"q3 report\""));
        saved.save().unwrap();
        let again = SavedSearches::load(file.clone());
        assert_eq!(again.list, saved.list);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[[search]]")
        );
    }

    #[test]
    fn same_name_replaces_and_remove_drops() {
        let mut saved = SavedSearches::default();
        saved.add(search("Big", "size:>1GB"));
        saved.add(search("big", "size:>2GB"));
        assert_eq!(saved.list.len(), 1);
        assert_eq!(saved.list[0].query, "size:>2GB");
        saved.remove("big");
        assert!(saved.list.is_empty());
    }

    #[test]
    fn bad_entries_are_skipped() {
        let doc: DocumentMut = "[[search]]\nname = \"ok\"\nfolder = \"/x\"\nquery = \"a\"\n\
            [[search]]\nname = \"relative\"\nfolder = \"x\"\nquery = \"a\"\n\
            [[search]]\nname = \"no query\"\nfolder = \"/x\"\n"
            .parse()
            .unwrap();
        let list = parse(&doc);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "ok");
    }
}
