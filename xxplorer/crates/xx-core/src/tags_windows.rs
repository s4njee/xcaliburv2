//! Windows path-bearing reverse index. No tag stream or system property is opened.

use super::{KnownTag, TagStore};
use crate::{dirs, windows_state as state};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};
use toml_edit::{Array, ArrayOfTables, Item, Table, value};

impl TagStore {
    pub fn open_in(data_dir: &Path) -> io::Result<Self> {
        let file = data_dir.join("tags.windows-v1.toml");
        let tags = read(&file)?;
        Ok(Self { file, tags })
    }

    /// Read `file`, which is [`super::default_store`]; one that can't be read is empty, and
    /// [`Self::save`] leaves it alone.
    pub fn load(file: PathBuf) -> Self {
        let tags = read(&file).unwrap_or_default();
        Self { file, tags }
    }

    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&dirs::windows::roaming_app_dir()?)
    }

    pub fn save(&self) -> io::Result<()> {
        read(&self.file)?;
        let mut names = HashSet::new();
        let mut rows = ArrayOfTables::new();
        for entry in &self.tags {
            validate_name(&mut names, &entry.name)?;
            let mut row = Table::new();
            row.insert("name", value(entry.name.as_str()));
            row.insert(
                "colour",
                value(i64::try_from(entry.colour).map_err(|_| invalid())?),
            );
            let mut paths = Array::new();
            for path in &entry.paths {
                paths.push(state::encode_path(path)?);
            }
            row.insert("paths", value(paths));
            if entry.hidden {
                row.insert("hidden", value(true));
            }
            rows.push(row);
        }
        let mut doc = state::new_toml();
        doc.insert("tag", Item::ArrayOfTables(rows));
        state::replace(&self.file, &doc.to_string())
    }
}

fn read(file: &Path) -> io::Result<Vec<KnownTag>> {
    let Some(doc) = state::read_toml(file)? else {
        return Ok(Vec::new());
    };
    if doc
        .iter()
        .any(|(key, _)| !matches!(key, "path_format" | "tag"))
    {
        return Err(invalid());
    }
    let Some(rows) = doc.get("tag") else {
        return Ok(Vec::new());
    };
    let mut names = HashSet::new();
    rows.as_array_of_tables()
        .ok_or_else(invalid)?
        .iter()
        .map(|row| {
            // Written only for a tag that is kept out of the lists.
            let hidden = match row.get("hidden") {
                Some(item) => item.as_bool().ok_or_else(invalid)?,
                None => false,
            };
            if row.len() != 3 + usize::from(row.contains_key("hidden")) {
                return Err(invalid());
            }
            let name = row.get("name").and_then(Item::as_str).ok_or_else(invalid)?;
            validate_name(&mut names, name)?;
            let colour = row
                .get("colour")
                .and_then(Item::as_integer)
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(invalid)?;
            let encoded = row
                .get("paths")
                .and_then(Item::as_array)
                .ok_or_else(invalid)?;
            let paths = encoded
                .iter()
                .map(|path| state::decode_path(path.as_str().ok_or_else(invalid)?))
                .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
            if paths.len() != encoded.len() {
                return Err(invalid());
            }
            Ok(KnownTag {
                name: name.to_owned(),
                colour,
                paths,
                hidden,
            })
        })
        .collect()
}

fn validate_name(names: &mut HashSet<String>, name: &str) -> io::Result<()> {
    if name.trim().is_empty() || !names.insert(name.to_ascii_lowercase()) {
        return Err(invalid());
    }
    Ok(())
}

fn invalid() -> io::Error {
    state::invalid("Invalid Windows tag index record")
}
